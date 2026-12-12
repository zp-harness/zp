//! Turn a trusted, per-call policy into a process launcher. The command and all
//! paths are argv values, never interpolated into shell or Seatbelt source.
use anyhow::Context as _;
use zp_agent::CommandSandbox;

use crate::Shell;

/// Availability of a platform backend, independent of its runtime prerequisites.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "linux"));

/// No restricted launch may fall back to a bare shell.
pub fn launch(shell: &Shell, sandbox: Option<&CommandSandbox>) -> anyhow::Result<Shell> {
    let Some(policy) = sandbox else {
        return Ok(shell.clone());
    };
    if policy.writable_roots.is_none() && policy.network {
        return Ok(shell.clone());
    }
    let mut launcher = platform(policy)?;
    launcher.args.push(
        shell
            .program
            .to_str()
            .context("Non-UTF8 shell path")?
            .to_owned(),
    );
    launcher.args.extend_from_slice(&shell.args);
    Ok(launcher)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn path_arg(path: &std::path::Path) -> anyhow::Result<String> {
    anyhow::ensure!(path.is_absolute(), "Sandbox paths must be absolute");
    Ok(path.to_str().context("Non-UTF8 sandbox path")?.to_owned())
}

#[cfg(target_os = "macos")]
fn platform(policy: &CommandSandbox) -> anyhow::Result<Shell> {
    let mut profile = String::from(
        r#"(version 1)
(deny default)
(allow process-exec process-fork file-read* sysctl-read)
(allow process-info* signal (target same-sandbox))
(allow mach-lookup
    (global-name "com.apple.system.opendirectoryd.libinfo")
    (global-name "com.apple.system.opendirectoryd.membership")
    (global-name "com.apple.bsd.dirhelper"))
(allow ipc-posix-sem pseudo-tty)
(allow file-ioctl file-write* (literal "/dev/null") (literal "/dev/tty")
    (literal "/dev/ptmx") (regex #"^/dev/ttys[0-9]+$"))
"#,
    );
    let mut args = Vec::new();
    if let Some(roots) = &policy.writable_roots {
        for (index, root) in roots.iter().enumerate() {
            args.push(format!("-DROOT{index}={}", path_arg(root)?));
            profile.push_str(&format!(
                "(allow file-write* (subpath (param \"ROOT{index}\")))\n"
            ));
        }
        for (index, path) in policy.protected.iter().enumerate() {
            args.push(format!("-DPROTECTED{index}={}", path_arg(path)?));
            profile.push_str(&format!(
                "(deny file-write* (subpath (param \"PROTECTED{index}\")))\n"
            ));
        }
    } else {
        profile.push_str("(allow file-write*)\n");
    }
    if policy.network {
        profile.push_str(
            r#"(allow network* system-socket)
(allow mach-lookup
    (global-name "com.apple.SecurityServer")
    (global-name "com.apple.networkd")
    (global-name "com.apple.ocspd")
    (global-name "com.apple.trustd.agent")
    (global-name "com.apple.SystemConfiguration.DNSConfiguration")
    (global-name "com.apple.SystemConfiguration.configd"))
"#,
        );
    }
    args.extend(["-p".to_owned(), profile]);
    Ok(Shell {
        program: "/usr/bin/sandbox-exec".into(),
        args,
    })
}

#[cfg(target_os = "linux")]
fn platform(policy: &CommandSandbox) -> anyhow::Result<Shell> {
    let program = ["/usr/bin/bwrap", "/bin/bwrap"]
        .into_iter()
        .map(std::path::PathBuf::from)
        .find(|path| path.is_file())
        .context("Sandbox requires bubblewrap. Install the bubblewrap package to run commands.")?;
    let root_mode = if policy.writable_roots.is_some() {
        "--ro-bind"
    } else {
        "--bind"
    };
    let mut args = [
        "--die-with-parent",
        "--unshare-pid",
        "--unshare-ipc",
        "--new-session",
        root_mode,
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
    ]
    .map(str::to_owned)
    .to_vec();
    if !policy.network {
        args.push("--unshare-net".into());
    }
    if let Some(roots) = &policy.writable_roots {
        for root in roots {
            let path = path_arg(root)?;
            args.extend(["--bind".into(), path.clone(), path]);
        }
        for path in &policy.protected {
            match path.symlink_metadata() {
                Ok(meta) if !meta.is_symlink() => {
                    let path = path_arg(path)?;
                    args.extend(["--ro-bind".into(), path.clone(), path]);
                }
                Ok(_) => {}
                // In a linked worktree .git is a file, not a directory.
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    args.push("--".into());
    Ok(Shell { program, args })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn platform(_: &CommandSandbox) -> anyhow::Result<Shell> {
    anyhow::bail!("Command sandbox unavailable on this platform. No command was started.")
}
