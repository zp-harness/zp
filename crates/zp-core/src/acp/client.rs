//! ACP v1 over stdio. The agent owns the session and its history.
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::time::timeout;
use zp_agent::{AcpTurn, CommandSandbox};
use zp_ai::{EventSink, InputModality, StopReason, UpstreamModel};

use super::{
    AcpSettings, SessionHost,
    prompt::{self, Response},
};

const SETUP_TIMEOUT: Duration = Duration::from_secs(45);

struct Client {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    session_id: String,
}

impl Client {
    async fn connect(program: &str, command: Command) -> Result<(Self, Value)> {
        let cwd = std::path::absolute(
            command
                .get_current_dir()
                .context("Missing ACP working directory")?,
        )?;
        let mut child = tokio::process::Command::from(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("Could not start `{program} acp`"))?;
        let mut client = Self {
            input: child.stdin.take().context("Missing ACP stdin")?,
            output: BufReader::new(child.stdout.take().context("Missing ACP stdout")?).lines(),
            child,
            session_id: String::new(),
        };
        let init = client
            .request(
                1,
                "initialize",
                json!({
                    "protocolVersion": 1, "clientCapabilities": {},
                    "clientInfo": {"name":"zp","version":crate::VERSION},
                }),
                None,
            )
            .await?;
        ensure!(
            init["protocolVersion"] == 1,
            "Unsupported ACP protocol version"
        );
        let session = client
            .request(
                2,
                "session/new",
                json!({
                    "cwd":cwd, "mcpServers":[],
                }),
                None,
            )
            .await?;
        client.session_id = session["sessionId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .context("Missing ACP session id")?
            .to_owned();
        Ok((client, session))
    }

    async fn send(&mut self, message: Value) -> Result<()> {
        let mut line = serde_json::to_vec(&message)?;
        line.push(b'\n');
        self.input.write_all(&line).await?;
        self.input.flush().await?;
        Ok(())
    }

    async fn request(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
        mut response: Option<&mut Response<'_>>,
    ) -> Result<Value> {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        loop {
            let line = self
                .output
                .next_line()
                .await?
                .with_context(|| format!("agent exited during {method}"))?;
            if line.trim().is_empty() {
                continue;
            }
            let msg: Value = serde_json::from_str(&line).context("Invalid ACP JSON")?;
            if let Some(incoming) = msg["method"].as_str() {
                let params = &msg["params"];
                let same_session =
                    !self.session_id.is_empty() && params["sessionId"] == self.session_id;
                if let Some(request_id) = msg.get("id") {
                    let reply = if incoming == "session/request_permission" {
                        let outcome = match response.as_deref_mut() {
                            Some(turn) if same_session => turn.permission(params).await,
                            _ => json!({"outcome":"cancelled"}),
                        };
                        json!({"jsonrpc":"2.0","id":request_id,"result":{"outcome":outcome}})
                    } else {
                        json!({"jsonrpc":"2.0","id":request_id,"error":{"code":-32601,"message":"Method not found"}})
                    };
                    self.send(reply).await?;
                } else if incoming == "session/update"
                    && same_session
                    && let Some(turn) = response.as_deref_mut()
                {
                    turn.update(&params["update"]);
                }
                continue;
            }
            if msg["id"] != id {
                continue;
            }
            if let Some(error) = msg.get("error") {
                let message = error["message"].as_str().unwrap_or("unknown ACP error");
                bail!("{method}: {message}");
            }
            return msg.get("result").cloned().context("Missing ACP result");
        }
    }
}

fn discovery_command(settings: &AcpSettings, dir: &Path) -> Command {
    let mut command = Command::new(settings.program());
    command.args(settings.args()).current_dir(dir);
    command
}

pub(super) async fn list_models(settings: &AcpSettings) -> Result<Vec<UpstreamModel>> {
    // Discovery never opens the active project or sends a prompt.
    let dir = tempfile::tempdir()?;
    let command = discovery_command(settings, dir.path());
    let (_client, session) = timeout(SETUP_TIMEOUT, Client::connect(settings.program(), command))
        .await
        .context("ACP discovery timed out")??;
    let models = &session["models"];
    let mut listed: Vec<_> = models["availableModels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let id = entry["modelId"].as_str()?.trim();
            (!id.is_empty()).then(|| UpstreamModel {
                id: id.to_owned(),
                name: entry["name"].as_str().map(str::to_owned),
                input: Some(vec![InputModality::Text, InputModality::Image]),
                // agy includes the thinking level in the model id.
                reasoning: Some(false),
                ..Default::default()
            })
        })
        .collect();
    ensure!(
        !listed.is_empty(),
        "agy returned no models. Check your sign-in with `agy acp --login`."
    );
    listed.sort_by_key(|model| models["currentModelId"] != model.id);
    Ok(listed)
}

