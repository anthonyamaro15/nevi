//! GitHub Copilot integration for nevi
//!
//! Provides ghost text completions using the Copilot language server.
//! The server is a proprietary Node.js application bundled with copilot.lua/copilot.vim.
//!
//! ## Server Acquisition
//!
//! The language-server.js is auto-detected from common installation paths:
//! - ~/.local/share/nvim/lazy/copilot.lua/copilot/js/language-server.js (lazy.nvim)
//! - ~/Library/Application Support/nvim/lazy/copilot.lua/copilot/js/ (lazy.nvim alt)
//! - ~/.local/share/nvim/site/pack/packer/start/copilot.lua/copilot/js/ (packer)
//! - ~/.vscode/extensions/github.copilot-*/dist/language-server.js (VSCode)
//!
//! On Windows the plugin paths are also searched under Neovim's data folder,
//! %LOCALAPPDATA%\nvim-data (%XDG_DATA_HOME%\nvim-data when set), and under
//! ~/vimfiles/plugged (vim-plug for Vim), before the VSCode extension.
//!
//! Users can also specify the path manually in config.

pub mod auth;
pub mod client;
pub mod types;
pub mod utf16;

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::thread::{self, JoinHandle};

use anyhow::{Result, anyhow};

/// Debug logging helper - writes to /tmp/copilot_debug.log
/// Disabled by default for performance - enable only when debugging Copilot issues
#[allow(dead_code)]
fn debug_log(_msg: &str) {
    // Disabled for performance - file I/O on every call is too expensive
    // To enable: uncomment the code below
    /*
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/copilot_debug.log")
    {
        let _ = writeln!(file, "{}", msg);
    }
    */
}

pub use client::CopilotClient;
pub use types::*;
pub use utf16::*;

use crate::config::CopilotSettings;

/// Manages the Copilot server connection and state
pub struct CopilotManager {
    /// Current status
    pub status: CopilotStatus,
    /// Last error message (for display)
    pub last_error: Option<String>,
    /// Authentication status
    pub auth_status: AuthStatus,
    /// Copilot client (if running)
    client: Option<CopilotClient>,
    /// Channel for receiving notifications from the reader thread
    rx: Option<Receiver<CopilotNotification>>,
    /// Handle to the reader thread for cleanup
    reader_handle: Option<JoinHandle<()>>,
    /// Current ghost text state
    pub ghost_text: Option<GhostTextState>,
    /// Pending completion context (for stale response detection)
    pending_context: Option<CompletionContext>,
    /// Latest completion request ID (used to ignore out-of-order responses)
    pending_request_id: Option<u64>,
    /// Settings
    settings: CopilotSettings,
    /// Sign-in info for device flow
    pub sign_in_info: Option<SignInInfo>,
}

/// Ghost text state for rendering
#[derive(Debug, Clone)]
pub struct GhostTextState {
    /// Completions available
    pub completions: Vec<CopilotCompletion>,
    /// Currently selected completion index
    pub current_index: usize,
    /// Line where ghost text was triggered
    pub trigger_line: usize,
    /// Column where ghost text was triggered (character count)
    pub trigger_col: usize,
    /// Whether ghost text is currently visible
    pub visible: bool,
}

impl GhostTextState {
    /// Get the current completion
    pub fn current(&self) -> Option<&CopilotCompletion> {
        self.completions.get(self.current_index)
    }

    /// Cycle to the next completion
    pub fn next(&mut self) {
        if !self.completions.is_empty() {
            self.current_index = (self.current_index + 1) % self.completions.len();
        }
    }

    /// Cycle to the previous completion
    pub fn prev(&mut self) {
        if !self.completions.is_empty() {
            self.current_index = if self.current_index == 0 {
                self.completions.len() - 1
            } else {
                self.current_index - 1
            };
        }
    }

    /// Get ghost text lines for rendering
    /// Returns (inline_text, additional_lines) where:
    /// - inline_text: text to show after cursor on current line
    /// - additional_lines: virtual lines to show below
    pub fn ghost_lines(&self) -> Option<(String, Vec<String>)> {
        let completion = self.current()?;
        let mut lines: Vec<&str> = completion.display_text.lines().collect();

        if lines.is_empty() {
            return None;
        }

        let inline_text = lines.remove(0).to_string();
        let additional_lines: Vec<String> = lines.iter().map(|s| s.to_string()).collect();

        Some((inline_text, additional_lines))
    }

    /// Get completion count display string (e.g., "1/3")
    pub fn count_display(&self) -> String {
        if self.completions.len() <= 1 {
            String::new()
        } else {
            format!("({}/{})", self.current_index + 1, self.completions.len())
        }
    }
}

/// Node.js or the Copilot language server is missing from this machine, as
/// opposed to being there and failing to start.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct NotInstalled(&'static str);

/// Context for tracking completion requests (stale response detection)
#[derive(Debug, Clone, PartialEq)]
struct CompletionContext {
    uri: String,
    version: i32,
    line: usize,
    col: usize,
}

