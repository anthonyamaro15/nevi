mod save_runtime;
use std::env;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nevi::copilot::{
    AuthStatus, CopilotCompletion, CopilotManager, CopilotNotification, CopilotStatus,
    utf8_to_utf16_col, utf16_to_utf8_col,
};
use nevi::editor::{CopilotAction, CopilotGhostText, LspAction};
use nevi::lsp;
use nevi::perf::PerfStats;
use nevi::terminal::{EditorEvent, SuspendOutcome, execute_leader_action, handle_key};

use nevi::{
    AutosaveMode, Editor, LanguageId, LspNotification, Mode, MultiLspManager, Terminal,
    editor::RegisterContent,
    floating_terminal::{
        TerminalClipboard, TerminalMouseEventResult, is_terminal_selection_clear_key,
        is_terminal_selection_copy_key, is_terminal_selection_platform_copy_key,
    },
    load_config,
};

fn profile_enabled_from_env() -> bool {
    nevi::health::profile_enabled_from_env()
}

#[cfg(test)]
fn profile_enabled_from_value(value: Option<&str>) -> bool {
    nevi::health::profile_enabled_from_value(value)
}

fn editor_redraw_interval(
    redraw_from_input: bool,
    _render_interval: Duration,
    lsp_render_interval: Duration,
) -> Duration {
    if redraw_from_input {
        Duration::ZERO
    } else {
        lsp_render_interval
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LspRedrawPriority {
    Immediate,
    StatusOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LspRedrawDecision {
    Now,
    Later(Instant),
}

fn lsp_redraw_decision(
    priority: LspRedrawPriority,
    last_status_redraw_at: Option<Instant>,
    now: Instant,
    throttle: Duration,
) -> LspRedrawDecision {
    if priority == LspRedrawPriority::Immediate {
        return LspRedrawDecision::Now;
    }

    let Some(last_status_redraw_at) = last_status_redraw_at else {
        return LspRedrawDecision::Now;
    };

    if now.saturating_duration_since(last_status_redraw_at) >= throttle {
        LspRedrawDecision::Now
    } else {
        LspRedrawDecision::Later(last_status_redraw_at + throttle)
    }
}

fn should_redraw_for_lsp_notification(
    priority: LspRedrawPriority,
    last_status_redraw_at: Option<Instant>,
    now: Instant,
    throttle: Duration,
) -> bool {
    matches!(
        lsp_redraw_decision(priority, last_status_redraw_at, now, throttle),
        LspRedrawDecision::Now
    )
}

fn request_lsp_redraw(
    priority: LspRedrawPriority,
    last_status_redraw_at: &mut Option<Instant>,
    deferred_status_redraw_at: &mut Option<Instant>,
    now: Instant,
    throttle: Duration,
) -> bool {
    match lsp_redraw_decision(priority, *last_status_redraw_at, now, throttle) {
        LspRedrawDecision::Now => {
            if priority == LspRedrawPriority::StatusOnly {
                *last_status_redraw_at = Some(now);
                *deferred_status_redraw_at = None;
            }
            true
        }
        LspRedrawDecision::Later(due_at) => {
            *deferred_status_redraw_at = Some(due_at);
            false
        }
    }
}

fn flush_deferred_lsp_status_redraw(
    last_status_redraw_at: &mut Option<Instant>,
    deferred_status_redraw_at: &mut Option<Instant>,
    now: Instant,
) -> bool {
    let Some(due_at) = *deferred_status_redraw_at else {
        return false;
    };

    if now < due_at {
        return false;
    }

    *last_status_redraw_at = Some(now);
    *deferred_status_redraw_at = None;
    true
}

/// A notice is information, so it takes the plain status line and not the
/// error color.
fn show_lsp_notice(editor: &mut Editor, message: String) {
    editor.set_status(message);
}

fn should_continue_input_batch(
    events_processed: usize,
    max_events_per_frame: usize,
    input_ready: bool,
) -> bool {
    input_ready && events_processed < max_events_per_frame
}

fn finish_input_batch_event(
    terminal: &Terminal,
    events_processed: &mut usize,
    max_events_per_frame: usize,
) -> anyhow::Result<bool> {
    *events_processed += 1;
    let input_ready = terminal.poll_key(Duration::from_millis(0))?;
    Ok(should_continue_input_batch(
        *events_processed,
        max_events_per_frame,
        input_ready,
    ))
}

fn editor_lsp_cursor_col(editor: &Editor) -> u32 {
    editor_lsp_col(editor, editor.cursor.line, editor.cursor.col)
}

fn editor_lsp_line_len(editor: &Editor, line: usize) -> u32 {
    let Some(line_text) = editor.buffer().line(line).map(|line| line.to_string()) else {
        return 0;
    };
    let line_text = line_text.trim_end_matches('\n');
    utf8_to_utf16_col(line_text, line_text.chars().count())
}

fn editor_lsp_col(editor: &Editor, line: usize, col: usize) -> u32 {
    let Some(line_text) = editor.buffer().line(line).map(|line| line.to_string()) else {
        return 0;
    };
    let line_text = line_text.trim_end_matches('\n');
    utf8_to_utf16_col(line_text, col.min(line_text.chars().count()))
}

fn diagnostic_to_lsp_offsets(
    editor: &Editor,
    mut diagnostic: lsp::types::Diagnostic,
) -> lsp::types::Diagnostic {
    diagnostic.col_start = editor_lsp_col(editor, diagnostic.line, diagnostic.col_start) as usize;
    diagnostic.col_end = editor_lsp_col(editor, diagnostic.end_line, diagnostic.col_end) as usize;
    diagnostic
}

fn lsp_response_matches_current_buffer(
    editor: &Editor,
    request_uri: &str,
    request_version: u64,
) -> bool {
    let current_uri = editor.buffer().path.as_ref().map(lsp::path_to_uri);
    current_uri.as_deref() == Some(request_uri) && editor.buffer().version() == request_version
}

fn lsp_completion_response_matches_current_cursor(
    editor: &Editor,
    request_uri: &str,
    request_version: u64,
    request_line: u32,
    request_character: u32,
) -> bool {
    lsp_response_matches_current_buffer(editor, request_uri, request_version)
        && editor.cursor.line as u32 == request_line
        && editor_lsp_cursor_col(editor) == request_character
}

/// Opens the rename prompt from a prepareRename answer. The rename goes out
/// from the cursor, so the answer is dropped if the cursor moved or another
/// mode took over meanwhile. Returns whether the screen needs a redraw.
fn open_rename_prompt_if_current(
    editor: &mut Editor,
    outcome: lsp::PrepareRenameOutcome,
    request_uri: &str,
    request_version: u64,
    request_line: u32,
    request_character: u32,
) -> bool {
    let current = editor.mode == Mode::Normal
        && lsp_completion_response_matches_current_cursor(
            editor,
            request_uri,
            request_version,
            request_line,
            request_character,
        );
    if current {
        editor.open_rename_prompt(outcome);
    }
    current
}

/// Shows a hover reply if the text has not changed and the cursor is still on
/// the word that was asked about. Off a word, such as on an operator, the
/// cursor must not have moved. A dropped reply leaves an open popup alone.
/// Returns whether the screen needs a redraw.
fn show_hover_if_current(
    editor: &mut Editor,
    contents: Option<String>,
    request_uri: &str,
    request_version: u64,
    request_line: u32,
    request_character: u32,
) -> bool {
    let line = editor.cursor.line;
    let same_place = match editor.word_range_under_cursor() {
        Some((start, end)) => (editor_lsp_col(editor, line, start)
            ..editor_lsp_col(editor, line, end))
            .contains(&request_character),
        None => editor_lsp_cursor_col(editor) == request_character,
    };
    let current = line as u32 == request_line
        && same_place
        && lsp_response_matches_current_buffer(editor, request_uri, request_version);
    if current {
        editor.hover = contents.and_then(|text| nevi::hover::Hover::for_editor(editor, &text));
        if editor.hover.is_none() {
            editor.set_status("No hover info");
        }
    }
    current
}

fn request_selected_completion_resolve(
    editor: &mut Editor,
    mlsp: &mut MultiLspManager,
    last_resolved_completion: &mut Option<u64>,
) {
    let Some((item_id, label, raw_data)) = editor.completion.selected_item().and_then(|item| {
        if item.documentation.is_none() {
            item.raw_data
                .clone()
                .map(|raw_data| (item.item_id, item.label.clone(), raw_data))
        } else {
            None
        }
    }) else {
        return;
    };

    if last_resolved_completion.as_ref() == Some(&item_id) {
        return;
    }

    let Some(path) = editor.buffer().path.clone() else {
        return;
    };
    if !mlsp.is_ready_for_file(&path) {
        return;
    }

    *last_resolved_completion = Some(item_id);
    let _ = mlsp.completion_resolve(&path, raw_data, item_id, label);
}

/// Sends the current file's text to its server if the server has not seen it.
/// The loop does this once per pass; a message that builds on the text cannot
/// wait for that.
fn sync_lsp_text(
    editor: &Editor,
    mlsp: &mut MultiLspManager,
    lsp_current_file: Option<&Path>,
    lsp_synced_version: &mut Option<u64>,
) {
    let buffer = editor.buffer();
    let Some(path) = buffer.path.as_ref() else {
        return;
    };
    if lsp_current_file == Some(path.as_path()) && *lsp_synced_version != Some(buffer.version()) {
        let _ = mlsp.did_change(path, &buffer.content());
        *lsp_synced_version = Some(buffer.version());
    }
}

/// Runs a picked command on the server of the current file, after the edit
/// that came with it.
fn run_server_command(
    editor: &mut Editor,
    mlsp: &mut MultiLspManager,
    command: lsp::ServerCommand,
    lsp_current_file: Option<&Path>,
    lsp_synced_version: &mut Option<u64>,
) {
    let own_edit = editor.status_message.clone();
    editor.applied_server_edit = own_edit.filter(|_| command.after_edit);
    sync_lsp_text(editor, mlsp, lsp_current_file, lsp_synced_version);
    let buffer = editor.buffer();
    if let Some(path) = buffer.path.as_ref() {
        let _ = mlsp.execute_command(path, command, buffer.id(), buffer.version());
    }
}

/// Shows why an edit was refused, behind the one that was applied before it.
fn show_refused_server_edit(editor: &mut Editor, reason: &str) {
    let refused = format!("Server edit refused: {reason}");
    let line = editor.status_message.as_deref().unwrap_or_default();
    match editor.applied_server_edit.as_deref() {
        Some(applied) if line.starts_with(applied) => {
            editor.set_warning(format!("{applied}; {refused}"));
        }
        _ => editor.set_error(refused),
    }
}

/// Shows that a picked command failed. `edited` leaves out an edit whose
/// answer the server did not wait for. The editor knows what came of it.
fn show_failed_command(editor: &mut Editor, title: &str, edited: bool, message: &str) {
    if edited {
        editor.set_warning(format!(
            "Action '{title}' applied its edit, then failed: {message}"
        ));
    } else if let Some(applied) = editor.applied_server_edit.as_deref() {
        editor.set_warning(format!("{applied}; Action '{title}' failed: {message}"));
    } else {
        editor.set_error(format!("Action '{title}' failed: {message}"));
    }
}

/// Applies an edit a running command asks for, shows the result and answers
/// the server. As for a rename, the user must still be at the text the command
/// was picked on. The new text goes out before the answer, so the server's
/// next edit is made for it.
fn apply_server_edit(
    editor: &mut Editor,
    mlsp: &mut MultiLspManager,
    lang: LanguageId,
    edit: lsp::ServerEdit,
    lsp_current_file: Option<&Path>,
    lsp_synced_version: &mut Option<u64>,
) {
    let command = edit.command;
    let current = editor.buffer().id() == command.buffer_id
        && lsp_response_matches_current_buffer(editor, &command.uri, command.buffer_version);
    // A server that keeps its fixes, like ESLint, can send one for older text.
    let old = edit
        .versions
        .iter()
        .any(|(path, version)| !mlsp.has_document_version(lang, path, *version));
    let result = if !current {
        // Of several commands that run, this need not be the last one picked.
        Err(format!(
            "the text or the file changed since '{}' was picked",
            command.title
        ))
    } else if old {
        Err("it is for an older version of the text".to_string())
    } else {
        editor.apply_server_edit(&edit.edits)
    };

    let mut applied_version = None;
    let failure = match result {
        Ok(outcome) => {
            sync_lsp_text(editor, mlsp, lsp_current_file, lsp_synced_version);
            let message = outcome.titled_summary(&edit.title);
            if outcome.total_edits > 0 {
                applied_version = Some(editor.buffer().version());
                editor.applied_server_edit = Some(message.clone());
            }
            if outcome.errors.is_empty() {
                editor.set_status(message);
                None
            } else {
                editor.set_error(message.clone());
                Some(message)
            }
        }
        Err(reason) => {
            show_refused_server_edit(editor, &reason);
            Some(reason)
        }
    };
    let _ = mlsp.apply_edit_result(lang, edit.id, command.uri, applied_version, failure);
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CliStartupAction {
    PrintVersion,
    PrintHelp,
    PrintUsageError(String),
    LaunchEditor(Vec<PathBuf>),
    ViewFile(PathBuf),
    DiffFiles { left: PathBuf, right: PathBuf },
    PickFile(Option<PathBuf>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PickModeAction {
    Continue,
    Cancel,
    Select(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TerminalOutputTarget {
    Stdout,
    Tty,
}

/// What the LSP open check last saw: the buffer path, and whether a language
/// resolved for it.
#[derive(Default)]
struct LspOpenCheck {
    path: Option<PathBuf>,
    has_language: bool,
}

/// Tells the language server which file is current: closes the old one,
/// starts the server for the new one, and sends didOpen when the server is
/// already up (when it is still starting, the `Initialized` handler sends it).
/// Runs once per change of the buffer path, tracked in `check`, so an idle
/// pass costs one comparison and a server that is starting or failed to start
/// is not asked again on every pass. Returns true when it ran.
///
/// A script with no extension gets its language from its first line, which
/// can be typed after the file was opened. Only input changes it, so only the
/// per-key call (`after_key`) looks at the first line again, and only while
/// no language has resolved for the path.
fn sync_lsp_open_file(
    editor: &mut Editor,
    mlsp: &mut MultiLspManager,
    save_runtime: &mut save_runtime::SaveRuntime,
    check: &mut LspOpenCheck,
    after_key: bool,
    lsp_current_file: &mut Option<PathBuf>,
    lsp_synced_version: &mut Option<u64>,
) -> bool {
    if editor.buffer().path.as_deref() == check.path.as_deref() {
        let language_appeared = after_key
            && !check.has_language
            && check.path.as_deref().is_some_and(|path| {
                let first_line = editor.buffer().first_line_prefix();
                mlsp.language_for_path_and_first_line(path, first_line.as_deref())
                    .is_some()
            });
        if !language_appeared {
            return false;
        }
    }
    check.path = editor.buffer().path.clone();

    if let Some(old_path) = lsp_current_file.take() {
        let _ = mlsp.did_close(&old_path);
    }
    let Some(new_path) = check.path.as_ref() else {
        check.has_language = false;
        return true;
    };

    let first_line = editor.buffer().first_line_prefix();
    check.has_language = mlsp
        .language_for_path_and_first_line(new_path, first_line.as_deref())
        .is_some();
    match mlsp.ensure_server_for_file_with_first_line(new_path, first_line.as_deref()) {
        // A file type with no server lands here too and shows that state.
        Ok(_) => editor.set_lsp_state(mlsp.status_and_lifecycle(Some(new_path.as_path()))),
        Err(e) => {
            let message = mlsp
                .language_for_path(new_path)
                .map(|lang| mlsp.user_facing_error(lang, &e.to_string()))
                .unwrap_or_else(|| e.to_string());
            editor.set_lsp_state((lsp::LspStatus::Error, format!("LSP: {}", message)));
        }
    }

    if mlsp.is_ready_for_file(new_path) {
        let text = editor.buffer().content();
        save_runtime.before_current_open(new_path, mlsp);
        if let Err(e) = mlsp.did_open(new_path, &text) {
            editor.set_lsp_state((lsp::LspStatus::Error, format!("LSP: open error: {}", e)));
        } else {
            *lsp_current_file = Some(new_path.clone());
            *lsp_synced_version = Some(editor.buffer().version());
        }
    }
    true
}

/// An LSP request (gd, K, code actions, rename) came before the server was
/// ready. It is dropped, not queued: a jump or popup that lands seconds later,
/// after the cursor has moved on, is worse than asking again. Starts the server
/// if needed and says the request was not sent.
fn drop_lsp_request_until_ready(editor: &mut Editor, mlsp: &mut MultiLspManager, path: &Path) {
    let first_line = editor.buffer().first_line_prefix();
    if let Err(e) = mlsp.ensure_server_for_file_with_first_line(path, first_line.as_deref()) {
        let message = mlsp
            .language_for_path(path)
            .map(|lang| mlsp.user_facing_error(lang, &e.to_string()))
            .unwrap_or_else(|| e.to_string());
        // :checkhealth reads lsp_status, so the pointer holds.
        editor.set_lsp_status(format!("LSP: {}", message));
        editor.set_error(format!("{message}  ·  :checkhealth"));
        return;
    }
    let (state, status) = mlsp.status_and_lifecycle(Some(path));
    editor.set_lsp_state((state, status.clone()));
    if state == lsp::LspStatus::Starting {
        editor.set_status("LSP: still starting, request not sent");
    } else {
        editor.set_status(status);
    }
}

fn version_output() -> String {
    format!("nevi {}", env!("CARGO_PKG_VERSION"))
}

fn help_output() -> String {
    format!(
        "{}

Usage:
  nevi [FILE...]              open files, or the current directory with no arguments
  nevi view <file>            read-only viewer
  nevi diff <left> <right>    read-only diff of two files
  nevi pick [path]            pick a file; Enter prints the path, Esc cancels

Options:
  -h, --help                  print this help
  -V, --version               print the version
  --                          treat all following arguments as paths

Inside the editor, :checkhealth reports config paths and tool status and
<Space>fk lists every keybinding. Docs: https://github.com/anthonyamaro15/nevi",
        version_output()
    )
}

fn terminal_output_target_for_pick_mode(pick_mode: bool) -> TerminalOutputTarget {
    if pick_mode {
        TerminalOutputTarget::Tty
    } else {
        TerminalOutputTarget::Stdout
    }
}

fn startup_action_from_args<I, S>(args: I) -> CliStartupAction
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut args = args.into_iter().map(Into::into);
    let first = args.next();
    let (command, first_path) = match first.as_deref().and_then(OsStr::to_str) {
        Some("--version" | "-V") => return CliStartupAction::PrintVersion,
        Some("--help" | "-h") => return CliStartupAction::PrintHelp,
        Some(cmd @ ("view" | "diff" | "pick")) => (Some(cmd), None),
        _ => (None, first),
    };

    let mut paths = Vec::new();
    let mut operands = first_path.into_iter().chain(args);
    for arg in operands.by_ref() {
        if arg == "--" {
            break;
        }
        if matches!(arg.as_encoded_bytes().first(), Some(b'-' | b'+')) {
            return CliStartupAction::PrintUsageError(format!(
                "unsupported option: {}\nusage: nevi [--] [FILE...]",
                arg.to_string_lossy()
            ));
        }
        paths.push(PathBuf::from(arg));
    }
    paths.extend(operands.map(PathBuf::from));

    match (command, paths.as_slice()) {
        (Some("view"), [path]) => CliStartupAction::ViewFile(path.clone()),
        (Some("view"), _) => {
            CliStartupAction::PrintUsageError("usage: nevi view <file>".to_string())
        }
        (Some("diff"), [left, right]) => CliStartupAction::DiffFiles {
            left: left.clone(),
            right: right.clone(),
        },
        (Some("diff"), _) => {
            CliStartupAction::PrintUsageError("usage: nevi diff <left> <right>".to_string())
        }
        (Some("pick"), []) => CliStartupAction::PickFile(None),
        (Some("pick"), [path]) => CliStartupAction::PickFile(Some(path.clone())),
        (Some("pick"), _) => {
            CliStartupAction::PrintUsageError("usage: nevi pick [path]".to_string())
        }
        _ => CliStartupAction::LaunchEditor(paths),
    }
}

fn pick_mode_action_for_key(editor: &Editor, key: KeyEvent) -> PickModeAction {
    if editor.mode != Mode::Finder || editor.finder.mode != nevi::finder::FinderMode::Files {
        return PickModeAction::Continue;
    }

    match (key.modifiers, key.code) {
        (KeyModifiers::NONE, KeyCode::Enter) => editor
            .finder
            .selected_item()
            .map(|item| PickModeAction::Select(item.path.clone()))
            .unwrap_or(PickModeAction::Continue),
        (KeyModifiers::NONE, KeyCode::Esc)
        | (KeyModifiers::CONTROL, KeyCode::Char('c'))
        | (KeyModifiers::CONTROL, KeyCode::Char('[')) => PickModeAction::Cancel,
        (KeyModifiers::NONE, KeyCode::Char('q'))
            if editor.finder.is_normal_mode() && editor.finder.query.is_empty() =>
        {
            PickModeAction::Cancel
        }
        _ => PickModeAction::Continue,
    }
}

/// Project root for a file opened from the CLI: its repo checkout root when
/// inside one, otherwise the file's own directory (the old behavior). Keeps
/// harpoon pins, the explorer, and the floating terminal repo-scoped instead
/// of scoped to whichever subdirectory the file happened to live in.
fn project_root_for_file(parent: &std::path::Path) -> PathBuf {
    nevi::git::find_repo_root(parent).unwrap_or_else(|| parent.to_path_buf())
}

/// Absolute path for a file argument from the command line. `canonicalize`
/// fails on a file that does not exist yet, so fall back to making the path
/// absolute without touching the disk, then canonicalize the existing parent
/// so a new file inside a symlinked folder resolves exactly like an existing
/// file in that folder would.
fn absolute_path_for_arg(path: &Path) -> PathBuf {
    if let Ok(abs) = nevi::paths::canonicalize(path) {
        return abs;
    }
    // Fails only for an empty argument (or an unreadable cwd): keep it as typed.
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) else {
        return absolute;
    };
    match nevi::paths::canonicalize(parent) {
        // The parent exists (possibly through a symlink): resolve it.
        Ok(real_parent) => real_parent.join(name),
        // Parent folders are missing too; nothing on disk to resolve against.
        Err(_) => absolute,
    }
}

/// Open the files named on the command line, in order, and show the first.
/// A path that can't be opened, such as a folder matched by `nevi *`, is
/// skipped and named in the status line.
fn open_startup_files(editor: &mut Editor, paths: &[PathBuf]) {
    let mut skipped = Vec::new();
    for path in paths {
        if editor.open_file(absolute_path_for_arg(path)).is_err() {
            skipped.push(path.display().to_string());
        }
    }
    // Opening a file focuses its buffer. Keep the argument order but show the first.
    editor.first_buffer();
    if !skipped.is_empty() {
        let mut message = format!("Couldn't open, skipped: {}", skipped.join(", "));
        // Keep an earlier startup message, such as a config error.
        if let Some(earlier) = editor.status_message.take() {
            message = format!("{earlier}; {message}");
        }
        editor.set_warning(message);
    }
}

/// `?` for the event loop: an error ends the loop and takes the normal
/// shutdown path, then `main` returns it.
macro_rules! or_shut_down {
    ($loop:lifetime, $error:ident, $result:expr) => {
        match $result {
            Ok(value) => value,
            Err(err) => {
                $error = Some(anyhow::Error::from(err));
                break $loop;
            }
        }
    };
}

fn main() -> anyhow::Result<()> {
    nevi::terminal::install_panic_hook();
    let process_start = Instant::now();
    let (arg_paths, read_only_view, diff_paths, pick_root) =
        match startup_action_from_args(env::args_os().skip(1)) {
            CliStartupAction::PrintVersion => {
                println!("{}", version_output());
                return Ok(());
            }
            CliStartupAction::PrintHelp => {
                println!("{}", help_output());
                return Ok(());
            }
            CliStartupAction::PrintUsageError(message) => {
                eprintln!("{}", message);
                std::process::exit(2);
            }
            CliStartupAction::LaunchEditor(paths) => (paths, false, None, None),
            CliStartupAction::ViewFile(path) => (vec![path], true, None, None),
            CliStartupAction::DiffFiles { left, right } => {
                (Vec::new(), true, Some((left, right)), None)
            }
            CliStartupAction::PickFile(root) => (Vec::new(), true, None, Some(root)),
        };
    let pick_mode = pick_root.is_some();

    // Profiling is opt-in with NEVI_PROFILE=1/true/yes/on.
    let profile_enabled = profile_enabled_from_env();
    let mut profile_file = if profile_enabled {
        Some(nevi::shada::open_private(&nevi::health::profile_log_path()).ok())
    } else {
        None
    };
    let mut profile_stats = if profile_enabled {
        Some(PerfStats::default())
    } else {
        None
    };

    // Helper macro for profiling
    macro_rules! profile {
        ($file:expr, $($arg:tt)*) => {
            if profile_enabled {
                if let Some(Some(ref mut f)) = $file {
                    let _ = writeln!(f, $($arg)*);
                }
            }
        };
    }
    // Metrics go to the always-on flight recorder only; when NEVI_PROFILE=1,
    // drain_profile_metrics! copies new events into PerfStats and the log file.
    // Editor-internal code records the same way (editor.flight_recorder.record),
    // so deep metrics like syntax_parse reach the profile summary too.
    macro_rules! record_metric {
        ($editor:expr, $stats:expr, $file:expr, $name:literal, $duration:expr) => {{
            $editor.flight_recorder.record($name, $duration);
        }};
    }
    // Copy flight-recorder events newer than `$seq` into the profile stats and
    // log, then advance `$seq`. The ring can wrap within one long operation
    // (e.g. thousands of syntax_parse events from a single gg=G), so report
    // the gap instead of silently undercounting.
    macro_rules! drain_profile_metrics {
        ($editor:expr, $stats:expr, $file:expr, $seq:expr) => {{
            if profile_enabled {
                let first_retained = $editor.flight_recorder.events().next().map(|e| e.sequence);
                if let Some(first) = first_retained {
                    if first > $seq {
                        if let Some(Some(ref mut f)) = $file {
                            let _ =
                                writeln!(f, "# {} events dropped by ring overflow", first - $seq);
                        }
                    }
                }
                for event in $editor.flight_recorder.events() {
                    if event.sequence < $seq {
                        continue;
                    }
                    let elapsed = std::time::Duration::from_micros(event.duration_us as u64);
                    if let Some(ref mut stats) = $stats {
                        stats.record(event.name, elapsed);
                    }
                    if let Some(Some(ref mut f)) = $file {
                        let _ = writeln!(f, "{}: {:?}", event.name, elapsed);
                    }
                }
                // The exit-path drain's bump is never read again; that's fine.
                #[allow(unused_assignments)]
                {
                    $seq = $editor.flight_recorder.next_sequence();
                }
            }
        }};
    }

    // Load configuration
    let mut settings = load_config();
    if read_only_view {
        settings.lsp.enabled = false;
        settings.copilot.enabled = false;
    }
    // Store LSP settings before moving settings into editor
    let lsp_enabled = settings.lsp.enabled;
    let lsp_servers = settings.lsp.servers.clone();
    // Store autosave settings
    let autosave_mode = settings.editor.autosave.clone();
    let autosave_delay = Duration::from_millis(settings.editor.autosave_delay_ms);
    // Store Copilot settings
    let copilot_settings = settings.copilot.clone();

    // Initialize editor with settings
    let mut editor = Editor::new(settings);

    // Profiling drains the flight recorder into PerfStats each loop iteration,
    // but a single long operation (gg=G emits one syntax_parse per line) can
    // outrun the default 2048-event ring before the drain runs. Give profiling
    // sessions enough headroom that per-event counts stay exact (~3MB).
    if profile_enabled {
        editor.flight_recorder = nevi::perf::FlightRecorder::with_capacity(65_536);
    }
    // First flight-recorder sequence not yet drained into the profile log.
    let mut profiled_metric_seq: u64 = 0;

    // Restore persisted session state (macros, registers, marks, search
    // history). A missing or corrupt file loads as empty state.
    editor.apply_shada(nevi::shada::load());

    // Enable finder profiling when profiling is enabled.
    if profile_enabled {
        nevi::terminal::enable_finder_profile();
    }

    // Display any startup errors (config parse errors, etc.)
    let startup_errors = editor.take_startup_errors();
    if !startup_errors.is_empty() {
        // Join multiple errors with semicolons for display
        let error_msg = startup_errors.join("; ");
        editor.set_error(format!("Config has errors: {}", error_msg));
    }

    // Check command line argument - could be file or directory
    let mut initial_file: Option<PathBuf> = None;
    let mut open_file_picker = false;

    if let Some(root_arg) = pick_root {
        let root = match root_arg {
            Some(path) => {
                let abs_path = nevi::paths::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if !abs_path.is_dir() {
                    anyhow::bail!("pick expects a directory: {}", path.display());
                }
                abs_path
            }
            None => env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        };
        editor.set_project_root(root);
        open_file_picker = true;
    }

    if let Some(path) = arg_paths.first() {
        if read_only_view {
            let abs_path = absolute_path_for_arg(path);
            if !abs_path.is_file() {
                anyhow::bail!("view expects an existing file: {}", path.display());
            }
            initial_file = Some(abs_path.clone());
            if let Some(parent) = abs_path.parent() {
                editor.set_project_root(project_root_for_file(parent));
            }
            editor.open_file_read_only(abs_path.clone())?;
            editor.set_status(format!("Read-only view: {}", abs_path.display()));
        } else if path.is_dir() {
            // A leading directory sets the project root and opens the file picker.
            editor.set_project_root(absolute_path_for_arg(path));
            open_file_picker = true;
            open_startup_files(&mut editor, &arg_paths[1..]);
            initial_file = editor.buffer().path.clone();
        } else if path.is_file() || !path.exists() {
            open_startup_files(&mut editor, &arg_paths);
            initial_file = editor.buffer().path.clone();
            let root_file = initial_file
                .clone()
                .unwrap_or_else(|| absolute_path_for_arg(path));
            if let Some(parent) = root_file.parent() {
                editor.set_project_root(project_root_for_file(parent));
            }
        }
    }

    if let Some((left, right)) = diff_paths {
        let diff_width = crossterm::terminal::size()
            .map(|(width, _)| width as usize)
            .unwrap_or(120);
        let diff =
            nevi::file_diff::render_file_diff_from_paths_with_width(&left, &right, diff_width)
                .map_err(anyhow::Error::msg)?;
        editor.open_virtual_read_only_buffer("[diff]", &diff, Some("nevi.diff"));
        editor.set_status(format!(
            "Read-only diff: {} -> {}",
            left.display(),
            right.display()
        ));
    }

    // If no argument, use current directory as project root
    if arg_paths.is_empty() && !pick_mode {
        if let Ok(cwd) = env::current_dir() {
            editor.set_project_root(cwd);
        }
    }

    // Initialize git repository for git signs
    editor.init_git();

    // Files opened before Git was initialized still need their signs.
    if initial_file.is_some() {
        editor.update_all_git_diffs();
    }

    // Initialize terminal
    let mut terminal = match terminal_output_target_for_pick_mode(pick_mode) {
        TerminalOutputTarget::Stdout => Terminal::new()?,
        TerminalOutputTarget::Tty => Terminal::new_tty()?,
    };

    // Get initial size
    let (width, height) = Terminal::size()?;
    editor.set_size(width, height);

    // If we opened a directory, open the file picker
    if open_file_picker {
        editor.open_finder_files();
    }

    // Initialize Multi-LSP manager if enabled
    // Servers are started lazily when files of that type are opened
    let mut multi_lsp: Option<MultiLspManager> = None;
    let mut lsp_current_file: Option<PathBuf> = None; // Track which file LSP knows about
    // Buffer version the LSP last received (did_open or did_change) for
    // lsp_current_file. Changes are sent once per loop iteration, not per
    // keystroke; this survives skipped iterations so no edit is ever lost.
    let mut lsp_synced_version: Option<u64> = None;
    // Buffer path the open check last ran for. Unlike lsp_current_file it is
    // set even when the server is still starting or failed to start, so the
    // check runs once per file change and not on every loop pass.
    let mut lsp_open_check = LspOpenCheck::default();
    let mut save_runtime = save_runtime::SaveRuntime::default();

    if lsp_enabled {
        // Collect configured root markers so workspace detection is not Cargo-only.
        let mut root_markers: Vec<String> = Vec::new();
        for cfg in [
            &lsp_servers.rust,
            &lsp_servers.typescript,
            &lsp_servers.javascript,
            &lsp_servers.css,
            &lsp_servers.json,
            &lsp_servers.toml,
            &lsp_servers.markdown,
            &lsp_servers.html,
            &lsp_servers.python,
            &lsp_servers.php,
            &lsp_servers.go,
            &lsp_servers.ruby,
            &lsp_servers.shell,
            &lsp_servers.swift,
            &lsp_servers.typst,
        ] {
            for marker in &cfg.root_patterns {
                if marker.trim().is_empty() {
                    continue;
                }
                if !root_markers.iter().any(|existing| existing == marker) {
                    root_markers.push(marker.clone());
                }
            }
        }
        if root_markers.is_empty() {
            root_markers.push("Cargo.toml".to_string());
        }

        // Determine workspace root - prefer project root, fall back to file's workspace
        let workspace_root = if let Some(ref project_root) = editor.project_root {
            find_workspace_root(project_root.as_path(), &root_markers)
        } else if let Some(ref path) = initial_file {
            find_workspace_root(path.as_path(), &root_markers)
        } else {
            env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        };

        // Create MultiLspManager with all server configs
        let mgr = MultiLspManager::new(
            workspace_root,
            lsp_servers.rust,
            lsp_servers.typescript,
            lsp_servers.javascript,
            lsp_servers.css,
            lsp_servers.json,
            lsp_servers.toml,
            lsp_servers.markdown,
            lsp_servers.html,
            lsp_servers.python,
            lsp_servers.php,
            lsp_servers.go,
            lsp_servers.ruby,
            lsp_servers.shell,
            lsp_servers.swift,
            lsp_servers.typst,
        );
        multi_lsp = Some(mgr);
        editor.set_lsp_status("LSP: (no server)");
    }

    // Initialize Copilot manager if enabled
    let mut copilot: Option<CopilotManager> = None;
    if copilot_settings.enabled {
        let mut mgr = CopilotManager::new(copilot_settings);
        // Try to start the Copilot server
        match mgr.start() {
            Ok(()) => {
                // Started successfully, will get Initialized notification later
            }
            Err(e) => {
                // Failed to start - don't block the editor. A machine that
                // simply has no Copilot stays quiet; `:CopilotStatus` still
                // gives the reason.
                if mgr.should_report_start_error(&e) {
                    editor.set_status(format!("Copilot: {}", e));
                }
            }
        }
        copilot = Some(mgr);
    }

    // Copilot debouncing: delay completion requests
    let copilot_debounce = Duration::from_millis(150);
    let mut copilot_last_request: Option<Instant> = None;
    let mut copilot_current_file: Option<PathBuf> = None; // Track which file Copilot knows about
    // Same batching contract as lsp_synced_version, for Copilot.
    let mut copilot_synced_version: Option<u64> = None;

    let debounce = Duration::from_millis(200);
    let poll_timeout = Duration::from_millis(16);
    let mut needs_redraw = true;
    let render_interval = Duration::from_millis(16);
    let lsp_render_interval = Duration::from_millis(50);
    let lsp_status_redraw_throttle = Duration::from_millis(100);
    let mut last_render = Instant::now() - render_interval;
    let mut last_lsp_status_redraw_at: Option<Instant> = None;
    let mut deferred_lsp_status_redraw_at: Option<Instant> = None;
    let max_key_events_per_frame: usize = 8;
    let mut redraw_from_input = false;
    let mut terminal_redraw_pending = false;
    let typing_pause = Duration::from_millis(50);
    let mut last_input_at: Option<Instant> = None;

    // Completion debouncing: delay completion requests to avoid flooding LSP
    // Stores (request_time, path, line, col) - request is sent after debounce period
    let completion_debounce = Duration::from_millis(50);
    let mut completion_pending: Option<(Instant, PathBuf, u32, u32)> = None;
    // Signature help typed on `(` or `,`, sent after the batched did_change
    // so the server sees the character that triggered it.
    let mut signature_help_pending: Option<(PathBuf, u32, u32)> = None;

    // Track which completion item we've already requested resolve for
    // (to avoid spamming resolve requests on every key press)
    let mut last_resolved_completion: Option<u64> = None;

    // Finder preview debouncing: delay preview updates to avoid tree-sitter parsing on every keystroke
    let preview_debounce = Duration::from_millis(50);
    let mut preview_pending_since: Option<Instant> = None;
    let mut pick_result: Option<PathBuf> = None;

    // Grep search debouncing: delay grep searches to avoid searching on every keystroke
    let grep_debounce = Duration::from_millis(150);
    let mut grep_pending_since: Option<Instant> = None;

    // Setup is done; freeze the start screen's "ready in Nms" number here.
    editor.startup_ready_ms = Some(process_start.elapsed().as_millis());
    profile!(
        profile_file,
        "startup_ready_ms: {}",
        process_start.elapsed().as_millis()
    );

    nevi::terminal::install_shutdown_signals();
    let mut loop_error: Option<anyhow::Error> = None;

    // Main event loop
    let mut loop_start = Instant::now();
    'main_loop: loop {
        // SIGTERM and SIGHUP shut down like :qa!
        if let Some(signal) = nevi::terminal::take_shutdown_signal() {
            if signal == nevi::terminal::ShutdownSignal::HangUp {
                terminal.forget_lost_tty();
            }
            break 'main_loop;
        }

        // Track loop cycle time
        let cycle_time = loop_start.elapsed();
        if cycle_time.as_millis() > 100 {
            record_metric!(
                editor,
                profile_stats,
                profile_file,
                "slow_cycle",
                cycle_time
            );
        }
        loop_start = Instant::now();

        if or_shut_down!('main_loop, loop_error, terminal.poll_key(poll_timeout)) {
            let mut events_processed = 0usize;
            loop {
                if events_processed >= max_key_events_per_frame {
                    break;
                }
                let prev_buffer = editor.buffer().id();
                let prev_version = editor.buffer().version();
                if let Some(event) = or_shut_down!('main_loop, loop_error, terminal.read_event()) {
                    // Handle focus gained for autoread
                    let key = match event {
                        EditorEvent::FocusGained => {
                            // Refresh state that may have changed while unfocused.
                            let reload_result = editor.handle_focus_gained();
                            if let Some(msg) = reload_result {
                                editor.set_status(msg);
                            }
                            needs_redraw = true;
                            continue 'main_loop; // No key to handle
                        }
                        EditorEvent::Resize(cols, rows) => {
                            editor.set_size(cols, rows);
                            needs_redraw = true;
                            redraw_from_input = true;
                            continue 'main_loop;
                        }
                        EditorEvent::Mouse(mouse) => {
                            if editor.floating_terminal.is_visible() {
                                let terminal_settings = &editor.settings.terminal;
                                let content_area = nevi::floating_terminal::content_area_for_screen(
                                    editor.term_width,
                                    editor.term_height,
                                    terminal_settings.popup_width_ratio,
                                    terminal_settings.popup_height_ratio,
                                );
                                match editor
                                    .floating_terminal
                                    .send_mouse_event(mouse, content_area)
                                {
                                    TerminalMouseEventResult::Ignored => {}
                                    TerminalMouseEventResult::Handled => {
                                        last_input_at = Some(Instant::now());
                                        terminal_redraw_pending = true;
                                    }
                                }
                            } else {
                                let t_handle_mouse = Instant::now();
                                let handled = nevi::mouse::handle_mouse_event(&mut editor, mouse);
                                record_metric!(
                                    editor,
                                    profile_stats,
                                    profile_file,
                                    "handle_mouse",
                                    t_handle_mouse.elapsed()
                                );
                                if handled {
                                    // Multiple wheel ticks in one input batch
                                    // each mutate state here; a single render
                                    // follows the batch.
                                    needs_redraw = true;
                                    redraw_from_input = true;
                                    last_input_at = Some(Instant::now());
                                }
                            }
                            let more_input = finish_input_batch_event(
                                &terminal,
                                &mut events_processed,
                                max_key_events_per_frame,
                            );
                            if !or_shut_down!('main_loop, loop_error, more_input) {
                                break;
                            }
                            continue;
                        }
                        EditorEvent::Paste(text) => {
                            if editor.floating_terminal.is_visible() {
                                if editor.floating_terminal.send_paste(&text) {
                                    last_input_at = Some(Instant::now());
                                    terminal_redraw_pending = true;
                                }
                                let more_input = finish_input_batch_event(
                                    &terminal,
                                    &mut events_processed,
                                    max_key_events_per_frame,
                                );
                                if !or_shut_down!('main_loop, loop_error, more_input) {
                                    break;
                                }
                                continue;
                            }
                            // Taken as text, never as keys, then on to the
                            // same bookkeeping as a typed edit.
                            editor.hover = None;
                            editor.show_diagnostic_float = false;
                            editor.paste_text(&text);
                            editor.mark_bufferline_damage();
                            last_input_at = Some(Instant::now());
                            None
                        }
                        EditorEvent::Key(k) => Some(k),
                    };

                    let mut key_went_to_terminal = false;
                    if let Some(key) = key {
                        // Ctrl-d / Ctrl-u page a hover that doesn't fit; any
                        // other key closes it.
                        if nevi::terminal::scroll_hover(&mut editor, key) {
                            last_input_at = Some(Instant::now());
                            needs_redraw = true;
                            redraw_from_input = true;
                            let more_input = finish_input_batch_event(
                                &terminal,
                                &mut events_processed,
                                max_key_events_per_frame,
                            );
                            if !or_shut_down!('main_loop, loop_error, more_input) {
                                break;
                            }
                            continue;
                        }
                        editor.hover = None;
                        // Dismiss diagnostic float on any key press (it can be reopened with gl)
                        editor.show_diagnostic_float = false;

                        if pick_mode {
                            match pick_mode_action_for_key(&editor, key) {
                                PickModeAction::Select(path) => {
                                    pick_result = Some(path);
                                    break 'main_loop;
                                }
                                PickModeAction::Cancel => break 'main_loop,
                                PickModeAction::Continue => {}
                            }
                        }

                        if editor.floating_terminal.is_visible() {
                            if editor.floating_terminal.handle_search_key(key) {
                                last_input_at = Some(Instant::now());
                                terminal_redraw_pending = true;
                                let more_input = finish_input_batch_event(
                                    &terminal,
                                    &mut events_processed,
                                    max_key_events_per_frame,
                                );
                                if !or_shut_down!('main_loop, loop_error, more_input) {
                                    break;
                                }
                                continue;
                            }

                            let has_selection = editor.floating_terminal.has_selection();
                            let platform_copy = is_terminal_selection_platform_copy_key(key);
                            let selection_copy =
                                has_selection && is_terminal_selection_copy_key(key);
                            if platform_copy || selection_copy {
                                if let Some(text) = editor.floating_terminal.copy_selection() {
                                    editor.registers.yank(None, RegisterContent::Chars(text));
                                    editor.check_clipboard_error();
                                    editor.set_status("Terminal selection copied");
                                } else {
                                    editor.set_status("No terminal selection");
                                }
                                last_input_at = Some(Instant::now());
                                needs_redraw = true;
                                redraw_from_input = true;
                                let more_input = finish_input_batch_event(
                                    &terminal,
                                    &mut events_processed,
                                    max_key_events_per_frame,
                                );
                                if !or_shut_down!('main_loop, loop_error, more_input) {
                                    break;
                                }
                                continue;
                            }

                            if has_selection && is_terminal_selection_clear_key(key) {
                                editor.floating_terminal.clear_selection();
                                last_input_at = Some(Instant::now());
                                terminal_redraw_pending = true;
                                let more_input = finish_input_batch_event(
                                    &terminal,
                                    &mut events_processed,
                                    max_key_events_per_frame,
                                );
                                if !or_shut_down!('main_loop, loop_error, more_input) {
                                    break;
                                }
                                continue;
                            }
                        }

                        // Check for manual completion trigger (Ctrl+Space) in insert mode
                        let manual_completion = editor.mode == Mode::Insert
                            && !editor.floating_terminal.is_visible()
                            && key.modifiers == KeyModifiers::CONTROL
                            && key.code == KeyCode::Char(' ');

                        if manual_completion {
                            // Request completion from LSP (only if ready for this file type)
                            if let Some(ref mut mlsp) = multi_lsp {
                                if let Some(path) = editor.buffer().path.clone() {
                                    if mlsp.is_ready_for_file(&path) {
                                        let _ = mlsp.completion(
                                            &path,
                                            editor.cursor.line as u32,
                                            editor_lsp_cursor_col(&editor),
                                            editor.buffer().version(),
                                        );
                                    }
                                }
                            }
                        } else {
                            let t_handle_key = Instant::now();
                            let mode_before = editor.mode;
                            let terminal_visible_before_key = editor.floating_terminal.is_visible();
                            handle_key(&mut editor, key);
                            key_went_to_terminal = terminal_visible_before_key
                                && editor.floating_terminal.is_visible();
                            let elapsed = t_handle_key.elapsed();
                            record_metric!(
                                editor,
                                profile_stats,
                                profile_file,
                                "handle_key",
                                elapsed
                            );
                            // Only log slow handle_key operations (>1ms) with details
                            if elapsed.as_micros() > 1000 {
                                profile!(
                                    profile_file,
                                    "SLOW handle_key: {:?} mode={:?} key={:?}",
                                    elapsed,
                                    mode_before,
                                    key.code
                                );
                            }
                        }
                        last_input_at = Some(Instant::now());

                        if key_went_to_terminal {
                            let more_input = finish_input_batch_event(
                                &terminal,
                                &mut events_processed,
                                max_key_events_per_frame,
                            );
                            if !or_shut_down!('main_loop, loop_error, more_input) {
                                break;
                            }
                            continue;
                        }
                    }

                    // Resolve completion documentation/details for the selected item.
                    if editor.completion.active {
                        if let Some(ref mut mlsp) = multi_lsp {
                            request_selected_completion_resolve(
                                &mut editor,
                                mlsp,
                                &mut last_resolved_completion,
                            );
                        }
                    } else {
                        // Clear tracking when completion popup closes
                        last_resolved_completion = None;
                    }

                    // Restart is the one action that must work even after a failed start.
                    if let Some(action) = editor.pending_lsp_action.take() {
                        if let Some(ref mut mlsp) = multi_lsp {
                            if let Some(path) = editor.buffer().path.clone() {
                                if action != LspAction::Restart && !mlsp.is_ready_for_file(&path) {
                                    drop_lsp_request_until_ready(&mut editor, mlsp, &path);
                                } else {
                                    let line = editor.cursor.line as u32;
                                    let col = editor_lsp_cursor_col(&editor);
                                    match action {
                                        LspAction::Restart => {
                                            match mlsp.restart_server_for_file(&path) {
                                                Ok(restarted) => {
                                                    if restarted {
                                                        lsp_current_file = None;
                                                        lsp_synced_version = None;
                                                    }
                                                    editor.set_lsp_state(
                                                        mlsp.status_and_lifecycle(Some(&path)),
                                                    );
                                                }
                                                Err(e) => editor
                                                    .set_error(format!("LSP restart failed: {e}")),
                                            }
                                        }
                                        LspAction::GotoDefinition => {
                                            let _ = mlsp.goto_definition(&path, line, col);
                                        }
                                        LspAction::GotoDeclaration => {
                                            let _ = mlsp.goto_declaration(&path, line, col);
                                        }
                                        LspAction::GotoImplementation => {
                                            let _ = mlsp.goto_implementation(&path, line, col);
                                        }
                                        LspAction::Hover => {
                                            let _ = mlsp.hover(
                                                &path,
                                                line,
                                                col,
                                                editor.buffer().version(),
                                            );
                                        }
                                        LspAction::FindReferences => {
                                            let _ = mlsp.references(&path, line, col);
                                        }
                                        LspAction::CodeActions => {
                                            // Get diagnostics at cursor position
                                            let diagnostics = editor
                                                .all_diagnostics_at_cursor()
                                                .into_iter()
                                                .map(|diagnostic| {
                                                    diagnostic_to_lsp_offsets(&editor, diagnostic)
                                                })
                                                .collect::<Vec<_>>();
                                            // Use full line range to get all code actions (import fixes, etc.)
                                            let line_len =
                                                editor_lsp_line_len(&editor, editor.cursor.line);
                                            let _ = mlsp.code_action(
                                                &path,
                                                line,
                                                0, // start of line
                                                line,
                                                line_len, // end of line
                                                editor.buffer().version(),
                                                diagnostics,
                                            );
                                        }
                                        LspAction::PrepareRename => {
                                            let _ = mlsp.prepare_rename(
                                                &path,
                                                line,
                                                col,
                                                editor.buffer().version(),
                                            );
                                        }
                                        LspAction::RenameSymbol(new_name) => {
                                            let _ = mlsp.rename(
                                                &path,
                                                line,
                                                col,
                                                new_name,
                                                editor.buffer().version(),
                                            );
                                        }
                                        LspAction::ExecuteCommand(command) => {
                                            run_server_command(
                                                &mut editor,
                                                mlsp,
                                                command,
                                                lsp_current_file.as_deref(),
                                                &mut lsp_synced_version,
                                            );
                                        }
                                    }
                                }
                            } else {
                                editor.set_status("No file path for LSP");
                            }
                        } else {
                            editor.set_status("LSP not available");
                        }
                    }

                    // Handle pending Copilot actions
                    if let Some(action) = editor.pending_copilot_action.take() {
                        if let Some(ref mut cop) = copilot {
                            match action {
                                CopilotAction::Auth => {
                                    if !cop.is_running() {
                                        // Nothing to sign in to: say why.
                                        editor.set_status(cop.status_string());
                                    } else if let Err(e) = cop.sign_in() {
                                        editor.set_status(format!("Copilot auth error: {}", e));
                                    } else {
                                        editor.set_status("Copilot: Check for sign-in prompt...");
                                    }
                                }
                                CopilotAction::SignOut => {
                                    if let Err(e) = cop.sign_out() {
                                        editor.set_status(format!("Copilot sign-out error: {}", e));
                                    } else {
                                        editor.set_status("Copilot: Signed out");
                                    }
                                }
                                CopilotAction::Status => {
                                    editor.set_status(cop.status_string());
                                }
                                CopilotAction::Toggle => {
                                    cop.toggle();
                                    if cop.is_enabled() {
                                        editor.set_status("Copilot: Enabled");
                                    } else {
                                        editor.set_status("Copilot: Disabled");
                                        editor.copilot_ghost = None;
                                    }
                                }
                                CopilotAction::Accept => {
                                    // Accept the current Copilot completion
                                    if let Some(completion) = cop.accept_completion() {
                                        apply_copilot_completion(&mut editor, &completion);
                                        editor.copilot_ghost = None;
                                    }
                                }
                                CopilotAction::CycleNext => {
                                    cop.cycle_next();
                                    sync_copilot_ghost(&mut editor, cop);
                                }
                                CopilotAction::CyclePrev => {
                                    cop.cycle_prev();
                                    sync_copilot_ghost(&mut editor, cop);
                                }
                                CopilotAction::Dismiss => {
                                    cop.reject_completions();
                                    editor.copilot_ghost = None;
                                }
                            }
                        } else {
                            editor.set_status("Copilot not available");
                        }
                    }

                    // Opening a file from the finder or a buffer switch changes the
                    // current file. Checked here, per key, so a request on the next
                    // key of the same batch goes to an opened file, and so a shebang
                    // typed into a script with no extension starts its server. The
                    // pass after render covers changes that came without a key.
                    if let Some(ref mut mlsp) = multi_lsp {
                        sync_lsp_open_file(
                            &mut editor,
                            mlsp,
                            &mut save_runtime,
                            &mut lsp_open_check,
                            true,
                            &mut lsp_current_file,
                            &mut lsp_synced_version,
                        );
                    }

                    // Track file changes for Copilot and send did_open/did_close
                    // Only update copilot_current_file when did_open is actually sent
                    let copilot_file = editor.buffer().path.clone();
                    if copilot_file != copilot_current_file {
                        if let Some(ref mut cop) = copilot {
                            if cop.status == CopilotStatus::Ready {
                                // Close the old file if we had one
                                if let Some(ref old_path) = copilot_current_file {
                                    let old_uri = lsp::path_to_uri(old_path);
                                    let _ = cop.did_close(&old_uri);
                                }

                                // Open the new file
                                if let Some(ref new_path) = copilot_file {
                                    let uri = lsp::path_to_uri(new_path);
                                    let text = editor.buffer().content();
                                    let version = editor.buffer().version() as i32;
                                    let first_line = editor.buffer().first_line_prefix();
                                    let lang_id = LanguageId::from_path_and_first_line(
                                        new_path,
                                        first_line.as_deref(),
                                    )
                                    .map(|l| l.as_lsp_id().to_string())
                                    .unwrap_or_else(|| "plaintext".to_string());
                                    let _ = cop.did_open(&uri, &lang_id, version, &text);
                                    copilot_synced_version = Some(editor.buffer().version());
                                }
                                // Only update tracking when we actually sent did_open
                                copilot_current_file = copilot_file;
                            }
                        }
                    }

                    let new_version = editor.buffer().version();
                    if new_version != prev_version {
                        editor.note_buffer_change();

                        // Switching buffers can change the version without an edit.
                        if autosave_mode == AutosaveMode::AfterDelay
                            && editor.buffer().id() == prev_buffer
                        {
                            save_runtime
                                .schedule_autosave(&editor, Instant::now() + autosave_delay);
                        }

                        // Clone path once for reuse in LSP and Copilot notifications
                        let current_buffer_path = editor.buffer().path.clone();

                        // did_change is NOT sent here. Changes are batched and
                        // sent once per loop iteration (see the sync block
                        // after input handling), so a coalesced burst of
                        // keystrokes serializes the document once, not once
                        // per key.

                        // Continue LSP triggers
                        if let Some(ref mut mlsp) = multi_lsp {
                            if let Some(ref path) = current_buffer_path {
                                if mlsp.is_ready_for_file(path) {
                                    // Check for auto-completion triggers (. or :: or word chars)
                                    // Use debouncing to avoid flooding LSP with requests
                                    // Don't re-trigger if completion popup is already active (preserves resolved docs)
                                    // Explicit triggers like Ctrl+Space or isIncomplete refresh bypass this
                                    // A paste is not typing: it opens no popup.
                                    if key.is_some()
                                        && editor.mode == Mode::Insert
                                        && !editor.completion.active
                                        && should_trigger_completion(&editor)
                                    {
                                        completion_pending = Some((
                                            Instant::now(),
                                            path.clone(),
                                            editor.cursor.line as u32,
                                            editor_lsp_cursor_col(&editor),
                                        ));
                                    }

                                    // Check for signature help triggers (( or ,)
                                    if key.is_some()
                                        && editor.mode == Mode::Insert
                                        && should_trigger_signature_help(&editor)
                                    {
                                        signature_help_pending = Some((
                                            path.clone(),
                                            editor.cursor.line as u32,
                                            editor_lsp_cursor_col(&editor),
                                        ));
                                    }
                                }
                            }
                        }

                        // Request Copilot completions (with debouncing)
                        if let Some(ref mut cop) = copilot {
                            if cop.is_enabled() && cop.status == CopilotStatus::Ready {
                                // Clear stale ghost text if cursor moved to different line
                                // or moved BEFORE the trigger column (typing backwards/deleting)
                                let is_stale = cop.ghost_text.as_ref().map_or(false, |g| {
                                    g.trigger_line != editor.cursor.line
                                        || editor.cursor.col < g.trigger_col
                                });
                                if is_stale {
                                    cop.reject_completions();
                                    editor.copilot_ghost = None;
                                }

                                // Check if we should request new completions
                                // Request when: in insert mode and no current ghost text
                                // Note: We allow requests even with LSP popup active (they can coexist)
                                let ghost_renderable =
                                    cop.ghost_text.as_ref().map_or(false, |ghost| {
                                        if !ghost.visible {
                                            return false;
                                        }
                                        if ghost.trigger_line != editor.cursor.line
                                            || editor.cursor.col < ghost.trigger_col
                                        {
                                            return false;
                                        }
                                        ghost
                                            .current()
                                            .and_then(|completion| {
                                                copilot_inline_completion(&editor, completion)
                                            })
                                            .map(|(inline, _)| !inline.is_empty())
                                            .unwrap_or(false)
                                    });
                                let should_request =
                                    editor.mode == Mode::Insert && !ghost_renderable;

                                if should_request {
                                    let now = Instant::now();
                                    let can_request = match copilot_last_request {
                                        Some(last) => now.duration_since(last) >= copilot_debounce,
                                        None => true,
                                    };

                                    if can_request {
                                        if let Some(path) = editor.buffer().path.clone() {
                                            // Get current line content for UTF-16 conversion
                                            let line_content = editor
                                                .buffer()
                                                .line(editor.cursor.line)
                                                .map(|l| l.to_string())
                                                .unwrap_or_default();

                                            // Get full source content (required by Copilot)
                                            let source = editor.buffer().content();

                                            // Get language ID
                                            let first_line = editor.buffer().first_line_prefix();
                                            let lang_id = LanguageId::from_path_and_first_line(
                                                &path,
                                                first_line.as_deref(),
                                            )
                                            .map(|l| l.as_lsp_id().to_string())
                                            .unwrap_or_else(|| "plaintext".to_string());

                                            // Get relative path
                                            let relative_path = editor
                                                .project_root
                                                .as_ref()
                                                .and_then(|root| path.strip_prefix(root).ok())
                                                .map(|p| p.to_string_lossy().to_string())
                                                .unwrap_or_else(|| {
                                                    path.to_string_lossy().to_string()
                                                });

                                            let uri = lsp::path_to_uri(&path);
                                            let version = editor.buffer().version() as i32;

                                            let _ = cop.request_completions_with_line(
                                                &uri,
                                                version,
                                                editor.cursor.line,
                                                editor.cursor.col,
                                                &line_content,
                                                &source,
                                                &lang_id,
                                                &relative_path,
                                                editor.get_effective_tab_width() as u32,
                                                true, // insert_spaces
                                            );
                                            copilot_last_request = Some(now);
                                        }
                                    }
                                }
                            }

                            // Update editor ghost text from Copilot state
                            // Note: Ghost text can coexist with LSP completion popup
                            sync_copilot_ghost(&mut editor, cop);
                        }
                    }

                    // Runs every frame, not just on buffer changes, so moving
                    // the cursor off the call dismisses it too.
                    if editor.mode == Mode::Insert && should_dismiss_signature_help(&editor) {
                        editor.signature_help = None;
                        editor.signature_help_trigger = None;
                    }

                    editor.maybe_update_syntax();
                    needs_redraw = true;
                    redraw_from_input = true;
                }
                // Keys typed after Ctrl-Z belong to the shell, so stop reading.
                if editor.pending_suspend {
                    break;
                }
                let more_input = finish_input_batch_event(
                    &terminal,
                    &mut events_processed,
                    max_key_events_per_frame,
                );
                if !or_shut_down!('main_loop, loop_error, more_input) {
                    break;
                }
            }
            // Note: Don't set needs_redraw for events we don't handle (FocusLost, Mouse, etc.)
        } else {
            let t_syntax = Instant::now();
            let syntax_updated = editor.maybe_update_syntax_debounced(debounce);
            if syntax_updated {
                record_metric!(
                    editor,
                    profile_stats,
                    profile_file,
                    "syntax_update",
                    t_syntax.elapsed()
                );
                needs_redraw = true;
            }
        }

        // Send buffer changes to LSP and Copilot once per loop iteration
        // instead of once per keystroke. A coalesced input burst serializes
        // the document a single time, shared by both consumers. The synced
        // versions persist across iterations, so a batch skipped by an early
        // continue is picked up on the next pass and nothing is ever lost.
        {
            let doc_version = editor.buffer().version();
            let doc_path = editor.buffer().path.clone();
            let mut shared_text: Option<String> = None;

            if let (Some(mlsp), Some(path)) = (multi_lsp.as_mut(), doc_path.as_ref()) {
                if lsp_current_file.as_deref() == Some(path.as_path())
                    && lsp_synced_version != Some(doc_version)
                    && mlsp.is_ready_for_file(path)
                {
                    let t_lsp = Instant::now();
                    let text = shared_text.get_or_insert_with(|| editor.buffer().content());
                    let _ = mlsp.did_change(path, text);
                    record_metric!(
                        editor,
                        profile_stats,
                        profile_file,
                        "lsp_did_change",
                        t_lsp.elapsed()
                    );
                    lsp_synced_version = Some(doc_version);
                }
            }

            if let (Some(cop), Some(path)) = (copilot.as_mut(), doc_path.as_ref()) {
                if cop.status == CopilotStatus::Ready
                    && copilot_current_file.as_deref() == Some(path.as_path())
                    && copilot_synced_version != Some(doc_version)
                {
                    let t_cop = Instant::now();
                    let uri = lsp::path_to_uri(path);
                    let text = shared_text.get_or_insert_with(|| editor.buffer().content());
                    let _ = cop.did_change(&uri, doc_version as i32, text);
                    record_metric!(
                        editor,
                        profile_stats,
                        profile_file,
                        "copilot_did_change",
                        t_cop.elapsed()
                    );
                    copilot_synced_version = Some(doc_version);
                }
            }
        }

        // After the didChange above, so a `:w` in the same input batch as an
        // edit reaches the server as didChange then didSave.
        for path in editor.take_written_paths() {
            if let Some(mlsp) = multi_lsp.as_mut() {
                let _ = mlsp.did_save(&path);
            }
        }

        // Sent after the did_change sync above: asked before it, the server
        // answers for the text without the `(` and returns nothing.
        if let Some((path, line, col)) = signature_help_pending.take() {
            if let Some(ref mut mlsp) = multi_lsp {
                if mlsp.is_ready_for_file(&path) {
                    let _ = mlsp.signature_help(&path, line, col);
                }
            }
        }

        // Handle isIncomplete: re-request completions if filter text changed.
        // Runs after the did_change sync above so the server filters against
        // the batch's final text, not the previous one.
        if editor.needs_completion_refresh {
            editor.needs_completion_refresh = false;
            if let Some(ref mut mlsp) = multi_lsp {
                if let Some(path) = editor.buffer().path.clone() {
                    if mlsp.is_ready_for_file(&path) {
                        let _ = mlsp.completion(
                            &path,
                            editor.cursor.line as u32,
                            editor_lsp_cursor_col(&editor),
                            editor.buffer().version(),
                        );
                    }
                }
            }
        }

        let input_pending = terminal.poll_key(Duration::from_millis(0));
        let input_pending = or_shut_down!('main_loop, loop_error, input_pending);
        let typing_recently = last_input_at.map_or(false, |t| t.elapsed() < typing_pause);
        let skip_notifications = input_pending || typing_recently;

        // Process LSP notifications (non-blocking). While input is active, keep a
        // small budget so progress/status/hover responses do not freeze behind
        // cursor repeat, but avoid draining a large batch in one frame.
        let lsp_notification_limit = if skip_notifications { Some(4) } else { None };
        {
            if let Some(ref mut mlsp) = multi_lsp {
                let t_lsp_poll = Instant::now();
                let mut lsp_notification_count = 0;
                for (lang, notification) in mlsp.poll_notifications_limited(lsp_notification_limit)
                {
                    lsp_notification_count += 1;
                    match notification {
                        LspNotification::Initialized => {
                            // Update status - server is now ready
                            let current_path = editor.buffer().path.clone();
                            editor.set_lsp_state(
                                mlsp.status_and_lifecycle(
                                    current_path.as_ref().map(|p| p.as_path()),
                                ),
                            );

                            // Now that this server is ready, send did_open for current file if it matches
                            if let Some(path) = current_path {
                                if mlsp.language_for_path(&path) == Some(lang) {
                                    let text = editor.buffer().content();
                                    save_runtime.before_current_open(&path, mlsp);
                                    if let Err(e) = mlsp.did_open(&path, &text) {
                                        editor.set_lsp_state((
                                            lsp::LspStatus::Error,
                                            format!("LSP: open error: {}", e),
                                        ));
                                    } else {
                                        lsp_current_file = Some(path);
                                        lsp_synced_version = Some(editor.buffer().version());
                                    }
                                }
                            }
                            needs_redraw = true;
                        }
                        LspNotification::Error { message } => {
                            // The manager marks only fatal errors on the failing
                            // server, so the glyph turns red for the current
                            // buffer's server and not for request noise from others.
                            let current_path = editor.buffer().path.clone();
                            let (state, _) = mlsp
                                .status_and_lifecycle(current_path.as_ref().map(|p| p.as_path()));
                            let text = mlsp.user_facing_error(lang, &message);
                            editor.set_lsp_state((state, format!("LSP: {}", text)));
                            // A server that died or never started is worth a
                            // line; request noise only feeds :checkhealth.
                            let current_lang = current_path
                                .as_ref()
                                .and_then(|p| mlsp.language_for_path(p));
                            if state == lsp::LspStatus::Error && current_lang == Some(lang) {
                                editor.set_error(format!("{text}  ·  :checkhealth"));
                            }
                            needs_redraw = true;
                        }
                        LspNotification::Diagnostics {
                            uri, diagnostics, ..
                        } => {
                            let t_diag = Instant::now();
                            let diag_count = diagnostics.len();
                            // Store diagnostics for rendering
                            let errors = diagnostics
                                .iter()
                                .filter(|d| {
                                    matches!(d.severity, lsp::types::DiagnosticSeverity::Error)
                                })
                                .count();
                            let warnings = diagnostics
                                .iter()
                                .filter(|d| {
                                    matches!(d.severity, lsp::types::DiagnosticSeverity::Warning)
                                })
                                .count();

                            editor.set_diagnostics(uri, diagnostics);

                            if errors > 0 || warnings > 0 {
                                editor.set_lsp_status(format!("LSP: {}E {}W", errors, warnings));
                            } else {
                                editor.set_lsp_status("LSP: ✓");
                            }
                            profile!(
                                profile_file,
                                "diagnostics: {} items in {:?}",
                                diag_count,
                                t_diag.elapsed()
                            );
                            needs_redraw = true;
                        }
                        LspNotification::Completions {
                            items,
                            is_incomplete,
                            request_uri,
                            request_line,
                            request_character,
                            request_version,
                        } => {
                            if lsp_completion_response_matches_current_cursor(
                                &editor,
                                &request_uri,
                                request_version,
                                request_line,
                                request_character,
                            ) {
                                // Show completion popup if we have items (with frecency sorting)
                                if !items.is_empty() {
                                    let t_comp = Instant::now();
                                    let item_count = items.len();
                                    let line = editor.cursor.line;
                                    let col = editor.cursor.col;
                                    // Calculate trigger_col as start of current word, not cursor position
                                    let trigger_col = calculate_word_start(&editor, line, col);
                                    editor.show_completions(
                                        items,
                                        line,
                                        trigger_col,
                                        is_incomplete,
                                    );
                                    profile!(
                                        profile_file,
                                        "completions: {} items in {:?}",
                                        item_count,
                                        t_comp.elapsed()
                                    );

                                    // Immediately apply filter with current prefix
                                    // (user may have typed more characters while waiting for LSP response)
                                    if col > trigger_col {
                                        if let Some(line_content) = editor.buffer().line(line) {
                                            let line_str: String = line_content.chars().collect();
                                            let prefix: String = line_str
                                                .chars()
                                                .skip(trigger_col)
                                                .take(col - trigger_col)
                                                .collect();
                                            editor.update_completion_filter(&prefix);

                                            // Hide if no matches after filtering
                                            if editor.completion.filtered.is_empty() {
                                                editor.completion.hide();
                                            }
                                        }
                                    }
                                } else {
                                    editor.completion.hide();
                                }
                                request_selected_completion_resolve(
                                    &mut editor,
                                    mlsp,
                                    &mut last_resolved_completion,
                                );
                                needs_redraw = true;
                            }
                            // NOTE: Only redraw when we actually process completions, not for stale responses
                        }
                        LspNotification::Definition {
                            locations,
                            target_kind,
                            request_uri,
                        } => {
                            // Validate response is for current file
                            let current_uri =
                                editor.buffer().path.as_ref().map(|p| lsp::path_to_uri(p));
                            if current_uri.as_ref() != Some(&request_uri) {
                                // Stale response - ignore (no redraw needed)
                                continue;
                            }
                            // Handle go-to-definition with support for multiple locations
                            match locations.len() {
                                0 => {
                                    editor.set_status(format!("No {} found", target_kind.label()));
                                }
                                1 => {
                                    // Single result - jump directly
                                    let loc = &locations[0];
                                    if let Some(path) = lsp::uri_to_path(&loc.uri) {
                                        if editor.jump_to_lsp_location(path, loc.line, loc.col) {
                                            editor.set_status(format!(
                                                "Jumped to {}",
                                                target_kind.label()
                                            ));
                                        }
                                    }
                                }
                                n => {
                                    // Multiple results - for now just jump to first
                                    // TODO: Show picker when multiple definitions exist
                                    let loc = &locations[0];
                                    if let Some(path) = lsp::uri_to_path(&loc.uri) {
                                        if editor.jump_to_lsp_location(path, loc.line, loc.col) {
                                            editor.set_status(format!(
                                                "Jumped to {} (1 of {})",
                                                target_kind.label(),
                                                n
                                            ));
                                        }
                                    }
                                }
                            }
                            needs_redraw = true;
                        }
                        LspNotification::Hover {
                            contents,
                            request_uri,
                            request_line,
                            request_character,
                            request_version,
                        } => {
                            if show_hover_if_current(
                                &mut editor,
                                contents,
                                &request_uri,
                                request_version,
                                request_line,
                                request_character,
                            ) {
                                needs_redraw = true;
                            }
                        }
                        LspNotification::SignatureHelp {
                            help,
                            request_uri,
                            request_line,
                            request_character,
                        } => {
                            // Validate response is for current file
                            let current_uri =
                                editor.buffer().path.as_ref().map(|p| lsp::path_to_uri(p));
                            if current_uri.as_ref() != Some(&request_uri) {
                                // Stale response - wrong file (no redraw needed)
                                continue;
                            }

                            // Validate cursor is still on the same line
                            // Signature help is tied to function call position
                            let cursor_line = editor.cursor.line as u32;
                            if cursor_line != request_line {
                                // Cursor moved to different line - signature help is stale (no redraw needed)
                                continue;
                            }

                            // Store signature help for rendering. The trigger column
                            // counts chars (like the cursor), not UTF-16 units.
                            let trigger_col = signature_help_trigger_col(
                                &editor,
                                request_line as usize,
                                request_character,
                            );
                            editor.signature_help_trigger =
                                help.is_some().then(|| (request_line as usize, trigger_col));
                            editor.signature_help = help;
                            needs_redraw = true;
                        }
                        LspNotification::Status { message } => {
                            editor.set_lsp_status(format!("LSP: {}", message));
                            if request_lsp_redraw(
                                LspRedrawPriority::StatusOnly,
                                &mut last_lsp_status_redraw_at,
                                &mut deferred_lsp_status_redraw_at,
                                Instant::now(),
                                lsp_status_redraw_throttle,
                            ) {
                                needs_redraw = true;
                            }
                        }
                        LspNotification::Notice { message } => {
                            show_lsp_notice(&mut editor, message);
                            needs_redraw = true;
                        }
                        LspNotification::Progress { .. } => {
                            let current_path = editor.buffer().path.clone();
                            editor.set_lsp_state(
                                mlsp.status_and_lifecycle(
                                    current_path.as_ref().map(|p| p.as_path()),
                                ),
                            );
                            if request_lsp_redraw(
                                LspRedrawPriority::StatusOnly,
                                &mut last_lsp_status_redraw_at,
                                &mut deferred_lsp_status_redraw_at,
                                Instant::now(),
                                lsp_status_redraw_throttle,
                            ) {
                                needs_redraw = true;
                            }
                        }
                        LspNotification::ServerStatus { .. } => {
                            // Analysis readiness changed (indexing <-> quiescent);
                            // refresh the statusline so it stops claiming "ready"
                            // while the server is still indexing.
                            let current_path = editor.buffer().path.clone();
                            editor.set_lsp_state(
                                mlsp.status_and_lifecycle(
                                    current_path.as_ref().map(|p| p.as_path()),
                                ),
                            );
                            if request_lsp_redraw(
                                LspRedrawPriority::StatusOnly,
                                &mut last_lsp_status_redraw_at,
                                &mut deferred_lsp_status_redraw_at,
                                Instant::now(),
                                lsp_status_redraw_throttle,
                            ) {
                                needs_redraw = true;
                            }
                        }
                        LspNotification::Formatting {
                            token,
                            result,
                            request_uri,
                            request_version,
                        } => {
                            save_runtime.handle_response(
                                &mut editor,
                                mlsp,
                                token,
                                &request_uri,
                                request_version,
                                result,
                            );
                            needs_redraw = true;
                        }
                        LspNotification::References {
                            locations,
                            request_uri,
                        } => {
                            // Validate response is for current file
                            let current_uri =
                                editor.buffer().path.as_ref().map(|p| lsp::path_to_uri(p));
                            if current_uri.as_ref() != Some(&request_uri) {
                                // Stale response - ignore (no redraw needed)
                                continue;
                            }

                            if locations.is_empty() {
                                editor.set_status("No references found");
                            } else if locations.len() == 1 {
                                // Single reference - jump directly
                                let loc = &locations[0];
                                if let Some(path) = lsp::uri_to_path(&loc.uri) {
                                    if editor.jump_to_lsp_location(path, loc.line, loc.col) {
                                        editor.set_status("1 reference");
                                    }
                                }
                            } else {
                                // Multiple references - show picker
                                editor.show_references_picker(locations);
                            }
                            needs_redraw = true;
                        }
                        LspNotification::CodeActions {
                            actions,
                            request_uri,
                            request_version,
                        } => {
                            if !lsp_response_matches_current_buffer(
                                &editor,
                                &request_uri,
                                request_version,
                            ) {
                                // Stale response - ignore (no redraw needed)
                                continue;
                            }

                            if actions.is_empty() {
                                editor.set_status("No code actions available");
                            } else {
                                // Show code actions picker
                                editor.show_code_actions_picker(actions);
                            }
                            needs_redraw = true;
                        }
                        LspNotification::PrepareRenameResult {
                            outcome,
                            request_uri,
                            request_version,
                            request_line,
                            request_character,
                        } => {
                            if open_rename_prompt_if_current(
                                &mut editor,
                                outcome,
                                &request_uri,
                                request_version,
                                request_line,
                                request_character,
                            ) {
                                needs_redraw = true;
                            }
                        }
                        LspNotification::RenameResult {
                            edits,
                            request_uri,
                            request_version,
                        } => {
                            if !lsp_response_matches_current_buffer(
                                &editor,
                                &request_uri,
                                request_version,
                            ) {
                                // Stale response - ignore (no redraw needed)
                                continue;
                            }

                            if edits.is_empty() {
                                editor.set_status("Rename: no changes needed");
                            } else {
                                let outcome = editor.apply_workspace_edit(&edits);
                                if let Some(first) = outcome.errors.first() {
                                    let mut message = format!(
                                        "Rename: {} error(s) - {}",
                                        outcome.errors.len(),
                                        first
                                    );
                                    if outcome.skipped_edits > 0 {
                                        message.push_str(&format!(
                                            "; {} applied, {} skipped",
                                            outcome.total_edits, outcome.skipped_edits
                                        ));
                                    }
                                    editor.set_error(message);
                                } else if outcome.skipped_edits > 0 {
                                    editor.set_warning(outcome.summary());
                                } else if outcome.total_edits > 0 {
                                    editor.set_status(outcome.summary());
                                }
                                // Only the current file is open on the server
                                // (didOpen/didClose follow the current buffer).
                                // Other edited buffers send their text in the
                                // didOpen when they become current; files
                                // edited on disk reach it via file watching.
                                if outcome.current_buffer_changed {
                                    if let Some(path) = editor.buffer().path.clone() {
                                        let text = editor.buffer().content();
                                        let _ = mlsp.did_change(&path, &text);
                                        if lsp_current_file.as_ref() == Some(&path) {
                                            lsp_synced_version = Some(editor.buffer().version());
                                        }
                                    }
                                }
                            }
                            needs_redraw = true;
                        }
                        LspNotification::ApplyEdit(edit) => {
                            apply_server_edit(
                                &mut editor,
                                mlsp,
                                lang,
                                edit,
                                lsp_current_file.as_deref(),
                                &mut lsp_synced_version,
                            );
                            needs_redraw = true;
                        }
                        LspNotification::ServerEditRefused { reason } => {
                            show_refused_server_edit(&mut editor, &reason);
                            needs_redraw = true;
                        }
                        LspNotification::CommandFailed {
                            title,
                            edited,
                            message,
                        } => {
                            show_failed_command(&mut editor, &title, edited, &message);
                            needs_redraw = true;
                        }
                        LspNotification::CompletionResolved {
                            item_id,
                            label,
                            documentation,
                            detail,
                            text_edit,
                            additional_text_edits,
                        } => {
                            editor.update_completion_item_resolution(
                                item_id,
                                &label,
                                documentation,
                                detail,
                                text_edit,
                                additional_text_edits,
                            );
                            needs_redraw = true;
                        }
                    }
                }
                // Log if LSP processing was slow
                let lsp_elapsed = t_lsp_poll.elapsed();
                if lsp_notification_count > 0 {
                    record_metric!(editor, profile_stats, profile_file, "lsp_poll", lsp_elapsed);
                }
                if lsp_elapsed.as_millis() > 50 || lsp_notification_count > 10 {
                    profile!(
                        profile_file,
                        "LSP_POLL: {:?} notifications={}",
                        lsp_elapsed,
                        lsp_notification_count
                    );
                }
            }
        }

        // Process Copilot notifications (non-blocking)
        if !skip_notifications {
            if let Some(ref mut cop) = copilot {
                let t_copilot_poll = Instant::now();
                let notifications = cop.poll_notifications();
                let copilot_count = notifications.len();
                for notif in notifications {
                    match notif {
                        CopilotNotification::Initialized => {
                            // Server initialized, check auth status
                            needs_redraw = true;
                        }
                        CopilotNotification::AuthStatus(ref auth) => {
                            match auth {
                                AuthStatus::SignedIn { user } => {
                                    editor.set_status(format!("Copilot: Signed in as {}", user));
                                    // Copilot just became ready - send did_open for current file
                                    // This handles the case where the file was opened before Copilot was ready
                                    if let Some(path) = editor.buffer().path.clone() {
                                        let uri = lsp::path_to_uri(&path);
                                        let text = editor.buffer().content();
                                        let version = editor.buffer().version() as i32;
                                        let first_line = editor.buffer().first_line_prefix();
                                        let lang_id = LanguageId::from_path_and_first_line(
                                            &path,
                                            first_line.as_deref(),
                                        )
                                        .map(|l| l.as_lsp_id().to_string())
                                        .unwrap_or_else(|| "plaintext".to_string());
                                        let _ = cop.did_open(&uri, &lang_id, version, &text);
                                        copilot_current_file = Some(path);
                                        copilot_synced_version = Some(editor.buffer().version());
                                    }
                                }
                                AuthStatus::NotSignedIn => {
                                    editor.set_status("Copilot: Run :CopilotAuth to sign in");
                                }
                                AuthStatus::SigningIn => {
                                    editor.set_status("Copilot: Signing in...");
                                }
                                AuthStatus::Failed { message } => {
                                    editor.set_error(format!("Copilot: Auth failed - {}", message));
                                }
                            }
                            needs_redraw = true;
                        }
                        CopilotNotification::SignInRequired(ref info) => {
                            // Show device code to user
                            editor.set_status(format!(
                                "Copilot: Visit {} and enter code: {}",
                                info.verification_uri, info.user_code
                            ));
                            needs_redraw = true;
                        }
                        CopilotNotification::Completions(_) => {
                            // Update ghost text from Copilot manager
                            // Note: We allow ghost text to coexist with LSP completion popup
                            // (similar to how VSCode shows both simultaneously)
                            sync_copilot_ghost(&mut editor, cop);
                            needs_redraw = true;
                        }
                        CopilotNotification::Error { ref message } => {
                            editor.set_error(format!("Copilot error: {}", message));
                            needs_redraw = true;
                        }
                        CopilotNotification::Status { message } => {
                            // Log status messages (could show in debug mode)
                            let _ = message; // Suppress unused warning
                        }
                    }
                }
                // Log if Copilot processing was slow
                let copilot_elapsed = t_copilot_poll.elapsed();
                if copilot_count > 0 {
                    record_metric!(
                        editor,
                        profile_stats,
                        profile_file,
                        "copilot_poll",
                        copilot_elapsed
                    );
                }
                if copilot_elapsed.as_millis() > 50 || copilot_count > 5 {
                    profile!(
                        profile_file,
                        "COPILOT_POLL: {:?} notifications={}",
                        copilot_elapsed,
                        copilot_count
                    );
                }
            }
        }

        // Drain PTY output even while hidden so background commands keep flowing.
        let terminal_was_visible = editor.floating_terminal.is_visible();
        if editor.floating_terminal.process_output() {
            if editor.floating_terminal.is_visible() {
                terminal_redraw_pending = true;
            } else if terminal_was_visible {
                terminal_redraw_pending = false;
                needs_redraw = true;
                redraw_from_input = true;
            }
        }
        for store in editor.floating_terminal.take_pending_clipboard_stores() {
            match store.clipboard {
                TerminalClipboard::Clipboard | TerminalClipboard::Selection => {
                    editor
                        .registers
                        .set_clipboard(&RegisterContent::Chars(store.text));
                    editor.check_clipboard_error();
                }
            }
        }

        // Check if we should quit
        if editor.should_quit {
            save_runtime.finish_session(&editor, multi_lsp.as_mut());
            break;
        }

        // Ctrl-Z / :suspend: the shell has the terminal until `fg`
        if std::mem::take(&mut editor.pending_suspend) {
            match terminal.suspend() {
                Ok(SuspendOutcome::Resumed) => {
                    // Treat it like coming back from lazygit: files may have
                    // changed on disk while the editor was stopped.
                    if let Some(msg) = editor.handle_external_process_finished() {
                        editor.set_status(msg);
                    }
                }
                Ok(SuspendOutcome::Unavailable) => {
                    editor.set_status("Cannot suspend: no job control here");
                }
                Err(e) => editor.set_error(format!("Couldn't suspend: {}", e)),
            }
            // The screen was handed away, so nothing on it can be reused.
            editor.render_damage.mark_full();
            needs_redraw = true;
            continue;
        }

        // Handle pending external command (like lazygit)
        if let Some(cmd) = editor.pending_external_command.take() {
            if let Err(e) = terminal.run_external_process(&cmd) {
                editor.set_status(format!("Error running command: {}", e));
            }
            if let Some(msg) = editor.handle_external_process_finished() {
                editor.set_status(msg);
            }
            needs_redraw = true;
            continue;
        }

        // Check for leader key timeout
        // If we're in leader mode with a pending action (exact match that's also a prefix),
        // execute it after timeoutlen milliseconds
        if editor.leader_sequence.is_some() {
            if let Some(start) = editor.leader_sequence_start {
                let timeoutlen = Duration::from_millis(editor.settings.keymap.timeoutlen);
                if start.elapsed() >= timeoutlen {
                    if let Some(action) = editor.leader_pending_action.take() {
                        editor.leader_sequence = None;
                        editor.leader_sequence_start = None;
                        editor.clear_status();
                        execute_leader_action(&mut editor, &action);
                        needs_redraw = true;
                    }
                }
            }
        }

        // Check for pending completion requests (debounced)
        if let Some((request_time, ref path, line, col)) = completion_pending {
            if request_time.elapsed() >= completion_debounce {
                // Only send if still in insert mode and cursor hasn't moved significantly
                if editor.mode == Mode::Insert {
                    if let Some(ref mut mlsp) = multi_lsp {
                        if mlsp.is_ready_for_file(path) {
                            // Verify cursor position matches (user might have moved)
                            if editor.cursor.line as u32 == line
                                && editor_lsp_cursor_col(&editor) == col
                            {
                                let _ = mlsp.completion(path, line, col, editor.buffer().version());
                            }
                        }
                    }
                }
                completion_pending = None;
            }
        }

        // Poll for async grep results. The search itself runs off the UI loop;
        // this only applies the newest matching result set when it is ready.
        // Only batch applications are recorded — an empty poll is nanoseconds
        // and would drown the flight recorder at one event per loop iteration.
        let t_grep_poll = Instant::now();
        if editor.finder.poll_grep_search() {
            record_metric!(
                editor,
                profile_stats,
                profile_file,
                "grep_poll_apply",
                t_grep_poll.elapsed()
            );
            needs_redraw = true;
        }

        // Apply async file walk batches. The walk itself runs off the UI
        // loop; its total duration is recorded when the Finished message
        // lands so the finder_list_files metric keeps its old meaning.
        if editor.finder.poll_file_list() {
            // Newly arrived rows may be visible already; top up their match
            // highlights (normally done by the finder key handler).
            editor.ensure_finder_visible_match_indices();
            needs_redraw = true;
        }
        if let Some(walk_duration) = editor.finder.last_file_list_duration.take() {
            record_metric!(
                editor,
                profile_stats,
                profile_file,
                "finder_list_files",
                walk_duration
            );
        }

        // Live git gutter: queue a background diff when the current buffer
        // changed, and apply any diff that finished since the last pass.
        editor.request_git_diff();
        if editor.poll_git_diffs() {
            needs_redraw = true;
        }

        // Apply a finished background git status scan (explorer markers).
        // The scan no longer blocks startup, saves, or opening the explorer.
        if editor.poll_git_state() {
            needs_redraw = true;
        }

        // Check for pending finder preview updates (debounced)
        // This avoids the 10-40ms tree-sitter parsing on every keystroke
        if editor.finder.preview_update_pending {
            // Track when the preview update was first requested
            if preview_pending_since.is_none() {
                preview_pending_since = Some(Instant::now());
            }

            // Only update if debounce time has passed and no input is pending
            if let Some(pending_since) = preview_pending_since {
                if pending_since.elapsed() >= preview_debounce && !input_pending {
                    let t_preview = Instant::now();
                    editor.update_finder_preview();
                    editor.finder.preview_update_pending = false;
                    preview_pending_since = None;
                    needs_redraw = true;
                    record_metric!(
                        editor,
                        profile_stats,
                        profile_file,
                        "finder_preview",
                        t_preview.elapsed()
                    );
                    profile!(
                        profile_file,
                        "preview_update (debounced): {:?}",
                        t_preview.elapsed()
                    );
                }
            }
        } else {
            // Clear pending time when no update is needed
            preview_pending_since = None;
        }

        // Check for pending grep searches (debounced)
        // This avoids running expensive grep on every keystroke
        if editor.finder.grep_search_pending {
            // Track when the grep search was first requested
            if grep_pending_since.is_none() {
                grep_pending_since = Some(Instant::now());
            }

            // Only search if debounce time has passed and no input is pending
            if let Some(pending_since) = grep_pending_since {
                if pending_since.elapsed() >= grep_debounce && !input_pending {
                    let t_grep = Instant::now();
                    editor.finder.execute_grep_search();
                    grep_pending_since = None;
                    needs_redraw = true;
                    record_metric!(
                        editor,
                        profile_stats,
                        profile_file,
                        "finder_grep",
                        t_grep.elapsed()
                    );
                    profile!(
                        profile_file,
                        "grep_search (debounced): {:?}",
                        t_grep.elapsed()
                    );
                }
            }
        } else {
            // Clear pending time when no search is needed
            grep_pending_since = None;
        }

        needs_redraw |= save_runtime.poll(&mut editor, multi_lsp.as_mut(), Instant::now());

        if flush_deferred_lsp_status_redraw(
            &mut last_lsp_status_redraw_at,
            &mut deferred_lsp_status_redraw_at,
            Instant::now(),
        ) {
            needs_redraw = true;
        }

        // Render (debounced to avoid excessive redraws during LSP spam)
        if needs_redraw {
            let now = Instant::now();
            let interval =
                editor_redraw_interval(redraw_from_input, render_interval, lsp_render_interval);
            if now.duration_since(last_render) >= interval {
                // Update size before render
                if let Ok((w, h)) = Terminal::size() {
                    editor.set_size(w, h);
                }
                let t_render = Instant::now();
                // The renderer draws the active window from the pane mirror;
                // keys sync it in handle_key, this covers every other path.
                editor.sync_active_pane_view();
                or_shut_down!('main_loop, loop_error, terminal.render(&editor));
                record_metric!(
                    editor,
                    profile_stats,
                    profile_file,
                    "render",
                    t_render.elapsed()
                );
                editor.render_damage.clear_after_full_render();
                needs_redraw = false;
                terminal_redraw_pending = false;
                // Rendering only borrows the editor, so a highlight query
                // that ran out of time during it is reported here, along
                // with a parse that did. Wait for an empty message line
                // rather than replace another message.
                if editor.status_message.is_none() && editor.syntax.take_slow_highlight_notice() {
                    editor.set_warning(nevi::syntax::SLOW_HIGHLIGHT_MESSAGE);
                    needs_redraw = true;
                }
                if deferred_lsp_status_redraw_at.is_some() {
                    last_lsp_status_redraw_at = Some(now);
                    deferred_lsp_status_redraw_at = None;
                }
                last_render = now;
                redraw_from_input = false;
            }
        } else if terminal_redraw_pending && editor.floating_terminal.is_visible() {
            let now = Instant::now();
            if now.duration_since(last_render) >= render_interval {
                editor.sync_floating_terminal_size();
                let t_render = Instant::now();
                or_shut_down!('main_loop, loop_error, terminal.render_terminal_only(&editor));
                record_metric!(
                    editor,
                    profile_stats,
                    profile_file,
                    "terminal_render",
                    t_render.elapsed()
                );
                terminal_redraw_pending = false;
                last_render = now;
                redraw_from_input = false;
            }
        }

        // The file given on the command line, and any file opened without a
        // key (a jump from an LSP response), starts its server here instead
        // of waiting for the next key. After render, so the first frame does
        // not wait on it; on an idle pass it is one path comparison.
        if let Some(ref mut mlsp) = multi_lsp {
            needs_redraw |= sync_lsp_open_file(
                &mut editor,
                mlsp,
                &mut save_runtime,
                &mut lsp_open_check,
                false,
                &mut lsp_current_file,
                &mut lsp_synced_version,
            );
        }

        drain_profile_metrics!(editor, profile_stats, profile_file, profiled_metric_seq);
    }

    drain_profile_metrics!(editor, profile_stats, profile_file, profiled_metric_seq);
    if profile_enabled {
        if let (Some(stats), Some(Some(file))) = (profile_stats.as_ref(), profile_file.as_mut()) {
            let _ = stats.write_summary(file);
        }
    }

    shut_down(&mut editor, multi_lsp, &nevi::shada::state_file_path());

    drop(terminal);

    if let Some(error) = loop_error {
        return Err(error);
    }

    if let Some(path) = pick_result {
        println!("{}", path.display());
    }

    Ok(())
}

/// Everything that must happen on the way out, however the event loop ended.
fn shut_down(editor: &mut Editor, multi_lsp: Option<MultiLspManager>, shada_path: &Path) {
    // Persist session state; losing it should never block shutdown.
    let _ = nevi::shada::save_to(shada_path, &editor.export_shada());

    // Shutdown all LSP servers gracefully
    if let Some(mut mlsp) = multi_lsp {
        mlsp.shutdown();
    }

    // Recent-files opens are recorded in memory only; persist them once here.
    editor.recent_files.save();
}

/// Check if we should auto-trigger completion based on the character just typed
fn should_trigger_completion(editor: &Editor) -> bool {
    let col = editor.cursor.col;
    if col == 0 {
        return false;
    }

    // Get the current line
    if let Some(line) = editor.buffer().line(editor.cursor.line) {
        let line_str: String = line.chars().collect();
        let chars: Vec<char> = line_str.chars().collect();

        if col > chars.len() {
            return false;
        }

        let last_char = chars[col - 1];

        // Check for '.' trigger
        if last_char == '.' {
            return true;
        }

        // Check for '::' trigger
        if col >= 2 && chars[col - 2] == ':' && last_char == ':' {
            return true;
        }

        // Auto-trigger on word characters (letters, digits, underscore)
        // if we have at least 1 character of a word prefix
        if is_word_char(last_char) {
            let word_len = word_prefix_length(&chars, col);
            if word_len >= 1 {
                return true;
            }
        }
    }

    false
}

/// Check if a character is a word character (letter, digit, or underscore)
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Get the length of the word prefix ending at the given column
fn word_prefix_length(chars: &[char], col: usize) -> usize {
    let mut len = 0;
    let mut i = col;
    while i > 0 {
        let c = chars[i - 1];
        if is_word_char(c) {
            len += 1;
            i -= 1;
        } else {
            break;
        }
    }
    len
}

/// Calculate the starting column of the current word being typed
/// This is used to position the completion popup and set the correct trigger_col
fn calculate_word_start(editor: &Editor, line_idx: usize, col: usize) -> usize {
    if col == 0 {
        return 0;
    }

    if let Some(line) = editor.buffer().line(line_idx) {
        let line_str: String = line.chars().collect();
        let chars: Vec<char> = line_str.chars().collect();

        if col > chars.len() {
            return col;
        }

        // Check if cursor is right after a trigger character (. or :)
        // In this case, trigger_col should be the cursor position
        if col > 0 && !is_word_char(chars[col - 1]) {
            return col;
        }

        // Walk backwards to find the start of the word
        let mut start = col;
        while start > 0 && is_word_char(chars[start - 1]) {
            start -= 1;
        }
        return start;
    }

    col
}

/// Check if we should auto-trigger signature help based on the character just typed
fn should_trigger_signature_help(editor: &Editor) -> bool {
    let col = editor.cursor.col;
    if col == 0 {
        return false;
    }

    // Get the current line
    if let Some(line) = editor.buffer().line(editor.cursor.line) {
        let line_str: String = line.chars().collect();
        let chars: Vec<char> = line_str.chars().collect();

        // Check for '(' or ',' trigger
        if col > 0 && col <= chars.len() {
            let c = chars[col - 1];
            if c == '(' || c == ',' {
                return true;
            }
        }
    }

    false
}

/// The signature-help request column as a char count, matching `Editor.cursor.col`.
fn signature_help_trigger_col(editor: &Editor, line: usize, utf16_col: u32) -> usize {
    let Some(line_text) = editor.buffer().line(line).map(|line| line.to_string()) else {
        return utf16_col as usize;
    };
    let line_text = line_text.trim_end_matches('\n');
    utf16_to_utf8_col(line_text, utf16_col)
}

/// True once the cursor leaves the call the signature help was opened for.
fn should_dismiss_signature_help_at(
    cursor_line: usize,
    cursor_col: usize,
    trigger_line: usize,
    trigger_col: usize,
) -> bool {
    cursor_line != trigger_line || cursor_col < trigger_col
}

/// Check if signature help should be dismissed: the cursor left the call,
/// or the call's closing paren was just typed.
fn should_dismiss_signature_help(editor: &Editor) -> bool {
    let Some((trigger_line, trigger_col)) = editor.signature_help_trigger else {
        return false;
    };
    if should_dismiss_signature_help_at(
        editor.cursor.line,
        editor.cursor.col,
        trigger_line,
        trigger_col,
    ) {
        return true;
    }

    let col = editor.cursor.col;
    if let Some(line) = editor.buffer().line(editor.cursor.line) {
        let chars: Vec<char> = line.chars().collect();
        if col > 0 && col <= chars.len() && chars[col - 1] == ')' {
            return true;
        }
    }
    false
}

fn sync_copilot_ghost(editor: &mut Editor, cop: &mut CopilotManager) {
    let ghost_state = match cop.ghost_text.as_ref() {
        Some(ghost_state) if ghost_state.visible => ghost_state,
        _ => {
            editor.copilot_ghost = None;
            return;
        }
    };

    let Some(completion) = ghost_state.current() else {
        editor.copilot_ghost = None;
        cop.ghost_text = None;
        return;
    };

    if let Some((inline, additional)) = copilot_inline_completion(editor, completion) {
        editor.copilot_ghost = Some(CopilotGhostText {
            inline_text: inline,
            additional_lines: additional,
            trigger_line: ghost_state.trigger_line,
            trigger_col: ghost_state.trigger_col,
            count_display: ghost_state.count_display(),
        });
    } else {
        editor.copilot_ghost = None;
        cop.ghost_text = None;
    }
}

fn copilot_inline_completion(
    editor: &Editor,
    completion: &CopilotCompletion,
) -> Option<(String, Vec<String>)> {
    let start_line = completion.range.start.line as usize;
    let _end_line = completion.range.end.line as usize;
    if start_line != editor.cursor.line {
        return None;
    }

    let line_text = editor
        .buffer()
        .line(start_line)
        .map(|l| l.to_string())
        .unwrap_or_default();
    let line_text = line_text.trim_end_matches('\n');

    let start_col = utf16_to_utf8_col(line_text, completion.range.start.character);
    let _end_col = utf16_to_utf8_col(line_text, completion.range.end.character);

    if editor.cursor.col < start_col {
        return None;
    }

    let prefix_len = editor.cursor.col.saturating_sub(start_col);
    let prefix: String = line_text.chars().skip(start_col).take(prefix_len).collect();

    let completion_text = completion.text.as_str();
    let suffix = if completion_text.starts_with(&prefix) {
        completion_text
            .chars()
            .skip(prefix.chars().count())
            .collect()
    } else {
        let prefix_trimmed = prefix.trim_start_matches(|c| c == ' ' || c == '\t');
        let completion_trimmed = completion_text.trim_start_matches(|c| c == ' ' || c == '\t');
        if !completion_trimmed.starts_with(prefix_trimmed) {
            return None;
        }
        completion_trimmed
            .chars()
            .skip(prefix_trimmed.chars().count())
            .collect()
    };

    let suffix: String = suffix;
    if suffix.is_empty() {
        return None;
    }

    let mut lines = suffix.lines();
    let inline = lines.next().unwrap_or("").to_string();
    let additional_lines = lines.map(|s| s.to_string()).collect();

    Some((inline, additional_lines))
}

fn apply_copilot_completion(editor: &mut Editor, completion: &CopilotCompletion) {
    let start_line = completion.range.start.line as usize;
    let end_line = completion.range.end.line as usize;
    if end_line < start_line {
        return;
    }

    let max_line = editor.buffer().len_lines().saturating_sub(1);
    if start_line > max_line || end_line > max_line {
        return;
    }

    let start_line_text = editor
        .buffer()
        .line(start_line)
        .map(|l| l.to_string())
        .unwrap_or_default();
    let start_line_text = start_line_text.trim_end_matches('\n');
    let start_col = utf16_to_utf8_col(start_line_text, completion.range.start.character);

    let end_line_text = editor
        .buffer()
        .line(end_line)
        .map(|l| l.to_string())
        .unwrap_or_default();
    let end_line_text = end_line_text.trim_end_matches('\n');
    let mut end_col = utf16_to_utf8_col(end_line_text, completion.range.end.character);
    if start_line == end_line && editor.cursor.line == start_line && editor.cursor.col > end_col {
        end_col = editor.cursor.col;
    }

    // Force a new undo group so acceptance is a separate step from typing.
    editor
        .undo_stack
        .end_undo_group(editor.cursor.line, editor.cursor.col);
    editor
        .undo_stack
        .begin_undo_group(editor.cursor.line, editor.cursor.col);

    if end_line > start_line || end_col > start_col {
        let deleted_text = if end_col > 0 || end_line > start_line {
            editor.get_range_text(start_line, start_col, end_line, end_col.saturating_sub(1))
        } else {
            String::new()
        };

        if !deleted_text.is_empty() {
            editor.record_change(nevi::editor::Change::delete(
                start_line,
                start_col,
                deleted_text,
            ));
        }

        editor
            .buffer_mut()
            .delete_range(start_line, start_col, end_line, end_col);
    }

    if !completion.text.is_empty() {
        editor.record_change(nevi::editor::Change::insert(
            start_line,
            start_col,
            completion.text.clone(),
        ));
        editor
            .buffer_mut()
            .insert_str(start_line, start_col, &completion.text);
    }

    let mut new_line = start_line;
    let mut new_col = start_col;
    for ch in completion.text.chars() {
        if ch == '\n' {
            new_line += 1;
            new_col = 0;
        } else {
            new_col += 1;
        }
    }

    editor.cursor.line = new_line;
    editor.cursor.col = new_col;
    editor.clamp_cursor();
    editor.scroll_to_cursor();
    editor
        .undo_stack
        .end_undo_group(editor.cursor.line, editor.cursor.col);
}

/// Find workspace root by walking up the tree and checking root markers.
fn find_workspace_root(file_path: &Path, root_markers: &[String]) -> PathBuf {
    let mut current = if file_path.is_dir() {
        Some(file_path.to_path_buf())
    } else {
        file_path.parent().map(|p| p.to_path_buf())
    };
    let markers: Vec<&str> = root_markers
        .iter()
        .map(|m| m.as_str())
        .filter(|m| !m.trim().is_empty())
        .collect();

    while let Some(dir) = current {
        if markers.iter().any(|marker| dir.join(marker).exists()) {
            return dir;
        }
        current = dir.parent().map(|p| p.to_path_buf());
    }

    // Fallback to file's directory/current directory.
    if file_path.is_dir() {
        file_path.to_path_buf()
    } else {
        file_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CliStartupAction, PickModeAction, TerminalOutputTarget, absolute_path_for_arg,
        diagnostic_to_lsp_offsets, editor_lsp_cursor_col, editor_lsp_line_len, help_output,
        lsp_completion_response_matches_current_cursor, lsp_response_matches_current_buffer,
        open_rename_prompt_if_current, pick_mode_action_for_key, profile_enabled_from_value,
        project_root_for_file, should_dismiss_signature_help, should_dismiss_signature_help_at,
        show_hover_if_current, signature_help_trigger_col, startup_action_from_args,
        terminal_output_target_for_pick_mode,
    };
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use nevi::editor::MessageLevel;
    use nevi::lsp::types::{Diagnostic, DiagnosticSeverity};
    use nevi::{Editor, Mode};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    /// Every editor in this binary's tests comes from here. The binary links
    /// the library built without `cfg(test)`, so state isolation is switched
    /// on at runtime before the editor loads history, frecency and recent files.
    pub(crate) fn test_editor() -> Editor {
        nevi::shada::isolate_state_for_tests();
        Editor::default()
    }

    #[test]
    fn binary_tests_build_editors_only_through_the_isolating_helper() {
        let main = include_str!("main.rs");
        let mut sources = vec![("main.rs".to_string(), main.to_string())];
        for name in main
            .lines()
            .filter_map(|line| line.strip_prefix("mod ")?.strip_suffix(';'))
        {
            let path = format!("{}/src/{name}.rs", env!("CARGO_MANIFEST_DIR"));
            let text = std::fs::read_to_string(&path).expect("binary module source");
            sources.push((format!("{name}.rs"), text));
        }

        for (file, text) in &sources {
            let Some(start) = text.find(concat!("#[cfg(test)]\nmod ", "tests {")) else {
                continue;
            };
            let tests = &text[start..];
            // Split so these needles do not match themselves.
            for needle in [
                concat!("Editor::", "default("),
                concat!("Editor::", "new("),
                concat!("CommandLine::", "new("),
                concat!("FrecencyDb::", "load("),
                concat!("RecentFiles::", "load("),
                concat!("shada::", "load("),
                concat!("shada::", "save("),
            ] {
                let allowed = usize::from(file == "main.rs" && needle.starts_with("Editor::d"));
                assert!(
                    tests.matches(needle).count() <= allowed,
                    "{file}: {needle} in tests touches real state; use test_editor()"
                );
            }
        }

        test_editor();
        let dir = nevi::shada::state_dir();
        assert!(dir.starts_with(std::env::current_exe().unwrap()));
        assert!(!nevi::shada::state_file("command_history.txt").exists());
    }

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        std::env::temp_dir().join(format!("{}_{}_{}", prefix, std::process::id(), nanos))
    }

    /// `nevi deploy.sh` on a file that does not exist yet: canonicalize
    /// fails, so the path must be made absolute anyway (issue #461).
    #[test]
    fn a_relative_path_to_a_missing_file_resolves_to_an_absolute_path() {
        let cwd = std::env::current_dir().expect("current dir");
        let canonical_cwd = nevi::paths::canonicalize(&cwd).expect("canonical cwd");

        let abs = absolute_path_for_arg(Path::new("deploy.sh"));
        assert_eq!(abs, canonical_cwd.join("deploy.sh"));

        // Parent folders that do not exist either must not need the disk.
        let nested = absolute_path_for_arg(Path::new("no/such/dir/deploy.sh"));
        assert!(nested.is_absolute());
        assert!(nested.ends_with("no/such/dir/deploy.sh"));

        // std::path::absolute keeps `..` on unix (Windows resolves it), and
        // without an existing parent there is nothing to fold it against.
        #[cfg(unix)]
        {
            let dotted = absolute_path_for_arg(Path::new("no/such/../deploy.sh"));
            assert!(dotted.is_absolute());
            assert!(dotted.ends_with("no/such/../deploy.sh"));
        }
    }

    /// Project root of a file that does not exist yet: the repo root above it
    /// when a marker exists, otherwise the file's own absolute folder.
    #[test]
    fn project_root_for_a_missing_file_is_the_repo_root_or_its_absolute_parent() {
        let base = unique_temp_dir("nevi_cli_path_root");
        std::fs::create_dir_all(base.join("repo/src")).expect("create repo dirs");
        std::fs::create_dir_all(base.join("repo/.git")).expect("create .git marker");
        std::fs::create_dir_all(base.join("plain/src")).expect("create plain dirs");

        let in_repo = absolute_path_for_arg(&base.join("repo/src/deploy.sh"));
        assert_eq!(
            project_root_for_file(in_repo.parent().expect("absolute path has a parent")),
            nevi::paths::canonicalize(base.join("repo")).expect("canonical repo")
        );

        // No marker anywhere: the file's own (absolute) directory. Like
        // find_repo_root's tests, this assumes no .git above the temp folder.
        let plain = absolute_path_for_arg(&base.join("plain/src/deploy.sh"));
        assert_eq!(
            project_root_for_file(plain.parent().expect("absolute path has a parent")),
            nevi::paths::canonicalize(base.join("plain/src")).expect("canonical dir")
        );

        // Folders that do not exist yet still yield an absolute root.
        let fresh = absolute_path_for_arg(&base.join("plain/fresh/deploy.sh"));
        assert_eq!(
            project_root_for_file(fresh.parent().expect("absolute path has a parent")),
            fresh.parent().expect("absolute path has a parent")
        );

        // `..` under an existing parent is folded away by canonicalization.
        let dotted = absolute_path_for_arg(&base.join("plain/src/../deploy.sh"));
        assert_eq!(
            dotted,
            nevi::paths::canonicalize(base.join("plain"))
                .expect("canonical plain")
                .join("deploy.sh")
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// A file named on the command line inside a repo gets git signs. On
    /// Windows the canonical argument used to be a verbatim `\\?\C:\...` path,
    /// which never matched the `C:/...` workdir git2 reports.
    #[test]
    fn a_file_argument_inside_a_repo_gets_git_signs() {
        let base = unique_temp_dir("nevi_cli_path_git");
        std::fs::create_dir_all(&base).expect("create repo dir");
        let file = base.join("tracked.rs");
        std::fs::write(&file, "old\n").expect("write tracked file");
        let repo = git2::Repository::init(&base).expect("init repo");
        let mut index = repo.index().expect("index");
        index.add_path(Path::new("tracked.rs")).expect("add file");
        index.write().expect("write index");
        let tree = repo
            .find_tree(index.write_tree().expect("write tree"))
            .expect("find tree");
        let signature =
            git2::Signature::now("Nevi Test", "nevi-test@example.com").expect("signature");
        repo.commit(Some("HEAD"), &signature, &signature, "initial", &tree, &[])
            .expect("initial commit");
        std::fs::write(&file, "new\n").expect("modify tracked file");

        // The same steps main() takes for a file argument.
        let abs_path = absolute_path_for_arg(&file);
        let mut editor = test_editor();
        editor.set_project_root(project_root_for_file(
            abs_path.parent().expect("absolute path has a parent"),
        ));
        editor.open_file(abs_path).expect("open tracked file");
        editor.init_git();
        editor.update_git_diff();

        assert_eq!(
            editor.git_status_for_line(0),
            Some(nevi::git::GitLineStatus::Modified)
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// A new file behind a symlink resolves to the real folder, so it gets
    /// the same path and project root an existing file there would.
    #[cfg(unix)]
    #[test]
    fn a_missing_file_under_a_symlinked_folder_resolves_to_the_real_folder() {
        let base = unique_temp_dir("nevi_cli_path_symlink");
        let real = base.join("real");
        std::fs::create_dir_all(&real).expect("create real dir");
        let link = base.join("link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");

        let via_link = absolute_path_for_arg(&link.join("deploy.sh"));
        assert_eq!(
            via_link,
            real.canonicalize()
                .expect("canonical real")
                .join("deploy.sh")
        );

        // An existing file resolves the same way canonicalize always has.
        let existing = real.join("existing.rs");
        std::fs::write(&existing, "fn main() {}\n").expect("write existing file");
        assert_eq!(
            absolute_path_for_arg(&link.join("existing.rs")),
            existing.canonicalize().expect("canonical existing")
        );

        assert_eq!(
            project_root_for_file(via_link.parent().expect("absolute path has a parent")),
            real.canonicalize().expect("canonical real")
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// A temp folder holding `main.rs` and a "server" that is a shell script,
    /// used for both Rust and Shell. Each start appends a line to `spawned`,
    /// so a test can count them. Removed on drop.
    #[cfg(unix)]
    struct StandInLsp {
        dir: PathBuf,
        file: PathBuf,
    }

    #[cfg(unix)]
    impl StandInLsp {
        fn new(prefix: &str, script_tail: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let dir = unique_temp_dir(prefix);
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("main.rs");
            std::fs::write(&file, "fn main() {}\n").unwrap();
            let script = dir.join("stand-in-lsp");
            let spawned = dir.join("spawned");
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\necho started >> '{}'\n{script_tail}\n",
                    spawned.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self { dir, file }
        }

        fn manager(&self) -> nevi::MultiLspManager {
            let command = self.dir.join("stand-in-lsp").display().to_string();
            let mut servers = nevi::config::LspServers::default();
            servers.rust.command = command.clone();
            servers.rust.args.clear();
            servers.shell.command = command;
            servers.shell.args.clear();
            nevi::MultiLspManager::new(
                self.dir.clone(),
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

        fn editor(&self) -> Editor {
            self.editor_on("main.rs", "fn main() {}\n")
        }

        fn editor_on(&self, name: &str, text: &str) -> Editor {
            let file = self.dir.join(name);
            std::fs::write(&file, text).unwrap();
            let mut editor = test_editor();
            editor.open_file(file).unwrap();
            editor
        }

        /// Waits for the script to have started `count` times, then a little
        /// longer so a start that should not happen has time to show up.
        fn spawn_count_settles_at(&self, count: usize) -> usize {
            let deadline = Instant::now() + Duration::from_secs(5);
            let read = || {
                std::fs::read_to_string(self.dir.join("spawned"))
                    .map(|log| log.lines().count())
                    .unwrap_or(0)
            };
            while read() < count && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(100));
            read()
        }
    }

    #[cfg(unix)]
    impl Drop for StandInLsp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// The loop's state for the open check, so a test can run it like the
    /// key branch (`after_key`) or like the pass after render.
    #[cfg(unix)]
    struct OpenCheck {
        mlsp: nevi::MultiLspManager,
        save_runtime: super::save_runtime::SaveRuntime,
        check: super::LspOpenCheck,
        current: Option<PathBuf>,
        synced: Option<u64>,
    }

    #[cfg(unix)]
    impl OpenCheck {
        fn new(stand_in: &StandInLsp) -> Self {
            Self {
                mlsp: stand_in.manager(),
                save_runtime: Default::default(),
                check: Default::default(),
                current: None,
                synced: None,
            }
        }

        fn run(&mut self, editor: &mut Editor, after_key: bool) -> bool {
            super::sync_lsp_open_file(
                editor,
                &mut self.mlsp,
                &mut self.save_runtime,
                &mut self.check,
                after_key,
                &mut self.current,
                &mut self.synced,
            )
        }
    }

    #[cfg(unix)]
    #[test]
    fn lsp_open_check_starts_the_server_for_the_current_file_with_no_key() {
        let stand_in = StandInLsp::new("nevi_lsp_open_check", "exec cat > /dev/null");
        let mut open_check = OpenCheck::new(&stand_in);

        // The start screen has no file: nothing to start.
        let mut empty = test_editor();
        assert!(!open_check.run(&mut empty, false));
        assert!(!open_check.mlsp.has_server_for_file(&stand_in.file, None));

        let mut editor = stand_in.editor();
        assert!(open_check.run(&mut editor, false));
        assert!(open_check.mlsp.has_server_for_file(&stand_in.file, None));
        assert_eq!(editor.lsp_state, nevi::lsp::LspStatus::Starting);
        assert_eq!(open_check.check.path.as_ref(), Some(&stand_in.file));
        // didOpen waits for the server's Initialized notification.
        assert_eq!(open_check.current, None);
        assert_eq!(stand_in.spawn_count_settles_at(1), 1);
    }

    #[cfg(unix)]
    #[test]
    fn lsp_open_check_does_not_retry_a_server_that_failed_to_start() {
        let stand_in = StandInLsp::new("nevi_lsp_open_check_failed", "exit 1");
        let mut open_check = OpenCheck::new(&stand_in);
        let mut editor = stand_in.editor();

        assert!(open_check.run(&mut editor, false));
        assert_eq!(stand_in.spawn_count_settles_at(1), 1);
        let _ = open_check.mlsp.poll_notifications();

        // Later passes and keys on the same file leave the server and the
        // status alone; the file was never opened on the server.
        editor.set_lsp_state((nevi::lsp::LspStatus::Stopped, "untouched".to_string()));
        for after_key in [false, true, false, true, false] {
            assert!(!open_check.run(&mut editor, after_key));
        }
        assert_eq!(editor.lsp_status.as_deref(), Some("untouched"));
        assert_eq!(open_check.current, None);
        assert_eq!(stand_in.spawn_count_settles_at(1), 1);
    }

    #[cfg(unix)]
    #[test]
    fn lsp_restart_opens_the_file_after_a_failed_start() {
        let stand_in = StandInLsp::new(
            "nevi_lsp_restart",
            r#"[ -f "$0.ready" ] || exit 1
read -r header || exit 1
reply='{"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}'
printf 'Content-Length: %s\r\n\r\n%s' "${#reply}" "$reply"
while read -r line; do :; done"#,
        );
        let mut open_check = OpenCheck::new(&stand_in);
        let mut editor = stand_in.editor();
        let path = &stand_in.file;
        let wait_for = |mlsp: &mut nevi::MultiLspManager, state| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let _ = mlsp.poll_notifications();
                if mlsp.status_and_lifecycle(Some(path)).0 == state {
                    break;
                }
                assert!(Instant::now() < deadline, "waiting for {state:?}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        open_check.mlsp.ensure_server_for_file(path).unwrap();
        wait_for(&mut open_check.mlsp, nevi::lsp::LspStatus::Error);

        std::fs::write(stand_in.dir.join("stand-in-lsp.ready"), "").unwrap();
        assert!(open_check.mlsp.restart_server_for_file(path).unwrap());
        assert!(!open_check.mlsp.restart_server_for_file(path).unwrap());
        wait_for(&mut open_check.mlsp, nevi::lsp::LspStatus::Ready);
        assert_eq!(stand_in.spawn_count_settles_at(2), 2);
        assert!(open_check.run(&mut editor, false));
        assert_eq!(open_check.current.as_ref(), Some(path));
        assert_eq!(open_check.synced, Some(editor.buffer().version()));
    }

    #[cfg(unix)]
    #[test]
    fn lsp_open_check_is_quiet_for_a_file_with_no_server() {
        let stand_in = StandInLsp::new("nevi_lsp_open_check_txt", "exec cat > /dev/null");
        let mut open_check = OpenCheck::new(&stand_in);
        let mut editor = stand_in.editor_on("notes.txt", "just text\n");

        assert!(open_check.run(&mut editor, false));
        // Neither idle passes nor keys run it again, so they ask for no redraw.
        for after_key in [false, true, false, true, false] {
            assert!(!open_check.run(&mut editor, after_key));
        }
        assert_eq!(stand_in.spawn_count_settles_at(0), 0);
    }

    #[cfg(unix)]
    #[test]
    fn lsp_open_check_starts_the_shell_server_once_a_shebang_is_typed() {
        let stand_in = StandInLsp::new("nevi_lsp_open_check_shebang", "exec cat > /dev/null");
        let mut open_check = OpenCheck::new(&stand_in);
        let mut editor = stand_in.editor_on("deploy", "");
        let script = editor.buffer().path.clone().unwrap();

        assert!(open_check.run(&mut editor, false));
        assert!(!open_check.mlsp.has_server_for_file(&script, None));

        editor.replace_buffer_content("#!/bin/sh\n");
        // Only input changes the first line, so the pass after render does
        // not look at it again; the key that typed it does.
        assert!(!open_check.run(&mut editor, false));
        assert!(open_check.run(&mut editor, true));
        assert!(
            open_check
                .mlsp
                .has_server_for_file(&script, Some("#!/bin/sh"))
        );
        assert_eq!(editor.lsp_state, nevi::lsp::LspStatus::Starting);

        for after_key in [true, false, true] {
            assert!(!open_check.run(&mut editor, after_key));
        }
        assert_eq!(stand_in.spawn_count_settles_at(1), 1);
    }

    #[cfg(unix)]
    #[test]
    fn lsp_request_while_the_server_starts_says_it_was_not_sent() {
        let stand_in = StandInLsp::new("nevi_lsp_dropped_request", "exec cat > /dev/null");
        let mut mlsp = stand_in.manager();
        let mut editor = stand_in.editor();

        super::drop_lsp_request_until_ready(&mut editor, &mut mlsp, &stand_in.file);

        assert_eq!(
            editor.status_message.as_deref(),
            Some("LSP: still starting, request not sent")
        );
        assert_eq!(editor.lsp_state, nevi::lsp::LspStatus::Starting);
        assert_eq!(stand_in.spawn_count_settles_at(1), 1);
    }

    /// `main.rs` open on a server that records what it is sent and, when it is
    /// sent a command, asks for one edit to that file after the other.
    #[cfg(unix)]
    struct CommandLsp {
        stand_in: StandInLsp,
        open: OpenCheck,
        editor: Editor,
    }

    #[cfg(unix)]
    impl CommandLsp {
        fn new(prefix: &str, edits: &[&str]) -> Self {
            let frame = |body: &str| format!("Content-Length: {}\r\n\r\n{body}", body.len());
            let ready = frame(r#"{"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}"#);
            let mut script = format!(
                r#"read -r header
printf '%s' '{ready}'
exec 3<&0
cat <&3 > "$0.sent" &
until grep -q workspace/executeCommand "$0.sent"; do sleep 0.01; done
"#
            );
            for number in 0..edits.len() {
                script.push_str(&format!(
                    r#"cat "$0.{number}"
until grep -q '"id":{number},"result"' "$0.sent"; do sleep 0.01; done
"#
                ));
            }
            script.push_str("wait");
            let stand_in = StandInLsp::new(prefix, &script);
            let dir = nevi::lsp::path_to_uri(&stand_in.dir);
            for (number, edit) in edits.iter().enumerate() {
                let request = format!(
                    r#"{{"jsonrpc":"2.0","id":{number},"method":"workspace/applyEdit","params":{{"label":"Sort","edit":{}}}}}"#,
                    edit.replace("DIR", &dir)
                );
                let file = stand_in.dir.join(format!("stand-in-lsp.{number}"));
                std::fs::write(file, frame(&request)).unwrap();
            }

            let mut lsp = Self {
                open: OpenCheck::new(&stand_in),
                editor: stand_in.editor(),
                stand_in,
            };
            let file = &lsp.stand_in.file;
            lsp.open.mlsp.ensure_server_for_file(file).unwrap();
            lsp.wait_for(|n| matches!(n, nevi::LspNotification::Initialized));
            assert!(lsp.open.run(&mut lsp.editor, false));
            lsp
        }

        fn wait_for(
            &mut self,
            wanted: impl Fn(&nevi::LspNotification) -> bool,
        ) -> nevi::LspNotification {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut others = Vec::new();
            while Instant::now() < deadline {
                match self.open.mlsp.poll_notifications_limited(Some(1)).pop() {
                    Some((_, notification)) if wanted(&notification) => return notification,
                    Some((_, notification)) => others.push(notification),
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            panic!("the notification did not come, only {others:?}");
        }

        /// Opens the picker with an action that has an edit to `main.rs` and
        /// a command.
        fn offer(&mut self) {
            let uri = nevi::lsp::path_to_uri(&self.stand_in.file);
            let title = "Organize imports".to_string();
            let action = nevi::lsp::CodeActionItem {
                title: title.clone(),
                kind: None,
                is_preferred: false,
                edits: vec![(
                    uri.clone(),
                    vec![nevi::lsp::TextEdit {
                        start_line: 0,
                        start_col: 3,
                        end_line: 0,
                        end_col: 7,
                        new_text: "picked".to_string(),
                    }],
                )],
                command: Some(nevi::lsp::ServerCommand {
                    title,
                    name: "organize.imports".to_string(),
                    arguments: Some(serde_json::json!([{"deep": [1, null]}, "two"])),
                    uri,
                    after_edit: true,
                }),
            };
            self.editor.show_code_actions_picker(vec![action]);
        }

        /// Picks the action and does what the loop does with its command.
        fn pick(&mut self) {
            self.press(KeyCode::Enter);
            let command = self.editor.pending_lsp_action.take();
            let Some(super::LspAction::ExecuteCommand(command)) = command else {
                panic!("the command of the picked action should wait for the loop");
            };
            self.run(command);
        }

        fn run(&mut self, command: nevi::lsp::ServerCommand) {
            super::run_server_command(
                &mut self.editor,
                &mut self.open.mlsp,
                command,
                self.open.current.as_deref(),
                &mut self.open.synced,
            );
        }

        fn open_other_file(&mut self) {
            let other = self.stand_in.dir.join("other.rs");
            std::fs::write(&other, "fn other() {}\n").unwrap();
            self.editor.open_file(other).unwrap();
            self.editor.insert_char('/');
        }

        fn press(&mut self, code: KeyCode) {
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            super::handle_key(&mut self.editor, key);
        }

        /// Takes the server's next edit like the loop does. Returns what the
        /// server was sent up to the answer.
        fn next_edit(&mut self, number: usize) -> String {
            let edit = self.wait_for(|n| matches!(n, nevi::LspNotification::ApplyEdit(_)));
            let nevi::LspNotification::ApplyEdit(edit) = edit else {
                unreachable!()
            };
            self.editor.clear_status();
            super::apply_server_edit(
                &mut self.editor,
                &mut self.open.mlsp,
                nevi::LanguageId::Rust,
                edit,
                self.open.current.as_deref(),
                &mut self.open.synced,
            );
            self.sent(&format!(r#""id":{number},"result":"#))
        }

        fn sent(&self, last: &str) -> String {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let sent = std::fs::read_to_string(self.stand_in.dir.join("stand-in-lsp.sent"))
                    .unwrap_or_default();
                if sent.contains(last) && sent.ends_with('}') {
                    return sent;
                }
                assert!(Instant::now() < deadline, "no {last} in {sent}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn reloading_sends_the_new_text_to_the_language_server() {
        let mut lsp = CommandLsp::new("nevi_lsp_reload", &[]);
        for name in ["first_reload", "second_reload"] {
            let id = lsp.editor.buffer().id();
            std::fs::write(&lsp.stand_in.file, format!("fn {name}() {{}}\n")).unwrap();

            lsp.editor.reload().unwrap();

            assert!(!lsp.editor.buffer().dirty);
            assert_ne!(lsp.editor.buffer().id(), id);
            assert_ne!(Some(lsp.editor.buffer().version()), lsp.open.synced);
            super::sync_lsp_text(
                &lsp.editor,
                &mut lsp.open.mlsp,
                lsp.open.current.as_deref(),
                &mut lsp.open.synced,
            );
            let sent = lsp.sent(name);
            assert!(sent.contains("textDocument/didChange"), "{sent}");
        }
    }

    /// Puts a line in front of `main.rs`.
    #[cfg(unix)]
    const INSERT: &str = r#"{"changes":{"DIR/main.rs":[{"newText":"// new\n","range":{"start":{"line":0,"character":0},"end":{"line":0,"character":0}}}]}}"#;

    #[cfg(unix)]
    #[test]
    fn a_picked_command_reaches_the_server_with_its_arguments_after_its_edit() {
        let mut lsp = CommandLsp::new("nevi_lsp_command", &[]);
        lsp.offer();

        lsp.pick();

        let sent = lsp.sent("workspace/executeCommand");
        for param in [
            r#""command":"organize.imports""#,
            r#""arguments":[{"deep":[1,null]},"two"]"#,
        ] {
            assert!(sent.contains(param), "{sent}");
        }
        let edit = sent.find("fn picked() {}").expect("the edit is sent");
        assert!(edit < sent.find("workspace/executeCommand").unwrap());
    }

    // A jump back shows the file before the loop has opened it on the server.
    #[cfg(unix)]
    #[test]
    fn an_edit_is_not_sent_for_a_file_the_server_does_not_have_open() {
        let mut lsp = CommandLsp::new("nevi_lsp_jump_back", &[INSERT]);
        lsp.offer();
        lsp.pick();
        lsp.open.current = None;

        let sent = lsp.next_edit(0);

        assert_eq!(lsp.editor.buffer().content(), "// new\nfn picked() {}\n");
        assert!(sent.contains(r#""applied":true"#), "{sent}");
        assert!(!sent.contains("// new"), "{sent}");
    }

    #[cfg(unix)]
    #[test]
    fn edits_of_a_running_command_change_the_buffer_and_are_answered_applied() {
        let mut lsp = CommandLsp::new("nevi_lsp_apply_edit", &[INSERT, INSERT]);
        lsp.offer();
        lsp.pick();

        for (number, text) in [
            "// new\nfn picked() {}\n",
            "// new\n// new\nfn picked() {}\n",
        ]
        .into_iter()
        .enumerate()
        {
            let sent = lsp.next_edit(number);

            assert_eq!(lsp.editor.buffer().content(), text);
            assert_eq!(
                lsp.editor.status_message.as_deref(),
                Some("Applied 'Sort' (1 edits in 1 file(s))")
            );
            // The server has the new text before it reads the answer, and the
            // loop does not send it again.
            let answer = format!(r#""id":{number},"result":{{"applied":true}}"#);
            let answer = sent.find(&answer).unwrap_or_else(|| panic!("{sent}"));
            let text = serde_json::to_string(text).unwrap();
            assert!(sent.find(&text).expect("the new text is sent") < answer);
            assert_eq!(lsp.open.synced, Some(lsp.editor.buffer().version()));
        }
    }

    // As for a rename: the edit was made for the text at the pick.
    #[cfg(unix)]
    #[test]
    fn an_edit_is_refused_when_the_user_changed_the_text_or_the_file() {
        let typed = |lsp: &mut CommandLsp| {
            for key in ['i', '/'] {
                lsp.press(KeyCode::Char(key));
            }
        };
        // Reopen the same file with a different buffer id but the same version.
        let reopened = |lsp: &mut CommandLsp| {
            let picked = lsp.editor.buffer().version();
            lsp.editor.close_current_buffer();
            lsp.editor.open_file(lsp.stand_in.file.clone()).unwrap();
            while lsp.editor.buffer().version() < picked {
                lsp.editor.insert_char('/');
            }
        };
        let cases: [(&str, &dyn Fn(&mut CommandLsp)); 3] = [
            ("nevi_lsp_typed", &typed),
            ("nevi_lsp_left", &CommandLsp::open_other_file),
            ("nevi_lsp_reopened", &reopened),
        ];
        let reason = "the text or the file changed since 'Organize imports' was picked";
        for (prefix, go_on) in cases {
            let mut lsp = CommandLsp::new(prefix, &[INSERT]);
            lsp.offer();
            lsp.pick();
            go_on(&mut lsp);
            let before: Vec<_> = lsp.editor.buffers().iter().map(|b| b.content()).collect();

            let sent = lsp.next_edit(0);

            let after: Vec<_> = lsp.editor.buffers().iter().map(|b| b.content()).collect();
            assert_eq!(after, before);
            assert_eq!(
                lsp.editor.status_message,
                Some(format!("Server edit refused: {reason}"))
            );
            let answer = format!(r#""result":{{"applied":false,"failureReason":"{reason}"}}"#);
            assert!(sent.contains(&answer), "{sent}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_edit_that_could_not_be_written_whole_is_answered_not_applied() {
        let line = r#"[{"newText":"// new\n","range":{"start":{"line":0,"character":0},"end":{"line":0,"character":0}}}]"#;
        // No room is left for the suffix of the save's temp file.
        let name = format!("{}.rs", "b".repeat(250));
        let long = format!(r#"{{"changes":{{"DIR/{name}":{line}}}}}"#);
        let both = format!(r#"{{"changes":{{"DIR/main.rs":{line},"DIR/{name}":{line}}}}}"#);
        let mut lsp = CommandLsp::new("nevi_lsp_long_name", &[&long, &both]);
        std::fs::write(lsp.stand_in.dir.join(&name), "fn b() {}\n").unwrap();
        lsp.offer();
        lsp.pick();

        let nothing = lsp.next_edit(0);
        let applied = lsp.editor.applied_server_edit.clone();
        let half = lsp.next_edit(1);

        let failed = "failed to edit 1 file(s): ";
        let answer =
            format!(r#""applied":false,"failureReason":"Action 'Sort' applied no edits, {failed}"#);
        assert!(nothing.contains(&answer), "{nothing}");
        assert!(applied.unwrap().starts_with("Applied 'Organize imports'"));
        let answer = format!(
            r#""applied":false,"failureReason":"Applied 'Sort' (1 edits in 1 file(s)), {failed}"#
        );
        assert!(half.contains(&answer), "{half}");
        assert_eq!(lsp.editor.buffer().content(), "// new\nfn picked() {}\n");
    }

    // A server that does not wait for the answer sends them all at once.
    #[cfg(unix)]
    #[test]
    fn a_refusal_or_a_failure_does_not_hide_an_edit_that_was_applied() {
        let mut lsp = CommandLsp::new("nevi_lsp_hidden_edit", &[INSERT]);
        let own = "Applied 'Organize imports' (1 edits in 1 file(s))";
        let applied = "Applied 'Sort' (1 edits in 1 file(s))";
        let refuse = |lsp: &mut CommandLsp, reason: &str| {
            super::show_refused_server_edit(&mut lsp.editor, reason);
            lsp.editor.status_message.clone().unwrap()
        };
        let fail = |lsp: &mut CommandLsp, edited: bool| {
            super::show_failed_command(&mut lsp.editor, "Fix all", edited, "timed out");
            lsp.editor.status_message.clone().unwrap()
        };

        lsp.offer();
        lsp.pick();
        let expected = format!("{own}; Server edit refused: at once");
        assert_eq!(refuse(&mut lsp, "at once"), expected);

        lsp.next_edit(0);
        for reason in ["first", "second"] {
            let expected = format!("{applied}; Server edit refused: {reason}");
            assert_eq!(refuse(&mut lsp, reason), expected);
        }
        // A key takes the line away, and what was applied is no news later.
        lsp.press(KeyCode::Char('l'));
        assert_eq!(refuse(&mut lsp, "third"), "Server edit refused: third");

        let expected = format!("{applied}; Action 'Fix all' failed: timed out");
        assert_eq!(fail(&mut lsp, false), expected);
        let expected = "Action 'Fix all' applied its edit, then failed: timed out";
        assert_eq!(fail(&mut lsp, true), expected);

        lsp.run(nevi::lsp::ServerCommand {
            title: "Fix all".to_string(),
            name: "fix.all".to_string(),
            arguments: None,
            uri: nevi::lsp::path_to_uri(&lsp.stand_in.file),
            after_edit: false,
        });
        assert_eq!(fail(&mut lsp, false), "Action 'Fix all' failed: timed out");
    }

    // ESLint keeps its fixes from the last time it checked the file.
    #[cfg(unix)]
    #[test]
    fn an_edit_for_an_older_document_version_is_refused() {
        let edit = r#"{"documentChanges":[{"textDocument":{"uri":"DIR/main.rs","version":1},"edits":[]}]}"#;
        let mut lsp = CommandLsp::new("nevi_lsp_old_edit", &[edit]);
        lsp.offer();
        // The edit of the action makes this version 2.
        lsp.pick();

        let sent = lsp.next_edit(0);

        assert_eq!(lsp.editor.buffer().content(), "fn picked() {}\n");
        assert!(sent.contains(r#""applied":false"#), "{sent}");
        assert!(sent.contains("older version of the text"), "{sent}");
    }

    #[test]
    fn shut_down_saves_the_session_state_and_recent_files() {
        let dir = unique_temp_dir("nevi_shut_down");
        std::fs::create_dir_all(&dir).unwrap();
        let opened = dir.join("opened.txt");
        std::fs::write(&opened, "x\n").unwrap();
        let mut editor = test_editor();
        editor.recent_files = nevi::recent_files::RecentFiles::load_from(dir.join("recent.json"));
        editor.recent_files.record(&opened);

        super::shut_down(&mut editor, None, &dir.join("state.json"));

        assert!(dir.join("state.json").is_file());
        assert!(dir.join("recent.json").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_way_out_of_the_event_loop_runs_the_shutdown() {
        // The loop has no test seam. A `?` inside it would return from main
        // past the shutdown, so loop errors go through or_shut_down! instead,
        // and the shutdown signals are checked on every pass.
        let main = include_str!("main.rs");
        let code = &main[..main.find(concat!("#[cfg(test)]\nmod ", "tests {")).unwrap()];
        let start = code.find(concat!("'main_loop: ", "loop {")).unwrap();
        let end = start + code[start..].find("shut_down(&mut editor").unwrap();
        let event_loop = &code[start..end];
        assert!(event_loop.contains(concat!("take_shutdown_", "signal()")));
        let early_returns: Vec<&str> = event_loop
            .lines()
            .filter(|line| line.contains(")?") && !line.trim_start().starts_with("//"))
            .collect();
        assert!(early_returns.is_empty(), "{early_returns:#?}");
        assert!(!event_loop.contains(concat!("return ", "Err")));
    }

    #[test]
    fn lsp_open_check_also_runs_on_loop_passes_without_a_key() {
        // The loop itself has no test seam. The check must also run after
        // render, outside the key branch, or the file given on the command
        // line waits for a key before its server starts.
        let main = include_str!("main.rs");
        let code = &main[..main.find(concat!("#[cfg(test)]\nmod ", "tests {")).unwrap()];
        let render = code.find("terminal.render(&editor))").unwrap();
        assert!(
            code[render..].contains(concat!("sync_lsp_open_file", "(")),
            "sync_lsp_open_file must also be called after render"
        );
    }

    #[test]
    fn signature_help_dismisses_on_leaving_the_call_not_just_on_typing_close_paren() {
        // cursor still inside the call, at or after the trigger: keep it open
        assert!(!should_dismiss_signature_help_at(0, 5, 0, 3));
        // cursor moved back before the trigger column: dismiss
        assert!(should_dismiss_signature_help_at(0, 2, 0, 3));
        // cursor moved to a different line entirely: dismiss
        assert!(should_dismiss_signature_help_at(1, 3, 0, 3));
    }

    #[test]
    fn signature_help_trigger_col_counts_chars_not_utf16_units() {
        let mut editor = test_editor();
        editor
            .buffer_mut()
            .insert_str(0, 0, "let s = \"\u{1f600}\"; foo(\n");
        // Just after '(' the cursor is at char 17; in UTF-16 units it is 18
        // because the emoji is one char but two UTF-16 units.
        assert_eq!(signature_help_trigger_col(&editor, 0, 18), 17);
        assert!(!should_dismiss_signature_help_at(0, 17, 0, 17));
    }

    #[test]
    fn signature_help_dismisses_on_typing_close_paren() {
        let mut editor = test_editor();
        editor.buffer_mut().insert_str(0, 0, "foo(a)\n");
        editor.signature_help_trigger = Some((0, 4));
        editor.cursor.line = 0;
        editor.cursor.col = 6; // just typed the ')' after "foo(a"

        assert!(should_dismiss_signature_help(&editor));
    }

    #[test]
    fn profiling_is_disabled_unless_env_value_opts_in() {
        assert!(!profile_enabled_from_value(None));
        assert!(!profile_enabled_from_value(Some("")));
        assert!(!profile_enabled_from_value(Some("0")));
        assert!(!profile_enabled_from_value(Some("false")));

        assert!(profile_enabled_from_value(Some("1")));
        assert!(profile_enabled_from_value(Some("true")));
        assert!(profile_enabled_from_value(Some("YES")));
        assert!(profile_enabled_from_value(Some("on")));
    }

    #[test]
    fn cli_version_flags_print_version_and_exit() {
        assert_eq!(
            startup_action_from_args(["--version"]),
            CliStartupAction::PrintVersion
        );
        assert_eq!(
            startup_action_from_args(["-V"]),
            CliStartupAction::PrintVersion
        );
    }

    #[test]
    fn cli_help_flags_print_usage_and_exit() {
        assert_eq!(
            startup_action_from_args(["--help"]),
            CliStartupAction::PrintHelp
        );
        assert_eq!(
            startup_action_from_args(["-h"]),
            CliStartupAction::PrintHelp
        );
        let help = help_output();
        for subcommand in ["nevi view", "nevi diff", "nevi pick", "--version"] {
            assert!(help.contains(subcommand), "help is missing {subcommand}");
        }
    }

    #[test]
    fn cli_regular_argument_opens_file_path() {
        assert_eq!(
            startup_action_from_args(["README.md"]),
            CliStartupAction::LaunchEditor(vec![PathBuf::from("README.md")])
        );
    }

    #[test]
    fn cli_keeps_all_file_arguments() {
        assert_eq!(
            startup_action_from_args(["a.rs", "b.rs"]),
            CliStartupAction::LaunchEditor(vec![PathBuf::from("a.rs"), PathBuf::from("b.rs")])
        );
    }

    #[test]
    fn cli_double_dash_ends_option_and_subcommand_parsing() {
        let names = ["view", "diff", "pick", "--help", "-draft", "+10", "--"];
        assert_eq!(
            startup_action_from_args(["--"].into_iter().chain(names)),
            CliStartupAction::LaunchEditor(names.map(PathBuf::from).to_vec())
        );
        assert_eq!(
            startup_action_from_args(["view", "--", "-draft"]),
            CliStartupAction::ViewFile(PathBuf::from("-draft"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn cli_keeps_non_utf8_paths() {
        use std::os::unix::ffi::OsStringExt;
        let name = std::ffi::OsString::from_vec(b"file-\xff".to_vec());
        assert_eq!(
            startup_action_from_args([name.clone()]),
            CliStartupAction::LaunchEditor(vec![PathBuf::from(name)])
        );
    }

    #[test]
    fn cli_opens_files_in_order_with_the_first_active() {
        let dir = unique_temp_dir("nevi_cli_buffers");
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first file.txt");
        let second = dir.join("second.txt");
        let new_file = dir.join("new.txt");
        std::fs::write(&first, "first\n").unwrap();
        std::fs::write(&second, "second\n").unwrap();

        let mut editor = test_editor();
        let paths = [first, second, new_file];
        super::open_startup_files(&mut editor, &paths);

        assert_eq!(editor.current_buffer_index(), 0);
        assert_eq!(editor.buffer_count(), paths.len());
        for (buffer, path) in editor.buffers().iter().zip(&paths) {
            assert_eq!(buffer.path, Some(absolute_path_for_arg(path)));
        }
        assert!(!paths[2].exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cli_skips_paths_it_cannot_open_and_names_them() {
        let dir = unique_temp_dir("nevi_cli_skip");
        let folder = dir.join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        let first = dir.join("first.txt");
        let last = dir.join("last.txt");
        std::fs::write(&first, "first\n").unwrap();
        std::fs::write(&last, "last\n").unwrap();

        // The folder may come after the first file or before every file.
        for paths in [
            [first.clone(), folder.clone(), last.clone()],
            [folder.clone(), first.clone(), last.clone()],
        ] {
            let mut editor = test_editor();
            super::open_startup_files(&mut editor, &paths);

            assert_eq!(editor.current_buffer_index(), 0);
            let opened: Vec<_> = editor.buffers().iter().map(|b| b.path.clone()).collect();
            assert_eq!(
                opened,
                [&first, &last].map(|path| Some(absolute_path_for_arg(path)))
            );
            let status = editor.status_message.clone().unwrap_or_default();
            assert!(status.contains(&folder.display().to_string()), "{status}");
            assert!(!status.contains("first.txt"), "{status}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cli_view_rejects_extra_paths() {
        assert!(matches!(
            startup_action_from_args(["view", "a.rs", "b.rs"]),
            CliStartupAction::PrintUsageError(_)
        ));
    }

    #[test]
    fn cli_rejects_unknown_flags_and_line_numbers() {
        for args in [vec!["--foo"], vec!["+10", "a.rs"], vec!["a.rs", "-x"]] {
            let CliStartupAction::PrintUsageError(message) = startup_action_from_args(&args) else {
                panic!("expected a usage error for {args:?}");
            };
            assert!(message.contains("usage: nevi"));
        }
    }

    #[test]
    fn cli_view_subcommand_opens_read_only_file_path() {
        assert_eq!(
            startup_action_from_args(["view", "README.md"]),
            CliStartupAction::ViewFile(PathBuf::from("README.md"))
        );
    }

    #[test]
    fn cli_view_subcommand_requires_file_path() {
        assert_eq!(
            startup_action_from_args(["view"]),
            CliStartupAction::PrintUsageError("usage: nevi view <file>".to_string())
        );
    }

    #[test]
    fn cli_diff_subcommand_opens_two_file_paths() {
        assert_eq!(
            startup_action_from_args(["diff", "before.rs", "after.rs"]),
            CliStartupAction::DiffFiles {
                left: PathBuf::from("before.rs"),
                right: PathBuf::from("after.rs"),
            }
        );
    }

    #[test]
    fn cli_diff_subcommand_requires_two_file_paths() {
        assert_eq!(
            startup_action_from_args(["diff", "before.rs"]),
            CliStartupAction::PrintUsageError("usage: nevi diff <left> <right>".to_string())
        );
    }

    #[test]
    fn cli_pick_subcommand_opens_picker_with_optional_root() {
        assert_eq!(
            startup_action_from_args(["pick"]),
            CliStartupAction::PickFile(None)
        );
        assert_eq!(
            startup_action_from_args(["pick", "src"]),
            CliStartupAction::PickFile(Some(PathBuf::from("src")))
        );
    }

    #[test]
    fn cli_pick_subcommand_rejects_extra_args() {
        assert_eq!(
            startup_action_from_args(["pick", "src", "extra"]),
            CliStartupAction::PrintUsageError("usage: nevi pick [path]".to_string())
        );
    }

    #[test]
    fn pick_mode_enter_selects_current_file_path() {
        let mut editor = test_editor();
        editor.mode = Mode::Finder;
        editor.finder.mode = nevi::finder::FinderMode::Files;
        editor.finder.items = vec![nevi::finder::FinderItem::new(
            "src/main.rs".to_string(),
            PathBuf::from("src/main.rs"),
        )];
        editor.finder.filtered = vec![0];
        editor.finder.selected = 0;

        assert_eq!(
            pick_mode_action_for_key(&editor, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            PickModeAction::Select(PathBuf::from("src/main.rs"))
        );
    }

    #[test]
    fn pick_mode_escape_and_empty_query_q_cancel() {
        let mut editor = test_editor();
        editor.mode = Mode::Finder;
        editor.finder.mode = nevi::finder::FinderMode::Files;
        editor.finder.input_mode = nevi::finder::FinderInputMode::Normal;

        assert_eq!(
            pick_mode_action_for_key(&editor, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            PickModeAction::Cancel
        );
        assert_eq!(
            pick_mode_action_for_key(
                &editor,
                KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)
            ),
            PickModeAction::Cancel
        );

        editor.finder.query = "sq".to_string();
        assert_eq!(
            pick_mode_action_for_key(
                &editor,
                KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)
            ),
            PickModeAction::Continue
        );
    }

    #[test]
    fn pick_mode_q_only_cancels_in_finder_normal_mode() {
        let mut editor = test_editor();
        editor.mode = Mode::Finder;
        editor.finder.mode = nevi::finder::FinderMode::Files;
        editor.finder.input_mode = nevi::finder::FinderInputMode::Insert;

        assert_eq!(
            pick_mode_action_for_key(
                &editor,
                KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)
            ),
            PickModeAction::Continue
        );

        editor.finder.input_mode = nevi::finder::FinderInputMode::Normal;
        assert_eq!(
            pick_mode_action_for_key(
                &editor,
                KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)
            ),
            PickModeAction::Cancel
        );
    }

    #[test]
    fn pick_mode_uses_tty_for_terminal_output() {
        assert_eq!(
            terminal_output_target_for_pick_mode(true),
            TerminalOutputTarget::Tty
        );
        assert_eq!(
            terminal_output_target_for_pick_mode(false),
            TerminalOutputTarget::Stdout
        );
    }

    #[test]
    fn input_redraws_are_not_debounced_behind_background_render_interval() {
        let render_interval = Duration::from_millis(16);
        let lsp_render_interval = Duration::from_millis(50);

        assert_eq!(
            super::editor_redraw_interval(true, render_interval, lsp_render_interval),
            Duration::ZERO
        );
        assert_eq!(
            super::editor_redraw_interval(false, render_interval, lsp_render_interval),
            lsp_render_interval
        );
    }

    #[test]
    fn input_batch_continues_while_ready_and_below_cap() {
        assert!(super::should_continue_input_batch(1, 8, true));
        assert!(super::should_continue_input_batch(7, 8, true));
    }

    #[test]
    fn input_batch_stops_when_queue_is_empty_or_cap_is_hit() {
        assert!(!super::should_continue_input_batch(1, 8, false));
        assert!(!super::should_continue_input_batch(8, 8, true));
        assert!(!super::should_continue_input_batch(9, 8, true));
    }

    #[test]
    fn lsp_status_only_redraws_immediately_when_no_previous_status_redraw_exists() {
        let now = Instant::now();
        assert!(super::should_redraw_for_lsp_notification(
            super::LspRedrawPriority::StatusOnly,
            None,
            now,
            Duration::from_millis(100),
        ));
    }

    #[test]
    fn lsp_status_only_redraws_are_throttled_inside_window() {
        let previous = Instant::now();
        let now = previous + Duration::from_millis(50);
        assert!(!super::should_redraw_for_lsp_notification(
            super::LspRedrawPriority::StatusOnly,
            Some(previous),
            now,
            Duration::from_millis(100),
        ));
    }

    #[test]
    fn lsp_status_only_redraws_inside_window_are_deferred_not_dropped() {
        let previous = Instant::now();
        let now = previous + Duration::from_millis(50);
        assert_eq!(
            super::lsp_redraw_decision(
                super::LspRedrawPriority::StatusOnly,
                Some(previous),
                now,
                Duration::from_millis(100),
            ),
            super::LspRedrawDecision::Later(previous + Duration::from_millis(100))
        );
    }

    #[test]
    fn lsp_status_only_redraws_resume_after_window() {
        let previous = Instant::now();
        let now = previous + Duration::from_millis(100);
        assert!(super::should_redraw_for_lsp_notification(
            super::LspRedrawPriority::StatusOnly,
            Some(previous),
            now,
            Duration::from_millis(100),
        ));
    }

    #[test]
    fn lsp_semantic_notifications_are_never_status_throttled() {
        let previous = Instant::now();
        let now = previous + Duration::from_millis(1);
        assert!(super::should_redraw_for_lsp_notification(
            super::LspRedrawPriority::Immediate,
            Some(previous),
            now,
            Duration::from_millis(100),
        ));
    }

    #[test]
    fn lsp_notice_shows_as_plain_information() {
        let mut editor = test_editor();
        // An error shown earlier must not leave its color on the notice.
        editor.set_error("Couldn't open a.toml");

        super::show_lsp_notice(&mut editor, "Using taplo for TOML.".to_string());

        assert_eq!(
            editor.status_message.as_deref(),
            Some("Using taplo for TOML.")
        );
        assert_eq!(editor.status_level, MessageLevel::Info);
    }

    #[test]
    fn lsp_request_columns_use_utf16_offsets() {
        let mut editor = test_editor();
        editor.buffer_mut().insert_str(0, 0, "a😀b\n");
        editor.cursor.line = 0;
        editor.cursor.col = 2;

        assert_eq!(editor_lsp_cursor_col(&editor), 3);
        assert_eq!(editor_lsp_line_len(&editor, 0), 4);
    }

    #[test]
    fn code_action_diagnostics_are_converted_back_to_utf16_offsets() {
        let mut editor = test_editor();
        editor.buffer_mut().insert_str(0, 0, "a😀b\n");

        let diagnostic = diagnostic_to_lsp_offsets(
            &editor,
            Diagnostic {
                line: 0,
                end_line: 0,
                col_start: 2,
                col_end: 3,
                severity: DiagnosticSeverity::Error,
                message: "problem".to_string(),
                source: None,
                code: None,
                tags: Default::default(),
            },
        );

        assert_eq!(diagnostic.col_start, 3);
        assert_eq!(diagnostic.col_end, 4);
    }

    #[test]
    fn lsp_response_context_rejects_stale_buffer_version() {
        let tmp = unique_temp_dir("nevi_lsp_response_context");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("main.tsx");
        std::fs::write(&path, "const a = 1;\n").expect("write file");

        let mut editor = test_editor();
        editor.open_file(path.clone()).expect("open file");
        let uri = nevi::lsp::path_to_uri(&path);
        let request_version = editor.buffer().version();

        assert!(lsp_response_matches_current_buffer(
            &editor,
            &uri,
            request_version
        ));

        editor.insert_char('x');

        assert!(!lsp_response_matches_current_buffer(
            &editor,
            &uri,
            request_version
        ));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn lsp_completion_context_requires_current_position() {
        let tmp = unique_temp_dir("nevi_lsp_completion_context");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("main.tsx");
        std::fs::write(&path, "useE\n").expect("write file");

        let mut editor = test_editor();
        editor.open_file(path.clone()).expect("open file");
        editor.cursor.line = 0;
        editor.cursor.col = 4;
        let uri = nevi::lsp::path_to_uri(&path);
        let request_version = editor.buffer().version();
        let request_col = editor_lsp_cursor_col(&editor);

        assert!(lsp_completion_response_matches_current_cursor(
            &editor,
            &uri,
            request_version,
            0,
            request_col
        ));

        editor.cursor.col = 3;

        assert!(!lsp_completion_response_matches_current_cursor(
            &editor,
            &uri,
            request_version,
            0,
            request_col
        ));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn hover_reply_shows_only_on_the_word_it_was_asked_for() {
        let tmp = unique_temp_dir("nevi_hover_context");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("main.rs");
        // Each emoji is one column but two UTF-16 units.
        std::fs::write(&path, "alpha beta\nbeta\n😀😀 alpha -> beta\n").expect("write file");
        let uri = nevi::lsp::path_to_uri(&path);
        let mut editor = test_editor();
        editor.open_file(path.clone()).expect("open file");
        let version = editor.buffer().version();
        // Whether a reply to a request from `asked` shows with the cursor at `at`.
        let mut shows = |asked: (usize, usize), at: (usize, usize)| {
            (editor.cursor.line, editor.cursor.col) = asked;
            let character = editor_lsp_cursor_col(&editor);
            (editor.cursor.line, editor.cursor.col) = at;
            editor.hover = None;
            let docs = Some("docs".to_string());
            let line = asked.0 as u32;
            let redraw = show_hover_if_current(&mut editor, docs, &uri, version, line, character);
            assert_eq!(redraw, editor.hover.is_some());
            redraw
        };

        assert!(shows((0, 0), (0, 0)));
        assert!(shows((0, 0), (0, 4)), "last letter of the same word");
        assert!(shows((0, 4), (0, 0)), "first letter of the same word");
        assert!(!shows((0, 0), (0, 5)), "the space after the word");
        assert!(!shows((0, 0), (0, 6)), "a word nearby");
        assert!(!shows((0, 0), (1, 0)), "a word on the next line");
        assert!(shows((2, 3), (2, 7)), "the same word after wide characters");
        assert!(
            !shows((2, 7), (2, 12)),
            "another word after wide characters"
        );
        assert!(shows((2, 9), (2, 9)), "an operator");
        assert!(!shows((2, 9), (2, 10)), "off a word the cursor must stay");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dropped_hover_reply_leaves_the_open_popup_alone() {
        let tmp = unique_temp_dir("nevi_hover_dropped");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("main.rs");
        std::fs::write(&path, "alpha beta\n").expect("write file");
        let uri = nevi::lsp::path_to_uri(&path);
        let mut editor = test_editor();
        editor.open_file(path.clone()).expect("open file");
        let version = editor.buffer().version();
        let docs = |text: &str| Some(text.to_string());

        // `KwK`: the reply for `beta` arrives first.
        editor.cursor.col = 6;
        assert!(show_hover_if_current(
            &mut editor,
            docs("beta docs"),
            &uri,
            version,
            0,
            6
        ));
        let shown = format!("{:?}", editor.hover);
        for late in [docs("alpha docs"), None] {
            assert!(!show_hover_if_current(
                &mut editor,
                late,
                &uri,
                version,
                0,
                0
            ));
            assert_eq!(format!("{:?}", editor.hover), shown);
            assert_eq!(editor.status_message, None);
        }

        // An edit makes a reply for the same word stale.
        editor.hover = None;
        editor.insert_char('x');
        editor.cursor.col = 6;
        assert!(!show_hover_if_current(
            &mut editor,
            docs("beta docs"),
            &uri,
            version,
            0,
            6
        ));
        assert!(editor.hover.is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepare_rename_answer_opens_the_prompt_only_from_the_requesting_cursor() {
        use nevi::lsp::PrepareRenameOutcome;

        let tmp = unique_temp_dir("nevi_prepare_rename_context");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("test.swift");
        std::fs::write(
            &path,
            "func makeSUT(\n    preferredCountry: String,\n) {}\n",
        )
        .expect("write file");
        let placeholder = || PrepareRenameOutcome::Placeholder("makeSUT(preferredCountry:)".into());

        let mut editor = test_editor();
        editor.open_file(path.clone()).expect("open file");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        let uri = nevi::lsp::path_to_uri(&path);
        let version = editor.buffer().version();

        editor.mode = Mode::Insert;
        assert!(
            !open_rename_prompt_if_current(&mut editor, placeholder(), &uri, version, 1, 4),
            "a prompt must not steal keys from insert mode"
        );
        assert_eq!(editor.mode, Mode::Insert);

        editor.mode = Mode::Normal;
        editor.cursor.line = 0;
        assert!(
            !open_rename_prompt_if_current(&mut editor, placeholder(), &uri, version, 1, 4),
            "the rename would go out from the new cursor position"
        );
        assert_eq!(editor.mode, Mode::Normal);

        editor.cursor.line = 1;
        assert!(open_rename_prompt_if_current(
            &mut editor,
            placeholder(),
            &uri,
            version,
            1,
            4
        ));
        assert_eq!(editor.mode, Mode::RenamePrompt);
        assert_eq!(editor.rename_input, "makeSUT(preferredCountry:)");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
