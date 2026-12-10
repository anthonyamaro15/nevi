use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(not(windows))]
pub(crate) fn resolve_command(command: &str) -> String {
    let path_var = std::env::var_os("PATH");
    resolve_command_with(command, path_var.as_deref())
}

/// On Windows this is the path the lookup found, extension included:
/// `Command::new` only tries `.exe` for a bare name, and runs a `.cmd` or
/// `.bat` shim only when given its full name.
#[cfg(windows)]
pub(crate) fn resolve_command(command: &str) -> String {
    let path_var = std::env::var_os("PATH");
    let pathext = std::env::var_os("PATHEXT");
    windows::resolve_command_with(command, path_var.as_deref(), pathext.as_deref())
}

#[cfg(not(windows))]
fn resolve_command_with(command: &str, path_var: Option<&OsStr>) -> String {
    let command = command.trim();
    if command.is_empty() {
        return String::new();
    }

    let command_path = Path::new(command);
    if is_path_like_command(command) {
        return command.to_string();
    }
    if find_command_on_path(command, path_var).is_some() {
        return command.to_string();
    }
    if is_ruby_lsp_command(command) {
        if let Some(command_path) = find_ruby_gem_command(command, path_var) {
            return command_path.to_string_lossy().into_owned();
        }
    }

    command_path.to_string_lossy().into_owned()
}

pub(crate) fn command_available(command: &str) -> bool {
    resolve_command_path(command).map(|_| true).unwrap_or(false)
}

#[cfg(not(windows))]
fn resolve_command_path(command: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH");
    resolve_command_path_with(command, path_var.as_deref())
}

#[cfg(windows)]
fn resolve_command_path(command: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH");
    let pathext = std::env::var_os("PATHEXT");
    windows::resolve_command_path_with(command, path_var.as_deref(), pathext.as_deref())
}

#[cfg(not(windows))]
fn resolve_command_path_with(command: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }

    let command_path = Path::new(command);
    if is_path_like_command(command) {
        return is_executable_file(command_path).then(|| command_path.to_path_buf());
    }

    if let Some(command_path) = find_command_on_path(command, path_var) {
        return Some(command_path);
    }

    if is_ruby_lsp_command(command) {
        return find_ruby_gem_command(command, path_var);
    }

    None
}

#[cfg(not(windows))]
fn find_command_on_path(command: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    find_commands_on_path(command, path_var).into_iter().next()
}

#[cfg(not(windows))]
fn find_commands_on_path(command: &str, path_var: Option<&OsStr>) -> Vec<PathBuf> {
    let Some(path_var) = path_var else {
        return Vec::new();
    };

    let mut seen = HashSet::new();
    std::env::split_paths(path_var)
        .map(|dir| dir.join(command))
        .filter(|candidate| is_executable_file(candidate))
        .filter(|candidate| seen.insert(candidate.clone()))
        .collect()
}

fn is_ruby_lsp_command(command: &str) -> bool {
    matches!(command_name(command), "ruby-lsp" | "ruby-lsp.cmd")
}

#[cfg(not(windows))]
fn find_ruby_gem_command(command: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    find_commands_on_path("ruby", path_var)
        .into_iter()
        .filter_map(|ruby| ruby_gem_bindir(&ruby))
        .map(|bindir| bindir.join(command))
        .find(|candidate| is_executable_file(candidate))
}