impl CopilotManager {
    /// Create a new CopilotManager with the given settings
    pub fn new(settings: CopilotSettings) -> Self {
        Self {
            status: CopilotStatus::Stopped,
            last_error: None,
            auth_status: AuthStatus::NotSignedIn,
            client: None,
            rx: None,
            reader_handle: None,
            ghost_text: None,
            pending_context: None,
            pending_request_id: None,
            settings,
            sign_in_info: None,
        }
    }

    /// Start the Copilot server
    pub fn start(&mut self) -> Result<()> {
        if self.client.is_some() {
            return Ok(()); // Already running
        }

        self.status = CopilotStatus::Starting;
        let result = self.spawn_server();
        if let Err(error) = &result {
            self.note_start_failure(error);
        }
        result
    }

    /// Keep why the server didn't start, so `:CopilotStatus` can say it even
    /// when startup stayed quiet.
    fn note_start_failure(&mut self, error: &anyhow::Error) {
        self.status = CopilotStatus::Error;
        self.last_error = Some(error.to_string());
    }

    /// Whether a failed start belongs on the command line at startup. Copilot
    /// is on by default, so on a machine without it the failure is the normal
    /// case and says nothing new, unless the config asked for Copilot.
    pub fn should_report_start_error(&self, error: &anyhow::Error) -> bool {
        self.settings.requested_by_user() || !error.is::<NotInstalled>()
    }

    /// Whether the Copilot server process was started.
    pub fn is_running(&self) -> bool {
        self.client.is_some()
    }

    fn spawn_server(&mut self) -> Result<()> {
        // Find Node.js
        let node_path = self.find_node()?;

        // Find server
        let server_path = self.find_server()?;

        // Spawn client
        let (mut client, pending, stdin) = CopilotClient::spawn(&node_path, &server_path)?;

        // Get stdout for reader thread
        let stdout = client
            .take_stdout()
            .ok_or_else(|| anyhow!("Failed to get stdout"))?;

        // Create notification channel
        let (tx, rx) = channel();
        self.rx = Some(rx);

        // Start reader thread and store handle for cleanup
        let reader_handle = thread::spawn(move || {
            client::read_messages(stdout, tx, pending, stdin);
        });
        self.reader_handle = Some(reader_handle);

        // Send initialize request
        client.initialize()?;

        self.client = Some(client);
        Ok(())
    }

    /// Stop the Copilot server
    pub fn stop(&mut self) {
        if let Some(mut client) = self.client.take() {
            let _ = client.shutdown();
        }
        // Wait for reader thread to finish (it will exit when stdout closes)
        if let Some(handle) = self.reader_handle.take() {
            let _ = handle.join();
        }
        self.rx = None;
        self.status = CopilotStatus::Stopped;
        self.ghost_text = None;
        self.pending_context = None;
        self.pending_request_id = None;
    }

    /// Poll for notifications from the server (non-blocking)
    pub fn poll_notifications(&mut self) -> Vec<CopilotNotification> {
        let mut notifications = Vec::new();

        if let Some(rx) = &self.rx {
            while let Ok(notif) = rx.try_recv() {
                notifications.push(notif);
            }
        }

        // Process notifications
        for notif in &notifications {
            self.handle_notification(notif.clone());
        }

        notifications
    }