/// A response id identifies the current tip, not a remote session to open.
/// Moving to a different branch must never reveal the abandoned branch to agy.
pub(super) struct Live {
    client: Client,
    command: (String, Vec<String>),
    sandbox: Option<CommandSandbox>,
    planning: bool,
    model: String,
    tip: String,
}

pub(super) async fn run(
    host: &SessionHost,
    command: (String, Vec<String>),
    turn: &AcpTurn,
    sink: &mut EventSink,
) -> Result<StopReason> {
    ensure!(!turn.input.is_empty(), "An ACP turn needs a user message");
    let mut slot = host.live.lock().await;
    let sandbox = host.sandbox(turn.planning);
    // Take the client out until the turn completes. Errors, cancellation and
    // dropped streams all discard potentially inconsistent session state.
    let setup = async {
        let mut live = match slot.take().filter(|s| {
            turn.previous_response.as_ref() == Some(&s.tip)
                && s.command == command
                && s.sandbox == sandbox
                && s.planning == turn.planning
        }) {
            Some(live) => live,
            None => {
                let process = host.command(&command.0, &command.1, sandbox.as_ref())?;
                let (mut client, info) = Client::connect(&command.0, process).await?;
                if turn.planning {
                    client
                        .request(
                            5,
                            "session/set_mode",
                            json!({"sessionId":client.session_id,"modeId":"plan"}),
                            None,
                        )
                        .await?;
                }
                let model = info["models"]["currentModelId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                Live {
                    client,
                    command,
                    sandbox,
                    planning: turn.planning,
                    model,
                    tip: String::new(),
                }
            }
        };
        if live.model != sink.message().model {
            live.model.clone_from(&sink.message().model);
            live.client
                .request(
                    3,
                    "session/set_model",
                    json!({"sessionId":live.client.session_id,"modelId":live.model}),
                    None,
                )
                .await?;
        }
        Ok::<_, anyhow::Error>(live)
    };
    let mut live = tokio::select! {
        biased;
        () = turn.cancel.cancelled() => return Ok(StopReason::Aborted),
        result = timeout(SETUP_TIMEOUT, setup) => result.context("ACP setup timed out")??,
    };
    let client = &mut live.client;
    let params = json!({"sessionId":client.session_id, "prompt":prompt::blocks(&turn.input)});
    let mut response = Response::new(sink, host, turn);
    let result = tokio::select! {
        biased;
        () = turn.cancel.cancelled() => {
            let cancel = json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":client.session_id}});
            let _ = timeout(Duration::from_millis(500), async {
                client.send(cancel).await?;
                client.input.shutdown().await?;
                client.child.wait().await?;
                Ok::<_, anyhow::Error>(())
            }).await;
            return Ok(StopReason::Aborted);
        }
        result = client.request(4, "session/prompt", params, Some(&mut response)) => result?,
    };
    let reason = response.finish(&result)?;
    if reason != StopReason::Aborted {
        live.tip = uuid::Uuid::new_v4().to_string();
        sink.message_mut().response_id = Some(live.tip.clone());
        *slot = Some(live);
    }
    Ok(reason)
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires agy on PATH and an existing sign-in, sends no prompt"]
async fn real_agy_sandboxed_session() -> Result<()> {
    let settings = AcpSettings {
        harness: super::AcpHarness::Agy,
        command: None,
        sandbox: false,
    };
    let dir = tempfile::tempdir()?;
    let host = SessionHost {
        cwd: dir.path().to_owned(),
        permissions: None,
        writes: false,
        live: Default::default(),
    };
    let command = host.command(
        settings.program(),
        &settings.args(),
        host.sandbox(false).as_ref(),
    )?;
    let (mut client, session) =
        timeout(SETUP_TIMEOUT, Client::connect(settings.program(), command)).await??;
    client
        .request(
            5,
            "session/set_mode",
            json!({"sessionId":client.session_id,"modeId":"plan"}),
            None,
        )
        .await?;
    let model = session["models"]["availableModels"][0]["modelId"]
        .as_str()
        .context("No models in sandbox")?;
    client
        .request(
            3,
            "session/set_model",
            json!({"sessionId": client.session_id, "modelId":model}),
            None,
        )
        .await?;
    Ok(())
}
