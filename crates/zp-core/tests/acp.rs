//! End-to-end provider checks using the same stdio transport as agy.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use zp_ai::{Api, AssistantMessageEvent, Context, Message, Models, StopReason, StreamOptions};
use zp_core::acp::{AcpHarness, AcpSettings};
use zp_core::model_catalog::{ModelCatalogCache, SyncOptions, SyncOutcome};
use zp_core::permissions::{
    Approver, Decision, PermissionGate, PermissionMode, PermissionPolicy, PermissionRequest,
};
use zp_core::providers::{custom_provider, validate_custom_provider};
use zp_core::{CodingSession, CodingSessionOptions};
use zp_session::Session;

fn registry(command: Option<String>) -> Models {
    let def = AcpSettings {
        harness: AcpHarness::Agy,
        command,
        sandbox: false,
    }
    .definition();
    let keys = Arc::new(zp_ai::MemoryCredentialStore::new());
    keys.set("agy", "stale provider credential");
    let models = Models::new().with_credentials(keys);
    models.register(custom_provider(&def).unwrap());
    models
}

fn fake(root: &Path) -> Models {
    let script = root.join("fake agy");
    std::fs::write(&script, r#"#!/bin/sh
set -eu
[ "$#" = 1 ] && [ "$1" = acp ] || exit 1
while IFS= read -r line; do
    case "$line" in
        *'"method":"initialize"'*)
            echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}' ;;
        *'"method":"session/new"'*)
            case "$line" in *'"mcpServers":[]'*) ;; *) exit 5 ;; esac
            echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s","models":{"currentModelId":"neon","availableModels":[{"modelId":"carbon","name":"Carbon"},{"modelId":"neon","name":"Neon"}]}}}' ;;
        *'"method":"session/set_model"'*)
            case "$line" in *'"modelId":"carbon"'*) ;; *) exit 2 ;; esac
            model=carbon
            echo '{"jsonrpc":"2.0","id":3,"result":{}}' ;;
        *'"method":"session/prompt"'*)
            case "$line" in
              *'delegated question'*)
                case "$line" in *'"prompt":[{"text":"delegated question","type":"text"}]'*|*'"prompt":[{"type":"text","text":"delegated question"}]'*) ;; *) exit 7 ;; esac
                echo '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"s","toolCall":{"title":"Write notes"},"options":[{"kind":"allow_once","optionId":"once"},{"kind":"reject_once","optionId":"deny"}]}}'
                continue ;;
              *'test-cancel'*)
                echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"partial"}}}}'
                continue ;;
              *'test-error'*)
                echo '{"jsonrpc":"2.0","id":4,"error":{"code":-1,"message":"model unavailable"}}'
                continue ;;
            esac
            [ "$model" = carbon ]
            printf '%s\n' "$$" >> processes
            printf '%s\n' "$line" >> prompts
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"other","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"wrong session"}}}}'
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"thinking"}}}}'
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","title":"Read notes"}}}'
            echo '{"jsonrpc":"2.0","id":4,"method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"edit-1","title":"Edit notes"},"options":[{"kind":"allow_always","optionId":"always"},{"kind":"allow_once","optionId":"once"},{"kind":"reject_once","optionId":"deny"}]}}' ;;
        *'"method":"session/cancel"'*) exit 0 ;;
        *'"id":7'*)
            case "$line" in *'"optionId":"deny"'*) ;; *) exit 8 ;; esac
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"delegated answer"}}}}'
            echo '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}' ;;
        *'"outcome":"selected"'*)
            printf '%s\n' "$line" >> approvals
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hello "}}}}'
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"world"}}}}'
            echo '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn","usage":{"inputTokens":3,"outputTokens":2,"totalTokens":5}}}' ;;
        *) exit 3 ;;
    esac
done
"#).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    registry(Some(script.to_str().unwrap().to_owned()))
}

#[derive(Default)]
struct Approvals(Mutex<Vec<PermissionRequest>>);
impl Approver for Approvals {
    fn approve(&self, request: PermissionRequest) -> BoxFuture<'static, Decision> {
        let mut seen = self.0.lock().unwrap();
        seen.push(request);
        let first = seen.len() == 1;
        Box::pin(async move {
            if first {
                Decision::Allow
            } else {
                Decision::Deny(None)
            }
        })
    }
}

