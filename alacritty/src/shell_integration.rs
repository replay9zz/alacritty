//! Shell integration for PowerShell.
//!
//! PowerShell neither reports its current directory nor the running command, and its process'
//! working directory doesn't follow `Set-Location`. So the shell itself has to update the title.

use std::path::Path;

use alacritty_terminal::tty::{Options as PtyOptions, Shell};

/// Script executed by PowerShell after loading the user's profile.
const POWERSHELL_SCRIPT: &str = include_str!("shell_integration.ps1");

/// Shell used by `alacritty_terminal` when none is configured.
const DEFAULT_SHELL: &str = "powershell";

/// Load the shell integration if the PTY's shell is PowerShell.
///
/// Shells with explicit arguments are never changed, since these could conflict with ours.
pub fn inject(pty_config: &mut PtyOptions) {
    let program = match &pty_config.shell {
        Some(shell) if shell.args().is_empty() => shell.program(),
        Some(_) => return,
        None => DEFAULT_SHELL,
    };

    if !is_powershell(program) {
        return;
    }

    let script = if pty_config.escape_args {
        POWERSHELL_SCRIPT.into()
    } else {
        format!("\"{POWERSHELL_SCRIPT}\"")
    };
    let args = vec!["-NoExit".into(), "-Command".into(), script];
    pty_config.shell = Some(Shell::new(program.into(), args));
}

/// Check if a program is either Windows PowerShell or PowerShell Core.
fn is_powershell(program: &str) -> bool {
    Path::new(program.trim().trim_matches('"'))
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| {
            stem.eq_ignore_ascii_case("powershell") || stem.eq_ignore_ascii_case("pwsh")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inject_shell(shell: Option<Shell>) -> Option<Shell> {
        let mut pty_config = PtyOptions { shell, ..Default::default() };
        inject(&mut pty_config);
        pty_config.shell
    }

    #[test]
    fn script_has_no_double_quotes() {
        assert!(!POWERSHELL_SCRIPT.contains('"'));
    }

    #[test]
    fn inject_powershell() {
        let shell = inject_shell(None).unwrap();
        assert_eq!(shell.program(), "powershell");
        assert_eq!(shell.args()[..2], ["-NoExit", "-Command"]);

        for program in ["pwsh", "PowerShell.exe", r#""C:\Program Files\PowerShell\7\pwsh.exe""#] {
            let shell = inject_shell(Some(Shell::new(program.into(), Vec::new()))).unwrap();
            assert_eq!(shell.program(), program);
            assert_eq!(shell.args().len(), 3);
        }
    }

    #[test]
    fn keep_other_shells() {
        for shell in [
            Shell::new("cmd".into(), Vec::new()),
            Shell::new("powershell".into(), vec!["-NoLogo".into()]),
        ] {
            assert_eq!(inject_shell(Some(shell.clone())), Some(shell));
        }
    }
}
