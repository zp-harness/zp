//! Locating a shell and stopping process trees.

use std::path::PathBuf;

/// How to run a command string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shell {
    /// Executable.
    pub program: PathBuf,
    /// Arguments placed before the command string.
    pub args: Vec<String>,
}

impl Shell {
    /// Follow the integrated terminal: prefer SHELL, then the account's login shell.
    #[cfg(unix)]
    pub fn detect() -> Self {
        use nix::unistd::{Uid, User};
        let program = unix_shell(std::env::var_os("SHELL").map(PathBuf::from), || {
            User::from_uid(Uid::current())
                .ok()
                .flatten()
                .map(|user| user.shell)
        });
        Self {
            program,
            args: vec!["-c".into()],
        }
    }

    /// Git Bash where available, otherwise the Windows command interpreter.
    #[cfg(windows)]
    pub fn detect() -> Self {
        match find_bash() {
            Some(program) => Self {
                program,
                args: vec!["-c".into()],
            },
            None => Self {
                program: PathBuf::from("cmd.exe"),
                args: vec!["/C".into()],
            },
        }
    }

    /// A display name (`zsh`, `bash`, `sh`, `cmd`).
    pub fn name(&self) -> String {
        self.program
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "shell".into())
    }
}

#[cfg(unix)]
fn unix_shell(env: Option<PathBuf>, login: impl FnOnce() -> Option<PathBuf>) -> PathBuf {
    use nix::unistd::{AccessFlags, access};
    // Never resolve the interpreter relative to the project being opened.
    let usable = |path: &PathBuf| {
        path.is_absolute() && path.is_file() && access(path.as_path(), AccessFlags::X_OK).is_ok()
    };
    env.filter(usable)
        .or_else(|| login().filter(usable))
        .unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

#[cfg(windows)]
fn find_bash() -> Option<PathBuf> {
    ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|dir| PathBuf::from(dir).join("Git").join("bin").join("bash.exe"))
        .find(|path| path.is_file())
        .or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|dir| dir.join("bash.exe"))
                .find(|path| path.is_file())
        })
}

/// Kills `pid` and its descendants. On Unix the command runs in its own process group,
/// so the whole group is killed; on Windows `taskkill /T` walks the tree.
pub fn kill_tree(pid: u32) {
    #[cfg(unix)]
    {
        use nix::sys::signal::{Signal, killpg};
        use nix::unistd::Pid;
        if let Ok(pid) = i32::try_from(pid) {
            let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn selects_only_executable_absolute_shells() {
        let sh = PathBuf::from("/bin/sh");
        assert_eq!(
            unix_shell(Some(sh.clone()), || panic!("unexpected lookup")),
            sh
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-executable");
        std::fs::write(&file, "exit 0").unwrap();
        let login = dir.path().join("login-shell");
        std::os::unix::fs::symlink(&sh, &login).unwrap();
        for candidate in [
            None,
            Some("bash".into()),
            Some(dir.path().into()),
            Some(file.clone()),
            Some(dir.path().join("missing")),
        ] {
            assert_eq!(unix_shell(candidate, || Some(login.clone())), login);
        }
        assert_eq!(unix_shell(None, || Some(file)), sh);
        assert_eq!(unix_shell(None, || None), sh);
    }
}