#[tokio::test]
async fn acp_discovery_cache_and_coding_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let models = fake(root);
    let cache = ModelCatalogCache::new(root);
    let report = cache
        .sync(
            &models,
            &SyncOptions {
                models_dev: false,
                ..Default::default()
            },
        )
        .await;
    assert_eq!(
        report.upstream,
        [("agy".to_owned(), SyncOutcome::Updated { models: 2 })]
    );
    let models = fake(root);
    cache.load(&models);
    assert_eq!(models.default_model("agy").unwrap().id, "neon");
    let model = models.find("agy/carbon").unwrap();
    assert_eq!(model.api, Api::Acp);
    assert_eq!(model.name, "Carbon");
    assert!(models.inference_model("agy/carbon").is_none());
    assert!(zp_core::commit_message::commit_model(&models, None, Some(&model)).is_err());
    assert!(!models.provider("agy").unwrap().accepts_api_key());
    assert!(models.resolve_auth("agy").unwrap().api_key.is_none());
    let mut options = CodingSessionOptions::new(models.clone(), root, Session::in_memory(root));
    options.model = Some(model);
    options.custom_system_prompt = Some("private system prompt".into());
    let approvals = Arc::new(Approvals::default());
    options.permissions = Some(Arc::new(PermissionGate::new(
        PermissionPolicy {
            mode: PermissionMode::FullAuto,
            root: root.to_owned(),
            ..Default::default()
        },
        approvals.clone(),
        models,
    )));
    let coding = CodingSession::new(options).unwrap();
    // Simulate a reopened transcript ending in an unanswered user message.
    coding
        .agent()
        .set_messages(vec![Message::user("private unfinished input").into()]);
    for prompt in ["first prompt", "next prompt"] {
        let run = coding.prompt(prompt).await.unwrap();
        let answer = run.last().unwrap().as_assistant().unwrap();
        assert_eq!(answer.text(), "Hello world", "{answer:?}");
        assert_eq!(answer.usage.total_tokens, 5);
        assert_eq!(answer.tool_calls().count(), 0);
        assert_eq!(answer.api, "acp");
    }
    assert_eq!(approvals.0.lock().unwrap().len(), 2);
    let choices = std::fs::read_to_string(root.join("approvals")).unwrap();
    assert!(
        choices
            .lines()
            .next()
            .unwrap()
            .contains("\"optionId\":\"once\"")
    );
    assert!(
        choices
            .lines()
            .last()
            .unwrap()
            .contains("\"optionId\":\"deny\"")
    );
    let prompts = std::fs::read_to_string(root.join("prompts")).unwrap();
    let prompts: Vec<serde_json::Value> = prompts
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(prompts.len(), 2);
    for (request, text) in prompts.iter().zip(["first prompt", "next prompt"]) {
        assert_eq!(
            request["params"],
            serde_json::json!({"sessionId":"s","prompt":[{"type":"text","text":text}]})
        );
    }
    let processes = std::fs::read_to_string(root.join("processes")).unwrap();
    let original = processes.lines().next().unwrap();
    assert_eq!(Some(original), processes.lines().last());

    // Going back to the first answer must not keep the abandoned second turn.
    let mut history = coding.agent().messages();
    history.truncate(3);
    coding.agent().set_messages(history);
    let run = coding.prompt("branch prompt").await.unwrap();
    assert_eq!(
        run.last().unwrap().as_assistant().unwrap().text(),
        "Hello world"
    );
    let processes = std::fs::read_to_string(root.join("processes")).unwrap();
    assert_ne!(Some(original), processes.lines().last());
    let prompts = std::fs::read_to_string(root.join("prompts")).unwrap();
    let branch: serde_json::Value = serde_json::from_str(prompts.lines().last().unwrap()).unwrap();
    assert_eq!(
        branch["params"]["prompt"],
        serde_json::json!([{"type":"text","text":"branch prompt"}])
    );
}