    /// Handle a notification and update state
    fn handle_notification(&mut self, notif: CopilotNotification) {
        match notif {
            CopilotNotification::Initialized => {
                self.status = CopilotStatus::Starting;
                // Send initialized notification and check status
                if let Some(client) = &mut self.client {
                    let _ = client.initialized();
                    let _ = client.did_change_configuration(&CopilotConfiguration {
                        enable_auto_completions: self.settings.auto_trigger,
                        disabled_languages: self.settings.disabled_languages.clone(),
                    });
                    let _ = client.check_status();
                }
            }
            CopilotNotification::AuthStatus(auth) => {
                self.auth_status = auth.clone();
                match &auth {
                    AuthStatus::SignedIn { .. } => {
                        self.status = CopilotStatus::Ready;
                        self.sign_in_info = None;
                    }
                    AuthStatus::NotSignedIn => {
                        self.status = CopilotStatus::SignInRequired;
                    }
                    AuthStatus::SigningIn => {
                        self.status = CopilotStatus::Starting;
                    }
                    AuthStatus::Failed { .. } => {
                        self.status = CopilotStatus::SignInRequired;
                    }
                }
            }
            CopilotNotification::SignInRequired(info) => {
                self.sign_in_info = Some(info);
                self.status = CopilotStatus::SignInRequired;
            }
            CopilotNotification::Completions(result) => {
                let Some(pending_id) = self.pending_request_id else {
                    debug_log("RESPONSE: Ignoring completions with no pending request");
                    return;
                };
                if result.request_id != 0 && result.request_id != pending_id {
                    debug_log(&format!(
                        "RESPONSE: Ignoring completions for stale request_id={} (latest={})",
                        result.request_id, pending_id
                    ));
                    return;
                }
                // Clear pending request once we accept this response.
                self.pending_request_id = None;
                debug_log(&format!(
                    "RESPONSE: Completions received, count={}",
                    result.completions.len()
                ));
                if !result.completions.is_empty() {
                    // Log first completion for debugging
                    if let Some(first) = result.completions.first() {
                        debug_log(&format!(
                            "  First completion: display_text={:?}",
                            first.display_text.chars().take(50).collect::<String>()
                        ));
                    }

                    // Notify server that completion was shown
                    if let Some(client) = &mut self.client {
                        if let Some(first) = result.completions.first() {
                            let _ = client.notify_shown(&first.uuid);
                        }
                    }

                    let ctx = match self.pending_context.take() {
                        Some(ctx) => ctx,
                        None => {
                            debug_log("  WARNING: No pending_context, cannot set ghost_text");
                            self.ghost_text = None;
                            return;
                        }
                    };

                    // Store ghost text state
                    debug_log(&format!(
                        "  Setting ghost_text: trigger_line={} trigger_col={}",
                        ctx.line, ctx.col
                    ));
                    self.ghost_text = Some(GhostTextState {
                        completions: result.completions,
                        current_index: 0,
                        trigger_line: ctx.line,
                        trigger_col: ctx.col,
                        visible: true,
                    });
                } else {
                    debug_log("  No completions in response");
                    self.ghost_text = None;
                    self.pending_context = None;
                }
            }
            CopilotNotification::Error { message } => {
                self.status = CopilotStatus::Error;
                self.last_error = Some(message.clone());
            }
            CopilotNotification::Status { message } => {
                // Log status messages (for debugging)
                let _ = message;
            }
        }
    }

    /// Request completions with proper UTF-16 position
    /// Note: Debouncing should be handled by caller (main.rs)
    pub fn request_completions_with_line(
        &mut self,
        uri: &str,
        version: i32,
        line: usize,
        col: usize,
        line_content: &str,
        source: &str,
        language_id: &str,
        relative_path: &str,
        tab_size: u32,
        insert_spaces: bool,
    ) -> Result<()> {
        // Check if enabled
        if !self.settings.enabled {
            return Ok(());
        }

        // Check if language is disabled
        if self
            .settings
            .disabled_languages
            .contains(&language_id.to_string())
        {
            return Ok(());
        }

        // Check if server is ready
        if self.status != CopilotStatus::Ready {
            return Ok(());
        }

        // Store context for stale response detection
        self.pending_context = Some(CompletionContext {
            uri: uri.to_string(),
            version,
            line,
            col,
        });

        // Convert column to UTF-16
        let utf16_col = utf8_to_utf16_col(line_content, col);

        // Build document
        let doc = CopilotDocument {
            uri: uri.to_string(),
            version,
            relative_path: relative_path.to_string(),
            insert_spaces,
            tab_size,
            position: CopilotPosition {
                line: line as u32,
                character: utf16_col,
            },
            language_id: language_id.to_string(),
            source: source.to_string(),
        };

        debug_log(&format!(
            "REQUEST: getCompletions uri={} line={} col={} utf16_col={} source_len={}",
            relative_path,
            line,
            col,
            utf16_col,
            source.len()
        ));

        // Send request
        if let Some(client) = &mut self.client {
            let request_id = client.get_completions(&doc)?;
            self.pending_request_id = Some(request_id);
        }

        Ok(())
    }

    /// Accept the current completion
    pub fn accept_completion(&mut self) -> Option<CopilotCompletion> {
        let ghost = self.ghost_text.take()?;
        self.pending_context = None;
        self.pending_request_id = None;
        let completion = ghost.completions.get(ghost.current_index)?.clone();

        // Notify server
        if let Some(client) = &mut self.client {
            let accepted_len = utf16_len(&completion.text);
            let _ = client.notify_accepted(&completion.uuid, accepted_len);

            // Reject other completions
            let rejected: Vec<String> = ghost
                .completions
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != ghost.current_index)
                .map(|(_, c)| c.uuid.clone())
                .collect();
            if !rejected.is_empty() {
                let _ = client.notify_rejected(&rejected);
            }
        }

