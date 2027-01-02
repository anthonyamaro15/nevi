//! Multi-language LSP manager
//!
//! Manages multiple language servers simultaneously, routing requests
//! to the appropriate server based on file type.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config::LspServerConfig;
use crate::lsp::{JsonRpcId, LspManager, LspNotification, LspStatus, ServerCommand, uri_to_path};

const PROGRESS_DISPLAY_DELAY: Duration = Duration::from_millis(250);

/// Language identifier for routing LSP requests
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LanguageId {
    Rust,
    TypeScript,
    JavaScript,
    Css,
    Json,
    Toml,
    Markdown,
    Html,
    Python,
    Php,
    Go,
    Ruby,
    Shell,
    Swift,
    Typst,
}

impl LanguageId {
    /// Detect language from file extension
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_lowercase().as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" | "mts" | "cts" => Some(Self::TypeScript),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "css" | "scss" | "sass" | "less" => Some(Self::Css),
            "json" | "jsonc" => Some(Self::Json),
            "toml" => Some(Self::Toml),
            "md" | "markdown" => Some(Self::Markdown),
            "html" | "htm" => Some(Self::Html),
            "py" | "pyi" | "pyw" => Some(Self::Python),
            "php" => Some(Self::Php),
            "go" => Some(Self::Go),
            "rb" | "rake" | "gemspec" | "ru" | "podspec" => Some(Self::Ruby),
            "sh" | "bash" | "zsh" | "ksh" | "bats" | "ebuild" | "eclass" => Some(Self::Shell),
            "swift" => Some(Self::Swift),
            "typ" | "typst" => Some(Self::Typst),
            _ => None,
        }
    }

    /// Detect language from file path
    pub fn from_path(path: &Path) -> Option<Self> {
        if crate::syntax::is_shell_path(path) {
            return Some(Self::Shell);
        }

        if Self::is_ruby_path(path) {
            return Some(Self::Ruby);
        }

        path.extension()
            .and_then(|ext| ext.to_str())
            .and_then(Self::from_extension)
    }

    pub fn from_path_and_first_line(path: &Path, first_line: Option<&str>) -> Option<Self> {
        Self::from_path(path).or_else(|| {
            first_line
                .filter(|line| crate::syntax::shebang_is_shell(line))
                .map(|_| Self::Shell)
        })
    }

    fn is_ruby_path(path: &Path) -> bool {
        matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some(
                "Appraisals"
                    | "Berksfile"
                    | "Brewfile"
                    | "Capfile"
                    | "Cheffile"
                    | "Fastfile"
                    | "Gemfile"
                    | "Guardfile"
                    | "Podfile"
                    | "Rakefile"
                    | "Thorfile"
                    | "Vagrantfile"
            )
        )
    }

    /// Get the LSP language identifier string
    pub fn as_lsp_id(&self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
            Self::Css => "css",
            Self::Json => "json",
            Self::Toml => "toml",
            Self::Markdown => "markdown",
            Self::Html => "html",
            Self::Python => "python",
            Self::Php => "php",
            Self::Go => "go",
            Self::Ruby => "ruby",
            Self::Shell => "shellscript",
            Self::Swift => "swift",
            Self::Typst => "typst",
        }
    }

    /// Name for messages the user reads
    fn display_name(&self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::TypeScript => "TypeScript",
            Self::JavaScript => "JavaScript",
            Self::Css => "CSS",
            Self::Json => "JSON",
            Self::Toml => "TOML",
            Self::Markdown => "Markdown",
            Self::Html => "HTML",
            Self::Python => "Python",
            Self::Php => "PHP",
            Self::Go => "Go",
            Self::Ruby => "Ruby",
            Self::Shell => "Shell",
            Self::Swift => "Swift",
            Self::Typst => "Typst",
        }
    }
}

/// State for a single language server
struct LspInstance {
    manager: LspManager,
    /// The command that was started, which can be the config's fallback
    command: String,
    started_at: Instant,
    ready: bool,
    /// Analysis readiness reported via `experimental/serverStatus`:
    /// `None`  — server doesn't report status; treat as ready once initialized.
    /// `Some(false)` — initialized but still indexing/analyzing.
    /// `Some(true)`  — quiescent; requests can be answered reliably.
    analysis_ready: Option<bool>,
    last_error: Option<String>,
    progress: Option<LspProgressState>,
    current_file: Option<PathBuf>,
    document_versions: HashMap<PathBuf, i32>,
    /// Version of the last diagnostics report shown for each open document.
    diagnostics_versions: HashMap<PathBuf, i32>,
}

impl LspInstance {
    /// Whether a report for `version` may replace the diagnostics on screen.
    /// Only a report older than the one already shown is refused. Comparing
    /// with the version last sent instead would hide every report from a slow
    /// server while the user types.
    fn accept_diagnostics_version(&mut self, uri: &str, version: i32) -> bool {
        let Some(path) = uri_to_path(uri) else {
            return true;
        };
        // Versions restart at 1 on every open. A version that was not sent yet
        // belongs to an earlier open, so remembering it would block new reports.
        if self
            .document_versions
            .get(&path)
            .is_none_or(|sent| version > *sent)
        {
            return true;
        }
        let shown = self.diagnostics_versions.entry(path).or_insert(version);
        if version < *shown {
            return false;
        }
        *shown = version;
        true
    }
}

struct LspProgressState {
    label: String,
    started_at: Instant,
}

type StartServerFn = fn(&str, &[String], PathBuf, Option<LspManager>) -> anyhow::Result<LspManager>;

/// Manages multiple language servers
pub struct MultiLspManager {
    /// Active language server instances
    instances: HashMap<LanguageId, LspInstance>,
    /// Server configurations
    configs: HashMap<LanguageId, LspServerConfig>,
    /// Workspace root for all servers
    workspace_root: PathBuf,
    /// Shebang-detected languages for extensionless files (cleared on did_close)
    shebang_languages: HashMap<PathBuf, LanguageId>,
    /// Notices waiting for the next poll
    pending_notices: Vec<(LanguageId, LspNotification)>,
    /// Languages whose fallback notice was already given this session
    fallback_noticed: HashSet<LanguageId>,
    /// Whether a command is installed, and how to start one. Fields so tests
    /// depend on neither PATH nor real servers.
    command_available: fn(&str) -> bool,
    start: StartServerFn,
}

impl MultiLspManager {
    pub fn language_for_path(&self, path: &Path) -> Option<LanguageId> {
        self.language_for_path_and_first_line(path, None)
    }

    pub fn language_for_path_and_first_line(
        &self,
        path: &Path,
        first_line: Option<&str>,
    ) -> Option<LanguageId> {
        if let Some(lang) = LanguageId::from_path_and_first_line(path, first_line) {
            return Some(lang);
        }

        if let Some(lang) = self.shebang_languages.get(path) {
            return Some(*lang);
        }

        let ext = path.extension().and_then(|ext| ext.to_str())?;

        [
            LanguageId::Rust,
            LanguageId::TypeScript,
            LanguageId::JavaScript,
            LanguageId::Css,
            LanguageId::Json,
            LanguageId::Toml,
            LanguageId::Markdown,
            LanguageId::Html,
            LanguageId::Python,
            LanguageId::Php,
            LanguageId::Go,
            LanguageId::Ruby,
            LanguageId::Shell,
            LanguageId::Swift,
            LanguageId::Typst,
        ]
        .into_iter()
        .find(|lang| {
            self.configs
                .get(lang)
                .map(|config| {
                    config
                        .file_extensions
                        .iter()
                        .any(|configured| configured.eq_ignore_ascii_case(ext))
                })
                .unwrap_or(false)
        })
    }

    fn remember_shebang_language(&mut self, path: &Path, first_line: Option<&str>) {
        if LanguageId::from_path(path).is_some() {
            return;
        }
        if first_line.is_some_and(crate::syntax::shebang_is_shell) {
            self.shebang_languages
                .insert(path.to_path_buf(), LanguageId::Shell);
        }
    }

    fn resolve_server_root(&self, lang: LanguageId, file_path: Option<&Path>) -> PathBuf {
        let Some(path) = file_path else {
            return self.workspace_root.clone();
        };

        let Some(config) = self.configs.get(&lang) else {
            return self.workspace_root.clone();
        };

        if config.root_patterns.is_empty() {
            return self.workspace_root.clone();
        }

        let mut current = if path.is_dir() {
            Some(path.to_path_buf())
        } else {
            path.parent().map(Path::to_path_buf)
        };

        while let Some(dir) = current {
            let is_root = config
                .root_patterns
                .iter()
                .filter(|marker| !marker.trim().is_empty())
                .any(|marker| dir.join(marker).exists());
            if is_root {
                return dir;
            }
            current = dir.parent().map(Path::to_path_buf);
        }

        self.workspace_root.clone()
    }

