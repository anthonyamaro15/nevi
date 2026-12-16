//! Open a file picked in the explorer or the finder with a program from the
//! `[openers]` table in `config.toml`, such as `pdf = "zathura"`.
//!
//! Only extensions the user listed are launched, and only with the program
//! the user named. Handing every file to the OS opener (`open`, `xdg-open`)
//! instead would run a `.command` or `.exe` from a cloned repository on Enter.
//! The table is read only from the user's own config file; there is no
//! project-local config, so a repository cannot add entries to it.

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::editor::Editor;

/// The table key for an extension: lowercase, without a leading dot.
pub fn normalize_extension(extension: &str) -> String {
    extension
        .strip_prefix('.')
        .unwrap_or(extension)
        .to_lowercase()
}

/// Normalize the keys of a configured table and drop entries whose command
/// is blank, so they count as not set.
pub fn normalize(openers: HashMap<String, String>) -> HashMap<String, String> {
    openers
        .into_iter()
        .filter(|(_, command)| !command.trim().is_empty())
        .map(|(extension, command)| (normalize_extension(&extension), command))
        .collect()
}

/// The configured program for `path`'s extension. `a.tar.gz` looks up `gz`.
pub fn opener_for<'a>(openers: &'a HashMap<String, String>, path: &Path) -> Option<&'a str> {
    let extension = path.extension()?.to_str()?;
    openers
        .get(&normalize_extension(extension))
        .map(String::as_str)
}

/// Build the command that opens `path` with `program`.
pub fn command_for(program: &str, path: &Path) -> std::io::Result<Command> {
    let mut command = Command::new(resolved(program));
    // The program is run as written with no shell, so a space in it is part
    // of its path. An absolute path keeps a file named `-x.pdf` from being
    // read as an option.
    command
        .arg(std::path::absolute(path)?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // Ctrl-Z suspends Nevi with `kill(0, SIGTSTP)`, which stops the whole
    // process group. Its own group keeps the viewer running, and lets it
    // outlive Nevi.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    Ok(command)
}

/// Start `program` with `path` and return without waiting for it.
pub fn launch(program: &str, path: &Path) -> Result<(), String> {
    let mut child = command_for(program, path)
        .and_then(|mut command| command.spawn())
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => format!("{program} not found"),
            _ => format!("{program} failed to start: {err}"),
        })?;
    // Reap the child when it exits so it does not stay a zombie for the
    // rest of the session.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// If `path`'s extension has an opener, launch it and report the outcome in
/// the status line. Returns `false` when no opener is configured, so the
/// caller opens the file as text.
///
/// A failed launch does not fall back to opening the file as text: for a
/// PDF or a video that only replaces a useful error with a UTF-8 one.
pub fn try_open_with<F>(editor: &mut Editor, path: &Path, launch: F) -> bool
where
    F: FnOnce(&str, &Path) -> Result<(), String>,
{
    let Some(program) = opener_for(&editor.settings.openers, path).map(str::to_string) else {
        return false;
    };
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    match launch(&program, path) {
        Ok(()) => editor.set_status(format!("Opened {name} with {program}")),
        Err(err) => editor.set_error(format!("Couldn't open {name}: {err}")),
    }
    true
}

#[cfg(not(windows))]
fn resolved(program: &str) -> &str {
    program
}

/// `Command::new` only tries `.exe` for a bare name, and npm installs tools
/// as `.cmd` shims.
#[cfg(windows)]
fn resolved(program: &str) -> String {
    crate::command_resolver::resolve_command(program)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::path::PathBuf;

    fn openers(entries: &[(&str, &str)]) -> HashMap<String, String> {
        entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn file_opener_normalize_lowercases_drops_dot_and_blank_commands() {
        let table = normalize(openers(&[
            ("PDF", "zathura"),
            (".Mp4", "mpv"),
            ("png", "  "),
            ("jpg", ""),
        ]));
        assert_eq!(table, openers(&[("pdf", "zathura"), ("mp4", "mpv")]));
    }

    #[test]
    fn file_opener_lookup_matches_the_last_extension_in_any_case() {
        let table = openers(&[("pdf", "zathura"), ("gz", "file-roller")]);
        assert_eq!(opener_for(&table, Path::new("REPORT.PDF")), Some("zathura"));
        assert_eq!(
            opener_for(&table, Path::new("a.tar.gz")),
            Some("file-roller")
        );
        assert_eq!(opener_for(&table, Path::new("notes.md")), None);
        assert_eq!(opener_for(&table, Path::new("Makefile")), None);
        // A dotfile has no extension, so `.pdf` alone never matches.
        assert_eq!(opener_for(&table, Path::new(".pdf")), None);

        let tar_only = openers(&[("tar", "file-roller")]);
        assert_eq!(opener_for(&tar_only, Path::new("a.tar.gz")), None);
    }

    #[test]
    fn file_opener_command_passes_one_absolute_path() {
        let command = command_for("zathura", Path::new("-x.pdf")).unwrap();
        #[cfg(not(windows))]
        assert_eq!(command.get_program(), "zathura");
        let args: Vec<&OsStr> = command.get_args().collect();
        assert_eq!(args.len(), 1);
        let arg = PathBuf::from(args[0]);
        assert!(arg.is_absolute(), "not absolute: {arg:?}");
        assert_eq!(arg, std::env::current_dir().unwrap().join("-x.pdf"));
    }

    #[test]
    fn file_opener_program_with_spaces_stays_one_program() {
        let command = command_for("my viewer --flag", Path::new("doc.pdf")).unwrap();
        #[cfg(not(windows))]
        assert_eq!(command.get_program(), "my viewer --flag");
        assert_eq!(command.get_args().count(), 1);
    }

    #[test]
    fn file_opener_missing_program_reports_not_found() {
        let program = "nevi-no-such-opener-6f1c2b";
        let err = launch(program, Path::new("doc.pdf")).unwrap_err();
        assert_eq!(err, format!("{program} not found"));
    }
}