        Some(completion)
    }

    /// Reject all completions (dismiss ghost text)
    pub fn reject_completions(&mut self) {
        if let Some(ghost) = self.ghost_text.take() {
            if let Some(client) = &mut self.client {
                let uuids: Vec<String> = ghost.completions.iter().map(|c| c.uuid.clone()).collect();
                let _ = client.notify_rejected(&uuids);
            }
        }
        self.pending_context = None;
        self.pending_request_id = None;
    }

    /// Cycle to next completion
    pub fn cycle_next(&mut self) {
        if let Some(ghost) = &mut self.ghost_text {
            ghost.next();
            // Notify server about new shown completion
            if let Some(client) = &mut self.client {
                if let Some(completion) = ghost.current() {
                    let _ = client.notify_shown(&completion.uuid);
                }
            }
        }
    }

    /// Cycle to previous completion
    pub fn cycle_prev(&mut self) {
        if let Some(ghost) = &mut self.ghost_text {
            ghost.prev();
            // Notify server about new shown completion
            if let Some(client) = &mut self.client {
                if let Some(completion) = ghost.current() {
                    let _ = client.notify_shown(&completion.uuid);
                }
            }
        }
    }

    /// Hide ghost text (without rejecting - may show again)
    pub fn hide_ghost_text(&mut self) {
        if let Some(ghost) = &mut self.ghost_text {
            ghost.visible = false;
        }
    }

    /// Show ghost text (if we have completions)
    pub fn show_ghost_text(&mut self) {
        if let Some(ghost) = &mut self.ghost_text {
            ghost.visible = true;
        }
    }

    /// Check if cursor has moved away from trigger position
    pub fn is_context_stale(&self, line: usize, col: usize) -> bool {
        if let Some(ghost) = &self.ghost_text {
            // Stale if moved to different line or before trigger column
            ghost.trigger_line != line || col < ghost.trigger_col
        } else {
            true
        }
    }

    /// Invalidate completions if context changed
    pub fn invalidate_if_stale(&mut self, line: usize, col: usize) {
        if self.is_context_stale(line, col) {
            self.reject_completions();
        }
    }

    /// Initiate sign-in
    pub fn sign_in(&mut self) -> Result<()> {
        if let Some(client) = &mut self.client {
            client.sign_in_initiate()?;
        }
        Ok(())
    }

    /// Confirm sign-in with user code
    pub fn confirm_sign_in(&mut self, user_code: &str) -> Result<()> {
        if let Some(client) = &mut self.client {
            client.sign_in_confirm(user_code)?;
        }
        Ok(())
    }

    /// Sign out
    pub fn sign_out(&mut self) -> Result<()> {
        if let Some(client) = &mut self.client {
            client.sign_out()?;
        }
        auth::clear_token()?;
        self.auth_status = AuthStatus::NotSignedIn;
        self.status = CopilotStatus::SignInRequired;
        Ok(())
    }

    /// Notify that a document was opened
    pub fn did_open(
        &mut self,
        uri: &str,
        language_id: &str,
        version: i32,
        text: &str,
    ) -> Result<()> {
        if let Some(client) = &mut self.client {
            client.did_open(uri, language_id, version, text)?;
        }
        Ok(())
    }

    /// Notify that a document changed
    pub fn did_change(&mut self, uri: &str, version: i32, text: &str) -> Result<()> {
        if let Some(client) = &mut self.client {
            client.did_change(uri, version, text)?;
        }
        Ok(())
    }

    /// Notify that a document was closed
    pub fn did_close(&mut self, uri: &str) -> Result<()> {
        if let Some(client) = &mut self.client {
            client.did_close(uri)?;
        }
        Ok(())
    }

    /// Toggle Copilot enabled state
    pub fn toggle(&mut self) {
        self.settings.enabled = !self.settings.enabled;
        if !self.settings.enabled {
            self.reject_completions();
        }
    }

    /// Check if Copilot is enabled
    pub fn is_enabled(&self) -> bool {
        self.settings.enabled
    }

    /// Get status string for display
    pub fn status_string(&self) -> String {
        if !self.settings.enabled {
            return "Copilot: Off".to_string();
        }

        match &self.status {
            CopilotStatus::Stopped => "Copilot: Stopped".to_string(),
            CopilotStatus::Starting => "Copilot: Starting...".to_string(),
            CopilotStatus::SignInRequired => "Copilot: Sign-in required".to_string(),
            CopilotStatus::Ready => {
                if let AuthStatus::SignedIn { user } = &self.auth_status {
                    format!("Copilot: {} ✓", user)
                } else {
                    "Copilot: Ready".to_string()
                }
            }
            CopilotStatus::Error => {
                if let Some(ref err) = self.last_error {
                    format!("Copilot: Error - {}", err)
                } else {
                    "Copilot: Error".to_string()
                }
            }
        }
    }

    /// Find Node.js executable
    #[cfg(not(windows))]
    fn find_node(&self) -> Result<String> {
        // Check config first
        if !self.settings.node_path.is_empty() {
            let path = PathBuf::from(&self.settings.node_path);
            if path.exists() {
                return Ok(self.settings.node_path.clone());
            }
        }

        // Try common paths
        let paths = [
            "/usr/local/bin/node",
            "/usr/bin/node",
            "/opt/homebrew/bin/node",
        ];

        for path in paths {
            if PathBuf::from(path).exists() {
                return Ok(path.to_string());
            }
        }

        // Try PATH
        if let Ok(output) = std::process::Command::new("which").arg("node").output() {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path.is_empty() && PathBuf::from(&path).exists() {
                    return Ok(path);
                }
            }
        }

        Err(NotInstalled(
            "Node.js not found. Install Node.js >= 22.0 or set copilot.node_path in config.",
        )
        .into())
    }

    /// Find Node.js executable. The result is the full path, extension
    /// included, because `Command::new` only tries `.exe` for a bare name.
    #[cfg(windows)]
    fn find_node(&self) -> Result<String> {
        let path_var = std::env::var_os("PATH");
        let pathext = std::env::var_os("PATHEXT");
        windows::resolve_node(
            &self.settings.node_path,
            path_var.as_deref(),
            pathext.as_deref(),
        )
        .and_then(|path| path.into_os_string().into_string().ok())
        .ok_or_else(|| {
            NotInstalled(
                "Node.js not found. Install Node.js >= 22.0 or set copilot.node_path in config.",
            )
            .into()
        })
    }

    /// Find Copilot language server
    fn find_server(&self) -> Result<String> {
        // Check config first
        if !self.settings.server_path.is_empty() {
            let path = PathBuf::from(&self.settings.server_path);
            if path.exists() {
                return Ok(self.settings.server_path.clone());
            }
        }

        // Try common installation paths (macOS)
        let home = dirs::home_dir().ok_or_else(|| anyhow!("Cannot determine home directory"))?;

        let search_paths = [
            // lazy.nvim (most common)
            home.join(".local/share/nvim/lazy/copilot.lua/copilot/dist/language-server.js"),
            home.join(".local/share/nvim/lazy/copilot.lua/copilot/js/language-server.js"),
            // lazy.nvim alternate location
            home.join("Library/Application Support/nvim/lazy/copilot.lua/copilot/dist/language-server.js"),
            // packer
            home.join(".local/share/nvim/site/pack/packer/start/copilot.lua/copilot/dist/language-server.js"),
            // vim-plug
            home.join(".vim/plugged/copilot.vim/copilot/dist/language-server.js"),
            home.join(".local/share/nvim/plugged/copilot.vim/copilot/dist/language-server.js"),
        ];

        for path in &search_paths {
            if path.exists() {
                return Ok(path.to_string_lossy().to_string());
            }
        }

        // Neovim on Windows keeps plugins under %LOCALAPPDATA%\nvim-data, not
        // ~/.local/share/nvim, and Vim's vim-plug uses ~/vimfiles.
        #[cfg(windows)]
        {
            let local_app_data = dirs::data_local_dir();
            let xdg_data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
            if let Some(path) = windows::find_plugin_server(
                local_app_data.as_deref(),
                &home,
                xdg_data_home.as_deref(),
            ) {
                return Ok(path.to_string_lossy().to_string());
            }
        }

        // Try VSCode extension (glob for version)
        let vscode_ext = home.join(".vscode/extensions");
        if vscode_ext.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&vscode_ext) {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let name_str = name.to_string_lossy();
                    if name_str.starts_with("github.copilot-") {
                        let server = entry.path().join("dist/language-server.js");
                        if server.exists() {
                            return Ok(server.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }

        Err(NotInstalled(
            "Copilot server not found. Install copilot.lua/copilot.vim or set copilot.server_path in config.",
        )
        .into())
    }
}

impl Drop for CopilotManager {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Windows has no `which` outside a POSIX environment like Git Bash, and
/// there it prints a path such as `/c/Program Files/nodejs/node` that Windows
/// programs cannot open. `node` is looked up on `PATH` by `PATHEXT` instead,
/// like any other command the editor starts.
#[cfg(windows)]
mod windows {
    use crate::command_resolver::windows::resolve_command_path_with;
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};

    /// A configured `node_path` the lookup can find, given as a name on
    /// `PATH` or as a path with or without its extension. One it cannot
    /// find falls back to `node` on `PATH`, as a missing configured path
    /// does off Windows.
    pub(super) fn resolve_node(
        configured: &str,
        path_var: Option<&OsStr>,
        pathext: Option<&OsStr>,
    ) -> Option<PathBuf> {
        resolve_command_path_with(configured, path_var, pathext)
            .or_else(|| resolve_command_path_with("node", path_var, pathext))
    }

    /// The Windows homes of the plugin installs `find_server` looks for off
    /// Windows, in the same order. Neovim's `stdpath('data')` there is
    /// `nvim-data` under `XDG_DATA_HOME` when it is set and not empty, else
    /// under local app data (`%LOCALAPPDATA%`), else under
    /// `~/AppData/Local`. Vim's vim-plug uses `~/vimfiles/plugged`.
    pub(super) fn plugin_server_candidates(
        local_app_data: Option<&Path>,
        home: &Path,
        xdg_data_home: Option<&Path>,
    ) -> Vec<PathBuf> {
        let nvim_data = xdg_data_home
            .filter(|dir| !dir.as_os_str().is_empty())
            .or(local_app_data)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home.join("AppData").join("Local"))
            .join("nvim-data");
        let under = |base: &Path, relative: &str| -> PathBuf {
            relative
                .split('/')
                .fold(base.to_path_buf(), |path, part| path.join(part))
        };
        vec![
            // lazy.nvim
            under(
                &nvim_data,
                "lazy/copilot.lua/copilot/dist/language-server.js",
            ),
            under(&nvim_data, "lazy/copilot.lua/copilot/js/language-server.js"),
            // packer
            under(
                &nvim_data,
                "site/pack/packer/start/copilot.lua/copilot/dist/language-server.js",
            ),
            // vim-plug, Vim then Neovim
            under(
                home,
                "vimfiles/plugged/copilot.vim/copilot/dist/language-server.js",
            ),
            under(
                &nvim_data,
                "plugged/copilot.vim/copilot/dist/language-server.js",
            ),
        ]
    }

    /// The first of `plugin_server_candidates` that exists.
    pub(super) fn find_plugin_server(
        local_app_data: Option<&Path>,
        home: &Path,
        xdg_data_home: Option<&Path>,
    ) -> Option<PathBuf> {
        plugin_server_candidates(local_app_data, home, xdg_data_home)
            .into_iter()
            .find(|path| path.exists())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn not_installed() -> anyhow::Error {
        NotInstalled("Copilot server not found.").into()
    }

    #[test]
    fn missing_copilot_is_quiet_unless_the_config_asks_for_it() {
        let by_default = CopilotManager::new(CopilotSettings::default());
        assert!(!by_default.should_report_start_error(&not_installed()));

        let enabled = CopilotManager::new(CopilotSettings {
            enabled_in_config: true,
            ..CopilotSettings::default()
        });
        assert!(enabled.should_report_start_error(&not_installed()));

        let with_server_path = CopilotManager::new(CopilotSettings {
            server_path: "/nowhere/language-server.js".to_string(),
            ..CopilotSettings::default()
        });
        assert!(with_server_path.should_report_start_error(&not_installed()));
    }

    #[test]
    fn a_server_that_fails_to_start_is_always_reported() {
        let by_default = CopilotManager::new(CopilotSettings::default());
        assert!(by_default.should_report_start_error(&anyhow!("Failed to get stdout")));
    }

    #[test]
    fn status_gives_the_reason_after_a_failed_start() {
        let mut manager = CopilotManager::new(CopilotSettings::default());
        manager.note_start_failure(&not_installed());

        assert!(!manager.is_running());
        assert_eq!(
            manager.status_string(),
            "Copilot: Error - Copilot server not found."
        );
    }

    /// Every lookup here gets `PATH` passed in and `PATHEXT` left at its
    /// default, so no test reads or touches the process environment.
    #[cfg(windows)]
    mod windows_tests {
        use super::super::windows::{find_plugin_server, plugin_server_candidates, resolve_node};
        use super::*;
        use std::ffi::{OsStr, OsString};
        use std::fs;
        use std::io::Read;
        use std::path::Path;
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

        fn resolve(configured: &str, path_var: &OsStr) -> Option<PathBuf> {
            resolve_node(configured, Some(path_var), None)
        }

        #[test]
        fn node_exe_on_path_is_found_with_its_extension() {
            let root = temp_root("copilot-node-on-path");
            let empty = root.join("empty");
            let nodejs = root.join("nodejs");
            fs::create_dir_all(&empty).expect("create empty");
            touch(&nodejs.join("node.exe"));

            let resolved = resolve("", &path_of(&[&empty, &nodejs]));
            let blank = resolve("  ", &path_of(&[&empty, &nodejs]));

            let _ = fs::remove_dir_all(&root);
            assert_eq!(resolved, Some(nodejs.join("node.exe")));
            assert_eq!(blank, Some(nodejs.join("node.exe")));
        }

        #[test]
        fn extensionless_node_alone_is_not_node() {
            let root = temp_root("copilot-node-extensionless");
            let bin = root.join("bin");
            // How a POSIX install names it, and how npm names the shell
            // script it writes beside a `.cmd` shim; Windows cannot start it.
            write_file(&bin.join("node"), "#!/bin/sh\n");
            let configured = bin.join("node").to_string_lossy().into_owned();

            let on_path = resolve("", &path_of(&[&bin]));
            let as_configured = resolve(&configured, &path_of(&[&bin]));

            let _ = fs::remove_dir_all(&root);
            assert_eq!(on_path, None);
            assert_eq!(as_configured, None);
        }

        #[test]
        fn configured_path_without_extension_resolves_to_the_exe() {
            let root = temp_root("copilot-node-configured-stem");
            let nodejs = root.join("Program Files").join("nodejs");
            touch(&nodejs.join("node.exe"));
            let backslashes = nodejs.join("node").to_string_lossy().into_owned();
            let forward_slashes = backslashes.replace('\\', "/");

            let from_backslashes = resolve(&backslashes, &OsString::new());
            let from_forward_slashes = resolve(&forward_slashes, &OsString::new());

            let _ = fs::remove_dir_all(&root);
            assert_eq!(
                from_backslashes,
                Some(PathBuf::from(format!("{backslashes}.exe")))
            );
            assert_eq!(
                from_forward_slashes,
                Some(PathBuf::from(format!("{forward_slashes}.exe")))
            );
        }

        #[test]
        fn configured_full_path_or_bare_name_is_used() {
            let root = temp_root("copilot-node-configured-full");
            let nodejs = root.join("nodejs");
            touch(&nodejs.join("node.exe"));
            let full_path = nodejs.join("node.exe").to_string_lossy().into_owned();

            let by_full_path = resolve(&format!(" {full_path} "), &OsString::new());
            let by_name = resolve("node", &path_of(&[&nodejs]));
            let by_name_with_extension = resolve("node.exe", &path_of(&[&nodejs]));

            let _ = fs::remove_dir_all(&root);
            assert_eq!(by_full_path, Some(nodejs.join("node.exe")));
            assert_eq!(by_name, Some(nodejs.join("node.exe")));
            assert_eq!(by_name_with_extension, Some(nodejs.join("node.exe")));
        }

        #[test]
        fn configured_value_that_names_nothing_falls_back_to_path() {
            let root = temp_root("copilot-node-configured-missing");
            let nodejs = root.join("nodejs");
            touch(&nodejs.join("node.exe"));
            let path_var = path_of(&[&nodejs]);
            let missing_file = root.join("elsewhere").join("node.exe");

            let missing_path = resolve(&missing_file.to_string_lossy(), &path_var);
            // What `which node` prints in Git Bash, copied into the config.
            let posix_path = resolve("/nevi-missing/Program Files/nodejs/node", &path_var);
            let missing_name = resolve("nevi-missing-node", &path_var);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(missing_path, Some(nodejs.join("node.exe")));
            assert_eq!(posix_path, Some(nodejs.join("node.exe")));
            assert_eq!(missing_name, Some(nodejs.join("node.exe")));
        }

        #[test]
        fn configured_value_wins_over_path() {
            let root = temp_root("copilot-node-configured-wins");
            let configured_dir = root.join("configured");
            let on_path_dir = root.join("on-path");
            touch(&configured_dir.join("node.exe"));
            touch(&on_path_dir.join("node.exe"));
            let configured = configured_dir.join("node").to_string_lossy().into_owned();

            let resolved = resolve(&configured, &path_of(&[&on_path_dir]));

            let _ = fs::remove_dir_all(&root);
            assert_eq!(resolved, Some(configured_dir.join("node.exe")));
        }

        #[test]
        fn nothing_configured_and_nothing_on_path_is_not_found() {
            let root = temp_root("copilot-node-nowhere");
            let bin = root.join("bin");
            fs::create_dir_all(&bin).expect("create bin");

            let empty_dir = resolve("", &path_of(&[&bin]));
            let missing_configured =
                resolve(&bin.join("node").to_string_lossy(), &path_of(&[&bin]));
            let no_path = resolve_node("", None, None);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(empty_dir, None);
            assert_eq!(missing_configured, None);
            assert_eq!(no_path, None);
        }

        /// What the lookup returns is what `CopilotClient::spawn` starts. A
        /// `.cmd` stands in for Node so the test runs without it installed;
        /// std starts one through `cmd.exe` only when given its full name.
        #[test]
        fn node_found_on_path_is_spawned_with_the_server_and_stdio() {
            let root = temp_root("copilot-node-spawn");
            let bin = root.join("bin");
            write_file(&bin.join("node.cmd"), "@echo off\r\necho [%~1] [%~2]\r\n");
            let server = root.join("language-server.js");

            let node = resolve("", &path_of(&[&bin])).expect("node.cmd is found");
            let node = node.to_str().expect("utf-8 path").to_string();
            let server = server.to_str().expect("utf-8 path").to_string();
            let (mut client, _pending, _stdin) =
                CopilotClient::spawn(&node, &server).expect("spawn starts the stand-in");
            let mut stdout = client.take_stdout().expect("stdout is piped");
            // EOF comes once the stand-in has exited, so dropping the client
            // afterwards leaves no process behind.
            let mut output = String::new();
            stdout.read_to_string(&mut output).expect("read stdout");
            drop(client);

            let _ = fs::remove_dir_all(&root);
            assert_eq!(node, bin.join("node.cmd").to_string_lossy());
            assert_eq!(output.trim_end(), format!("[{server}] [--stdio]"));
        }

        // Temp dirs stand in for local app data and the home folder, so the
        // server lookups below never see a real install.
        const LAZY_DIST: &str = "nvim-data/lazy/copilot.lua/copilot/dist/language-server.js";
        const LAZY_JS: &str = "nvim-data/lazy/copilot.lua/copilot/js/language-server.js";
        const PACKER: &str =
            "nvim-data/site/pack/packer/start/copilot.lua/copilot/dist/language-server.js";
        const VIM_PLUG_VIM: &str = "vimfiles/plugged/copilot.vim/copilot/dist/language-server.js";
        const VIM_PLUG_NVIM: &str = "nvim-data/plugged/copilot.vim/copilot/dist/language-server.js";

        fn under(base: &Path, relative: &str) -> PathBuf {
            relative
                .split('/')
                .fold(base.to_path_buf(), |path, part| path.join(part))
        }

        struct PluginDirs {
            root: PathBuf,
            local_app_data: PathBuf,
            home: PathBuf,
        }

        impl PluginDirs {
            fn new(test_name: &str) -> Self {
                let root = temp_root(test_name);
                let local_app_data = root.join("AppData").join("Local");
                let home = root.join("home");
                fs::create_dir_all(&local_app_data).expect("create local app data");
                fs::create_dir_all(&home).expect("create home");
                Self {
                    root,
                    local_app_data,
                    home,
                }
            }

            /// Where `relative` lives: vim-plug for Vim under the home
            /// folder, everything else under local app data.
            fn path_of(&self, relative: &str) -> PathBuf {
                let base = if relative.starts_with("vimfiles/") {
                    &self.home
                } else {
                    &self.local_app_data
                };
                under(base, relative)
            }

            fn install(&self, relative: &str) -> PathBuf {
                let path = self.path_of(relative);
                touch(&path);
                path
            }

            fn find(&self) -> Option<PathBuf> {
                find_plugin_server(Some(&self.local_app_data), &self.home, None)
            }
        }

        impl Drop for PluginDirs {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.root);
            }
        }

        #[test]
        fn each_neovim_and_vim_plugin_install_is_found() {
            for (index, relative) in [LAZY_DIST, LAZY_JS, PACKER, VIM_PLUG_VIM, VIM_PLUG_NVIM]
                .into_iter()
                .enumerate()
            {
                let tree = PluginDirs::new(&format!("copilot-server-layout-{index}"));
                let installed = tree.install(relative);

                assert_eq!(tree.find(), Some(installed), "{relative}");
            }
        }

        #[test]
        fn candidates_follow_the_order_of_the_unix_list() {
            let tree = PluginDirs::new("copilot-server-candidates");

            let candidates = plugin_server_candidates(Some(&tree.local_app_data), &tree.home, None);

            let expected: Vec<PathBuf> = [LAZY_DIST, LAZY_JS, PACKER, VIM_PLUG_VIM, VIM_PLUG_NVIM]
                .into_iter()
                .map(|relative| tree.path_of(relative))
                .collect();
            assert_eq!(candidates, expected);
        }

        #[test]
        fn earlier_install_wins_when_two_exist() {
            for (index, (earlier, later)) in [
                (LAZY_DIST, LAZY_JS),
                (LAZY_JS, PACKER),
                (PACKER, VIM_PLUG_VIM),
                (VIM_PLUG_VIM, VIM_PLUG_NVIM),
            ]
            .into_iter()
            .enumerate()
            {
                let tree = PluginDirs::new(&format!("copilot-server-order-{index}"));
                // The later one is written first, so creation order cannot
                // decide the result.
                tree.install(later);
                let expected = tree.install(earlier);

                assert_eq!(tree.find(), Some(expected), "{earlier} before {later}");
            }
        }

        #[test]
        fn xdg_data_home_replaces_local_app_data_as_the_neovim_data_root() {
            let tree = PluginDirs::new("copilot-server-xdg");
            let xdg = tree.root.join("xdg");
            tree.install(LAZY_DIST);
            let under_xdg = under(&xdg, PACKER);
            touch(&under_xdg);

            let with_xdg = find_plugin_server(Some(&tree.local_app_data), &tree.home, Some(&xdg));
            let with_empty_xdg =
                find_plugin_server(Some(&tree.local_app_data), &tree.home, Some(Path::new("")));

            assert_eq!(with_xdg, Some(under_xdg));
            assert_eq!(with_empty_xdg, Some(tree.path_of(LAZY_DIST)));
        }

        #[test]
        fn without_local_app_data_neovim_data_is_under_the_home_folder() {
            let tree = PluginDirs::new("copilot-server-no-local-app-data");
            let installed = under(&tree.home.join("AppData").join("Local"), LAZY_DIST);
            touch(&installed);

            assert_eq!(find_plugin_server(None, &tree.home, None), Some(installed));
        }

        #[test]
        fn nothing_installed_finds_no_server() {
            let tree = PluginDirs::new("copilot-server-none");
            // A plugin folder without the server in it is not an install.
            fs::create_dir_all(under(
                &tree.local_app_data,
                "nvim-data/lazy/copilot.lua/copilot",
            ))
            .expect("create plugin folder");

            assert_eq!(tree.find(), None);
            assert!(
                plugin_server_candidates(Some(&tree.local_app_data), &tree.home, None)
                    .iter()
                    .all(|path| !path.exists())
            );
        }
    }
}