    fn is_fatal_error(message: &str) -> bool {
        let msg = message.to_ascii_lowercase();
        msg.contains("failed to start lsp server")
            || msg.contains("failed to get lsp server stdout")
            || msg.contains("failed to initialize lsp")
            || msg.contains("broken pipe")
            || msg.contains("connection reset")
            || msg.contains("transport is closing")
            || msg.contains("channel closed")
    }

    fn should_surface_error(message: &str) -> bool {
        let msg = message.to_ascii_lowercase();
        !msg.contains("lsp error (-32801)") && !msg.contains("lsp error (-32802)")
    }

    fn command_name(command: &str) -> &str {
        Path::new(command)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(command)
    }

    fn install_hint_for_command(command: &str) -> Option<&'static str> {
        crate::tool_installer::install_command_for(command)
    }

    fn fallback_notice(lang: LanguageId, fallback: &str, default: &str) -> String {
        let mut notice = format!(
            "Using {fallback} for {}. The default is now {default}.",
            lang.display_name()
        );
        if let Some(hint) = Self::install_hint_for_command(default) {
            notice.push_str(&format!(" Install: {hint}"));
        }
        notice
    }

    fn is_missing_command_error(message: &str) -> bool {
        let msg = message.to_ascii_lowercase();
        msg.contains("no such file or directory")
            || msg.contains("os error 2")
            || msg.contains("not found")
    }

    fn format_error_for_display(command: &str, message: &str) -> String {
        let command_name = Self::command_name(command);
        if Self::is_missing_command_error(message) {
            if let Some(hint) = Self::install_hint_for_command(command_name) {
                return format!("{command_name} not found. Install: {hint}");
            }
            return format!("{command_name} not found. Add it to PATH or update config.toml");
        }

        // Lead with what happened in plain words; the transport's own
        // wording ("Failed to initialize LSP: ...") stays as the reason.
        let message = message.trim();
        for prefix in ["Failed to initialize LSP:", "Failed to start LSP server:"] {
            if let Some(reason) = message.strip_prefix(prefix) {
                let reason = reason.trim().trim_end_matches(':').trim();
                return if reason.is_empty() {
                    format!("{command_name} didn't start")
                } else {
                    format!("{command_name} didn't start: {reason}")
                };
            }
        }
        if message.contains("channel closed") {
            return format!("{command_name} stopped unexpectedly");
        }
        format!("{command_name}: {message}")
    }

    fn format_progress_for_display(
        title: &str,
        message: &Option<String>,
        percentage: Option<u64>,
    ) -> String {
        let mut label = message
            .as_deref()
            .filter(|message| !message.trim().is_empty())
            .map(Self::compact_progress_message)
            .unwrap_or_else(|| Self::compact_progress_message(title));
        if let Some(percentage) = percentage {
            label = format!("{label} {percentage}%");
        }
        label
    }

    fn compact_progress_message(message: &str) -> String {
        let message = message.trim();
        if let Some((count, path)) = message.split_once(':') {
            let count = count.trim();
            if Self::looks_like_progress_count(count) && Path::new(path.trim()).is_absolute() {
                return format!("{count} files");
            }
        }

        Self::truncate_status_text(message, 48)
    }

    fn looks_like_progress_count(text: &str) -> bool {
        let Some((current, total)) = text.split_once('/') else {
            return false;
        };

        !current.is_empty()
            && !total.is_empty()
            && current.chars().all(|ch| ch.is_ascii_digit())
            && total.chars().all(|ch| ch.is_ascii_digit())
    }

    fn truncate_status_text(text: &str, max_chars: usize) -> String {
        let mut chars = text.chars();
        let mut truncated = String::new();
        for _ in 0..max_chars {
            let Some(ch) = chars.next() else {
                return text.to_string();
            };
            truncated.push(ch);
        }

        if chars.next().is_some() {
            truncated.push_str("...");
        }
        truncated
    }

    fn should_clear_progress(done: bool, percentage: Option<u64>) -> bool {
        done || percentage.map_or(false, |percentage| percentage >= 100)
    }

    fn should_show_progress(started_at: Instant, now: Instant) -> bool {
        now.duration_since(started_at) >= PROGRESS_DISPLAY_DELAY
    }

    /// Statusline label once the handshake is done: "ready" when the server is
    /// quiescent, "indexing…" while it is still analyzing (rust-analyzer reports
    /// this via `experimental/serverStatus`).
    fn lifecycle_label(server_name: &str, lang: LanguageId, indexing: bool) -> String {
        if indexing {
            format!("LSP: {} indexing… ({})", server_name, lang.as_lsp_id())
        } else {
            format!("LSP: {} ready ({})", server_name, lang.as_lsp_id())
        }
    }

    /// Create a new multi-LSP manager with the given configurations
    pub fn new(
        workspace_root: PathBuf,
        rust_config: LspServerConfig,
        typescript_config: LspServerConfig,
        javascript_config: LspServerConfig,
        css_config: LspServerConfig,
        json_config: LspServerConfig,
        toml_config: LspServerConfig,
        markdown_config: LspServerConfig,
        html_config: LspServerConfig,
        python_config: LspServerConfig,
        php_config: LspServerConfig,
        go_config: LspServerConfig,
        ruby_config: LspServerConfig,
        shell_config: LspServerConfig,
        swift_config: LspServerConfig,
        typst_config: LspServerConfig,
    ) -> Self {
        let mut configs = HashMap::new();
        configs.insert(LanguageId::Rust, rust_config);
        configs.insert(LanguageId::TypeScript, typescript_config);
        configs.insert(LanguageId::JavaScript, javascript_config);
        configs.insert(LanguageId::Css, css_config);
        configs.insert(LanguageId::Json, json_config);
        configs.insert(LanguageId::Toml, toml_config);
        configs.insert(LanguageId::Markdown, markdown_config);
        configs.insert(LanguageId::Html, html_config);
        configs.insert(LanguageId::Python, python_config);
        configs.insert(LanguageId::Php, php_config);
        configs.insert(LanguageId::Go, go_config);
        configs.insert(LanguageId::Ruby, ruby_config);
        configs.insert(LanguageId::Shell, shell_config);
        configs.insert(LanguageId::Swift, swift_config);
        configs.insert(LanguageId::Typst, typst_config);

        Self {
            instances: HashMap::new(),
            configs,
            workspace_root,
            shebang_languages: HashMap::new(),
            pending_notices: Vec::new(),
            fallback_noticed: HashSet::new(),
            command_available: crate::command_resolver::command_available,
            start: LspManager::start_after,
        }
    }

    /// Start a language server for the given language (if not already running)
    pub fn ensure_server_for_language(&mut self, lang: LanguageId) -> anyhow::Result<bool> {
        self.ensure_server_for_language_with_file(lang, None)
    }

    fn ensure_server_for_language_with_file(
        &mut self,
        lang: LanguageId,
        file_path: Option<&Path>,
    ) -> anyhow::Result<bool> {
        // Already running?
        if self.instances.contains_key(&lang) {
            return Ok(false);
        }

        self.start_server(lang, file_path)
    }

    /// Explicitly replace just this file's server, including a failed instance.
    pub fn restart_server_for_file(&mut self, path: &Path) -> anyhow::Result<bool> {
        let Some(lang) = self.language_for_path(path) else {
            return Ok(false);
        };
        // Don't queue another worker while the previous one can still be shutting
        // down. A silent server must remain restartable even if it never initializes.
        if self.instances.get(&lang).is_some_and(|instance| {
            !instance.ready
                && instance.last_error.is_none()
                && instance.started_at.elapsed() < super::SHUTDOWN_TIMEOUT
        }) {
            return Ok(false);
        }
        self.start_server(lang, Some(path))
    }

    fn start_server(&mut self, lang: LanguageId, file_path: Option<&Path>) -> anyhow::Result<bool> {
        // Get config data without holding the borrow across server startup.
        let (command, args, fallback_notice) = {
            let config = self
                .configs
                .get(&lang)
                .ok_or_else(|| anyhow::anyhow!("No config for language {:?}", lang))?;
            if !config.enabled {
                return Ok(false);
            }
            let command = config.effective_command();
            match config.fallback_in_use(self.command_available) {
                Some((fallback, args)) => (
                    fallback.to_string(),
                    args.iter().map(|arg| arg.to_string()).collect(),
                    Some(Self::fallback_notice(lang, fallback, command)),
                ),
                None => (command.to_string(), config.effective_args(), None),
            }
        };

        let root_path = self.resolve_server_root(lang, file_path);

        let previous = self
            .instances
            .remove(&lang)
            .map(|instance| instance.manager);
        match (self.start)(&command, &args, root_path, previous) {
            Ok(manager) => {
                if let Some(message) = fallback_notice {
                    if self.fallback_noticed.insert(lang) {
                        self.pending_notices
                            .push((lang, LspNotification::Notice { message }));
                    }
                }
                self.instances.insert(
                    lang,
                    LspInstance {
                        manager,
                        command,
                        started_at: Instant::now(),
                        ready: false,
                        analysis_ready: None,
                        last_error: None,
                        progress: None,
                        current_file: None,
                        document_versions: HashMap::new(),
                        diagnostics_versions: HashMap::new(),
                    },
                );
                Ok(true)
            }
            Err(e) => Err(e),
        }
    }

    /// Start a server for a file if needed
    pub fn ensure_server_for_file(&mut self, path: &Path) -> anyhow::Result<Option<LanguageId>> {
        self.ensure_server_for_file_with_first_line(path, None)
    }

    pub fn ensure_server_for_file_with_first_line(
        &mut self,
        path: &Path,
        first_line: Option<&str>,
    ) -> anyhow::Result<Option<LanguageId>> {
        self.remember_shebang_language(path, first_line);
        if let Some(lang) = self.language_for_path_and_first_line(path, first_line) {
            let Some(config) = self.configs.get(&lang) else {
                return Ok(None);
            };
            if !config.enabled {
                return Ok(None);
            }
            self.ensure_server_for_language_with_file(lang, Some(path))?;
            Ok(Some(lang))
        } else {
            Ok(None)
        }
    }

    /// Check if a server is ready for the given language
    pub fn is_ready(&self, lang: LanguageId) -> bool {
        self.instances.get(&lang).map_or(false, |i| i.ready)
    }

    /// Whether a server was started for this file's language, ready or not.
    /// A missing or disabled server never gets an instance.
    pub fn has_server_for_file(&self, path: &Path, first_line: Option<&str>) -> bool {
        self.language_for_path_and_first_line(path, first_line)
            .is_some_and(|lang| self.instances.contains_key(&lang))
    }

    /// Check if any server is ready for the given file
    pub fn is_ready_for_file(&self, path: &Path) -> bool {
        self.language_for_path(path)
            .map_or(false, |lang| self.is_ready(lang))
    }

    /// Get a mutable reference to the instance for a language
    fn get_instance_mut(&mut self, lang: LanguageId) -> Option<&mut LspInstance> {
        self.instances.get_mut(&lang)
    }

    /// Poll all servers for notifications
    pub fn poll_notifications(&mut self) -> Vec<(LanguageId, LspNotification)> {
        self.poll_notifications_limited(None)
    }

    /// Poll all servers for notifications, optionally limiting total work.
    ///
    /// The editor uses a small limit while keyboard input is active so LSP progress
    /// and hover responses keep moving without draining a large notification burst.
    pub fn poll_notifications_limited(
        &mut self,
        limit: Option<usize>,
    ) -> Vec<(LanguageId, LspNotification)> {
        let mut notifications = std::mem::take(&mut self.pending_notices);

        for (&lang, instance) in &mut self.instances {
            if limit.map_or(false, |limit| notifications.len() >= limit) {
                break;
            }

            while let Some(notification) = instance.manager.try_recv() {
                // Update ready state
                if let LspNotification::Initialized = &notification {
                    instance.ready = true;
                    instance.last_error = None;
                    // Handshake done, but analysis hasn't started yet. Wait for a
                    // serverStatus notification (if the server sends them) before
                    // reporting "ready" rather than "indexing".
                    instance.analysis_ready = None;
                }
                if let LspNotification::ServerStatus { quiescent, .. } = &notification {
                    instance.analysis_ready = Some(*quiescent);
                }
                if let LspNotification::Progress {
                    title,
                    message,
                    percentage,
                    done,
                } = &notification
                {
                    if Self::should_clear_progress(*done, *percentage) {
                        instance.progress = None;
                    } else {
                        let label = Self::format_progress_for_display(title, message, *percentage);
                        if let Some(progress) = &mut instance.progress {
                            progress.label = label;
                        } else {
                            instance.progress = Some(LspProgressState {
                                label,
                                started_at: Instant::now(),
                            });
                        }
                    }
                }
                if let LspNotification::Diagnostics {
                    uri,
                    version: Some(version),
                    ..
                } = &notification
                {
                    if !instance.accept_diagnostics_version(uri, *version) {
                        continue;
                    }
                }
                if let LspNotification::Error { message } = &notification {
                    // Not all LSP "error" notifications are fatal (for example stderr logs).
                    // Keep the server ready unless we detect a transport/startup failure.
                    if !Self::should_surface_error(message) {
                        continue;
                    }
                    if Self::is_fatal_error(message) {
                        instance.ready = false;
                        instance.analysis_ready = None;
                        instance.last_error =
                            Some(Self::format_error_for_display(&instance.command, message));
                    }
                }
                notifications.push((lang, notification));

                if limit.map_or(false, |limit| notifications.len() >= limit) {
                    break;
                }
            }
        }

        notifications
    }

    /// Send did_open notification to appropriate server
    pub fn did_open(&mut self, path: &PathBuf, text: &str) -> anyhow::Result<()> {
        let first_line = text.lines().next();
        self.remember_shebang_language(path, first_line);
        let lang = self
            .language_for_path_and_first_line(path, first_line)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance.document_versions.insert(path.clone(), 1);
                instance.diagnostics_versions.remove(path);
                instance.manager.did_open(path, text)?;
                instance.current_file = Some(path.clone());
            }
        }
        Ok(())
    }

    /// Send did_change notification to appropriate server
    pub fn did_change(&mut self, path: &PathBuf, text: &str) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                let version = instance.document_versions.entry(path.clone()).or_insert(1);
                *version += 1;
                instance.manager.did_change(path, *version, text)?;
            }
        }
        Ok(())
    }

    /// Send did_save to the server that has this document open. didSave is
    /// only valid for an open document, and Nevi keeps just the current buffer
    /// open, so writes of hidden buffers (`:wa`) are not reported.
    pub fn did_save(&mut self, path: &PathBuf) -> anyhow::Result<()> {
        let Some(lang) = self.language_for_path(path) else {
            return Ok(());
        };
        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready && instance.document_versions.contains_key(path) {
                instance.manager.did_save(path)?;
            }
        }
        Ok(())
    }

    /// Send did_close notification to appropriate server
    pub fn did_close(&mut self, path: &PathBuf) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance.manager.did_close(path)?;
                instance.document_versions.remove(path);
                instance.diagnostics_versions.remove(path);
                if instance.current_file.as_ref() == Some(path) {
                    instance.current_file = None;
                }
            }
        }
        self.shebang_languages.remove(path);
        Ok(())
    }

    /// Request completions for a file
    pub fn completion(
        &mut self,
        path: &PathBuf,
        line: u32,
        character: u32,
        buffer_version: u64,
    ) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance
                    .manager
                    .completion(path, line, character, buffer_version)?;
            }
        }
        Ok(())
    }

    /// Resolve a completion item to get full documentation
    pub fn completion_resolve(
        &mut self,
        path: &PathBuf,
        item: serde_json::Value,
        item_id: u64,
        label: String,
    ) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance.manager.completion_resolve(item, item_id, label)?;
            }
        }
        Ok(())
    }

    /// Request hover information for a file
    pub fn hover(
        &mut self,
        path: &PathBuf,
        line: u32,
        character: u32,
        buffer_version: u64,
    ) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance
                    .manager
                    .hover(path, line, character, buffer_version)?;
            }
        }
        Ok(())
    }

    /// Request go-to-definition for a file
    pub fn goto_definition(
        &mut self,
        path: &PathBuf,
        line: u32,
        character: u32,
    ) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance.manager.goto_definition(path, line, character)?;
            }
        }
        Ok(())
    }

    /// Request go-to-declaration for a file
    pub fn goto_declaration(
        &mut self,
        path: &PathBuf,
        line: u32,
        character: u32,
    ) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance.manager.goto_declaration(path, line, character)?;
            }
        }
        Ok(())
    }

    /// Request go-to-implementation for a file
    pub fn goto_implementation(
        &mut self,
        path: &PathBuf,
        line: u32,
        character: u32,
    ) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance
                    .manager
                    .goto_implementation(path, line, character)?;
            }
        }
        Ok(())
    }

    /// Request references for a symbol
    pub fn references(&mut self, path: &PathBuf, line: u32, character: u32) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance.manager.references(path, line, character)?;
            }
        }
        Ok(())
    }

    /// Request signature help
    pub fn signature_help(
        &mut self,
        path: &PathBuf,
        line: u32,
        character: u32,
    ) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance.manager.signature_help(path, line, character)?;
            }
        }
        Ok(())
    }

    /// Request document formatting
    pub fn formatting(
        &mut self,
        path: &PathBuf,
        tab_size: u32,
        buffer_version: u64,
        token: u64,
    ) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;
        let instance = self
            .get_instance_mut(lang)
            .filter(|i| i.ready)
            .ok_or_else(|| anyhow::anyhow!("LSP not available"))?;
        instance
            .manager
            .formatting(path, tab_size, buffer_version, token)
    }

    /// Open a hidden formatting target without changing current-file ownership.
    /// Returns whether the caller owns a temporary open and must close it.
    pub fn open_format_target(&mut self, path: &PathBuf, text: &str) -> anyhow::Result<bool> {
        self.remember_shebang_language(path, text.lines().next());
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language"))?;
        let instance = self
            .get_instance_mut(lang)
            .filter(|i| i.ready)
            .ok_or_else(|| anyhow::anyhow!("LSP not available"))?;
        if let Some(version) = instance.document_versions.get_mut(path) {
            *version += 1;
            instance.manager.did_change(path, *version, text)?;
            Ok(false)
        } else {
            instance.manager.did_open(path, text)?;
            instance.document_versions.insert(path.clone(), 1);
            instance.diagnostics_versions.remove(path);
            Ok(true)
        }
    }

    /// Request code actions
    pub fn code_action(
        &mut self,
        path: &PathBuf,
        start_line: u32,
        start_character: u32,
        end_line: u32,
        end_character: u32,
        buffer_version: u64,
        diagnostics: Vec<crate::lsp::types::Diagnostic>,
    ) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance.manager.code_action(
                    path,
                    start_line,
                    start_character,
                    end_line,
                    end_character,
                    buffer_version,
                    diagnostics,
                )?;
            }
        }
        Ok(())
    }

    /// Ask what the rename prompt should start with
    pub fn prepare_rename(
        &mut self,
        path: &PathBuf,
        line: u32,
        character: u32,
        buffer_version: u64,
    ) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance
                    .manager
                    .prepare_rename(path, line, character, buffer_version)?;
            }
        }
        Ok(())
    }

    /// Request rename
    pub fn rename(
        &mut self,
        path: &PathBuf,
        line: u32,
        character: u32,
        new_name: String,
        buffer_version: u64,
    ) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance
                    .manager
                    .rename(path, line, character, new_name, buffer_version)?;
            }
        }
        Ok(())
    }

    /// Run the command of a picked code action on the server of its file
    pub fn execute_command(
        &mut self,
        path: &PathBuf,
        command: ServerCommand,
        buffer_id: u64,
        buffer_version: u64,
    ) -> anyhow::Result<()> {
        let lang = self
            .language_for_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unknown language for {:?}", path))?;

        if let Some(instance) = self.get_instance_mut(lang) {
            if instance.ready {
                instance
                    .manager
                    .execute_command(command, buffer_id, buffer_version)?;
            }
        }
        Ok(())
    }

    /// Answer a `workspace/applyEdit` request of this server
    pub fn apply_edit_result(
        &mut self,
        lang: LanguageId,
        id: JsonRpcId,
        request_uri: String,
        applied_version: Option<u64>,
        failure: Option<String>,
    ) -> anyhow::Result<()> {
        if let Some(instance) = self.get_instance_mut(lang) {
            instance
                .manager
                .apply_edit_result(id, request_uri, applied_version, failure)?;
        }
        Ok(())
    }

    /// Whether `version` is the last text this server was sent for the file
    pub fn has_document_version(&self, lang: LanguageId, path: &Path, version: i32) -> bool {
        self.instances
            .get(&lang)
            .is_some_and(|instance| instance.document_versions.get(path) == Some(&version))
    }

    /// Shutdown all servers
    pub fn shutdown(&mut self) {
        for (_, instance) in &mut self.instances {
            instance.manager.shutdown();
        }
        self.instances.clear();
    }

    /// Get status string for display
    pub fn status(&self, path: Option<&Path>) -> String {
        self.status_and_lifecycle(path).1
    }

    /// Status text plus the lifecycle state the statusline glyph follows.
    /// Both come out of the same branches so the glyph can never disagree
    /// with the text: `Error` only for a fatal per-server failure (stderr
    /// noise and request errors never set `last_error`), `Starting` while the
    /// server is spawning, indexing, or showing progress, `Stopped` when the
    /// buffer has no server at all.
    pub fn status_and_lifecycle(&self, path: Option<&Path>) -> (LspStatus, String) {
        if let Some(p) = path {
            if let Some(lang) = self.language_for_path(p) {
                if let Some(instance) = self.instances.get(&lang) {
                    let server_name = &instance.command;

                    // `ready` (handshake) gates requests; `analysis_ready == Some(false)`
                    // means the server is up but still indexing, so don't claim "ready".
                    let indexing = instance.analysis_ready == Some(false);
                    let ready_state = if indexing {
                        LspStatus::Starting
                    } else {
                        LspStatus::Ready
                    };

                    if let Some(error) = &instance.last_error {
                        return (LspStatus::Error, format!("LSP: {error}"));
                    } else if let Some(progress) = &instance.progress {
                        if Self::should_show_progress(progress.started_at, Instant::now()) {
                            return (
                                LspStatus::Starting,
                                format!(
                                    "LSP: {} loading: {} ({})",
                                    server_name,
                                    progress.label,
                                    lang.as_lsp_id()
                                ),
                            );
                        }
                    }

                    if instance.ready {
                        return (
                            ready_state,
                            Self::lifecycle_label(server_name, lang, indexing),
                        );
                    }

                    return (
                        LspStatus::Starting,
                        format!("LSP: starting {} ({})...", server_name, lang.as_lsp_id()),
                    );
                } else {
                    // Check if config exists and is enabled
                    if let Some(config) = self.configs.get(&lang) {
                        if config.enabled {
                            return (
                                LspStatus::Stopped,
                                format!(
                                    "LSP: {} not started ({})",
                                    config.effective_command(),
                                    lang.as_lsp_id()
                                ),
                            );
                        } else {
                            return (
                                LspStatus::Stopped,
                                format!("LSP: {} (disabled)", lang.as_lsp_id()),
                            );
                        }
                    }
                }
            }
        }

        // Count active servers
        let active = self.instances.len();
        let ready = self.instances.values().filter(|i| i.ready).count();
        let text = if active > 0 {
            format!("LSP: {}/{} servers", ready, active)
        } else {
            "LSP: (no server)".to_string()
        };
        (LspStatus::Stopped, text)
    }

    pub fn user_facing_error(&self, lang: LanguageId, message: &str) -> String {
        let running = self.instances.get(&lang).map(|i| i.command.as_str());
        let configured = || self.configs.get(&lang).map(|c| c.effective_command());
        let command = running.or_else(configured).unwrap_or(lang.as_lsp_id());
        Self::format_error_for_display(command, message)
    }
}

