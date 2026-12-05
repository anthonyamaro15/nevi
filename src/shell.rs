//! The shell that runs a one-off command line, for `:!cmd` and `:LazyGit`.
//!
//! Off Windows that is always `sh -c`. Windows has no `sh` unless something
//! like Git for Windows put one on `PATH`, so there `SHELL` is used when it
//! names a program that can be found, and PowerShell otherwise.

use std::process::Command;

#[cfg(windows)]
pub use windows::{Shell, ShellKind, user_shell};

/// A command that runs `command_line` through the shell. The standard
/// streams are left inherited: the command owns the real terminal while the
/// editor is off its screen.
#[cfg(not(windows))]
pub fn command_for(command_line: &str) -> Command {
    let mut command = Command::new("sh");
    command.arg("-c").arg(command_line);
    command
}

/// A command that runs `command_line` through [`user_shell`]. The standard
/// streams are left inherited: the command owns the real terminal while the
/// editor is off its screen.
#[cfg(windows)]
pub fn command_for(command_line: &str) -> Command {
    user_shell().command_for(command_line)
}

#[cfg(windows)]
mod windows {
    use crate::command_resolver::windows::resolve_command_path_with;
    use std::ffi::OsStr;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// How a shell takes a command line, decided by its file name.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ShellKind {
        /// `powershell` (Windows PowerShell) or `pwsh` (PowerShell 7).
        PowerShell,
        /// `cmd`.
        Cmd,
        /// Anything else is taken to accept `-c` like `sh`: bash, zsh, fish, nu.
        Posix,
    }

    impl ShellKind {
        /// By file stem, ignoring case, the directory and the extension, so
        /// `C:\...\PowerShell.EXE` and `CMD.EXE` are recognised.
        pub fn of(program: &Path) -> Self {
            let stem = program
                .file_stem()
                .and_then(OsStr::to_str)
                .unwrap_or_default();
            if stem.eq_ignore_ascii_case("powershell") || stem.eq_ignore_ascii_case("pwsh") {
                Self::PowerShell
            } else if stem.eq_ignore_ascii_case("cmd") {
                Self::Cmd
            } else {
                Self::Posix
            }
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Shell {
        pub program: PathBuf,
        pub kind: ShellKind,
    }

    impl Shell {
        pub fn new(program: PathBuf) -> Self {
            let kind = ShellKind::of(&program);
            Self { program, kind }
        }

        /// The shell running `command_line` once, passed the way this kind
        /// of shell reads it.
        pub fn command_for(&self, command_line: &str) -> Command {
            let mut command = Command::new(&self.program);
            match self.kind {
                // No profile, so the command runs the same for everyone and
                // starts fast. The execution policy is the user's to set, and
                // `-NonInteractive` would break interactive tools like lazygit.
                ShellKind::PowerShell => {
                    command
                        .args(["-NoLogo", "-NoProfile", "-Command"])
                        .arg(command_line);
                }
                // With `/S`, cmd strips exactly the first and last quote of
                // what follows `/C` and runs the rest as written, so a line
                // that starts and ends with its own quotes survives. std's
                // argument quoting would escape the inner quotes with
                // backslashes, which cmd does not understand, so the line is
                // passed raw. `/D` skips the user's AutoRun commands.
                ShellKind::Cmd => {
                    command.raw_arg(format!("/D /S /C \"{command_line}\""));
                }
                ShellKind::Posix => {
                    command.arg("-c").arg(command_line);
                }
            }
            command
        }
    }

    /// The shell for this process's `SHELL`, `PATH` and `PATHEXT`.
    pub fn user_shell() -> Shell {
        let shell_var = std::env::var_os("SHELL");
        let path_var = std::env::var_os("PATH");
        let pathext = std::env::var_os("PATHEXT");
        select_shell(
            shell_var.as_deref(),
            path_var.as_deref(),
            pathext.as_deref(),
        )
    }

    /// `SHELL` when it names a program the command lookup can find. A value
    /// it cannot, such as a POSIX path like `/bin/bash` left unconverted,
    /// falls back to PowerShell rather than failing every command: `pwsh`
    /// when it is on `PATH`, otherwise Windows PowerShell, which every
    /// Windows install has.
    pub(super) fn select_shell(
        shell_var: Option<&OsStr>,
        path_var: Option<&OsStr>,
        pathext: Option<&OsStr>,
    ) -> Shell {
        let from_shell_var = shell_var
            .and_then(OsStr::to_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .and_then(|value| resolve_command_path_with(value, path_var, pathext));
        if let Some(program) = from_shell_var {
            return Shell::new(program);
        }

        let program = resolve_command_path_with("pwsh", path_var, pathext)
            .unwrap_or_else(|| PathBuf::from("powershell.exe"));
        Shell::new(program)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn command_lines_run_through_sh_dash_c() {
        let command = command_for("echo \"a b\" | cat");

        assert_eq!(command.get_program(), "sh");
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["-c", "echo \"a b\" | cat"]);
    }

    /// Every selection here gets `SHELL`, `PATH` and `PATHEXT` passed in, so
    /// no test reads or touches the process environment.
    #[cfg(windows)]
    mod windows_tests {
        use super::super::windows::select_shell;
        use super::*;
        use std::ffi::{OsStr, OsString};
        use std::fs;
        use std::path::{Path, PathBuf};
        use std::process::{Output, Stdio};
        use std::time::{SystemTime, UNIX_EPOCH};

        fn temp_root(test_name: &str) -> PathBuf {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time")
                .as_nanos();
            std::env::temp_dir().join(format!("nevi-{test_name}-{}-{nanos}", std::process::id()))
        }

        fn write_file(path: &Path, contents: &str) {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(path, contents).expect("write file");
        }

        fn touch(path: &Path) {
            write_file(path, "");
        }

        fn path_of(dirs: &[&Path]) -> OsString {
            std::env::join_paths(dirs).expect("join path")
        }

        fn select(shell_var: Option<&str>, path_var: &OsStr) -> Shell {
            select_shell(shell_var.map(OsStr::new), Some(path_var), None)
        }

        fn windows_powershell() -> Shell {
            Shell {
                program: PathBuf::from("powershell.exe"),
                kind: ShellKind::PowerShell,
            }
        }

        fn args_of(command: &Command) -> Vec<&OsStr> {
            command.get_args().collect()
        }

        fn run(shell: &Shell, command_line: &str) -> Output {
            shell
                .command_for(command_line)
                .stdin(Stdio::null())
                .output()
                .expect("shell starts")
        }

        fn stdout_lines(output: &Output) -> Vec<String> {
            assert!(
                output.status.success(),
                "status {:?}, stderr: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::to_string)
                .collect()
        }

        #[test]
        fn shell_var_naming_a_program_on_path_is_used() {
            let root = temp_root("shell-var-on-path");
            let bin = root.join("bin");
            touch(&bin.join("bash.exe"));
            touch(&bin.join("pwsh.exe"));
            let path_var = path_of(&[&bin]);

            let by_name = select(Some("bash"), &path_var);
            let full_path = bin.join("bash.exe").to_string_lossy().into_owned();
            let by_path = select(Some(&format!("  {full_path} ")), &OsString::new());

            let _ = fs::remove_dir_all(&root);
            assert_eq!(by_name.program, bin.join("bash.exe"));
            assert_eq!(by_name.kind, ShellKind::Posix);
            assert_eq!(by_path.program, bin.join("bash.exe"));
            assert_eq!(by_path.kind, ShellKind::Posix);
        }

        #[test]
        fn unset_empty_or_blank_shell_var_falls_back_to_windows_powershell() {
            let root = temp_root("shell-var-unset");
            let bin = root.join("bin");
            touch(&bin.join("bash.exe"));
            let path_var = path_of(&[&bin]);

            let unset = select(None, &path_var);
            let empty = select(Some(""), &path_var);
            let blank = select(Some("  \t "), &path_var);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(unset, windows_powershell());
            assert_eq!(empty, windows_powershell());
            assert_eq!(blank, windows_powershell());
        }

        #[test]
        fn shell_var_naming_a_missing_program_falls_back() {
            let root = temp_root("shell-var-missing");
            let bin = root.join("bin");
            fs::create_dir_all(&bin).expect("create bin");
            let path_var = path_of(&[&bin]);

            // What `SHELL` holds when a POSIX environment did not convert it.
            let posix_path = select(Some("/nevi-missing/usr/bin/bash"), &path_var);
            let missing_name = select(Some("nevi-missing-shell"), &path_var);
            let missing_file = select(
                Some(&bin.join("zsh.exe").to_string_lossy()),
                &OsString::new(),
            );

            let _ = fs::remove_dir_all(&root);
            assert_eq!(posix_path, windows_powershell());
            assert_eq!(missing_name, windows_powershell());
            assert_eq!(missing_file, windows_powershell());
        }

        #[test]
        fn pwsh_on_path_is_preferred_over_windows_powershell() {
            let root = temp_root("shell-pwsh-preferred");
            let windows_dir = root.join("WindowsPowerShell");
            let pwsh_dir = root.join("PowerShell 7");
            touch(&windows_dir.join("powershell.exe"));
            touch(&pwsh_dir.join("pwsh.exe"));

            let both = select(None, &path_of(&[&windows_dir, &pwsh_dir]));
            let without_pwsh = select(None, &path_of(&[&windows_dir]));

            let _ = fs::remove_dir_all(&root);
            assert_eq!(
                both,
                Shell {
                    program: pwsh_dir.join("pwsh.exe"),
                    kind: ShellKind::PowerShell,
                }
            );
            assert_eq!(without_pwsh, windows_powershell());
        }

        #[test]
        fn shell_var_naming_powershell_or_cmd_gets_their_kind() {
            let root = temp_root("shell-var-kinds");
            let bin = root.join("bin");
            touch(&bin.join("PowerShell.EXE"));
            touch(&bin.join("CMD.EXE"));
            let path_var = path_of(&[&bin]);

            let powershell = select(Some("powershell"), &path_var);
            let cmd = select(Some("cmd"), &path_var);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(powershell.kind, ShellKind::PowerShell);
            assert_eq!(cmd.kind, ShellKind::Cmd);
        }

        #[test]
        fn kind_is_matched_by_file_stem_ignoring_case_extension_and_directory() {
            let kind = |program: &str| ShellKind::of(Path::new(program));

            assert_eq!(
                kind(r"C:\Windows\System32\WindowsPowerShell\v1.0\PowerShell.EXE"),
                ShellKind::PowerShell
            );
            assert_eq!(
                kind(r"C:\Program Files\PowerShell\7\pwsh.exe"),
                ShellKind::PowerShell
            );
            assert_eq!(kind("PWSH"), ShellKind::PowerShell);
            assert_eq!(kind("CMD.EXE"), ShellKind::Cmd);
            assert_eq!(kind(r"C:\Windows\system32\cmd.exe"), ShellKind::Cmd);
            assert_eq!(kind(r"C:\Program Files\Git\bin\bash.exe"), ShellKind::Posix);
            assert_eq!(kind("nu"), ShellKind::Posix);
            assert_eq!(kind("cmdx.exe"), ShellKind::Posix);
            assert_eq!(kind(r"C:\tools\cmd\fish.exe"), ShellKind::Posix);
        }

        #[test]
        fn powershell_gets_the_line_as_one_command_argument() {
            let shell = Shell::new(PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe"));
            let command = shell.command_for(r#"Write-Output "a b""#);

            assert_eq!(
                command.get_program(),
                r"C:\Program Files\PowerShell\7\pwsh.exe"
            );
            assert_eq!(
                args_of(&command),
                ["-NoLogo", "-NoProfile", "-Command", r#"Write-Output "a b""#]
            );
        }

        #[test]
        fn cmd_gets_the_line_raw_inside_one_pair_of_quotes() {
            let shell = Shell::new(PathBuf::from(r"C:\Windows\system32\cmd.exe"));
            let command = shell.command_for(r#""C:\some dir\tool.cmd" "arg""#);

            assert_eq!(command.get_program(), r"C:\Windows\system32\cmd.exe");
            assert_eq!(
                args_of(&command),
                [r#"/D /S /C ""C:\some dir\tool.cmd" "arg"""#]
            );
        }

        #[test]
        fn other_shells_get_dash_c_and_the_line_as_one_argument() {
            let shell = Shell::new(PathBuf::from(r"C:\Program Files\Git\bin\bash.exe"));
            let command = shell.command_for(r#"printf '%s|' "a b""#);

            assert_eq!(command.get_program(), r"C:\Program Files\Git\bin\bash.exe");
            assert_eq!(args_of(&command), ["-c", r#"printf '%s|' "a b""#]);
        }

        #[test]
        fn windows_powershell_runs_lines_with_quotes_and_backslashes_as_written() {
            let shell = windows_powershell();

            let double_quotes = run(&shell, r#"Write-Output "a b""#);
            let single_quotes = run(&shell, r"Write-Output 'it''s here' 'C:\temp\'");
            let trailing_backslash = run(&shell, r"Write-Output C:\temp\");

            assert_eq!(stdout_lines(&double_quotes), ["a b"]);
            assert_eq!(stdout_lines(&single_quotes), ["it's here", r"C:\temp\"]);
            assert_eq!(stdout_lines(&trailing_backslash), [r"C:\temp\"]);
        }

        #[test]
        fn cmd_runs_lines_with_operators_and_outer_quotes_as_written() {
            let shell = Shell::new(PathBuf::from("cmd.exe"));
            let root = temp_root("shell-cmd-quotes");
            let dir = root.join("dir with space");
            let script = dir.join("say.cmd");
            write_file(&script, "@echo off\r\necho [%~1]\r\n");

            let operators = run(&shell, r#"echo a b& echo "c d""#);
            // Starts and ends with a quote: without `/S` and the outer
            // quotes, cmd strips the first and last quote and runs
            // `C:\...\say.cmd" "hello world`.
            let outer_quotes = run(&shell, &format!(r#""{}" "hello world""#, script.display()));

            let _ = fs::remove_dir_all(&root);
            assert_eq!(stdout_lines(&operators), ["a b", r#""c d""#]);
            assert_eq!(stdout_lines(&outer_quotes), ["[hello world]"]);
        }

        /// Covers the `-c` hand-off end to end only when an `sh` is on the
        /// real `PATH` (Git Bash has one; a plain PowerShell session usually
        /// does not). Without one this test checks nothing, and the argv shape
        /// is covered by `other_shells_get_dash_c_and_the_line_as_one_argument`.
        #[test]
        fn posix_shell_runs_quoted_line_as_written_when_sh_is_on_path() {
            let Some(sh) = crate::command_resolver::windows::resolve_command_path_with(
                "sh",
                std::env::var_os("PATH").as_deref(),
                std::env::var_os("PATHEXT").as_deref(),
            ) else {
                eprintln!("no sh on PATH: the POSIX real run was not exercised");
                return;
            };
            let shell = Shell::new(sh);
            assert_eq!(shell.kind, ShellKind::Posix);

            let output = run(&shell, r#"printf '%s|' "a b" 'c d'"#);

            assert_eq!(stdout_lines(&output), ["a b|c d|"]);
        }
    }
}