#[tokio::test]
async fn acp_errors_and_cancellation_keep_partial_text() {
    let dir = tempfile::tempdir().unwrap();
    let models = fake(dir.path());
    let list = models
        .fetch_upstream("agy", &Default::default())
        .await
        .unwrap();
    models.set_upstream("agy", Some(list));
    let model = models.default_model("agy").unwrap();
    let context = |text: &str| Context {
        messages: vec![Message::user(text)],
        ..Default::default()
    };
    let options = StreamOptions::default();
    let error = models
        .complete(&model, &context("test-error"), options)
        .await;
    assert_eq!(error.stop_reason, StopReason::Error);
    let detail = error.error_message.unwrap();
    assert!(detail.contains("require an interactive"), "{detail}");
    let root = dir.path();
    let mut options = CodingSessionOptions::new(models, root, Session::in_memory(root));
    options.model = Some(model);
    let coding = CodingSession::new(options).unwrap();
    let run = coding.prompt("test-error").await.unwrap();
    let error = run.last().unwrap().as_assistant().unwrap();
    assert_eq!(error.stop_reason, StopReason::Error);
    assert!(
        error
            .error_message
            .as_deref()
            .unwrap()
            .contains("model unavailable"),
        "{error:?}"
    );
    let agent = coding.agent().clone();
    let _subscription = coding.agent().subscribe(move |event| {
        if matches!(
            event,
            zp_agent::AgentEvent::MessageUpdate {
                event: AssistantMessageEvent::TextDelta { .. }
            }
        ) {
            agent.abort();
        }
    });
    let run = tokio::time::timeout(Duration::from_secs(5), coding.prompt("test-cancel"))
        .await
        .unwrap()
        .unwrap();
    let last = run.last().unwrap().as_assistant().unwrap();
    assert_eq!(last.stop_reason, StopReason::Aborted);
    assert_eq!(last.text(), "partial");
}

#[tokio::test]
async fn acp_read_only_delegation_sends_only_the_task_and_denies_writes() {
    use zp_ai::{FauxProvider, FauxResponse};
    use zp_core::subagents::{Assignment, Profile, Report, Status, TOOL_NAME};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let models = fake(root);
    let list = models
        .fetch_upstream("agy", &Default::default())
        .await
        .unwrap();
    models.set_upstream("agy", Some(list));
    let parent = FauxProvider::new("parent");
    models.register(Arc::new(parent.clone()));
    let mut options = CodingSessionOptions::new(models.clone(), root, Session::in_memory(root));
    options.model = Some(parent.model());
    options.subagents.enabled = Some(true);
    options.subagents.assignment = Some(Assignment::TaskProfiles);
    options.subagents.default_profile = Some("reviewer".into());
    options.subagents.profiles.insert(
        "reviewer".into(),
        Profile {
            model: "agy/neon".into(),
            description: "private role".into(),
            thinking: Default::default(),
            writes: false,
        },
    );
    let approvals = Arc::new(Approvals::default());
    options.permissions = Some(Arc::new(PermissionGate::new(
        PermissionPolicy {
            mode: PermissionMode::FullAuto,
            root: root.to_owned(),
            ..Default::default()
        },
        approvals.clone(),
        models,
    )));
    parent.push(FauxResponse::tool_call(
        TOOL_NAME,
        serde_json::json!({"task":"delegated question"}),
    ));
    parent.push(FauxResponse::text("finished"));
    let coding = CodingSession::new(options).unwrap();
    let run = coding.prompt("private parent conversation").await.unwrap();
    let report = run
        .iter()
        .filter_map(zp_agent::AgentMessage::as_tool_result)
        .find_map(|m| Report::from_details(m.details.as_ref()?))
        .unwrap();
    assert_eq!(report.status, Status::Completed, "{report:?}");
    assert_eq!(report.model, "agy/neon");
    assert!(approvals.0.lock().unwrap().is_empty());
}

#[test]
fn acp_rejects_relative_program_paths_and_http_headers() {
    let mut def = AcpSettings {
        harness: AcpHarness::Agy,
        command: Some("./agy".into()),
        sandbox: false,
    }
    .definition();
    assert!(validate_custom_provider(&def, &[]).is_err());
    def.acp.as_mut().unwrap().command = None;
    assert!(validate_custom_provider(&def, &[]).is_ok());
    def.headers.insert("Authorization".into(), "secret".into());
    assert!(custom_provider(&def).is_err());
}

#[tokio::test]
#[ignore = "requires agy on PATH and an existing sign-in, sends no prompt"]
async fn real_agy_model_discovery() {
    let models = registry(None);
    let list = models
        .fetch_upstream("agy", &Default::default())
        .await
        .unwrap();
    assert!(!list.models.is_empty());
    println!("{} agy models", list.models.len());
    models.set_upstream("agy", Some(list));
    assert_eq!(models.default_model("agy").unwrap().api, Api::Acp);
}
