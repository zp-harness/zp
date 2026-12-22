//! Local Agent Client Protocol providers. Only personal provider definitions
//! select an executable. An agent runs its own tools inside the session sandbox.
mod client;
mod prompt;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context as _, ensure};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zp_agent::{AcpFn, CommandSandbox, ToolCallDecision};
use zp_ai::{
    Api, AssistantMessage, AssistantMessageEvent, AssistantMessageStream, CancellationToken,
    Context, Model, Models, Provider, StopReason, StreamOptions, SyncError, UpstreamModel,
    event_stream,
};

use crate::permissions::{PermissionGate, PermissionRequest, ToolKind};
use crate::settings::CustomProvider;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AcpHarness {
    Agy,
}

impl AcpHarness {
    pub const ALL: [Self; 1] = [Self::Agy];

    pub fn id(self) -> &'static str {
        match self {
            Self::Agy => "agy",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Agy => "agy · Antigravity CLI",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpSettings {
    pub harness: AcpHarness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sandbox: bool,
}

impl AcpSettings {
    pub fn definition(self) -> CustomProvider {
        CustomProvider {
            id: self.harness.id().into(),
            name: self.harness.name().into(),
            api: Some("acp".into()),
            acp: Some(self),
            ..Default::default()
        }
    }

    fn program(&self) -> &str {
        self.command.as_deref().unwrap_or(self.harness.id())
    }

    fn args(&self) -> Vec<String> {
        let mut args = vec!["acp".into()];
        if self.sandbox {
            args.push("--sandbox".into());
        }
        args
    }
}

pub(crate) fn validate(def: &CustomProvider) -> anyhow::Result<()> {
    let settings = def.acp.as_ref().context("Select an ACP harness")?;
    ensure!(
        def.id == settings.harness.id(),
        "ACP provider id must match its harness"
    );
    let program = Path::new(settings.program());
    ensure!(
        program.is_absolute() || settings.program() == settings.harness.id(),
        "Use agy from PATH or an absolute executable path"
    );
    ensure!(
        def.base_url.is_empty() && def.headers.is_empty(),
        "ACP uses stdio and does not accept an HTTP endpoint or headers"
    );
    Ok(())
}

pub(crate) fn provider(
    def: &CustomProvider,
    models: Vec<Model>,
) -> anyhow::Result<Arc<dyn Provider>> {
    validate(def)?;
    let settings = def.acp.clone().context("Select an ACP harness")?;
    Ok(Arc::new(AcpProvider {
        settings,
        models: models.into(),
    }))
}

struct AcpProvider {
    settings: AcpSettings,
    models: Arc<[Model]>,
}

impl Provider for AcpProvider {
    fn id(&self) -> &str {
        self.settings.harness.id()
    }

    fn name(&self) -> &str {
        self.settings.harness.name()
    }

    fn models(&self) -> Arc<[Model]> {
        self.models.clone()
    }

    fn requires_api_key(&self) -> bool {
        false
    }

    fn accepts_api_key(&self) -> bool {
        false
    }

    fn api_endpoint(&self) -> Option<(Api, &str)> {
        Some((Api::Acp, ""))
    }

    fn list_models(
        &self,
        _: Option<String>,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<Vec<UpstreamModel>, SyncError>> {
        let settings = self.settings.clone();
        Box::pin(async move {
            tokio::select! {
                biased;
                () = cancel.cancelled() => Err(SyncError::Cancelled),
                result = client::list_models(&settings) => result.map_err(|error| SyncError::Failed(format!("{error:#}"))),
            }
        })
    }

    fn acp_command(&self) -> Option<(String, Vec<String>)> {
        Some((self.settings.program().to_owned(), self.settings.args()))
    }

    fn stream(&self, model: &Model, _: &Context, _: StreamOptions) -> AssistantMessageStream {
        zp_ai::error_stream(
            AssistantMessage::empty("acp", self.id(), &model.id),
            "ACP agents require an interactive or delegated session",
        )
    }
}

/// One connection per chat or delegated agent. The provider registry only
/// supplies the program and catalog, never an inference endpoint.
pub(crate) fn session(
    models: &Models,
    cwd: &Path,
    permissions: Option<&Arc<PermissionGate>>,
    writes: bool,
) -> AcpFn {
    let models = models.clone();
    let host = Arc::new(SessionHost {
        cwd: cwd.to_owned(),
        permissions: permissions.cloned(),
        writes,
        live: Default::default(),
    });
    Arc::new(move |model, turn| {
        let message = AssistantMessage::empty("acp", &model.provider, &model.id);
        let Some(command) = models
            .provider(&model.provider)
            .and_then(|p| p.acp_command())
        else {
            return zp_ai::error_stream(message, "ACP provider is no longer configured");
        };
        let host = host.clone();
        event_stream(message.clone(), move |mut sink| async move {
            sink.emit(AssistantMessageEvent::Start { message });
            let result = client::run(&host, command, &turn, &mut sink).await;
            match result {
                _ if turn.cancel.is_cancelled() => {
                    sink.fail(StopReason::Aborted, "Request cancelled")
                }
                Ok(StopReason::Aborted) => {
                    sink.fail(StopReason::Aborted, "Agent cancelled the request")
                }
                Ok(reason) => {
                    sink.message_mut().stop_reason = reason;
                    sink.done();
                }
                Err(error) => sink.fail(StopReason::Error, format!("ACP: {error:#}")),
            }
        })
    })
}

struct SessionHost {
    cwd: PathBuf,
    permissions: Option<Arc<PermissionGate>>,
    writes: bool,
    live: tokio::sync::Mutex<Option<client::Live>>,
}

impl SessionHost {
    fn sandbox(&self, planning: bool) -> Option<CommandSandbox> {
        let mut policy = self.permissions.as_ref().map(|gate| gate.local_sandbox());
        if !self.writes || planning {
            policy
                .get_or_insert(CommandSandbox {
                    writable_roots: None,
                    protected: Vec::new(),
                    network: true,
                })
                .writable_roots = Some(Vec::new());
        }
        policy
    }

    fn command(
        &self,
        program: &str,
        args: &[String],
        policy: Option<&CommandSandbox>,
    ) -> anyhow::Result<Command> {
        let shell = zp_tools::Shell {
            program: program.into(),
            args: args.to_owned(),
        };
        let shell = zp_tools::sandbox::launch(&shell, policy).context("Could not sandbox ACP")?;
        let mut command = Command::new(shell.program);
        command.args(shell.args).current_dir(&self.cwd);
        Ok(command)
    }

    async fn approve(&self, tool: Value, cancel: &CancellationToken) -> bool {
        let gate = self.permissions.as_ref().filter(|_| self.writes);
        let Some(gate) = gate else { return false };
        let title = tool["title"].as_str().unwrap_or("Agent tool");
        let request = PermissionRequest {
            // Agent-provided ids are local to one ACP session and may collide
            // with tool rows in the main transcript or another subagent.
            tool_call_id: format!("acp-{}", uuid::Uuid::new_v4()),
            tool_name: "acp".into(),
            kind: ToolKind::Other,
            summary: format!("ACP · {title}"),
            command: None,
            destination: None,
            description: tool
                .get("rawInput")
                .filter(|args| !args.is_null())
                .map(Value::to_string),
            reasons: Vec::new(),
            grants: Vec::new(),
            args: tool,
        };
        matches!(gate.ask(request, cancel).await, ToolCallDecision::Allow)
    }
}
