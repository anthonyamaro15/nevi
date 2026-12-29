use std::path::PathBuf;

/// Where `NEVI_PROFILE=1` writes its timings, next to the other state files.
pub fn profile_log_path() -> PathBuf {
    crate::shada::state_dir().join("profile.log")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileMetricSummary {
    pub name: String,
    pub count: u64,
    pub samples: u64,
    pub total_us: u128,
    pub avg_us: u128,
    pub p50_us: u128,
    pub p95_us: u128,
    pub max_us: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileCheckStatus {
    Missing,
    Ok,
    Error(String),
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileLogStatus {
    Missing,
    NoSummary,
    Summary(Vec<ProfileMetricSummary>),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthReportInput {
    pub config_path: Option<PathBuf>,
    pub config_status: FileCheckStatus,
    pub languages_path: Option<PathBuf>,
    pub languages_status: FileCheckStatus,
    pub keymap: KeymapHealth,
    pub external_tools: ExternalToolsHealth,
    pub large_file: Option<LargeFileHealth>,
    pub profile_enabled: bool,
    pub profile_log_path: PathBuf,
    pub profile_log_status: ProfileLogStatus,
    pub lsp_enabled: bool,
    pub lsp_servers: Vec<LspServerHealth>,
    /// Resolved `[ui] style` setting (rich vs minimal chrome).
    pub ui_minimal: bool,
    /// Raw LSP status string (the statusline only shows an indicator).
    pub lsp_status_raw: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LargeFileHealth {
    pub buffer_name: String,
    pub line_count: usize,
    pub char_count: usize,
    pub syntax_degraded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeymapHealth {
    pub leader: String,
    pub timeoutlen: u64,
    pub show_leader_popup: bool,
    pub normal_mappings: Vec<KeymapMappingHealth>,
    pub visual_mappings: Vec<KeymapMappingHealth>,
    pub insert_mappings: Vec<KeymapMappingHealth>,
    pub leader_mapping_count: usize,
    pub command_mapping_count: usize,
    pub explorer_mapping_count: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeymapMappingHealth {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspServerHealth {
    pub language: &'static str,
    pub enabled: bool,
    pub command: String,
    /// Set when `command` stands in for this missing default server.
    pub fallback_for: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExternalToolsHealth {
    pub built_in_notes: Vec<String>,
    pub optional_commands: Vec<CommandToolHealth>,
    pub lsp_commands: Vec<CommandToolHealth>,
    pub formatter_commands: Vec<CommandToolHealth>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandToolHealth {
    pub label: String,
    pub command: String,
    pub found: bool,
    /// Set when `command` stands in for this missing default server.
    pub fallback_for: Option<String>,
}

pub fn parse_profile_summary(contents: &str) -> Vec<ProfileMetricSummary> {
    let mut in_summary = false;
    let mut metrics = Vec::new();

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line == "# profile summary" {
            in_summary = true;
            continue;
        }

        if !in_summary || line.is_empty() || line.starts_with('#') {
            continue;
        }

        if let Some(metric) = parse_profile_metric_line(line) {
            metrics.push(metric);
        }
    }

    metrics
}

fn parse_profile_metric_line(line: &str) -> Option<ProfileMetricSummary> {
    let mut parts = line.split_whitespace();
    let name = parts.next()?.to_string();

    let mut count = None;
    let mut samples = None;
    let mut total_us = None;
    let mut avg_us = None;
    let mut p50_us = None;
    let mut p95_us = None;
    let mut max_us = None;

    for part in parts {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };

        match key {
            "count" => count = value.parse::<u64>().ok(),
            "samples" => samples = value.parse::<u64>().ok(),
            "total_us" => total_us = value.parse::<u128>().ok(),
            "avg_us" => avg_us = value.parse::<u128>().ok(),
            "p50_us" => p50_us = value.parse::<u128>().ok(),
            "p95_us" => p95_us = value.parse::<u128>().ok(),
            "max_us" => max_us = value.parse::<u128>().ok(),
            _ => {}
        }
    }

    Some(ProfileMetricSummary {
        name,
        count: count?,
        samples: samples?,
        total_us: total_us?,
        avg_us: avg_us?,
        p50_us: p50_us?,
        p95_us: p95_us?,
        max_us: max_us?,
    })
}

pub fn build_health_report(input: &HealthReportInput) -> String {
    let mut report = String::new();
    report.push_str("# Nevi Health\n\n");

    report.push_str("## Configuration\n");
    report.push_str(&format!(
        "- Configuration file: {} ({})\n",
        file_status_label(&input.config_status),
        path_label(input.config_path.as_ref())
    ));
    report.push_str(&format!(
        "- Languages file: {} ({})\n",
        file_status_label(&input.languages_status),
        path_label(input.languages_path.as_ref())
    ));
    report.push_str("- Open user config: `:ConfigOpen`\n");
    report.push_str("- View latest default config: `:ConfigDefaults`\n\n");

    report.push_str("## UI\n");
    if input.ui_minimal {
        report.push_str("- UI mode: minimal (`[ui] style = \"minimal\"`)\n");
    } else {
        report.push_str(
            "- UI mode: rich (set `[ui] style = \"minimal\"` in config.toml for plain ASCII)\n",
        );
        report.push_str(
            "- Glyph probe: \u{e0b0} \u{e0a0} \u{f057} \u{f071} — if these are boxes, \
             install a Nerd Font or set `[ui] style = \"minimal\"`\n",
        );
    }
    if let Some(status) = &input.lsp_status_raw {
        report.push_str(&format!("- LSP status: {}\n", status));
    }
    report.push('\n');

    report.push_str("## Keymaps\n");
    report.push_str(&format!(
        "- Leader key: {}\n",
        keymap_key_label(&input.keymap.leader)
    ));
    report.push_str(&format!(
        "- Leader popup: {}\n",
        if input.keymap.show_leader_popup {
            "enabled"
        } else {
            "disabled"
        }
    ));
    report.push_str(&format!("- Timeout: {}ms\n", input.keymap.timeoutlen));
    write_keymap_remaps(&mut report, "Normal remaps", &input.keymap.normal_mappings);
    write_keymap_remaps(&mut report, "Visual remaps", &input.keymap.visual_mappings);
    write_keymap_remaps(&mut report, "Insert remaps", &input.keymap.insert_mappings);
    report.push_str(&format!(
        "- Leader mappings: {} configured\n",
        input.keymap.leader_mapping_count
    ));
    report.push_str(&format!(
        "- Command mappings: {} configured\n",
        input.keymap.command_mapping_count
    ));
    report.push_str(&format!(
        "- Explorer mappings: {} configured\n",
        input.keymap.explorer_mapping_count
    ));
    if input.keymap.warnings.is_empty() {
        report.push_str("- Warnings: none\n");
    } else {
        report.push_str("- Warnings:\n");
        for warning in &input.keymap.warnings {
            report.push_str(&format!("  - {warning}\n"));
        }
    }
    report.push('\n');

    report.push_str("## Performance\n");
    report.push_str(&format!(
        "- Profiling: {} for this session (`NEVI_PROFILE=1`)\n",
        if input.profile_enabled {
            "enabled"
        } else {
            "disabled"
        }
    ));
    report.push_str(&format!(
        "- Profile log: {}\n",
        input.profile_log_path.display()
    ));
    match &input.profile_log_status {
        ProfileLogStatus::Missing => {
            report.push_str(
                "- Profile summary: missing. Restart with `NEVI_PROFILE=1`, reproduce the issue, quit Nevi so the summary is written, then run `:checkhealth` again.\n",
            );
        }
        ProfileLogStatus::NoSummary => {
            report.push_str(
                "- Profile summary: log exists, but no summary is present yet. The summary is written when Nevi exits.\n",
            );
        }
        ProfileLogStatus::Summary(metrics) => {
            if input.profile_enabled {
                report.push_str("- Profile summary: found\n");
            } else {
                report.push_str("- Profile summary: found from saved log\n");
            }
            for metric in metrics {
                report.push_str(&format!(
                    "- {}: count={} avg={}us p95={}us max={}us\n",
                    metric.name, metric.count, metric.avg_us, metric.p95_us, metric.max_us
                ));
            }
        }
        ProfileLogStatus::Error(error) => {
            report.push_str(&format!("- Profile summary: error ({error})\n"));
        }
    }
    report.push_str(&format!(
        "- Large file thresholds: syntax highlighting is disabled above {} lines or {} chars\n",
        crate::syntax::MAX_HIGHLIGHT_LINES,
        crate::syntax::MAX_HIGHLIGHT_CHARS
    ));
    match &input.large_file {
        Some(large_file) => {
            report.push_str(&format!(
                "- Current buffer: {} ({} lines, {} chars)\n",
                large_file.buffer_name, large_file.line_count, large_file.char_count
            ));
            report.push_str(&format!(
                "- Current buffer large-file mode: {}\n",
                if large_file.syntax_degraded {
                    "active"
                } else {
                    "inactive"
                }
            ));
            report.push_str(&format!(
                "- Syntax highlighting: {}\n",
                if large_file.syntax_degraded {
                    "degraded to keep input/rendering responsive"
                } else {
                    "full"
                }
            ));
        }
        None => {
            report.push_str("- Current buffer large-file mode: unavailable\n");
        }
    }
    report.push_str(
        "- Live grep large-file cutoff: none; it respects ignore patterns and binary extensions\n",
    );
    report.push('\n');

    report.push_str("## LSP\n");
    report.push_str(&format!(
        "- LSP: {}\n",
        if input.lsp_enabled {
            "enabled"
        } else {
            "disabled"
        }
    ));
    if input.lsp_servers.is_empty() {
        report.push_str("- Configured servers: none\n");
    } else {
        report.push_str("- Configured servers:\n");
        for server in &input.lsp_servers {
            let fallback_note = server
                .fallback_for
                .as_ref()
                .map(|default| format!(", fallback for {default}"))
                .unwrap_or_default();
            report.push_str(&format!(
                "  - {}: {} ({}{fallback_note})\n",
                server.language,
                if server.enabled {
                    "enabled"
                } else {
                    "disabled"
                },
                if server.command.is_empty() {
                    "<unset>"
                } else {
                    server.command.as_str()
                }
            ));
        }
    }
    report.push('\n');

    report.push_str("## External Tools\n");
    for note in &input.external_tools.built_in_notes {
        report.push_str(&format!("- {note}\n"));
    }
    write_command_tool_group(
        &mut report,
        "Optional commands",
        &input.external_tools.optional_commands,
        "none",
    );
    write_command_tool_group(
        &mut report,
        "LSP commands",
        &input.external_tools.lsp_commands,
        "none enabled/configured",
    );
    write_command_tool_group(
        &mut report,
        "Configured formatters",
        &input.external_tools.formatter_commands,
        "none configured",
    );

    report
}

pub fn collect_health_report(
    settings: &crate::config::Settings,
    languages_config: &crate::config::LanguagesConfig,
    large_file: Option<LargeFileHealth>,
    lsp_status_raw: Option<String>,
) -> String {
    let config_path = crate::config::config_path();
    let languages_path = crate::config::languages::languages_config_path();
    let profile_log_path = profile_log_path();

    build_health_report(&HealthReportInput {
        config_status: inspect_toml_file::<crate::config::Settings>(config_path.as_ref()),
        languages_status: inspect_toml_file::<crate::config::LanguagesConfig>(
            languages_path.as_ref(),
        ),
        config_path,
        languages_path,
        keymap: keymap_health_from_settings(&settings.keymap),
        external_tools: external_tools_health_from_settings(
            settings,
            languages_config,
            command_exists_on_path,
        ),
        large_file,
        profile_enabled: profile_enabled_from_env(),
        profile_log_status: inspect_profile_log(&profile_log_path),
        profile_log_path,
        lsp_enabled: settings.lsp.enabled,
        lsp_servers: lsp_server_health(settings, &command_exists_on_path),
        ui_minimal: settings.resolved_ui_style().is_minimal(),
        lsp_status_raw,
    })
}

pub fn keymap_health_from_settings(settings: &crate::config::KeymapSettings) -> KeymapHealth {
    let normal_mappings = keymap_entry_health(&settings.normal);
    let mut warnings = Vec::new();

    for mapping in &normal_mappings {
        if let Some(default) = known_normal_mode_default(&mapping.from) {
            warnings.push(format!(
                "{} overrides Vim default: {}",
                mapping.from, default
            ));
        }
    }

    KeymapHealth {
        leader: settings.leader.clone(),
        timeoutlen: settings.timeoutlen,
        show_leader_popup: settings.show_leader_popup,
        normal_mappings,
        visual_mappings: keymap_entry_health(&settings.visual),
        insert_mappings: keymap_entry_health(&settings.insert),
        leader_mapping_count: settings.leader_mappings.len(),
        command_mapping_count: settings.command_mappings.len(),
        explorer_mapping_count: settings.explorer.len(),
        warnings,
    }
}

fn keymap_entry_health(entries: &[crate::config::KeymapEntry]) -> Vec<KeymapMappingHealth> {
    entries
        .iter()
        .map(|entry| KeymapMappingHealth {
            from: entry.from.clone(),
            to: entry.to.clone(),
        })
        .collect()
}

fn known_normal_mode_default(key: &str) -> Option<&'static str> {
    match key {
        "H" => Some("Move to top of visible screen"),
        "L" => Some("Move to bottom of visible screen"),
        "M" => Some("Move to middle of visible screen"),
        "U" => Some("Undo latest changes on the current line"),
        ";" => Some("Repeat latest f/F/t/T search"),
        "," => Some("Repeat latest f/F/t/T search in reverse"),
        "|" => Some("Go to a screen column"),
        "_" => Some("Move to first non-blank character of a line"),
        "=" => Some("Format with motion"),
        _ => None,
    }
}

fn write_keymap_remaps(report: &mut String, label: &str, mappings: &[KeymapMappingHealth]) {
    if mappings.is_empty() {
        report.push_str(&format!("- {label}: none\n"));
        return;
    }

    report.push_str(&format!("- {label}: {}\n", mappings.len()));
    for mapping in mappings {
        report.push_str(&format!("  - {} -> {}\n", mapping.from, mapping.to));
    }
}

pub fn external_tools_health_from_settings<F>(
    settings: &crate::config::Settings,
    languages_config: &crate::config::LanguagesConfig,
    is_command_available: F,
) -> ExternalToolsHealth
where
    F: Fn(&str) -> bool,
{
    let optional_commands = vec![command_tool_health(
        "LazyGit",
        "lazygit",
        &is_command_available,
    )];

    let lsp_commands = lsp_command_health(settings, &is_command_available);
    let formatter_commands = formatter_command_health(languages_config, &is_command_available);

    ExternalToolsHealth {
        built_in_notes: vec![
            "Live grep: built in; no external `rg` required".to_string(),
            "Git signs: built in via libgit2; no external `git` command required".to_string(),
            "Missing LSP and formatter commands only matter for languages you use".to_string(),
        ],
        optional_commands,
        lsp_commands,
        formatter_commands,
    }
}

fn lsp_command_health<F>(
    settings: &crate::config::Settings,
    is_command_available: &F,
) -> Vec<CommandToolHealth>
where
    F: Fn(&str) -> bool,
{
    if !settings.lsp.enabled {
        return Vec::new();
    }

    let servers = &settings.lsp.servers;
    let mut commands = vec![
        command_tool_health_if_enabled("rust", &servers.rust, is_command_available),
        command_tool_health_if_enabled("typescript", &servers.typescript, is_command_available),
        command_tool_health_if_enabled("javascript", &servers.javascript, is_command_available),
        command_tool_health_if_enabled("css", &servers.css, is_command_available),
        command_tool_health_if_enabled("json", &servers.json, is_command_available),
        command_tool_health_if_enabled("toml", &servers.toml, is_command_available),
        command_tool_health_if_enabled("markdown", &servers.markdown, is_command_available),
        command_tool_health_if_enabled("html", &servers.html, is_command_available),
        command_tool_health_if_enabled("python", &servers.python, is_command_available),
        command_tool_health_if_enabled("php", &servers.php, is_command_available),
        command_tool_health_if_enabled("go", &servers.go, is_command_available),
        command_tool_health_if_enabled("ruby", &servers.ruby, is_command_available),
        command_tool_health_if_enabled("shell", &servers.shell, is_command_available),
        command_tool_health_if_enabled("swift", &servers.swift, is_command_available),
        command_tool_health_if_enabled("typst", &servers.typst, is_command_available),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    commands.sort_by(|a, b| a.label.cmp(&b.label).then(a.command.cmp(&b.command)));
    commands
}

fn command_tool_health_if_enabled<F>(
    label: &str,
    config: &crate::config::LspServerConfig,
    is_command_available: &F,
) -> Option<CommandToolHealth>
where
    F: Fn(&str) -> bool,
{
    if !config.enabled {
        return None;
    }

    let command = config.effective_command().trim();
    if command.is_empty() {
        return None;
    }

    if let Some((fallback, _)) = config.fallback_in_use(is_command_available) {
        return Some(CommandToolHealth {
            label: label.to_string(),
            command: fallback.to_string(),
            found: true,
            fallback_for: Some(command.to_string()),
        });
    }

    Some(command_tool_health(label, command, is_command_available))
}

fn formatter_command_health<F>(
    languages_config: &crate::config::LanguagesConfig,
    is_command_available: &F,
) -> Vec<CommandToolHealth>
where
    F: Fn(&str) -> bool,
{
    let mut commands = languages_config
        .languages
        .iter()
        .filter_map(|(language, config)| {
            let formatter = config.formatter.as_ref()?;
            let command = formatter.command.trim();
            if command.is_empty() {
                return None;
            }
            Some(command_tool_health(language, command, is_command_available))
        })
        .collect::<Vec<_>>();
    commands.sort_by(|a, b| a.label.cmp(&b.label).then(a.command.cmp(&b.command)));
    commands
}

fn command_tool_health<F>(
    label: impl Into<String>,
    command: &str,
    is_command_available: &F,
) -> CommandToolHealth
where
    F: Fn(&str) -> bool,
{
    CommandToolHealth {
        label: label.into(),
        command: command.to_string(),
        found: is_command_available(command),
        fallback_for: None,
    }
}

fn write_command_tool_group(
    report: &mut String,
    label: &str,
    commands: &[CommandToolHealth],
    empty_message: &str,
) {
    report.push_str(&format!("- {label}:\n"));
    if commands.is_empty() {
        report.push_str(&format!("  - {empty_message}\n"));
        return;
    }

    for command in commands {
        report.push_str(&format!(
            "  - {} (`{}`): {}",
            command.label,
            command.command,
            if command.found { "found" } else { "missing" }
        ));
        if let Some(default) = &command.fallback_for {
            report.push_str(&format!(
                ", used as a fallback. `{default}` is the new default but is missing."
            ));
            if let Some(install) = crate::tool_installer::install_command_for(default) {
                report.push_str(&format!(" Install: `{install}`"));
            }
        }
        report.push('\n');
    }
}

fn keymap_key_label(key: &str) -> String {
    match key {
        " " | "<Space>" | "<space>" => "<Space>".to_string(),
        "" => "<unset>".to_string(),
        other => other.to_string(),
    }
}

pub fn profile_enabled_from_env() -> bool {
    profile_enabled_from_value(std::env::var("NEVI_PROFILE").ok().as_deref())
}

pub fn profile_enabled_from_value(value: Option<&str>) -> bool {
    let Some(value) = value.map(str::trim) else {
        return false;
    };

    value == "1"
        || value.eq_ignore_ascii_case("true")
        || value.eq_ignore_ascii_case("yes")
        || value.eq_ignore_ascii_case("on")
}

pub fn command_exists_on_path(command: &str) -> bool {
    crate::command_resolver::command_available(command)
}

fn inspect_toml_file<T>(path: Option<&PathBuf>) -> FileCheckStatus
where
    T: serde::de::DeserializeOwned,
{
    let Some(path) = path else {
        return FileCheckStatus::Unavailable;
    };

    if !path.exists() {
        return FileCheckStatus::Missing;
    }

    match std::fs::read_to_string(path) {
        Ok(contents) => match toml::from_str::<T>(&contents) {
            Ok(_) => FileCheckStatus::Ok,
            Err(error) => FileCheckStatus::Error(error.to_string()),
        },
        Err(error) => FileCheckStatus::Error(error.to_string()),
    }
}

fn inspect_profile_log(path: &PathBuf) -> ProfileLogStatus {
    if !path.exists() {
        return ProfileLogStatus::Missing;
    }

    match std::fs::read_to_string(path) {
        Ok(contents) => {
            let metrics = parse_profile_summary(&contents);
            if metrics.is_empty() {
                ProfileLogStatus::NoSummary
            } else {
                ProfileLogStatus::Summary(metrics)
            }
        }
        Err(error) => ProfileLogStatus::Error(error.to_string()),
    }
}

fn lsp_server_health<F>(
    settings: &crate::config::Settings,
    is_command_available: &F,
) -> Vec<LspServerHealth>
where
    F: Fn(&str) -> bool,
{
    let servers = &settings.lsp.servers;
    vec![
        server_health("rust", &servers.rust, is_command_available),
        server_health("typescript", &servers.typescript, is_command_available),
        server_health("javascript", &servers.javascript, is_command_available),
        server_health("css", &servers.css, is_command_available),
        server_health("json", &servers.json, is_command_available),
        server_health("toml", &servers.toml, is_command_available),
        server_health("markdown", &servers.markdown, is_command_available),
        server_health("html", &servers.html, is_command_available),
        server_health("python", &servers.python, is_command_available),
        server_health("php", &servers.php, is_command_available),
        server_health("go", &servers.go, is_command_available),
        server_health("ruby", &servers.ruby, is_command_available),
        server_health("shell", &servers.shell, is_command_available),
        server_health("swift", &servers.swift, is_command_available),
        server_health("typst", &servers.typst, is_command_available),
    ]
}

fn server_health<F>(
    language: &'static str,
    config: &crate::config::LspServerConfig,
    is_command_available: &F,
) -> LspServerHealth
where
    F: Fn(&str) -> bool,
{
    let configured = config.effective_command().to_string();
    let (command, fallback_for) = match config.fallback_in_use(is_command_available) {
        Some((fallback, _)) => (fallback.to_string(), Some(configured)),
        None => (configured, None),
    };
    LspServerHealth {
        language,
        enabled: config.enabled,
        command,
        fallback_for,
    }
}

fn file_status_label(status: &FileCheckStatus) -> String {
    match status {
        FileCheckStatus::Missing => "missing".to_string(),
        FileCheckStatus::Ok => "ok".to_string(),
        FileCheckStatus::Error(error) => format!("error: {error}"),
        FileCheckStatus::Unavailable => "unavailable".to_string(),
    }
}

fn path_label(path: Option<&PathBuf>) -> String {
    path.map(|path| path.display().to_string())
        .unwrap_or_else(|| "path unavailable".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{FormatterConfig, KeymapEntry, LanguageConfig, LanguagesConfig, Settings};
    use std::collections::HashMap;

    #[test]
    fn profile_log_lives_in_the_state_folder() {
        let path = profile_log_path();
        assert_eq!(path, crate::shada::state_dir().join("profile.log"));
        assert_ne!(path, PathBuf::from("/tmp/nevi_profile.log"));
    }

    /// Opened the way `NEVI_PROFILE=1` opens it at startup, then read back the
    /// way `:checkhealth` reads it.
    #[cfg(unix)]
    #[test]
    fn profile_log_is_private_and_readable_by_checkhealth() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;

        let root = std::env::temp_dir().join(format!(
            "nevi-profile-log-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = root.join("nevi").join("profile.log");

        drop(crate::shada::open_private(&path).unwrap());
        assert_eq!(mode(&path), 0o600, "new log is private");
        assert_eq!(
            mode(&root.join("nevi")),
            0o700,
            "new state folder is private"
        );

        // A log left by an older build may be world-readable.
        std::fs::write(&path, "stale\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut file = crate::shada::open_private(&path).unwrap();
        assert_eq!(mode(&path), 0o600, "existing log is tightened");
        writeln!(file, "# profile summary").unwrap();
        writeln!(
            file,
            "handle_key count=1 samples=1 total_us=5 avg_us=5 p50_us=5 p95_us=5 max_us=5"
        )
        .unwrap();
        drop(file);

        assert!(matches!(
            inspect_profile_log(&path),
            ProfileLogStatus::Summary(_)
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn default_keymap_health() -> KeymapHealth {
        keymap_health_from_settings(&Settings::default().keymap)
    }

    fn default_external_tools_health() -> ExternalToolsHealth {
        ExternalToolsHealth::default()
    }

    #[test]
    fn parses_profile_summary_after_header() {
        let metrics = parse_profile_summary(
            "render: 1ms\n\
             # profile summary\n\
             handle_key count=97 samples=97 total_us=93125 avg_us=960 p50_us=11 p95_us=4759 max_us=33710\n\
             render count=300 samples=300 total_us=479017 avg_us=1596 p50_us=877 p95_us=3396 max_us=54689\n",
        );

        assert_eq!(
            metrics,
            vec![
                ProfileMetricSummary {
                    name: "handle_key".to_string(),
                    count: 97,
                    samples: 97,
                    total_us: 93_125,
                    avg_us: 960,
                    p50_us: 11,
                    p95_us: 4_759,
                    max_us: 33_710,
                },
                ProfileMetricSummary {
                    name: "render".to_string(),
                    count: 300,
                    samples: 300,
                    total_us: 479_017,
                    avg_us: 1_596,
                    p50_us: 877,
                    p95_us: 3_396,
                    max_us: 54_689,
                },
            ]
        );
    }

    #[test]
    fn health_report_guides_when_profile_summary_is_missing() {
        let report = build_health_report(&HealthReportInput {
            config_path: Some(PathBuf::from("/home/me/.config/nevi/config.toml")),
            config_status: FileCheckStatus::Ok,
            languages_path: Some(PathBuf::from("/home/me/.config/nevi/languages.toml")),
            languages_status: FileCheckStatus::Missing,
            keymap: default_keymap_health(),
            external_tools: default_external_tools_health(),
            large_file: None,
            profile_enabled: false,
            profile_log_path: profile_log_path(),
            profile_log_status: ProfileLogStatus::Missing,
            lsp_enabled: true,
            ui_minimal: false,
            lsp_status_raw: None,
            lsp_servers: vec![LspServerHealth {
                language: "rust",
                enabled: true,
                command: "rust-analyzer".to_string(),
                fallback_for: None,
            }],
        });

        assert!(report.contains("# Nevi Health"));
        assert!(report.contains("/home/me/.config/nevi/config.toml"));
        assert!(report.contains("Configuration file: ok"));
        assert!(report.contains(":ConfigOpen"));
        assert!(report.contains(":ConfigDefaults"));
        assert!(report.contains("Languages file: missing"));
        assert!(report.contains("Profiling: disabled"));
        assert!(report.contains(&format!(
            "- Profile log: {}\n",
            profile_log_path().display()
        )));
        assert!(!report.contains("/tmp/nevi_profile.log"));
        assert!(report.contains("NEVI_PROFILE=1"));
        assert!(report.contains("rust: enabled (rust-analyzer)"));
    }

    #[test]
    fn health_report_shows_ui_mode_and_glyph_probe() {
        let mut input = HealthReportInput {
            config_path: None,
            config_status: FileCheckStatus::Unavailable,
            languages_path: None,
            languages_status: FileCheckStatus::Unavailable,
            keymap: default_keymap_health(),
            external_tools: default_external_tools_health(),
            large_file: None,
            profile_enabled: false,
            profile_log_path: profile_log_path(),
            profile_log_status: ProfileLogStatus::Missing,
            lsp_enabled: false,
            lsp_servers: vec![],
            ui_minimal: false,
            lsp_status_raw: Some("rust-analyzer: idle".to_string()),
        };

        let report = build_health_report(&input);
        assert!(report.contains("UI mode: rich"));
        assert!(
            report.contains("style = \"minimal\""),
            "rich mode should mention the opt-out"
        );
        assert!(report.contains("\u{e0b0}"), "rich mode shows a glyph probe");
        assert!(report.contains("rust-analyzer: idle"));

        input.ui_minimal = true;
        let report = build_health_report(&input);
        assert!(report.contains("UI mode: minimal"));
        assert!(
            !report.contains("\u{e0b0}"),
            "minimal mode needs no glyph probe"
        );
    }

    #[test]
    fn health_report_lists_profile_summary_metrics() {
        let report = build_health_report(&HealthReportInput {
            config_path: None,
            config_status: FileCheckStatus::Unavailable,
            languages_path: None,
            languages_status: FileCheckStatus::Unavailable,
            keymap: default_keymap_health(),
            external_tools: default_external_tools_health(),
            large_file: None,
            profile_enabled: true,
            profile_log_path: profile_log_path(),
            profile_log_status: ProfileLogStatus::Summary(vec![ProfileMetricSummary {
                name: "render".to_string(),
                count: 300,
                samples: 300,
                total_us: 479_017,
                avg_us: 1_596,
                p50_us: 877,
                p95_us: 3_396,
                max_us: 54_689,
            }]),
            lsp_enabled: false,
            lsp_servers: Vec::new(),
            ui_minimal: false,
            lsp_status_raw: None,
        });

        assert!(report.contains("Profiling: enabled"));
        assert!(report.contains("render: count=300 avg=1596us p95=3396us max=54689us"));
        assert!(report.contains("LSP: disabled"));
    }

    #[test]
    fn health_report_marks_saved_profile_summary_when_current_session_is_not_profiled() {
        let report = build_health_report(&HealthReportInput {
            config_path: None,
            config_status: FileCheckStatus::Unavailable,
            languages_path: None,
            languages_status: FileCheckStatus::Unavailable,
            keymap: default_keymap_health(),
            external_tools: default_external_tools_health(),
            large_file: None,
            profile_enabled: false,
            profile_log_path: profile_log_path(),
            profile_log_status: ProfileLogStatus::Summary(vec![ProfileMetricSummary {
                name: "render".to_string(),
                count: 1,
                samples: 1,
                total_us: 42,
                avg_us: 42,
                p50_us: 42,
                p95_us: 42,
                max_us: 42,
            }]),
            lsp_enabled: true,
            ui_minimal: false,
            lsp_status_raw: None,
            lsp_servers: Vec::new(),
        });

        assert!(report.contains("Profiling: disabled for this session"));
        assert!(report.contains("Profile summary: found from saved log"));
    }

    #[test]
    fn health_report_lists_large_file_limits() {
        let report = build_health_report(&HealthReportInput {
            config_path: None,
            config_status: FileCheckStatus::Unavailable,
            languages_path: None,
            languages_status: FileCheckStatus::Unavailable,
            keymap: default_keymap_health(),
            external_tools: default_external_tools_health(),
            large_file: None,
            profile_enabled: false,
            profile_log_path: profile_log_path(),
            profile_log_status: ProfileLogStatus::Missing,
            lsp_enabled: true,
            ui_minimal: false,
            lsp_status_raw: None,
            lsp_servers: Vec::new(),
        });

        assert!(report.contains("Large file thresholds"));
        assert!(report.contains("200000 lines"));
        assert!(report.contains("2000000 chars"));
        assert!(report.contains("Live grep large-file cutoff: none"));
    }

    #[test]
    fn health_report_lists_keymap_overrides_and_warnings() {
        let mut settings = Settings::default();
        settings.keymap.normal.push(KeymapEntry {
            from: "H".to_string(),
            to: "^".to_string(),
        });
        settings.keymap.normal.push(KeymapEntry {
            from: "L".to_string(),
            to: "$".to_string(),
        });
        settings.keymap.normal.push(KeymapEntry {
            from: ";".to_string(),
            to: ":".to_string(),
        });

        let report = build_health_report(&HealthReportInput {
            config_path: None,
            config_status: FileCheckStatus::Unavailable,
            languages_path: None,
            languages_status: FileCheckStatus::Unavailable,
            keymap: keymap_health_from_settings(&settings.keymap),
            external_tools: default_external_tools_health(),
            large_file: None,
            profile_enabled: false,
            profile_log_path: profile_log_path(),
            profile_log_status: ProfileLogStatus::Missing,
            lsp_enabled: true,
            ui_minimal: false,
            lsp_status_raw: None,
            lsp_servers: Vec::new(),
        });

        assert!(report.contains("## Keymaps"));
        assert!(report.contains("Leader key: <Space>"));
        assert!(report.contains("Leader popup: enabled"));
        assert!(report.contains("Normal remaps: 3"));
        assert!(report.contains("H -> ^"));
        assert!(report.contains("L -> $"));
        assert!(report.contains("; -> :"));
        assert!(report.contains("Warnings:"));
        assert!(report.contains("H overrides Vim default: Move to top of visible screen"));
        assert!(report.contains("L overrides Vim default: Move to bottom of visible screen"));
        assert!(report.contains("; overrides Vim default: Repeat latest f/F/t/T search"));
    }

    #[test]
    fn health_report_lists_external_tool_checks() {
        let report = build_health_report(&HealthReportInput {
            config_path: None,
            config_status: FileCheckStatus::Unavailable,
            languages_path: None,
            languages_status: FileCheckStatus::Unavailable,
            keymap: default_keymap_health(),
            large_file: None,
            profile_enabled: false,
            profile_log_path: profile_log_path(),
            profile_log_status: ProfileLogStatus::Missing,
            lsp_enabled: true,
            ui_minimal: false,
            lsp_status_raw: None,
            lsp_servers: Vec::new(),
            external_tools: ExternalToolsHealth {
                built_in_notes: vec![
                    "Live grep: built in; no external `rg` required".to_string(),
                    "Git signs: built in via libgit2; no external `git` command required"
                        .to_string(),
                ],
                optional_commands: vec![CommandToolHealth {
                    label: "LazyGit".to_string(),
                    command: "lazygit".to_string(),
                    found: false,
                    fallback_for: None,
                }],
                lsp_commands: vec![CommandToolHealth {
                    label: "rust".to_string(),
                    command: "rust-analyzer".to_string(),
                    found: true,
                    fallback_for: None,
                }],
                formatter_commands: vec![CommandToolHealth {
                    label: "typescript".to_string(),
                    command: "biome".to_string(),
                    found: false,
                    fallback_for: None,
                }],
            },
        });

        assert!(report.contains("## External Tools"));
        assert!(report.contains("Live grep: built in; no external `rg` required"));
        assert!(report.contains("Git signs: built in via libgit2"));
        assert!(report.contains("LazyGit (`lazygit`): missing"));
        assert!(report.contains("rust (`rust-analyzer`): found"));
        assert!(report.contains("typescript (`biome`): missing"));
    }

    fn report_with_installed(settings: &Settings, installed: &[&str]) -> String {
        let is_command_available = |command: &str| installed.contains(&command);
        build_health_report(&HealthReportInput {
            config_path: None,
            config_status: FileCheckStatus::Unavailable,
            languages_path: None,
            languages_status: FileCheckStatus::Unavailable,
            keymap: default_keymap_health(),
            large_file: None,
            profile_enabled: false,
            profile_log_path: profile_log_path(),
            profile_log_status: ProfileLogStatus::Missing,
            lsp_enabled: true,
            ui_minimal: false,
            lsp_status_raw: None,
            lsp_servers: lsp_server_health(settings, &is_command_available),
            external_tools: external_tools_health_from_settings(
                settings,
                &LanguagesConfig::default(),
                is_command_available,
            ),
        })
    }

    #[test]
    fn health_report_explains_a_fallback_server() {
        let mut settings = Settings::default();

        let report = report_with_installed(&settings, &["taplo"]);
        assert!(
            report.contains("  - toml: enabled (taplo, fallback for tombi)\n"),
            "{report}"
        );
        assert!(
            report.contains(
                "  - toml (`taplo`): found, used as a fallback. `tombi` is the new default but is missing. Install: `npm install -g tombi`\n"
            ),
            "{report}"
        );
        assert!(!report.contains("toml (`tombi`)"), "{report}");

        // No fallback to explain: the default is there, or nothing is.
        for (installed, tool_line) in [
            (&["tombi", "taplo"][..], "  - toml (`tombi`): found\n"),
            (&[][..], "  - toml (`tombi`): missing\n"),
        ] {
            let report = report_with_installed(&settings, installed);
            assert!(report.contains("  - toml: enabled (tombi)\n"), "{report}");
            assert!(report.contains(tool_line), "{report}");
        }

        settings.lsp.servers.toml.enabled = false;
        let report = report_with_installed(&settings, &["taplo"]);
        assert!(report.contains("  - toml: disabled (tombi)\n"), "{report}");
        assert!(!report.contains("fallback"), "{report}");
    }

    #[test]
    fn external_tool_health_uses_configured_lsp_and_formatter_commands() {
        let mut settings = Settings::default();
        settings.lsp.servers.rust.command = "ra-multiplex".to_string();
        settings.lsp.servers.markdown.enabled = true;

        let languages_config = LanguagesConfig {
            languages: HashMap::from([
                (
                    "typescript".to_string(),
                    LanguageConfig {
                        formatter: Some(FormatterConfig {
                            command: "biome".to_string(),
                            args: vec!["format".to_string()],
                            timeout: 5,
                        }),
                        tab_width: Some(2),
                    },
                ),
                (
                    "python".to_string(),
                    LanguageConfig {
                        formatter: Some(FormatterConfig {
                            command: "black".to_string(),
                            args: vec!["-".to_string()],
                            timeout: 5,
                        }),
                        tab_width: None,
                    },
                ),
            ]),
        };

        let health = external_tools_health_from_settings(&settings, &languages_config, |command| {
            matches!(command, "lazygit" | "ra-multiplex" | "biome")
        });

        assert_eq!(
            health.optional_commands,
            vec![CommandToolHealth {
                label: "LazyGit".to_string(),
                command: "lazygit".to_string(),
                found: true,
                fallback_for: None,
            }]
        );
        assert!(health.lsp_commands.contains(&CommandToolHealth {
            label: "rust".to_string(),
            command: "ra-multiplex".to_string(),
            found: true,
            fallback_for: None,
        }));
        assert!(health.lsp_commands.contains(&CommandToolHealth {
            label: "markdown".to_string(),
            command: "marksman".to_string(),
            found: false,
            fallback_for: None,
        }));
        assert_eq!(
            health.formatter_commands,
            vec![
                CommandToolHealth {
                    label: "python".to_string(),
                    command: "black".to_string(),
                    found: false,
                    fallback_for: None,
                },
                CommandToolHealth {
                    label: "typescript".to_string(),
                    command: "biome".to_string(),
                    found: true,
                    fallback_for: None,
                },
            ]
        );
    }
}