fn ruby_gem_bindir(ruby: &Path) -> Option<PathBuf> {
    let output = Command::new(ruby)
        .args(["-e", "print Gem.bindir"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8(output.stdout).ok()?;
    stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(PathBuf::from)
}

fn is_path_like_command(command: &str) -> bool {
    Path::new(command).is_absolute() || command.contains('/') || command.contains('\\')
}

fn command_name(command: &str) -> &str {
    Path::new(command)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(command)
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }

    #[cfg(not(unix))]
    {
        true
    }
}

/// Windows has no executable bit: a file runs when its extension is listed
/// in `PATHEXT`. npm, for one, installs `prettier` (a `#!/bin/sh` script),
/// `prettier.cmd` and `prettier.ps1` side by side, and only the `.cmd` runs.
#[cfg(windows)]
pub(crate) mod windows {
    use super::{
        HashSet, OsStr, Path, PathBuf, is_executable_file, is_path_like_command,
        is_ruby_lsp_command, ruby_gem_bindir,
    };

    /// What `cmd.exe` uses when `PATHEXT` is not set.
    const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

    pub(super) fn resolve_command_with(
        command: &str,
        path_var: Option<&OsStr>,
        pathext: Option<&OsStr>,
    ) -> String {
        let command = command.trim();
        resolve_command_path_with(command, path_var, pathext)
            .and_then(|path| path.into_os_string().into_string().ok())
            .unwrap_or_else(|| command.to_string())
    }

    pub(crate) fn resolve_command_path_with(
        command: &str,
        path_var: Option<&OsStr>,
        pathext: Option<&OsStr>,
    ) -> Option<PathBuf> {
        let command = command.trim();
        if command.is_empty() {
            return None;
        }

        let extensions = executable_extensions(pathext);
        if is_path_like_command(command) {
            return find_executable(Path::new(command), &extensions);
        }

        if let Some(command_path) = find_commands_on_path(command, path_var, &extensions)
            .into_iter()
            .next()
        {
            return Some(command_path);
        }

        if is_ruby_lsp_command(command) {
            return find_ruby_gem_command(command, path_var, &extensions);
        }

        None
    }

    /// The extensions `Command::new` can start. A stock `PATHEXT` also lists
    /// `.VBS`, `.JS` and others that only a shell runs, through their file
    /// association; a `tool.js` is not a command the editor can spawn.
    const SPAWNABLE: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];

    /// `PATHEXT`'s spawnable extensions in its order, lowercased so a
    /// resolved name reads `typescript-language-server.cmd`, the form npm
    /// writes, not `.CMD`.
    fn executable_extensions(pathext: Option<&OsStr>) -> Vec<String> {
        let parse = |value: &str| -> Vec<String> {
            value
                .split(';')
                .map(|extension| extension.trim().to_ascii_lowercase())
                .filter(|extension| SPAWNABLE.contains(&extension.as_str()))
                .collect()
        };
        let extensions = pathext.and_then(OsStr::to_str).map(parse);
        match extensions {
            Some(extensions) if !extensions.is_empty() => extensions,
            _ => parse(DEFAULT_PATHEXT),
        }
    }

    /// The first file `base` names, tried the way `cmd.exe` tries it: as
    /// written when it already ends in an executable extension, otherwise
    /// with each extension appended in `PATHEXT` order.
    fn find_executable(base: &Path, extensions: &[String]) -> Option<PathBuf> {
        let has_executable_extension =
            base.extension()
                .and_then(OsStr::to_str)
                .is_some_and(|extension| {
                    extensions
                        .iter()
                        .any(|known| known[1..].eq_ignore_ascii_case(extension))
                });
        if has_executable_extension {
            return is_executable_file(base).then(|| base.to_path_buf());
        }

        extensions
            .iter()
            .map(|extension| {
                let mut name = base.as_os_str().to_owned();
                name.push(extension);
                PathBuf::from(name)
            })
            .find(|candidate| is_executable_file(candidate))
    }

    /// Each `PATH` directory in order, and within one directory each
    /// extension in `PATHEXT` order.
    fn find_commands_on_path(
        command: &str,
        path_var: Option<&OsStr>,
        extensions: &[String],
    ) -> Vec<PathBuf> {
        let Some(path_var) = path_var else {
            return Vec::new();
        };

        let mut seen = HashSet::new();
        std::env::split_paths(path_var)
            .filter_map(|dir| find_executable(&dir.join(command), extensions))
            .filter(|candidate| seen.insert(candidate.clone()))
            .collect()
    }

    fn find_ruby_gem_command(
        command: &str,
        path_var: Option<&OsStr>,
        extensions: &[String],
    ) -> Option<PathBuf> {
        find_commands_on_path("ruby", path_var, extensions)
            .into_iter()
            .filter_map(|ruby| ruby_gem_bindir(&ruby))
            .find_map(|bindir| find_executable(&bindir.join(command), extensions))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(test_name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        std::env::temp_dir().join(format!("nevi-{test_name}-{}-{nanos}", std::process::id()))
    }

    fn write_executable(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, contents).expect("write executable");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(path).expect("metadata").permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(path, permissions).expect("set executable bit");
        }
    }

    /// The platform's lookup, with Windows' `PATHEXT` left at its default.
    #[cfg(not(windows))]
    fn resolve_path_on(command: &str, path_var: &OsStr) -> Option<PathBuf> {
        resolve_command_path_with(command, Some(path_var))
    }

    #[cfg(windows)]
    fn resolve_path_on(command: &str, path_var: &OsStr) -> Option<PathBuf> {
        windows::resolve_command_path_with(command, Some(path_var), None)
    }

    #[test]
    fn ruby_lsp_resolves_from_ruby_gem_bindir_when_not_on_path() {
        let root = temp_root("ruby-lsp-gem-bindir");
        let ruby_bin = root.join("ruby-bin");
        let gem_bin = root.join("gem-bin");
        #[cfg(not(windows))]
        let ruby_lsp = {
            let ruby = ruby_bin.join("ruby");
            let ruby_lsp = gem_bin.join("ruby-lsp");
            write_executable(
                &ruby,
                &format!("#!/bin/sh\nprintf '%s\\n' '{}'\n", gem_bin.display()),
            );
            write_executable(&ruby_lsp, "#!/bin/sh\n");
            ruby_lsp
        };
        // RubyInstaller writes a `.bat` beside each gem's Ruby script.
        #[cfg(windows)]
        let ruby_lsp = {
            let ruby = ruby_bin.join("ruby.cmd");
            let ruby_lsp = gem_bin.join("ruby-lsp.bat");
            write_executable(
                &ruby,
                &format!("@echo off\r\necho {}\r\n", gem_bin.display()),
            );
            write_executable(&gem_bin.join("ruby-lsp"), "#!/usr/bin/env ruby\n");
            write_executable(&ruby_lsp, "@echo off\r\n");
            ruby_lsp
        };

        let path_var = std::env::join_paths([ruby_bin.as_path()]).expect("join path");
        let resolved = resolve_path_on("ruby-lsp", path_var.as_os_str());

        let _ = fs::remove_dir_all(&root);
        assert_eq!(resolved.as_deref(), Some(ruby_lsp.as_path()));
    }

    /// Windows hands the spawn the resolved path instead; see
    /// `windows_tests::found_command_is_spawned_by_its_resolved_path`.
    #[cfg(not(windows))]
    #[test]
    fn command_on_path_uses_configured_name_for_spawn() {
        let root = temp_root("configured-command");
        let bin = root.join("bin");
        write_executable(&bin.join("ruby-lsp"), "#!/bin/sh\n");

        let path_var = std::env::join_paths([bin.as_path()]).expect("join path");
        let resolved = resolve_command_with("ruby-lsp", Some(path_var.as_os_str()));

        let _ = fs::remove_dir_all(&root);
        assert_eq!(resolved, "ruby-lsp");
    }

    /// Every lookup here gets `PATH` and `PATHEXT` passed in, so no test
    /// touches the process environment.
    #[cfg(windows)]
    mod windows_tests {
        use super::super::windows::{resolve_command_path_with, resolve_command_with};
        use super::*;
        use std::ffi::OsString;

        fn touch(path: &Path) {
            write_executable(path, "");
        }

        fn path_of(dirs: &[&Path]) -> OsString {
            std::env::join_paths(dirs).expect("join path")
        }

        fn resolve(command: &str, path_var: &OsStr, pathext: Option<&str>) -> Option<PathBuf> {
            resolve_command_path_with(command, Some(path_var), pathext.map(OsStr::new))
        }

        #[test]
        fn exe_is_found_by_its_bare_name() {
            let root = temp_root("win-exe-bare-name");
            let bin = root.join("bin");
            touch(&bin.join("rust-analyzer.exe"));

            let resolved = resolve("rust-analyzer", &path_of(&[&bin]), None);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(resolved, Some(bin.join("rust-analyzer.exe")));
        }

        #[test]
        fn cmd_shim_is_found_by_its_bare_name() {
            let root = temp_root("win-cmd-bare-name");
            let bin = root.join("bin");
            touch(&bin.join("typescript-language-server.cmd"));

            let resolved = resolve("typescript-language-server", &path_of(&[&bin]), None);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(resolved, Some(bin.join("typescript-language-server.cmd")));
        }

        #[test]
        fn extensionless_script_beside_a_cmd_shim_is_skipped() {
            let root = temp_root("win-npm-trio");
            let bin = root.join("bin");
            write_executable(&bin.join("prettier"), "#!/bin/sh\n");
            touch(&bin.join("prettier.cmd"));
            touch(&bin.join("prettier.ps1"));

            let resolved = resolve("prettier", &path_of(&[&bin]), None);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(resolved, Some(bin.join("prettier.cmd")));
        }

        #[test]
        fn extensionless_file_alone_is_not_a_command() {
            let root = temp_root("win-extensionless-alone");
            let bin = root.join("bin");
            write_executable(&bin.join("prettier"), "#!/bin/sh\n");
            let path_var = path_of(&[&bin]);

            let resolved = resolve("prettier", &path_var, None);
            let spawned = resolve_command_with("prettier", Some(&path_var), None);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(resolved, None);
            assert_eq!(spawned, "prettier");
        }

        #[test]
        fn pathext_order_decides_between_extensions_in_one_directory() {
            let root = temp_root("win-pathext-order");
            let bin = root.join("bin");
            touch(&bin.join("tool.exe"));
            touch(&bin.join("tool.cmd"));
            let path_var = path_of(&[&bin]);

            let cmd_first = resolve("tool", &path_var, Some(".COM;.CMD;.EXE"));
            let exe_first = resolve("tool", &path_var, Some(".COM;.EXE;.CMD"));

            let _ = fs::remove_dir_all(&root);
            assert_eq!(cmd_first, Some(bin.join("tool.cmd")));
            assert_eq!(exe_first, Some(bin.join("tool.exe")));
        }

        #[test]
        fn path_order_decides_across_directories() {
            let root = temp_root("win-path-order");
            let first = root.join("first");
            let second = root.join("second");
            touch(&first.join("tool.cmd"));
            touch(&second.join("tool.exe"));

            let first_wins = resolve("tool", &path_of(&[&first, &second]), None);
            let second_wins = resolve("tool", &path_of(&[&second, &first]), None);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(first_wins, Some(first.join("tool.cmd")));
            assert_eq!(second_wins, Some(second.join("tool.exe")));
        }

        #[test]
        fn name_with_an_executable_extension_is_used_as_written() {
            let root = temp_root("win-explicit-extension");
            let bin = root.join("bin");
            touch(&bin.join("tool.exe"));
            touch(&bin.join("tool.cmd.exe"));
            touch(&bin.join("script.js"));
            let path_var = path_of(&[&bin]);

            let exact = resolve("tool.exe", &path_var, None);
            let other_case = resolve("TOOL.EXE", &path_var, None);
            let missing = resolve("tool.bat", &path_var, None);
            let appended = resolve("tool.cmd", &path_var, Some(".EXE"));
            let not_executable = resolve("script.js", &path_var, None);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(exact, Some(bin.join("tool.exe")));
            assert_eq!(other_case, Some(bin.join("TOOL.EXE")));
            assert_eq!(missing, None, "no other extension is tried");
            assert_eq!(
                appended,
                Some(bin.join("tool.cmd.exe")),
                ".cmd is not in this PATHEXT, so it is part of the name"
            );
            assert_eq!(not_executable, None);
        }

        #[test]
        fn path_like_command_gets_its_executable_extension() {
            let root = temp_root("win-path-like");
            let bin = root.join("node_modules").join(".bin");
            write_executable(&bin.join("prettier"), "#!/bin/sh\n");
            touch(&bin.join("prettier.cmd"));
            let backslashes = bin.join("prettier").to_string_lossy().into_owned();
            let forward_slashes = backslashes.replace('\\', "/");
            let empty_path = OsString::new();

            let resolved = resolve(&backslashes, &empty_path, None);
            let resolved_forward = resolve(&forward_slashes, &empty_path, None);
            let missing = resolve(&format!("{backslashes}-missing"), &empty_path, None);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(resolved, Some(PathBuf::from(format!("{backslashes}.cmd"))));
            assert_eq!(
                resolved_forward,
                Some(PathBuf::from(format!("{forward_slashes}.cmd")))
            );
            assert_eq!(missing, None);
        }

        #[test]
        fn missing_or_empty_pathext_uses_the_default() {
            let root = temp_root("win-pathext-default");
            let bin = root.join("bin");
            touch(&bin.join("tool.bat"));
            let path_var = path_of(&[&bin]);

            let unset = resolve("tool", &path_var, None);
            let empty = resolve("tool", &path_var, Some(""));
            let messy = resolve("tool", &path_var, Some(" .exe ; ;.Bat"));

            let _ = fs::remove_dir_all(&root);
            assert_eq!(unset, Some(bin.join("tool.bat")));
            assert_eq!(empty, Some(bin.join("tool.bat")));
            assert_eq!(messy, Some(bin.join("tool.bat")));
        }

        #[test]
        fn pathext_extensions_only_a_shell_can_run_are_not_commands() {
            let root = temp_root("win-pathext-shell-only");
            let bin = root.join("bin");
            touch(&bin.join("tool.js"));
            touch(&bin.join("other.js"));
            touch(&bin.join("other.cmd"));
            let path_var = path_of(&[&bin]);
            let stock = Some(".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC");

            let script_only = resolve("tool", &path_var, stock);
            let named_script = resolve("tool.js", &path_var, stock);
            let shim_wins = resolve("other", &path_var, Some(".JS;.CMD"));

            let _ = fs::remove_dir_all(&root);
            assert_eq!(script_only, None);
            assert_eq!(named_script, None);
            assert_eq!(shim_wins, Some(bin.join("other.cmd")));
        }

        #[test]
        fn found_command_is_spawned_by_its_resolved_path() {
            let root = temp_root("win-spawn-form");
            let bin = root.join("bin");
            touch(&bin.join("tool.cmd"));
            let path_var = path_of(&[&bin]);

            let found = resolve_command_with(" tool ", Some(&path_var), None);
            let missing = resolve_command_with("missing", Some(&path_var), None);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(found, bin.join("tool.cmd").to_string_lossy());
            assert_eq!(missing, "missing");
        }
    }
}