impl Drop for MultiLspManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_manager(workspace_root: PathBuf) -> MultiLspManager {
        make_manager_with(workspace_root, crate::config::LspServers::default())
    }

    fn make_manager_with(
        workspace_root: PathBuf,
        servers: crate::config::LspServers,
    ) -> MultiLspManager {
        MultiLspManager::new(
            workspace_root,
            servers.rust,
            servers.typescript,
            servers.javascript,
            servers.css,
            servers.json,
            servers.toml,
            servers.markdown,
            servers.html,
            servers.python,
            servers.php,
            servers.go,
            servers.ruby,
            servers.shell,
            servers.swift,
            servers.typst,
        )
    }

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        std::env::temp_dir().join(format!("{}_{}_{}", prefix, std::process::id(), nanos))
    }

    fn manager_with_rust_notifications(notifications: Vec<LspNotification>) -> MultiLspManager {
        let mut manager = make_manager(PathBuf::from("/tmp/nevi_lsp_test"));
        let (request_tx, _request_rx) = mpsc::channel::<crate::lsp::LspRequest>();
        let (notification_tx, notification_rx) = mpsc::channel();

        for notification in notifications {
            notification_tx
                .send(notification)
                .expect("queue notification");
        }
        drop(notification_tx);

        manager.instances.insert(
            LanguageId::Rust,
            LspInstance {
                manager: LspManager {
                    request_tx,
                    notification_rx,
                    thread_handle: None,
                    status: crate::lsp::LspStatus::Ready,
                },
                command: "rust-analyzer".to_string(),
                started_at: Instant::now(),
                ready: true,
                analysis_ready: Some(true),
                last_error: None,
                progress: None,
                current_file: None,
                document_versions: HashMap::new(),
                diagnostics_versions: HashMap::new(),
            },
        );
        manager
    }

    #[test]
    fn hidden_format_targets_use_per_path_versions_and_temporary_opens() {
        let mut manager = manager_with_rust_notifications(vec![]);
        let (tx, rx) = mpsc::channel();
        manager
            .instances
            .get_mut(&LanguageId::Rust)
            .unwrap()
            .manager
            .request_tx = tx;
        let a = PathBuf::from("/tmp/a.rs");
        let b = PathBuf::from("/tmp/b.rs");
        manager.did_open(&a, "active").unwrap();
        assert!(manager.open_format_target(&b, "hidden").unwrap());
        manager.did_change(&a, "active2").unwrap();
        manager.did_change(&b, "hidden2").unwrap();
        manager.did_change(&a, "active3").unwrap();
        manager.formatting(&b, 4, 12, 99).unwrap();
        manager.did_close(&b).unwrap();
        assert_eq!(
            manager.instances[&LanguageId::Rust].current_file,
            Some(a.clone())
        );
        let messages: Vec<_> = rx.try_iter().collect();
        use crate::lsp::LspRequest as R;
        assert!(matches!(&messages[0],R::DidOpen{uri,version:1,..} if uri.ends_with("a.rs")));
        assert!(matches!(&messages[1],R::DidOpen{uri,version:1,..} if uri.ends_with("b.rs")));
        assert!(matches!(&messages[2], R::DidChange { version: 2, .. }));
        assert!(matches!(&messages[3], R::DidChange { version: 2, .. }));
        assert!(matches!(&messages[4], R::DidChange { version: 3, .. }));
        assert!(matches!(
            &messages[5],
            R::Formatting {
                token: 99,
                buffer_version: 12,
                ..
            }
        ));
        assert!(matches!(&messages[6],R::DidClose{uri} if uri.ends_with("b.rs")));
        manager.did_close(&a).unwrap();
        manager.did_open(&b, "now current").unwrap();
        assert_eq!(
            manager.instances[&LanguageId::Rust].current_file,
            Some(b.clone())
        );
        manager.instances.get_mut(&LanguageId::Rust).unwrap().ready = false;
        assert!(manager.formatting(&b, 4, 12, 100).is_err());
    }

    #[test]
    fn did_save_only_reaches_documents_the_server_has_open() {
        let mut manager = manager_with_rust_notifications(vec![]);
        let (tx, rx) = mpsc::channel();
        manager
            .instances
            .get_mut(&LanguageId::Rust)
            .unwrap()
            .manager
            .request_tx = tx;
        let open = PathBuf::from("/tmp/a.rs");
        let hidden = PathBuf::from("/tmp/b.rs");
        manager.did_open(&open, "a").unwrap();
        manager.did_change(&open, "a2").unwrap();
        manager.did_save(&open).unwrap();
        manager.did_save(&hidden).unwrap();
        manager.did_save(&PathBuf::from("/tmp/notes.txt")).unwrap();
        manager.did_close(&open).unwrap();
        manager.did_save(&open).unwrap();

        use crate::lsp::LspRequest as R;
        let messages: Vec<_> = rx.try_iter().collect();
        assert_eq!(messages.len(), 4, "{messages:?}");
        assert!(matches!(&messages[1], R::DidChange { version: 2, .. }));
        assert!(matches!(&messages[2], R::DidSave { uri } if uri.ends_with("a.rs")));
        assert!(matches!(&messages[3], R::DidClose { .. }));
    }

    // Format-on-save writes silently when this is false, so a wrong `false`
    // would quietly turn off LSP formatting for every language.
    #[test]
    fn has_server_for_file_means_a_server_was_started() {
        let mut manager = manager_with_rust_notifications(vec![]);
        assert!(manager.has_server_for_file(Path::new("/tmp/a.rs"), None));
        // Still starting is a real server: the save should report the miss.
        manager.instances.get_mut(&LanguageId::Rust).unwrap().ready = false;
        assert!(manager.has_server_for_file(Path::new("/tmp/a.rs"), None));
        // A known language whose server never started, and an unknown file.
        assert!(!manager.has_server_for_file(Path::new("/tmp/a.ts"), None));
        assert!(!manager.has_server_for_file(Path::new("/tmp/notes.txt"), None));

        // An extensionless script is matched by its first line.
        let rust = manager.instances.remove(&LanguageId::Rust).unwrap();
        manager.instances.insert(LanguageId::Shell, rust);
        let script = Path::new("/tmp/build");
        assert!(manager.has_server_for_file(script, Some("#!/usr/bin/env bash")));
        assert!(!manager.has_server_for_file(script, None));
    }

    #[test]
    fn resolve_server_root_uses_language_root_markers() {
        let tmp = unique_temp_dir("nevi_lsp_root");
        let workspace_root = tmp.join("workspace");
        let project_root = workspace_root.join("project");
        let nested = project_root.join("src/bin");
        fs::create_dir_all(&nested).expect("create nested tree");
        fs::write(
            project_root.join("Cargo.toml"),
            "[package]\nname=\"x\"\nversion=\"0.1.0\"\n",
        )
        .expect("write cargo marker");

        let manager = make_manager(workspace_root.clone());
        let file_path = nested.join("main.rs");
        let resolved = manager.resolve_server_root(LanguageId::Rust, Some(file_path.as_path()));
        assert_eq!(resolved, project_root);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_server_root_falls_back_to_workspace_root() {
        let tmp = unique_temp_dir("nevi_lsp_root_fallback");
        let workspace_root = tmp.join("workspace");
        let nested = workspace_root.join("scratch/src");
        fs::create_dir_all(&nested).expect("create nested tree");

        let manager = make_manager(workspace_root.clone());
        let file_path = nested.join("main.rs");
        let resolved = manager.resolve_server_root(LanguageId::Rust, Some(file_path.as_path()));
        assert_eq!(resolved, workspace_root);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn fatal_error_detection_is_not_triggered_by_stderr_logs() {
        assert!(MultiLspManager::is_fatal_error(
            "Failed to start LSP server: No such file or directory"
        ));
        assert!(MultiLspManager::is_fatal_error(
            "Failed to send didChange: Broken pipe (os error 32)"
        ));
        assert!(!MultiLspManager::is_fatal_error(
            "LSP stderr: rust-analyzer: using proc-macro server"
        ));
    }

    #[test]
    fn benign_request_errors_are_not_user_facing() {
        assert!(!MultiLspManager::should_surface_error(
            "LSP error (-32801): content modified"
        ));
        assert!(!MultiLspManager::should_surface_error(
            "LSP error (-32802): request cancelled"
        ));
        assert!(!MultiLspManager::should_surface_error(
            "LSP error (-32802): RequestCancelled"
        ));
    }

    #[test]
    fn transport_and_startup_errors_remain_user_facing() {
        assert!(MultiLspManager::should_surface_error(
            "Failed to start LSP server: No such file or directory"
        ));
        assert!(MultiLspManager::should_surface_error(
            "Failed to send didChange: Broken pipe (os error 32)"
        ));
        assert!(MultiLspManager::should_surface_error(
            "LSP error (-32603): internal error"
        ));
    }

    #[test]
    fn late_diagnostics_for_an_older_version_are_ignored() {
        let mut manager = manager_with_rust_notifications(vec![]);
        let (tx, rx) = mpsc::channel();
        let instance = manager.instances.get_mut(&LanguageId::Rust).unwrap();
        instance.manager.notification_rx = rx;
        let (request_tx, _request_rx) = mpsc::channel();
        instance.manager.request_tx = request_tx;

        let path = std::env::temp_dir().join("nevi_late_diagnostics.rs");
        let uri = crate::lsp::path_to_uri(&path);
        let mut shown = |manager: &mut MultiLspManager, version: Option<i32>| {
            tx.send(LspNotification::Diagnostics {
                uri: uri.clone(),
                diagnostics: vec![],
                version,
            })
            .unwrap();
            manager.poll_notifications().len() == 1
        };

        manager.did_open(&path, "a").unwrap();
        manager.did_change(&path, "ab").unwrap();
        manager.did_change(&path, "abc").unwrap();

        // The server is one edit behind, and nothing newer is on screen yet.
        assert!(shown(&mut manager, Some(2)));
        assert!(!shown(&mut manager, Some(1)), "older than the one shown");
        assert!(shown(&mut manager, Some(2)), "same version");
        assert!(shown(&mut manager, Some(3)), "newer version");
        assert!(shown(&mut manager, None), "no version");
        assert!(!shown(&mut manager, Some(2)), "still older than version 3");

        // Reopening starts again at version 1, even if a report from before
        // the reopen arrives first.
        manager.did_close(&path).unwrap();
        manager.did_open(&path, "abc").unwrap();
        assert!(shown(&mut manager, Some(3)));
        assert!(shown(&mut manager, Some(1)));
    }

    #[test]
    fn poll_notifications_drops_benign_request_errors() {
        let mut manager = manager_with_rust_notifications(vec![
            LspNotification::Error {
                message: "LSP error (-32802): request cancelled".to_string(),
            },
            LspNotification::Error {
                message: "LSP error (-32603): internal error".to_string(),
            },
        ]);

        let notifications = manager.poll_notifications();

        assert_eq!(notifications.len(), 1);
        assert_eq!(notifications[0].0, LanguageId::Rust);
        assert!(matches!(
            &notifications[0].1,
            LspNotification::Error { message }
                if message == "LSP error (-32603): internal error"
        ));
    }

    #[test]
    fn status_names_configured_server_before_startup() {
        let tmp = unique_temp_dir("nevi_lsp_status");
        let workspace_root = tmp.join("workspace");
        fs::create_dir_all(&workspace_root).expect("create workspace");

        let manager = make_manager(workspace_root);
        assert_eq!(
            manager.status(Some(Path::new("src/main.rs"))),
            "LSP: rust-analyzer not started (rust)"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn go_extension_routes_to_go_language_server() {
        let tmp = unique_temp_dir("nevi_lsp_go_route");
        let workspace_root = tmp.join("workspace");
        fs::create_dir_all(&workspace_root).expect("create workspace");

        let manager = make_manager(workspace_root);

        assert_eq!(LanguageId::from_extension("go"), Some(LanguageId::Go));
        assert_eq!(LanguageId::Go.as_lsp_id(), "go");
        assert_eq!(
            manager.language_for_path(Path::new("cmd/nevi/main.go")),
            Some(LanguageId::Go)
        );
        assert_eq!(
            manager.status(Some(Path::new("cmd/nevi/main.go"))),
            "LSP: gopls not started (go)"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ruby_paths_route_to_ruby_language_server() {
        let tmp = unique_temp_dir("nevi_lsp_ruby_route");
        let workspace_root = tmp.join("workspace");
        fs::create_dir_all(&workspace_root).expect("create workspace");

        let manager = make_manager(workspace_root);

        assert_eq!(LanguageId::from_extension("rb"), Some(LanguageId::Ruby));
        assert_eq!(
            LanguageId::from_path(Path::new("Gemfile")),
            Some(LanguageId::Ruby)
        );
        assert_eq!(LanguageId::Ruby.as_lsp_id(), "ruby");
        assert_eq!(
            manager.language_for_path(Path::new("app/models/user.rb")),
            Some(LanguageId::Ruby)
        );
        assert_eq!(
            manager.language_for_path(Path::new("Gemfile")),
            Some(LanguageId::Ruby)
        );
        assert_eq!(
            manager.status(Some(Path::new("app/models/user.rb"))),
            "LSP: ruby-lsp not started (ruby)"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn shell_paths_route_to_bash_language_server() {
        let tmp = unique_temp_dir("nevi_lsp_shell_route");
        let workspace_root = tmp.join("workspace");
        fs::create_dir_all(&workspace_root).expect("create workspace");

        let mut manager = make_manager(workspace_root);

        assert_eq!(LanguageId::from_extension("sh"), Some(LanguageId::Shell));
        assert_eq!(LanguageId::from_extension("zsh"), Some(LanguageId::Shell));
        assert_eq!(
            LanguageId::from_path(Path::new(".zshrc")),
            Some(LanguageId::Shell)
        );
        assert_eq!(
            LanguageId::from_path(Path::new(".bashrc")),
            Some(LanguageId::Shell)
        );
        assert_eq!(
            LanguageId::from_path(Path::new(".bash_profile")),
            Some(LanguageId::Shell)
        );
        assert_eq!(LanguageId::Shell.as_lsp_id(), "shellscript");
        assert_eq!(
            manager.language_for_path(Path::new("bin/setup.sh")),
            Some(LanguageId::Shell)
        );
        assert_eq!(
            manager.language_for_path(Path::new(".zshrc")),
            Some(LanguageId::Shell)
        );
        assert_eq!(
            manager.language_for_path_and_first_line(
                Path::new("bin/deploy"),
                Some("#!/usr/bin/env bash")
            ),
            Some(LanguageId::Shell)
        );
        manager.remember_shebang_language(Path::new("bin/deploy"), Some("#!/bin/sh"));
        assert_eq!(
            manager.language_for_path(Path::new("bin/deploy")),
            Some(LanguageId::Shell)
        );
        assert_eq!(
            manager.status(Some(Path::new("bin/setup.sh"))),
            "LSP: bash-language-server not started (shellscript)"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn swift_paths_route_to_swift_language_server() {
        let tmp = unique_temp_dir("nevi_lsp_swift_route");
        let workspace_root = tmp.join("workspace");
        fs::create_dir_all(&workspace_root).expect("create workspace");

        let manager = make_manager(workspace_root);

        assert_eq!(LanguageId::from_extension("swift"), Some(LanguageId::Swift));
        assert_eq!(
            LanguageId::from_path(Path::new("Package.swift")),
            Some(LanguageId::Swift)
        );
        assert_eq!(LanguageId::Swift.as_lsp_id(), "swift");
        assert_eq!(
            manager.language_for_path(Path::new("sources/user.swift")),
            Some(LanguageId::Swift)
        );
        assert_eq!(
            manager.language_for_path(Path::new("Package.swift")),
            Some(LanguageId::Swift)
        );
        assert_eq!(
            manager.status(Some(Path::new("sources/user.swift"))),
            "LSP: sourcekit-lsp not started (swift)"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn typst_paths_route_to_tinymist() {
        let tmp = unique_temp_dir("nevi_lsp_typst_route");
        let workspace_root = tmp.join("workspace");
        fs::create_dir_all(&workspace_root).expect("create workspace");

        let manager = make_manager(workspace_root);

        assert_eq!(LanguageId::from_extension("typ"), Some(LanguageId::Typst));
        assert_eq!(LanguageId::Typst.as_lsp_id(), "typst");
        assert_eq!(
            manager.language_for_path(Path::new("docs/paper.typ")),
            Some(LanguageId::Typst)
        );
        assert_eq!(
            manager.status(Some(Path::new("docs/paper.typ"))),
            "LSP: tinymist not started (typst)"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn php_extension_routes_to_php_language_server() {
        let tmp = unique_temp_dir("nevi_lsp_php_route");
        let workspace_root = tmp.join("workspace");
        fs::create_dir_all(&workspace_root).expect("create workspace");

        let manager = make_manager(workspace_root);

        assert_eq!(LanguageId::from_extension("php"), Some(LanguageId::Php));
        assert_eq!(LanguageId::Php.as_lsp_id(), "php");
        assert_eq!(
            manager.language_for_path(Path::new("app/Http/Controllers/HomeController.php")),
            Some(LanguageId::Php)
        );
        assert_eq!(
            manager.status(Some(Path::new("app/Http/Controllers/HomeController.php"))),
            "LSP: phpactor not started (php)"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_server_root_uses_ruby_root_markers() {
        let tmp = unique_temp_dir("nevi_lsp_ruby_root");
        let workspace_root = tmp.join("workspace");
        let project_root = workspace_root.join("project");
        let nested = project_root.join("app/models");
        fs::create_dir_all(&nested).expect("create nested tree");
        fs::write(
            project_root.join("Gemfile"),
            "source \"https://rubygems.org\"\n",
        )
        .expect("write Gemfile marker");

        let manager = make_manager(workspace_root.clone());
        let file_path = nested.join("user.rb");
        let resolved = manager.resolve_server_root(LanguageId::Ruby, Some(file_path.as_path()));
        assert_eq!(resolved, project_root);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_server_root_uses_swift_root_markers() {
        let tmp = unique_temp_dir("nevi_lsp_swift_root");
        let workspace_root = tmp.join("workspace");
        let project_root = workspace_root.join("project");
        let nested = project_root.join("sources/models");
        fs::create_dir_all(&nested).expect("create nested tree");
        fs::write(
            project_root.join("Package.swift"),
            "// swift-tools-version:5.3\n",
        )
        .expect("write Package.swift marker");

        let manager = make_manager(workspace_root.clone());
        let file_path = nested.join("user.swift");
        let resolved = manager.resolve_server_root(LanguageId::Swift, Some(file_path.as_path()));
        assert_eq!(resolved, project_root);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_server_root_uses_php_root_markers() {
        let tmp = unique_temp_dir("nevi_lsp_php_root");
        let workspace_root = tmp.join("workspace");
        let project_root = workspace_root.join("project");
        let nested = project_root.join("app/Http/Controllers");
        fs::create_dir_all(&nested).expect("create nested tree");
        fs::write(project_root.join("composer.json"), "{}\n").expect("write composer marker");

        let manager = make_manager(workspace_root.clone());
        let file_path = nested.join("HomeController.php");
        let resolved = manager.resolve_server_root(LanguageId::Php, Some(file_path.as_path()));
        assert_eq!(resolved, project_root);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn missing_typescript_server_error_includes_install_hint() {
        let message = MultiLspManager::format_error_for_display(
            "typescript-language-server",
            "Failed to start LSP server: Failed to spawn LSP server 'typescript-language-server': No such file or directory (os error 2)",
        );

        assert_eq!(
            message,
            "typescript-language-server not found. Install: npm install -g typescript typescript-language-server"
        );
    }

    #[test]
    fn start_and_crash_errors_lead_with_what_happened() {
        assert_eq!(
            MultiLspManager::format_error_for_display(
                "/opt/bin/ra-multiplex",
                "Failed to initialize LSP: Failed to convert root path to URI:",
            ),
            "ra-multiplex didn't start: Failed to convert root path to URI"
        );
        assert_eq!(
            MultiLspManager::format_error_for_display("gopls", "Failed to initialize LSP: "),
            "gopls didn't start"
        );
        assert_eq!(
            MultiLspManager::format_error_for_display("gopls", "LSP server exited: channel closed"),
            "gopls stopped unexpectedly"
        );
        assert_eq!(
            MultiLspManager::format_error_for_display("gopls", "LSP error (-32603): boom"),
            "gopls: LSP error (-32603): boom"
        );
    }

    const TAPLO_NOTICE: &str =
        "Using taplo for TOML. The default is now tombi. Install: npm install -g tombi";

    /// Accepts the start without running anything.
    fn fake_start(
        command: &str,
        args: &[String],
        _root: PathBuf,
        _previous: Option<LspManager>,
    ) -> anyhow::Result<LspManager> {
        match command {
            "tombi" => assert_eq!(args, ["lsp", "-q"]),
            "taplo" => assert_eq!(args, ["lsp", "stdio"]),
            other => assert_eq!(other, "my-toml-server"),
        }
        Ok(LspManager {
            request_tx: mpsc::channel().0,
            notification_rx: mpsc::channel().1,
            thread_handle: None,
            status: LspStatus::Starting,
        })
    }

    /// A manager with this `config.toml` that has just opened a TOML file.
    fn open_toml_with(config: &str, command_available: fn(&str) -> bool) -> MultiLspManager {
        let settings: crate::config::Settings = toml::from_str(config).expect("parse settings");
        let servers = crate::config::merge_lsp_servers_with_defaults(settings.lsp.servers);
        let mut manager = make_manager_with(PathBuf::from("/tmp/nevi_lsp_test"), servers);
        manager.command_available = command_available;
        manager.start = fake_start;
        manager
            .ensure_server_for_file(Path::new("/tmp/nevi_lsp_test/a.toml"))
            .expect("start server");
        manager
    }

    fn started_toml_server(manager: &MultiLspManager) -> Option<&str> {
        let instance = manager.instances.get(&LanguageId::Toml)?;
        Some(&instance.command)
    }

    fn poll_notices(manager: &mut MultiLspManager) -> Vec<String> {
        manager
            .poll_notifications()
            .into_iter()
            .map(|(lang, notification)| match notification {
                LspNotification::Notice { message } if lang == LanguageId::Toml => message,
                other => panic!("unexpected {other:?} for {lang:?}"),
            })
            .collect()
    }

    fn toml_not_found_error(manager: &MultiLspManager) -> String {
        manager.user_facing_error(
            LanguageId::Toml,
            "Failed to start LSP server: No such file or directory (os error 2)",
        )
    }

    #[test]
    fn default_toml_server_is_tombi_when_installed() {
        for available in [
            (|command| command == "tombi") as fn(&str) -> bool,
            |command| matches!(command, "tombi" | "taplo"),
        ] {
            let mut manager = open_toml_with("", available);
            assert_eq!(started_toml_server(&manager), Some("tombi"));
            assert!(poll_notices(&mut manager).is_empty());
        }
    }

    #[test]
    fn default_toml_server_falls_back_to_taplo_with_a_notice() {
        // The last one is a section that does not pick a server.
        for config in [
            "",
            "[lsp.servers.rust]\ncommand = \"ra-multiplex\"",
            "[lsp.servers.toml]\nroot_patterns = [\"tombi.toml\"]",
        ] {
            let mut manager = open_toml_with(config, |command| command == "taplo");
            assert_eq!(started_toml_server(&manager), Some("taplo"), "{config}");
            assert_eq!(poll_notices(&mut manager), [TAPLO_NOTICE], "{config}");
            // The notice leaves the server's state alone, and what is shown
            // about the server names the one that runs.
            assert_eq!(
                manager.status_and_lifecycle(Some(Path::new("a.toml"))),
                (
                    LspStatus::Starting,
                    "LSP: starting taplo (toml)...".to_string()
                )
            );
            assert_eq!(
                manager.user_facing_error(LanguageId::Toml, "channel closed"),
                "taplo stopped unexpectedly"
            );
        }
        assert!(TAPLO_NOTICE.len() <= 80);
    }

    #[test]
    fn default_toml_server_missing_with_no_fallback_reports_tombi() {
        let mut manager = open_toml_with("", |_| false);
        assert_eq!(started_toml_server(&manager), Some("tombi"));
        assert!(poll_notices(&mut manager).is_empty());
        assert_eq!(
            toml_not_found_error(&manager),
            "tombi not found. Install: npm install -g tombi"
        );
    }

    #[test]
    fn a_toml_server_the_user_picked_never_falls_back() {
        let only_taplo: fn(&str) -> bool = |command| command == "taplo";
        let only_tombi: fn(&str) -> bool = |command| command == "tombi";
        let tombi_error = "tombi not found. Install: npm install -g tombi";
        let taplo_error = "taplo not found. Install: cargo install taplo-cli --locked";
        let custom_error = "my-toml-server not found. Add it to PATH or update config.toml";
        for (picked, server, error) in [
            ("preset = \"tombi\"", "tombi", tombi_error),
            ("preset = \"taplo\"", "taplo", taplo_error),
            (
                "command = \"tombi\"\nargs = [\"lsp\", \"-q\"]",
                "tombi",
                tombi_error,
            ),
            (
                "command = \"taplo\"\nargs = [\"lsp\", \"stdio\"]",
                "taplo",
                taplo_error,
            ),
            (
                "command = \"my-toml-server\"",
                "my-toml-server",
                custom_error,
            ),
        ] {
            let config = format!("[lsp.servers.toml]\n{picked}");
            for available in [only_taplo, only_tombi] {
                let mut manager = open_toml_with(&config, available);
                assert_eq!(started_toml_server(&manager), Some(server), "{picked}");
                assert!(poll_notices(&mut manager).is_empty(), "{picked}");
                assert_eq!(toml_not_found_error(&manager), error, "{picked}");
            }
        }
    }

    #[test]
    fn disabled_toml_server_starts_no_fallback() {
        let mut manager = open_toml_with("[lsp.servers.toml]\nenabled = false", |command| {
            command == "taplo"
        });
        let file = Path::new("/tmp/nevi_lsp_test/a.toml");
        assert!(!manager.restart_server_for_file(file).unwrap());
        assert_eq!(started_toml_server(&manager), None);
        assert!(poll_notices(&mut manager).is_empty());
    }

    #[test]
    fn fallback_notice_is_given_once_per_session() {
        let mut manager = open_toml_with("", |command| command == "taplo");
        assert_eq!(poll_notices(&mut manager), [TAPLO_NOTICE]);

        let second = Path::new("/tmp/nevi_lsp_test/b.toml");
        manager.ensure_server_for_file(second).unwrap();
        assert!(poll_notices(&mut manager).is_empty(), "second file");

        let toml = &LanguageId::Toml;
        manager.instances.get_mut(toml).unwrap().ready = true;
        assert!(manager.restart_server_for_file(second).unwrap());
        assert_eq!(started_toml_server(&manager), Some("taplo"));
        assert!(poll_notices(&mut manager).is_empty(), ":LspRestart");

        // Installing tombi takes effect on the next start.
        manager.command_available = |_| true;
        manager.instances.get_mut(toml).unwrap().ready = true;
        assert!(manager.restart_server_for_file(second).unwrap());
        assert_eq!(started_toml_server(&manager), Some("tombi"));
        assert!(poll_notices(&mut manager).is_empty(), "tombi installed");
    }

    #[test]
    fn fallback_notice_arrives_through_a_limited_poll() {
        // The main loop polls with this limit while the user is typing.
        let mut manager = open_toml_with("", |command| command == "taplo");
        let notifications = manager.poll_notifications_limited(Some(4));
        assert!(
            matches!(
                notifications.as_slice(),
                [(LanguageId::Toml, LspNotification::Notice { message })]
                    if message == TAPLO_NOTICE
            ),
            "{notifications:?}"
        );
        assert!(manager.poll_notifications_limited(Some(4)).is_empty());
    }

    #[test]
    fn fatal_errors_name_the_fallback_server_that_is_running() {
        for (message, shown) in [
            (
                "LSP server exited: channel closed",
                "taplo stopped unexpectedly",
            ),
            (
                "Failed to initialize LSP: bad root",
                "taplo didn't start: bad root",
            ),
        ] {
            let mut manager = open_toml_with("", |command| command == "taplo");
            assert_eq!(poll_notices(&mut manager), [TAPLO_NOTICE]);

            let (tx, rx) = mpsc::channel();
            let instance = manager.instances.get_mut(&LanguageId::Toml).unwrap();
            instance.manager.notification_rx = rx;
            tx.send(LspNotification::Error {
                message: message.to_string(),
            })
            .unwrap();
            assert_eq!(manager.poll_notifications().len(), 1);

            assert_eq!(
                manager.status_and_lifecycle(Some(Path::new("a.toml"))),
                (LspStatus::Error, format!("LSP: {shown}"))
            );
            assert_eq!(manager.user_facing_error(LanguageId::Toml, message), shown);
        }
    }

    #[test]
    fn missing_unknown_server_error_points_to_path_or_config() {
        let message = MultiLspManager::format_error_for_display(
            "custom-ls",
            "Failed to spawn LSP server 'custom-ls': No such file or directory",
        );

        assert_eq!(
            message,
            "custom-ls not found. Add it to PATH or update config.toml"
        );
    }

    #[test]
    fn progress_status_prefers_message_and_percentage() {
        assert_eq!(
            MultiLspManager::format_progress_for_display(
                "rust-analyzer",
                &Some("indexing".to_string()),
                Some(42)
            ),
            "indexing 42%"
        );
        assert_eq!(
            MultiLspManager::format_progress_for_display("rust-analyzer", &None, None),
            "rust-analyzer"
        );
    }

    #[test]
    fn progress_status_compacts_rust_analyzer_absolute_paths() {
        // The path must be absolute on the platform rust-analyzer runs on.
        #[cfg(unix)]
        let message = "191/193: /Users/aamaro/.rustup/toolchains/stable-aarch64-apple-darwin/lib/rustlib/src/rust/library/std/src/lib.rs";
        #[cfg(windows)]
        let message = r"191/193: C:\Users\aamaro\.rustup\toolchains\stable-x86_64-pc-windows-msvc\lib\rustlib\src\rust\library\std\src\lib.rs";
        assert_eq!(
            MultiLspManager::format_progress_for_display(
                "Indexing",
                &Some(message.to_string()),
                None
            ),
            "191/193 files"
        );
    }

    #[test]
    fn progress_status_truncates_long_messages() {
        assert_eq!(
            MultiLspManager::format_progress_for_display(
                "rust-analyzer",
                &Some("this is a very long progress message that should not take over the status line".to_string()),
                None,
            ),
            "this is a very long progress message that should..."
        );
    }

    #[test]
    fn progress_status_clears_completed_reports() {
        assert!(MultiLspManager::should_clear_progress(false, Some(100)));
        assert!(MultiLspManager::should_clear_progress(true, Some(42)));
        assert!(!MultiLspManager::should_clear_progress(false, Some(99)));
        assert!(!MultiLspManager::should_clear_progress(false, None));
    }

    #[test]
    fn progress_status_waits_before_displaying() {
        let now = Instant::now();

        assert!(!MultiLspManager::should_show_progress(now, now));
        assert!(MultiLspManager::should_show_progress(
            now - PROGRESS_DISPLAY_DELAY,
            now
        ));
    }

    #[test]
    fn lifecycle_state_matches_the_status_text() {
        let path = Path::new("/tmp/nevi_lsp_test/src/main.rs");
        let mut manager = manager_with_rust_notifications(vec![]);
        fn rust(m: &mut MultiLspManager) -> &mut LspInstance {
            m.instances.get_mut(&LanguageId::Rust).unwrap()
        }

        let (state, text) = manager.status_and_lifecycle(Some(path));
        assert_eq!(state, LspStatus::Ready, "got: {text}");
        assert!(text.contains("ready"), "got: {text}");

        rust(&mut manager).analysis_ready = Some(false);
        let (state, text) = manager.status_and_lifecycle(Some(path));
        assert_eq!(state, LspStatus::Starting, "indexing is busy, got: {text}");

        rust(&mut manager).ready = false;
        rust(&mut manager).analysis_ready = None;
        let (state, text) = manager.status_and_lifecycle(Some(path));
        assert_eq!(state, LspStatus::Starting, "handshake pending, got: {text}");
        assert!(text.contains("starting"), "got: {text}");

        rust(&mut manager).last_error = Some("ra-multiplex: Failed to initialize LSP".into());
        let (state, text) = manager.status_and_lifecycle(Some(path));
        assert_eq!(state, LspStatus::Error, "got: {text}");
        assert!(text.contains("Failed to initialize"), "got: {text}");

        // A buffer with no server, or no file at all, claims nothing.
        assert_eq!(
            manager.status_and_lifecycle(Some(Path::new("notes.txt"))).0,
            LspStatus::Stopped
        );
        assert_eq!(manager.status_and_lifecycle(None).0, LspStatus::Stopped);
    }

    #[test]
    fn non_fatal_error_notifications_keep_the_server_ready() {
        let path = Path::new("/tmp/nevi_lsp_test/src/main.rs");
        let mut manager = manager_with_rust_notifications(vec![
            LspNotification::Error {
                message: "LSP error (-32603): request failed".into(),
            },
            LspNotification::Error {
                message: "LSP stderr: rust-analyzer: using proc-macro server".into(),
            },
        ]);
        let _ = manager.poll_notifications_limited(None);
        assert_eq!(
            manager.status_and_lifecycle(Some(path)).0,
            LspStatus::Ready,
            "request errors and stderr logs are not a dead server"
        );

        let mut manager = manager_with_rust_notifications(vec![LspNotification::Error {
            message: "Failed to initialize LSP: Failed to convert root path to URI".into(),
        }]);
        let _ = manager.poll_notifications_limited(None);
        assert_eq!(manager.status_and_lifecycle(Some(path)).0, LspStatus::Error);
    }

    #[test]
    fn lifecycle_label_distinguishes_indexing_from_ready() {
        let ready = MultiLspManager::lifecycle_label("rust-analyzer", LanguageId::Rust, false);
        assert!(ready.contains("ready"), "got: {ready}");
        assert!(!ready.contains("indexing"), "got: {ready}");

        let indexing = MultiLspManager::lifecycle_label("rust-analyzer", LanguageId::Rust, true);
        assert!(indexing.contains("indexing"), "got: {indexing}");
        assert!(!indexing.contains("ready"), "got: {indexing}");
    }
}
