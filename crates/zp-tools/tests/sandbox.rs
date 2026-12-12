//! Exercise actual child processes, not only the generated launch arguments.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[test]
fn unsupported_backend_rejects_restricted_launches() {
    use zp_agent::CommandSandbox;
    use zp_tools::{Shell, sandbox::launch};

    let shell = Shell::detect();
    let mut policy = CommandSandbox {
        writable_roots: None,
        protected: vec![],
        network: true,
    };
    assert_eq!(launch(&shell, Some(&policy)).unwrap(), shell);
    policy.network = false;
    assert!(launch(&shell, Some(&policy)).is_err());
    policy.network = true;
    policy.writable_roots = Some(vec![]);
    assert!(launch(&shell, Some(&policy)).is_err());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod supported {

    use serde_json::json;
    use std::path::Path;
    use tokio_util::sync::CancellationToken;
    use zp_agent::{CommandSandbox, ToolContext};
    use zp_tools::create_tool;

    async fn run(
        tool: &str,
        root: &Path,
        command: &str,
        policy: &CommandSandbox,
    ) -> (bool, String) {
        let mut ctx = ToolContext::detached("test", CancellationToken::new());
        ctx.sandbox = Some(policy.clone());
        let result = create_tool(tool, root)
            .unwrap()
            .execute(json!({"command":command}), ctx)
            .await
            .unwrap();
        (
            result.is_error,
            result
                .content
                .iter()
                .filter_map(|part| part.as_text())
                .collect(),
        )
    }

    #[tokio::test]
    async fn sandbox_limits_child_writes_for_shell_and_pty() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().canonicalize().unwrap();
        let root = parent.join("project (quoted) with spaces");
        std::fs::create_dir_all(root.join(".zp")).unwrap();
        std::os::unix::fs::symlink(&parent, root.join("link")).unwrap();
        let mut policy = CommandSandbox {
            writable_roots: Some(vec![root.clone()]),
            protected: vec![root.join(".zp")],
            network: true,
        };
        for tool in ["bash", "exec_command"] {
            let (failed, output) =
                run(tool, &root, "echo ok > allowed && cat allowed", &policy).await;
            assert!(!failed && output.contains("ok"), "{tool}: {output}");
            for command in [
                "echo no > ../outside",
                "sh -c 'echo no > link/outside'",
                "echo no > .zp/settings.json",
            ] {
                let (failed, output) = run(tool, &root, command, &policy).await;
                assert!(failed, "{tool}: {command}: {output}");
                assert!(!parent.join("outside").exists());
                assert!(!root.join(".zp/settings.json").exists());
            }
        }
        policy.writable_roots = Some(Vec::new());
        assert!(run("bash", &root, "echo no > readonly", &policy).await.0);
        assert!(!root.join("readonly").exists());
    }

    #[tokio::test]
    async fn sandbox_network_is_independent_of_filesystem() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        listener.set_nonblocking(true).unwrap();
        let command = format!("echo started && /bin/bash -c 'echo ok > /dev/tcp/127.0.0.1/{port}'");
        for tool in ["bash", "exec_command"] {
            for roots in [Some(vec![root.clone()]), None] {
                let mut policy = CommandSandbox {
                    writable_roots: roots,
                    protected: vec![],
                    network: true,
                };
                let (failed, output) = run(tool, &root, &command, &policy).await;
                assert!(!failed, "{tool}: {output}");
                listener.accept().expect("allowed connection should arrive");
                policy.network = false;
                let (failed, output) =
                    run(tool, &root, "echo ok > local && cat local", &policy).await;
                assert!(!failed && output.contains("ok"), "{tool}: {output}");
                let (failed, output) = run(tool, &root, &command, &policy).await;
                assert!(failed && output.contains("started"), "{tool}: {output}");
                assert_eq!(
                    listener.accept().unwrap_err().kind(),
                    std::io::ErrorKind::WouldBlock
                );
            }
        }
    }

    #[tokio::test]
    async fn stricter_policy_prevents_reusing_an_existing_pty() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let tools = zp_tools::coding_tools(&root);
        let exec = tools.iter().find(|t| t.name() == "exec_command").unwrap();
        let stdin = tools.iter().find(|t| t.name() == "write_stdin").unwrap();
        let context = |network| {
            let mut ctx = ToolContext::detached("test", CancellationToken::new());
            ctx.sandbox = Some(CommandSandbox {
                writable_roots: Some(vec![root.clone()]),
                protected: vec![],
                network,
            });
            ctx
        };
        let started = exec
            .execute(
                json!({"command":"sh -c 'read line'", "yield_time_ms":200}),
                context(true),
            )
            .await
            .unwrap();
        let id = started.details.unwrap()["sessionId"].as_u64().unwrap();
        let err = stdin
            .execute(json!({"session_id":id,"chars":"ping\n"}), context(false))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Sandbox policy changed"), "{err}");
        let stopped = stdin
            .execute(json!({"session_id":id,"kill":true}), context(false))
            .await
            .unwrap();
        assert_eq!(stopped.details.unwrap()["killed"], true);
    }
}
