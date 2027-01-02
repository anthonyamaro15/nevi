mod buffer;
mod cursor;
mod file_info;
mod formatting;
mod save;
pub use formatting::{BufferFormatOutcome, FormatPolicy};
pub use save::{FormatRequest, SaveProgress, SaveSummary, WriteOptions};
mod increment;
pub(crate) use increment::VisualNumberChange;
mod macros;
mod marks;
mod mouse;
mod paste_text;
mod reference_rows;
mod register;
mod replace;
#[cfg(test)]
pub(crate) mod save_test_support;
mod search_pattern;
pub(crate) mod set_options;
mod topline;
mod undo;
mod workspace_edit;

pub use buffer::{Buffer, BufferEdit, regular_file_metadata};
pub use cursor::{Cursor, DesiredCol};
pub use macros::MacroState;
pub use marks::{Mark, Marks};
pub use reference_rows::ReferenceRow;
pub use register::{RegisterContent, Registers};
pub use undo::{Change, UndoEntry, UndoStack};
pub use workspace_edit::WorkspaceEditOutcome;

use replace::ReplaceSession;
use search_pattern::SearchPattern;

use crate::commands::CommandLine;
use crate::config::{KeymapLookup, LeaderAction, LeaderHint, Settings};
use crate::explorer::FileExplorer;
use crate::finder::{FinderInputMode, FuzzyFinder};
use crate::frecency::FrecencyDb;
use crate::input::{
    CaseOperator, InputState, Motion, TextObject, TextObjectModifier, TextObjectType, apply_motion,
    motion::{change_word_end, last_addressable_line},
};
use crate::lsp::types::{
    CodeActionItem, CompletionItem, Diagnostic, Location, PrepareRenameOutcome, ServerCommand,
    TextEdit,
};
use crate::syntax::SyntaxManager;
use crate::theme::ThemeManager;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

const MAX_VISIBLE_SEARCH_MATCHES: usize = 2048;

fn comparable_file_path(path: &std::path::Path) -> std::path::PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };

    crate::paths::canonicalize(&absolute).unwrap_or_else(|_| {
        let Some(file_name) = absolute.file_name() else {
            return absolute.clone();
        };
        absolute
            .parent()
            .and_then(|parent| crate::paths::canonicalize(parent).ok())
            .map(|parent| parent.join(file_name))
            .unwrap_or(absolute)
    })
}

/// The current mode of the editor
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Normal,
    Insert,
    Replace,
    Command,
    Search,
    Visual,
    VisualLine,
    VisualBlock,
    Finder,
    Explorer,
    RenamePrompt,
}

/// Where the expression-register result should be applied.
/// How the command line draws `status_message`. Info stays plain and
/// Vim-shaped; warnings and errors take the theme's diagnostic colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MessageLevel {
    #[default]
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpressionRegisterTarget {
    /// Normal mode: keep the result in the expression register for the next operation.
    Normal,
    /// Insert mode: insert the result immediately at the cursor.
    Insert,
}

impl Mode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
            Mode::Replace => "REPLACE",
            Mode::Command => "COMMAND",
            Mode::Search => "SEARCH",
            Mode::Visual => "VISUAL",
            Mode::VisualLine => "V-LINE",
            Mode::VisualBlock => "V-BLOCK",
            Mode::Finder => "FINDER",
            Mode::Explorer => "EXPLORER",
            Mode::RenamePrompt => "RENAME",
        }
    }

    pub fn is_visual(&self) -> bool {
        matches!(self, Mode::Visual | Mode::VisualLine | Mode::VisualBlock)
    }
}

#[derive(Debug, Clone)]
struct TagToken {
    name: String,
    start: usize,
    end: usize,
    kind: TagTokenKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagTokenKind {
    Open,
    Close,
    SelfClosing,
}

#[derive(Debug, Clone, Copy)]
struct DisplayLineSegment {
    start_col: usize,
    end_col: usize,
    indent_width: usize,
}

#[derive(Debug, Clone, Copy)]
enum DisplayLineTarget {
    Start,
    End,
    FirstNonBlank,
    Middle,
}

/// Pending LSP action requested by key handler
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LspAction {
    /// Restart the server for the current file (:LspRestart)
    Restart,
    /// Go to definition (gd)
    GotoDefinition,
    /// Go to declaration (gD)
    GotoDeclaration,
    /// Go to implementation (gI)
    GotoImplementation,
    /// Show hover documentation (K)
    Hover,
    /// Find references (gr)
    FindReferences,
    /// Show code actions (ga)
    CodeActions,
    /// Ask the server for the rename prompt's starting text (<leader>rn, :rn)
    PrepareRename,
    /// Rename symbol
    RenameSymbol(String),
    /// Run the command of the picked code action
    ExecuteCommand(ServerCommand),
}

/// Rectangle representing a screen region
#[derive(Debug, Clone, Copy, Default)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Rect {
    pub fn new(x: u16, y: u16, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Whether the screen cell (x, y) falls inside this region.
    pub fn contains(&self, x: u16, y: u16) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// A pane/window in the editor showing a buffer
#[derive(Debug, Clone)]
pub struct Pane {
    /// Index of the buffer this pane displays
    pub buffer_idx: usize,
    /// Cursor position in this pane
    pub cursor: Cursor,
    /// Vim curswant for vertical motions in this pane (see [`DesiredCol`])
    pub desired_col: Option<DesiredCol>,
    /// Vertical scroll offset for this pane
    pub viewport_offset: usize,
    /// Horizontal scroll offset for this pane
    pub h_offset: usize,
    /// Explicit Vim half-page distance set by a counted Ctrl-d/Ctrl-u.
    pub half_page_scroll_rows: Option<usize>,
    /// Screen region for this pane
    pub rect: Rect,
    /// Relative size in the active split axis.
    pub size_weight: u16,
    /// Identity that survives reordering, for `Ctrl-w p`.
    pub id: u64,
}

impl Pane {
    pub fn new(buffer_idx: usize) -> Self {
        static NEXT_PANE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self {
            id: NEXT_PANE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            buffer_idx,
            cursor: Cursor::default(),
            desired_col: None,
            viewport_offset: 0,
            h_offset: 0,
            half_page_scroll_rows: None,
            rect: Rect::default(),
            size_weight: 1,
        }
    }
}

const WINDOW_RESIZE_STEP: u16 = 5;
const MIN_WINDOW_WIDTH: u16 = 10;
const MIN_WINDOW_HEIGHT: u16 = 3;
/// Size to assume when the terminal reports none.
const FALLBACK_TERM_WIDTH: u16 = 80;
const FALLBACK_TERM_HEIGHT: u16 = 24;

/// Split layout orientation for panes
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitLayout {
    /// Side-by-side panes (divide width)
    Vertical,
    /// Stacked panes (divide height)
    Horizontal,
}

/// Direction for pane navigation
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneDirection {
    Left,
    Right,
    Up,
    Down,
}

/// Visual selection state
#[derive(Debug, Clone, Copy, Default)]
pub struct VisualSelection {
    /// Anchor position (where selection started)
    pub anchor_line: usize,
    pub anchor_col: usize,
}

/// Stores the last visual selection for gv command
#[derive(Debug, Clone)]
pub struct LastVisualSelection {
    pub mode: Mode,
    pub anchor_line: usize,
    pub anchor_col: usize,
    pub cursor_line: usize,
    pub cursor_col: usize,
}

impl LastVisualSelection {
    /// The `'<` and `'>` positions: the selection's ends in buffer order.
    /// A linewise selection spans whole lines (Vim keeps its end column
    /// past any text), a block spans its corner columns on every line.
    pub fn bounds(&self) -> ((usize, usize), (usize, usize)) {
        let anchor = (self.anchor_line, self.anchor_col);
        let cursor = (self.cursor_line, self.cursor_col);
        let (start, end) = (anchor.min(cursor), anchor.max(cursor));
        match self.mode {
            Mode::VisualLine => ((start.0, 0), (end.0, usize::MAX)),
            Mode::VisualBlock => {
                let left = self.anchor_col.min(self.cursor_col);
                let right = self.anchor_col.max(self.cursor_col);
                ((start.0, left), (end.0, right))
            }
            _ => (start, end),
        }
    }
}

/// Pending Visual Block insert/append replay state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualBlockEdit {
    pub top: usize,
    pub bottom: usize,
    pub left_col: usize,
    pub insert_col: usize,
    pub primary_line: usize,
    /// Specific lines to replay on `<Esc>` for block changes (`c`/`C`), or
    /// `None` to replay every line in `top..=bottom` (`I`/`A`).
    pub replay_lines: Option<Vec<usize>>,
    /// Block `A` pads lines shorter than `insert_col` with spaces (:h v_b_A).
    pub pad_short_lines: bool,
    /// Block `$A` appends at each line's real end instead of the block edge.
    pub append_at_each_line_end: bool,
}

impl VisualSelection {
    pub fn new(line: usize, col: usize) -> Self {
        Self {
            anchor_line: line,
            anchor_col: col,
        }
    }

    /// Get the selection range as (start_line, start_col, end_line, end_col)
    /// The range is inclusive and normalized (start <= end)
    pub fn get_range(&self, cursor_line: usize, cursor_col: usize) -> (usize, usize, usize, usize) {
        if (self.anchor_line, self.anchor_col) <= (cursor_line, cursor_col) {
            (self.anchor_line, self.anchor_col, cursor_line, cursor_col)
        } else {
            (cursor_line, cursor_col, self.anchor_line, self.anchor_col)
        }
    }

    /// Get the line range for line-wise selection
    pub fn get_line_range(&self, cursor_line: usize) -> (usize, usize) {
        if self.anchor_line <= cursor_line {
            (self.anchor_line, cursor_line)
        } else {
            (cursor_line, self.anchor_line)
        }
    }

    /// Get the block range for visual block mode
    /// Returns (top_line, left_col, bottom_line, right_col)
    pub fn get_block_range(
        &self,
        cursor_line: usize,
        cursor_col: usize,
    ) -> (usize, usize, usize, usize) {
        let top = self.anchor_line.min(cursor_line);
        let bottom = self.anchor_line.max(cursor_line);
        let left = self.anchor_col.min(cursor_col);
        let right = self.anchor_col.max(cursor_col);
        (top, left, bottom, right)
    }
}

/// Search direction
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchDirection {
    #[default]
    Forward,
    Backward,
}

const MAX_SEARCH_HISTORY_ENTRIES: usize = 100;

/// Search state
#[derive(Debug, Clone, Default)]
pub struct SearchState {
    /// Search input buffer (what user is typing)
    pub input: String,
    /// Cursor position in input
    pub cursor: usize,
    /// Search direction for current search
    pub direction: SearchDirection,
    /// Last search pattern (for n/N)
    pub last_pattern: Option<String>,
    /// Last search direction
    pub last_direction: SearchDirection,
    /// The last pattern came from `*`, `#`, `g*` or `g#`, which `smartcase`
    /// does not apply to (`:h 'smartcase'`).
    pub no_smartcase: bool,
    /// Previously executed non-empty search patterns.
    pub history: Vec<String>,
    /// Current index while navigating search history.
    pub history_index: Option<usize>,
    /// In-progress search input saved before history navigation begins.
    pub saved_input: Option<String>,
    /// Waiting for a register name after search prompt Ctrl+r
    pub pending_register: bool,
    /// `[current/total]` counter for the statusline, recomputed on search
    /// jumps (/, ?, n, N, *, #) — never counted during render.
    pub match_stats: Option<(usize, usize)>,
    /// Cursor and view when the search prompt opened. Vim's incsearch model:
    /// every keystroke evaluates the whole pattern from here (not from
    /// wherever the previous keystroke moved the cursor), and cancelling or
    /// failing the search restores this position.
    pub origin: Option<SearchOrigin>,
    /// Where a `Ctrl+g` / `Ctrl+t` step moved Vim's search start. While this
    /// is set, every keystroke and Enter evaluate the pattern from here
    /// instead of from `origin`, and a pattern that fails leaves the cursor
    /// here. Cancelling still restores the origin.
    pub step_start: Option<SearchStepStart>,
}

/// The search start a prompt step sets. `inclusive` lets a match starting
/// exactly at this position count.
#[derive(Debug, Clone, Copy)]
pub struct SearchStepStart {
    pub line: usize,
    pub col: usize,
    pub inclusive: bool,
}

/// Position saved when a `/` or `?` prompt opens, restored on cancel/failure.
#[derive(Debug, Clone, Copy)]
pub struct SearchOrigin {
    pub line: usize,
    pub col: usize,
    pub viewport_offset: usize,
    pub h_offset: usize,
}

/// What the last `:s` did, so `&` and `g&` can repeat it. Both keep the
/// flags: Neovim maps `&` to `:&&` by default (Vim's bare `&` drops them),
/// and `g&` is `:%s//~/&`.
#[derive(Debug, Clone)]
pub struct LastSubstitute {
    pub pattern: String,
    pub replacement: String,
    pub global: bool,
}

impl SearchState {
    /// Clear the search input
    pub fn clear(&mut self) {
        self.input.clear();
        self.cursor = 0;
        self.history_index = None;
        self.saved_input = None;
        self.pending_register = false;
        self.match_stats = None;
        self.origin = None;
        self.step_start = None;
    }

    /// Start a new search
    pub fn start(&mut self, direction: SearchDirection) {
        self.input.clear();
        self.cursor = 0;
        self.direction = direction;
        self.history_index = None;
        self.saved_input = None;
        self.pending_register = false;
        self.match_stats = None;
        self.origin = None;
        self.step_start = None;
    }

    /// Insert a character at cursor (cursor is character index, not byte index)
    pub fn insert_char(&mut self, ch: char) {
        // Convert character index to byte index for String::insert
        let byte_idx = self.char_to_byte_index(self.cursor);
        self.input.insert(byte_idx, ch);
        self.cursor += 1;
        self.on_input_edited();
    }

    /// Insert text at the search prompt cursor.
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }

        let byte_idx = self.char_to_byte_index(self.cursor);
        self.input.insert_str(byte_idx, text);
        self.cursor += text.chars().count();
        self.on_input_edited();
    }

    /// Delete character before cursor
    pub fn delete_char_before(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            // Convert character index to byte index for String::remove
            let byte_idx = self.char_to_byte_index(self.cursor);
            self.input.remove(byte_idx);
            self.on_input_edited();
        }
    }

    /// Delete the word before the cursor, matching Vim search prompt Ctrl+w.
    pub fn delete_word_before(&mut self) {
        if self.cursor == 0 {
            return;
        }

        let chars: Vec<char> = self.input.chars().collect();
        let start_cursor = self.cursor.min(chars.len());
        let mut cursor = start_cursor;

        while cursor > 0 && chars[cursor - 1].is_whitespace() {
            cursor -= 1;
        }

        if cursor > 0 {
            let delete_word_chars = chars[cursor - 1].is_alphanumeric() || chars[cursor - 1] == '_';
            if delete_word_chars {
                while cursor > 0
                    && (chars[cursor - 1].is_alphanumeric() || chars[cursor - 1] == '_')
                {
                    cursor -= 1;
                }
            } else {
                while cursor > 0 {
                    let ch = chars[cursor - 1];
                    if ch.is_whitespace() || ch.is_alphanumeric() || ch == '_' {
                        break;
                    }
                    cursor -= 1;
                }
            }
        }

        if cursor < start_cursor {
            let start_byte = self.char_to_byte_index(cursor);
            let end_byte = self.char_to_byte_index(start_cursor);
            self.input.replace_range(start_byte..end_byte, "");
            self.cursor = cursor;
            self.on_input_edited();
        }
    }

    /// Delete from the cursor back to the start of the search prompt.
    pub fn delete_to_start(&mut self) {
        if self.cursor == 0 {
            return;
        }

        let end_byte = self.char_to_byte_index(self.cursor);
        self.input.replace_range(0..end_byte, "");
        self.cursor = 0;
        self.on_input_edited();
    }

    /// Move cursor left
    pub fn move_left(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
        }
    }

    /// Move cursor right
    pub fn move_right(&mut self) {
        if self.cursor < self.input.chars().count() {
            self.cursor += 1;
        }
    }

    /// Delete the character at the prompt cursor, Vim's `<Del>` in a `/`
    /// prompt (`:h c_<Del>`). With the cursor at the end of the pattern there
    /// is no character under it, and Vim deletes the one before it — the same
    /// edit <BS> makes there. Returns whether anything was removed, so the
    /// caller only re-runs the incremental search when the pattern changed.
    pub fn delete_char_at(&mut self) -> bool {
        if self.cursor >= self.input.chars().count() {
            if self.cursor == 0 {
                return false;
            }
            self.delete_char_before();
            return true;
        }
        let byte_idx = self.char_to_byte_index(self.cursor);
        self.input.remove(byte_idx);
        self.on_input_edited();
        true
    }

    /// Move cursor to beginning of search input
    pub fn move_to_start(&mut self) {
        self.cursor = 0;
    }

    /// Move cursor to end of search input
    pub fn move_to_end(&mut self) {
        self.cursor = self.input.chars().count();
    }

    /// Navigate to previous search history entry.
    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }

        match self.history_index {
            None => {
                self.saved_input = Some(self.input.clone());
                self.history_index = Some(self.history.len() - 1);
                self.input = self.history[self.history.len() - 1].clone();
            }
            Some(idx) if idx > 0 => {
                self.history_index = Some(idx - 1);
                self.input = self.history[idx - 1].clone();
            }
            _ => {}
        }
        self.cursor = self.char_count();
    }

    /// Navigate to next search history entry.
    pub fn history_next(&mut self) {
        if let Some(idx) = self.history_index {
            if idx + 1 < self.history.len() {
                self.history_index = Some(idx + 1);
                self.input = self.history[idx + 1].clone();
            } else {
                self.history_index = None;
                self.input = self.saved_input.take().unwrap_or_default();
            }
            self.cursor = self.char_count();
        }
    }

    /// Convert character index to byte index
    fn char_to_byte_index(&self, char_idx: usize) -> usize {
        self.input
            .char_indices()
            .nth(char_idx)
            .map(|(byte_idx, _)| byte_idx)
            .unwrap_or(self.input.len())
    }

    fn char_count(&self) -> usize {
        self.input.chars().count()
    }

    /// Execute search and save pattern
    pub fn execute(&mut self) -> Option<String> {
        // n/N follow the direction of the latest `/` or `?`, even when it
        // repeated the previous pattern with an empty input (Vim behavior).
        self.last_direction = self.direction;
        if self.input.is_empty() {
            // Use last pattern if input is empty
            self.last_pattern.clone()
        } else {
            let pattern = self.input.clone();
            self.record_history(pattern.clone());
            self.last_pattern = Some(pattern.clone());
            self.no_smartcase = false;
            Some(pattern)
        }
    }

    fn record_history(&mut self, pattern: String) {
        if let Some(existing_idx) = self.history.iter().position(|entry| entry == &pattern) {
            self.history.remove(existing_idx);
        }
        self.history.push(pattern);
        if self.history.len() > MAX_SEARCH_HISTORY_ENTRIES {
            let extra = self
                .history
                .len()
                .saturating_sub(MAX_SEARCH_HISTORY_ENTRIES);
            self.history.drain(0..extra);
        }
        self.history_index = None;
        self.saved_input = None;
    }

    fn on_input_edited(&mut self) {
        self.history_index = None;
        self.saved_input = None;
    }

    /// Get the display string for the search prompt
    pub fn display(&self) -> String {
        let prefix = match self.direction {
            SearchDirection::Forward => "/",
            SearchDirection::Backward => "?",
        };
        format!("{}{}", prefix, self.input)
    }
}

/// A position in the jump list
#[derive(Debug, Clone)]
pub struct JumpLocation {
    /// Path to the file (None for scratch buffers)
    pub path: Option<std::path::PathBuf>,
    /// Line number
    pub line: usize,
    /// Column number
    pub col: usize,
}

/// Jump list for navigation history (like Vim's Ctrl+o/Ctrl+i)
#[derive(Debug, Clone, Default)]
pub struct JumpList {
    /// List of jump locations
    jumps: Vec<JumpLocation>,
    /// Current position in the jump list
    /// When position == jumps.len(), we're "at the end" (current location, not navigating)
    position: usize,
}

impl JumpList {
    /// Check if we're at the end (not navigating history)
    fn is_at_end(&self) -> bool {
        self.position >= self.jumps.len()
    }

    /// Record a jump (before jumping to a new location)
    pub fn record(&mut self, path: Option<std::path::PathBuf>, line: usize, col: usize) {
        // When making a new jump while navigating, truncate forward history
        if !self.is_at_end() {
            self.jumps.truncate(self.position + 1);
        }

        // Don't record duplicate consecutive jumps
        if let Some(last) = self.jumps.last() {
            if last.path == path && last.line == line {
                self.position = self.jumps.len();
                return;
            }
        }

        self.jumps.push(JumpLocation { path, line, col });
        self.position = self.jumps.len();

        // Limit jump list size
        const MAX_JUMPS: usize = 100;
        if self.jumps.len() > MAX_JUMPS {
            self.jumps.remove(0);
            self.position = self.jumps.len();
        }
    }

    /// All recorded jumps, oldest first (for shada export).
    pub fn entries(&self) -> &[JumpLocation] {
        &self.jumps
    }

    /// Replace the list with a previous session's jumps, positioned at the
    /// end so the first Ctrl+o walks back from the current location.
    pub fn restore(&mut self, jumps: Vec<JumpLocation>) {
        self.position = jumps.len();
        self.jumps = jumps;
    }

    /// Go back in the jump list (Ctrl+o)
    /// Takes current location to save if we're starting to navigate
    pub fn go_back(
        &mut self,
        current_path: Option<std::path::PathBuf>,
        current_line: usize,
        current_col: usize,
    ) -> Option<&JumpLocation> {
        let mut inserted_current_snapshot = false;

        // If at end and we have history, save current position first
        if self.is_at_end() && !self.jumps.is_empty() {
            // Only save if different from last entry
            if let Some(last) = self.jumps.last() {
                if last.path != current_path || last.line != current_line {
                    self.jumps.push(JumpLocation {
                        path: current_path,
                        line: current_line,
                        col: current_col,
                    });
                    self.position = self.jumps.len();
                    inserted_current_snapshot = true;
                }
            }
        }

        if self.position == 0 {
            None
        } else {
            // Move to the previous jump.
            self.position -= 1;

            // If we just inserted the current location snapshot, skip over it so
            // the first Ctrl+o actually goes to an older position.
            if inserted_current_snapshot && self.position > 0 {
                self.position -= 1;
            }

            self.jumps.get(self.position)
        }
    }

    /// Go forward in the jump list (Ctrl+i)
    pub fn go_forward(&mut self) -> Option<&JumpLocation> {
        if self.position < self.jumps.len().saturating_sub(1) {
            self.position += 1;
            self.jumps.get(self.position)
        } else {
            None
        }
    }

    /// Whether `steps` Ctrl+o motions are possible from the current location.
    /// Per :h CTRL-O, a count larger than the jump list does nothing.
    pub fn can_go_back(
        &self,
        current_path: Option<std::path::PathBuf>,
        current_line: usize,
        current_col: usize,
        steps: usize,
    ) -> bool {
        let mut trial = self.clone();
        Self::walk_back(&mut trial, current_path, current_line, current_col, steps)
    }

    /// Whether `steps` Ctrl+i motions are possible from the current navigator position.
    pub fn can_go_forward(&self, steps: usize) -> bool {
        let mut trial = self.clone();
        Self::walk_forward(&mut trial, steps)
    }

    fn walk_back(
        jump_list: &mut JumpList,
        mut current_path: Option<std::path::PathBuf>,
        mut current_line: usize,
        mut current_col: usize,
        steps: usize,
    ) -> bool {
        for _ in 0..steps {
            let Some(loc) = jump_list.go_back(current_path, current_line, current_col) else {
                return false;
            };
            current_path = loc.path.clone();
            current_line = loc.line;
            current_col = loc.col;
        }
        true
    }

    fn walk_forward(jump_list: &mut JumpList, steps: usize) -> bool {
        for _ in 0..steps {
            if jump_list.go_forward().is_none() {
                return false;
            }
        }
        true
    }

    /// Advance the navigator `steps` times and return the final target only.
    pub fn go_back_steps(
        &mut self,
        current_path: Option<std::path::PathBuf>,
        current_line: usize,
        current_col: usize,
        steps: usize,
    ) -> Option<JumpLocation> {
        let mut path = current_path;
        let mut line = current_line;
        let mut col = current_col;
        let mut target = None;
        for _ in 0..steps {
            let loc = self.go_back(path, line, col)?.clone();
            path = loc.path.clone();
            line = loc.line;
            col = loc.col;
            target = Some(loc);
        }
        target
    }

    /// Advance forward `steps` times and return the final target only.
    pub fn go_forward_steps(&mut self, steps: usize) -> Option<JumpLocation> {
        let mut target = None;
        for _ in 0..steps {
            target = Some(self.go_forward()?.clone());
        }
        target
    }
}

/// A position in the change list (where edits occurred)
#[derive(Debug, Clone)]
pub struct ChangeLocation {
    /// Line number where change occurred
    pub line: usize,
    /// Column number where change occurred
    pub col: usize,
}

/// Change list for navigating to previous edit positions (g; and g,)
#[derive(Debug, Default)]
pub struct ChangeList {
    /// List of change locations
    changes: Vec<ChangeLocation>,
    /// Current position in the change list
    /// When position == changes.len(), we're "at the end" (not navigating)
    position: usize,
}

impl ChangeList {
    /// Maximum number of changes to track
    const MAX_CHANGES: usize = 100;

    /// Record a change position
    pub fn record(&mut self, line: usize, col: usize) {
        // Don't record duplicate consecutive changes on the same line
        if let Some(last) = self.changes.last() {
            if last.line == line {
                // Update the column position instead of adding a new entry
                self.changes.last_mut().unwrap().col = col;
                self.position = self.changes.len();
                return;
            }
        }

        self.changes.push(ChangeLocation { line, col });
        self.position = self.changes.len();

        // Limit change list size
        if self.changes.len() > Self::MAX_CHANGES {
            self.changes.remove(0);
            self.position = self.changes.len();
        }
    }

    /// Go to older change position (g;)
    pub fn go_older(&mut self) -> Option<&ChangeLocation> {
        if self.position > 0 {
            self.position -= 1;
            self.changes.get(self.position)
        } else {
            None
        }
    }

    /// Go to newer change position (g,)
    pub fn go_newer(&mut self) -> Option<&ChangeLocation> {
        if self.position < self.changes.len().saturating_sub(1) {
            self.position += 1;
            self.changes.get(self.position)
        } else if self.position < self.changes.len() {
            // At the last recorded change, return it
            self.changes.get(self.position)
        } else {
            None
        }
    }

    /// Get the most recent change position without changing list navigation.
    pub fn latest(&self) -> Option<&ChangeLocation> {
        self.changes.last()
    }

    /// Check if we have any changes recorded
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }
}

/// Autocomplete state
pub struct CompletionState {
    /// Whether completion popup is active
    pub active: bool,
    /// List of completion items from LSP (original, unfiltered)
    pub items: Vec<CompletionItem>,
    /// Filtered indices into items, sorted by score
    pub filtered: Vec<usize>,
    /// Currently selected index (into filtered)
    pub selected: usize,
    /// Line where completion was triggered
    pub trigger_line: usize,
    /// Column where completion was triggered
    pub trigger_col: usize,
    /// Current filter text (typed since trigger)
    pub filter_text: String,
    /// Fuzzy matcher for filtering
    matcher: crate::finder::FuzzyMatcher,
    /// If true, the completion list is incomplete and typing more should re-request
    pub is_incomplete: bool,
    /// Matched char positions in the label for the rows on screen, keyed by
    /// item index. Only the visible window is computed, so filtering a long
    /// list doesn't pay for highlight work it never draws.
    visible_match_indices: Vec<(usize, Vec<usize>)>,
}

impl Default for CompletionState {
    fn default() -> Self {
        Self {
            active: false,
            items: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            trigger_line: 0,
            trigger_col: 0,
            filter_text: String::new(),
            matcher: crate::finder::FuzzyMatcher::new(),
            is_incomplete: false,
            visible_match_indices: Vec::new(),
        }
    }
}

impl CompletionState {
    /// Rows the completion popup shows at once.
    pub const VISIBLE_ROWS: usize = 10;

    /// First filtered row on screen: the list scrolls just enough to keep
    /// the selection visible.
    pub fn scroll_offset(&self) -> usize {
        (self.selected + 1).saturating_sub(Self::VISIBLE_ROWS)
    }

    /// Matched char positions in `items[item_idx].label`, sorted. Empty when
    /// there is no filter or the row is off screen.
    pub fn match_indices_for(&self, item_idx: usize) -> &[usize] {
        self.visible_match_indices
            .iter()
            .find(|(idx, _)| *idx == item_idx)
            .map_or(&[], |(_, indices)| indices)
    }

    fn update_visible_match_indices(&mut self) {
        self.visible_match_indices.clear();
        if self.filter_text.is_empty() {
            return;
        }
        let start = self.scroll_offset();
        for &idx in self.filtered.iter().skip(start).take(Self::VISIBLE_ROWS) {
            let Some(item) = self.items.get(idx) else {
                continue;
            };
            // Positions are into the text that was matched, so they only
            // line up with the label when the server matched on the label.
            if item.filter_text.as_deref().is_some_and(|t| t != item.label) {
                continue;
            }
            let mut indices = self.matcher.match_indices(&self.filter_text, &item.label);
            indices.sort_unstable();
            indices.dedup();
            self.visible_match_indices.push((idx, indices));
        }
    }

    /// Show completion popup with items
    pub fn show(
        &mut self,
        items: Vec<CompletionItem>,
        line: usize,
        col: usize,
        is_incomplete: bool,
    ) {
        self.active = true;
        self.items = items;
        self.selected = 0;
        self.trigger_line = line;
        self.trigger_col = col;
        self.filter_text.clear();
        self.is_incomplete = is_incomplete;
        // Initialize filtered list with all items, sorted by sortText
        self.refilter();
    }

    /// Hide completion popup
    pub fn hide(&mut self) {
        self.active = false;
        self.items.clear();
        self.filtered.clear();
        self.selected = 0;
        self.filter_text.clear();
        self.is_incomplete = false;
        self.visible_match_indices.clear();
    }

    /// Update filter with new prefix text
    pub fn update_filter(&mut self, prefix: &str) {
        self.filter_text = prefix.to_string();
        self.refilter();
    }

    /// Refilter and resort items based on current filter_text
    fn refilter(&mut self) {
        self.refilter_with_frecency(None);
    }

    /// Refilter completions with optional frecency scoring
    pub fn refilter_with_frecency(&mut self, frecency: Option<&FrecencyDb>) {
        if self.filter_text.is_empty() {
            // No filter - show all items sorted by frecency (if available) then sortText
            let mut indices: Vec<(usize, f64, &str)> = self
                .items
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    let frecency_score = frecency.map(|f| f.score(&item.label)).unwrap_or(1.0);
                    let sort_key = item.sort_text.as_deref().unwrap_or(&item.label);
                    (i, frecency_score, sort_key)
                })
                .collect();
            // Sort by frecency (higher first), then by sortText
            indices.sort_by(|a, b| {
                // First compare frecency scores (higher is better)
                b.1.partial_cmp(&a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.2.cmp(b.2))
            });
            self.filtered = indices.into_iter().map(|(i, _, _)| i).collect();
        } else {
            // Preserve server sortText for prefix matches. Servers such as
            // tsserver use sortText to rank auto-import candidates correctly.
            let query_lower = self.filter_text.to_lowercase();
            let mut scored: Vec<(usize, bool, String, u32, f64)> = self
                .items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| {
                    let match_text = item.filter_text.as_deref().unwrap_or(&item.label);
                    self.matcher
                        .match_score(&self.filter_text, match_text)
                        .map(|fuzzy_score| {
                            let frecency_score =
                                frecency.map(|f| f.score(&item.label)).unwrap_or(1.0);
                            let is_prefix = match_text.to_lowercase().starts_with(&query_lower);
                            let sort_key =
                                item.sort_text.as_deref().unwrap_or(&item.label).to_string();
                            (i, is_prefix, sort_key, fuzzy_score, frecency_score)
                        })
                })
                .collect();
            scored.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| a.2.cmp(&b.2))
                    .then_with(|| b.3.cmp(&a.3))
                    .then_with(|| b.4.partial_cmp(&a.4).unwrap_or(std::cmp::Ordering::Equal))
            });
            self.filtered = scored.into_iter().map(|(i, _, _, _, _)| i).collect();
        }
        self.selected = 0;
        self.update_visible_match_indices();
    }

    /// Move selection up
    pub fn select_prev(&mut self) {
        if !self.filtered.is_empty() {
            if self.selected > 0 {
                self.selected -= 1;
            } else {
                self.selected = self.filtered.len() - 1;
            }
            self.update_visible_match_indices();
        }
    }

    /// Move selection down
    pub fn select_next(&mut self) {
        if !self.filtered.is_empty() {
            self.selected = (self.selected + 1) % self.filtered.len();
            self.update_visible_match_indices();
        }
    }

    /// Get currently selected item
    pub fn selected_item(&self) -> Option<&CompletionItem> {
        self.filtered
            .get(self.selected)
            .and_then(|&idx| self.items.get(idx))
    }

    /// Get the text to insert for the selected item
    pub fn selected_insert_text(&self) -> Option<&str> {
        self.selected_item()
            .map(|item| item.insert_text.as_deref().unwrap_or(&item.label))
    }

    /// Get the number of visible (filtered) items
    pub fn visible_count(&self) -> usize {
        self.filtered.len()
    }

    /// Get the ghost text (untyped portion of selected completion)
    /// Returns None if no completion is selected or if ghost text would be empty
    pub fn ghost_text(&self) -> Option<String> {
        if !self.active || self.filtered.is_empty() {
            return None;
        }

        let insert_text = self.selected_insert_text()?;
        let prefix = &self.filter_text;

        if prefix.is_empty() {
            // No filter text - show full completion as ghost
            return Some(insert_text.to_string());
        }

        // Case-insensitive prefix match. Lowercasing can change a char's
        // byte length ('İ', the Kelvin sign), so the typed prefix's length
        // says nothing about where the match ends in `insert_text`; take the
        // end from the match, in chars of `insert_text`, instead.
        let prefix_end = crate::finder::case_insensitive_match_ranges(insert_text, prefix)
            .first()
            .filter(|&&(start, _)| start == 0)
            .and_then(|&(_, end)| {
                insert_text
                    .char_indices()
                    .map(|(byte_idx, _)| byte_idx)
                    .chain(std::iter::once(insert_text.len()))
                    .nth(end)
            });

        if let Some(prefix_end) = prefix_end {
            // Ghost text is the part after the prefix
            let ghost = &insert_text[prefix_end..];
            if ghost.is_empty() {
                return None;
            }
            return Some(ghost.to_string());
        }

        // Fuzzy match - no clear prefix, don't show ghost text
        // (could show full text but that might be confusing)
        None
    }
}

/// Main editor state
/// Result of a background full-repo git status scan.
struct GitStatusScan {
    generation: u64,
    statuses: HashMap<std::path::PathBuf, crate::git::GitFileStatus>,
    scan_duration: Duration,
}

/// Sign column width in cells when shown: one for the git marker, one for
/// the diagnostic glyph. See `Editor::sign_column_width`.
const SIGN_COLUMN_WIDTH: usize = 2;

pub struct Editor {
    /// All open buffers
    buffers: Vec<Buffer>,
    /// Index of the currently active buffer
    current_buffer_idx: usize,
    /// Path of the previously active file buffer, for the `"#` register.
    alternate_file_path: Option<std::path::PathBuf>,
    /// All panes (windows)
    panes: Vec<Pane>,
    /// Index of the currently active pane
    active_pane: usize,
    /// Id of the pane whose state was loaded last
    focused_pane_id: u64,
    /// Id of the pane focused before it (Vim's `prevwin`, `Ctrl-w p`)
    previous_pane_id: Option<u64>,
    /// Split layout orientation
    split_layout: SplitLayout,
    /// Cursor position (active pane's cursor)
    pub cursor: Cursor,
    /// Vim curswant for vertical motions (active pane's; see [`DesiredCol`])
    pub desired_col: Option<DesiredCol>,
    /// Current mode
    pub mode: Mode,
    mouse: mouse::MouseState,
    /// Vertical viewport offset (for scrolling, active pane's viewport)
    pub viewport_offset: usize,
    /// Horizontal viewport offset (for scrolling, active pane's h_offset)
    pub h_offset: usize,
    /// Terminal dimensions
    pub term_height: u16,
    pub term_width: u16,
    /// Whether to quit
    pub should_quit: bool,
    /// Status message
    pub status_message: Option<String>,
    /// Level of `status_message`; set together with it by `set_status`,
    /// `set_warning` and `set_error`.
    pub status_level: MessageLevel,
    /// Registers for yank/paste
    pub registers: Registers,
    /// Input state machine
    pub input_state: InputState,
    /// Command line state
    pub command_line: CommandLine,
    /// Undo/redo history
    pub undo_stack: UndoStack,
    /// Saved undo/redo history for each open buffer.
    undo_stacks: Vec<UndoStack>,
    /// Search state
    pub search: SearchState,
    /// The last `:s`, for `&` and `g&`.
    pub last_substitute: Option<LastSubstitute>,
    /// Visual selection state
    pub visual: VisualSelection,
    /// Syntax highlighting manager
    pub syntax: SyntaxManager,
    /// Syntax highlighting manager for finder preview
    pub preview_syntax: SyntaxManager,
    /// Last parsed syntax version for the active buffer
    last_syntax_version: u64,
    /// Time of the last buffer edit (for syntax debounce)
    last_edit_at: Option<Instant>,
    /// Configuration settings
    pub settings: Settings,
    /// Keymap lookup table
    pub keymap: KeymapLookup,
    /// Leader key sequence being built (None if not in leader mode)
    pub leader_sequence: Option<String>,
    /// Explorer-mode key sequence being built (for bindings like `gg`)
    pub explorer_key_sequence: Option<String>,
    /// When leader mode started (for timeout tracking)
    pub leader_sequence_start: Option<Instant>,
    /// Action to execute when leader timeout expires
    pub leader_pending_action: Option<LeaderAction>,
    /// Pending external command to run (handled by main loop)
    pub pending_external_command: Option<String>,
    /// Ctrl-Z or `:suspend` asked the main loop to suspend the process
    pub pending_suspend: bool,
    /// Fuzzy finder state
    pub finder: FuzzyFinder,
    /// LSP status message (persistent, shown in status bar)
    pub lsp_status: Option<String>,
    /// Lifecycle of the current buffer's server; the statusline glyph
    /// follows this, never the free-form `lsp_status` text.
    pub lsp_state: crate::lsp::LspStatus,
    /// Spinner position; advances per LSP notification, never on a timer
    lsp_spinner_idx: usize,
    /// LSP diagnostics per file URI
    diagnostics: HashMap<String, Vec<Diagnostic>>,
    /// (errors, warnings) rolled up per file/directory path for explorer
    /// badges; rebuilt on diagnostics events, never during render
    diag_rollup: HashMap<std::path::PathBuf, (usize, usize)>,
    /// Autocomplete state
    pub completion: CompletionState,
    /// Pending LSP action to execute (handled by main loop)
    pub pending_lsp_action: Option<LspAction>,
    /// The message for the last edit that was applied for a picked command:
    /// its action's own, or one the server asked for (set by main loop)
    pub applied_server_edit: Option<String>,
    /// Jump list for Ctrl+o/Ctrl+i navigation
    pub jump_list: JumpList,
    /// Change list for g;/g, navigation (positions where edits occurred)
    pub change_list: ChangeList,
    /// The `K` hover popup, formatted when the reply arrived
    pub hover: Option<crate::hover::Hover>,
    /// Flag to signal that completion needs to be re-requested (for isIncomplete)
    pub needs_completion_refresh: bool,
    /// Frecency database for completion ranking
    pub frecency: FrecencyDb,
    /// Recently opened files backing the start screen. In-memory during the
    /// session; the binary saves it once on exit.
    pub recent_files: crate::recent_files::RecentFiles,
    /// Startup-to-first-frame time, set by the binary; shown on the start
    /// screen's "ready in Nms" line (None in tests / embedded use).
    pub startup_ready_ms: Option<u128>,
    /// True after `h` was pressed on the start screen, awaiting a slot digit.
    pub dashboard_harpoon_pending: bool,
    /// Signature help popup content
    pub signature_help: Option<crate::lsp::types::SignatureHelpResult>,
    /// Where signature help was opened (line, col); dismiss once the cursor leaves it
    pub signature_help_trigger: Option<(usize, usize)>,
    /// Show diagnostic floating popup at cursor
    pub show_diagnostic_float: bool,
    /// Incremental search matches: (line, start_col, end_col)
    pub search_matches: Vec<(usize, usize, usize)>,
    /// Project root directory (for scoping file finder and grep)
    pub project_root: Option<std::path::PathBuf>,
    /// File explorer sidebar
    pub explorer: FileExplorer,
    /// Harpoon quick file marks
    pub harpoon: crate::harpoon::Harpoon,
    save_state: save::SaveState,
    /// References picker state
    pub references_picker: Option<ReferencesPicker>,
    /// Code actions picker state
    pub code_actions_picker: Option<CodeActionsPicker>,
    /// Rename prompt input (new name being entered)
    pub rename_input: String,
    /// Original word for rename (shown in prompt)
    pub rename_original: String,
    /// Floating terminal
    pub floating_terminal: crate::floating_terminal::FloatingTerminal,
    /// Pending Copilot action to execute (handled by main loop)
    pub pending_copilot_action: Option<CopilotAction>,
    /// Copilot ghost text state (updated from main loop)
    pub copilot_ghost: Option<CopilotGhostText>,
    /// Git diff status per file (by file path string)
    git_diffs: HashMap<String, crate::git::GitDiff>,
    /// Cached git repository (if project is in git)
    git_repo: Option<crate::git::GitRepo>,
    /// Cached branch short name; refreshed with git state, read by the
    /// statusline (render must never call into git2 directly)
    pub git_branch: Option<String>,
    /// Theme manager for colors and themes
    pub theme_manager: ThemeManager,
    /// Theme picker state (Some if picker is open)
    pub theme_picker: Option<ThemePicker>,
    /// Floating rendered Markdown preview state.
    pub markdown_preview: Option<crate::markdown_preview::MarkdownPreviewState>,
    /// Recent in-memory performance timing events.
    pub flight_recorder: crate::perf::FlightRecorder,
    /// Receiver for the in-flight background git status scan
    git_status_receiver: Option<std::sync::mpsc::Receiver<GitStatusScan>>,
    /// Generation guard so stale background scans are discarded on arrival
    git_status_generation: u64,
    /// Background thread computing live gutter diffs; spawned on first use
    git_diff_worker: Option<crate::git::diff_worker::DiffWorker>,
    /// HEAD text per path (None = untracked/binary). Only changes with git
    /// state, so it is cached instead of hitting git2 on every keystroke.
    git_head_cache: HashMap<String, Option<std::sync::Arc<str>>>,
    /// Buffer version whose diff was last requested (or computed) per path;
    /// results for any other version are stale and dropped on arrival.
    git_diff_requested: HashMap<String, u64>,
    /// Bumped whenever HEAD may have changed; in-flight diffs computed
    /// against the old HEAD are dropped.
    git_diff_epoch: u64,
    /// Dirty regions recorded for future partial-rendering passes.
    pub render_damage: crate::render_damage::RenderDamage,
    /// Last project-wide replace preview, pending explicit apply.
    project_replace_preview: Option<crate::project_replace::ProjectReplacePreview>,
    /// Active labeled jump state, if the user is choosing a visible target.
    pub labeled_jump: Option<crate::labeled_jump::LabeledJumpState>,
    /// Marks for navigation (m{a-z}, '{a-z}, `{a-z})
    pub marks: Marks,
    /// Last visual selection for gv command
    pub last_visual_selection: Option<LastVisualSelection>,
    /// A saved `$` selection reaches each row's end even after a move before `gv`.
    last_visual_dollar: bool,
    /// Pending block insert/append started from Visual Block mode.
    pub pending_visual_block_edit: Option<VisualBlockEdit>,
    /// Macro recording and playback state
    pub macros: MacroState,
    /// Dot repeat (`.`): the last change's keys or a Visual number change.
    pub dot_repeat: crate::dot_repeat::DotRepeat,
    /// Nesting of macro and dot-repeat playback, shared by both.
    pub(crate) replay: crate::replay::ReplayState,
    /// Nesting of user mappings whose keys are being replayed.
    pub(crate) remap: crate::remap::RemapState,
    /// Last insert position for `gi` command (line, col)
    pub last_insert_position: Option<(usize, usize)>,
    /// Where the active insert session began, the `'[` mark once it ends.
    insert_session_start: (usize, usize),
    /// Text inserted during the most recently completed insert session.
    pub last_inserted_text: Option<String>,
    /// Text inserted during the active insert session.
    current_inserted_text: String,
    /// Number of times the active counted insertion is repeated on exit.
    insert_session_repeat_count: usize,
    /// Inherited indentation when the active session was started by `o` or `O`.
    insert_session_open_line_indent: Option<String>,
    /// State needed to reproduce Vim's interactive `R` replace semantics.
    replace_session: ReplaceSession,
    /// Insert mode is waiting for a register name after `<C-r>`.
    pub pending_insert_register: bool,
    /// Insert mode is waiting for the next key to insert literally after
    /// `<C-v>` / `<C-q>` (e.g. `<C-v><C-y>` inserts 0x19).
    pub pending_insert_literal: bool,
    /// Expression register input is active after `"=` or `<C-r>=`.
    pub pending_expression_register: Option<ExpressionRegisterTarget>,
    /// Expression being typed for the expression register.
    pub expression_register_input: String,
    /// Last evaluated expression register value.
    expression_register_value: Option<String>,
    /// Insert mode temporarily handed control to one normal-mode command after `<C-o>`.
    pub pending_insert_normal_once: bool,
    /// Line on which that `<C-o>` was pressed at the end of the line.
    insert_normal_eol_line: Option<usize>,
    /// Where the one-shot command's cursor was last pulled back from past the
    /// end of its line.
    insert_normal_past_end: Option<(usize, usize)>,
    /// Previous jump position for `''` command (path, line, col)
    /// This is the position from which the last jump was made
    pub previous_jump_position: Option<(Option<std::path::PathBuf>, usize, usize)>,
    /// Language-specific configuration (formatters, tab_width overrides)
    pub languages_config: crate::config::LanguagesConfig,
    /// Startup errors/warnings to display to user (config parse errors, etc.)
    startup_errors: Vec<String>,
}

/// Copilot ghost text state for rendering
#[derive(Debug, Clone)]
pub struct CopilotGhostText {
    /// Text to display inline after cursor
    pub inline_text: String,
    /// Additional lines to display as virtual lines
    pub additional_lines: Vec<String>,
    /// Line where ghost text was triggered
    pub trigger_line: usize,
    /// Column where ghost text was triggered
    pub trigger_col: usize,
    /// Completion count display (e.g., "1/3")
    pub count_display: String,
}

/// Copilot action to execute
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopilotAction {
    /// Initiate sign-in
    Auth,
    /// Sign out
    SignOut,
    /// Show status
    Status,
    /// Toggle on/off
    Toggle,
    /// Accept current ghost text completion
    Accept,
    /// Cycle to next completion
    CycleNext,
    /// Cycle to previous completion
    CyclePrev,
    /// Dismiss ghost text
    Dismiss,
}

/// State for references picker UI
#[derive(Debug, Clone)]
pub struct ReferencesPicker {
    /// List of reference locations
    pub items: Vec<Location>,
    /// What each location shows, same order as `items`
    pub rows: Vec<ReferenceRow>,
    /// Currently selected index
    pub selected: usize,
}

impl ReferencesPicker {
    pub fn new(items: Vec<Location>, rows: Vec<ReferenceRow>) -> Self {
        Self {
            items,
            rows,
            selected: 0,
        }
    }

    /// The symbol's name, read off the first row that found it.
    pub fn symbol(&self) -> String {
        self.rows
            .iter()
            .map(ReferenceRow::symbol)
            .find(|symbol| !symbol.is_empty())
            .unwrap_or_default()
    }

    pub fn move_up(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < self.items.len() {
            self.selected += 1;
        }
    }

    pub fn selected_item(&self) -> Option<&Location> {
        self.items.get(self.selected)
    }
}

/// State for code actions picker UI
#[derive(Debug, Clone)]
pub struct CodeActionsPicker {
    /// List of available code actions
    pub items: Vec<CodeActionItem>,
    /// Currently selected index
    pub selected: usize,
}

impl CodeActionsPicker {
    pub fn new(items: Vec<CodeActionItem>) -> Self {
        Self { items, selected: 0 }
    }

    pub fn move_up(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < self.items.len() {
            self.selected += 1;
        }
    }

    pub fn selected_item(&self) -> Option<&CodeActionItem> {
        self.items.get(self.selected)
    }
}

pub struct ThemePicker {
    /// List of all available themes (name, is_bundled)
    pub all_items: Vec<(String, bool)>,
    /// Filtered list of theme indices matching the search query
    pub filtered: Vec<usize>,
    /// Currently selected index in filtered list
    pub selected: usize,
    /// Search query for filtering themes
    pub query: String,
    /// Normal mode: j/k move, i or / start filtering. Insert mode: typing
    /// filters. Opens in Normal mode.
    pub input_mode: FinderInputMode,
}

impl ThemePicker {
    pub fn new(items: Vec<(&str, bool)>) -> Self {
        let all_items: Vec<(String, bool)> =
            items.into_iter().map(|(s, b)| (s.to_string(), b)).collect();
        let filtered: Vec<usize> = (0..all_items.len()).collect();
        Self {
            all_items,
            filtered,
            selected: 0,
            query: String::new(),
            input_mode: FinderInputMode::Normal,
        }
    }

    pub fn is_normal_mode(&self) -> bool {
        self.input_mode == FinderInputMode::Normal
    }

    pub fn enter_normal_mode(&mut self) {
        self.input_mode = FinderInputMode::Normal;
    }

    pub fn enter_insert_mode(&mut self) {
        self.input_mode = FinderInputMode::Insert;
    }

    pub fn select_first(&mut self) {
        self.selected = 0;
    }

    pub fn select_last(&mut self) {
        self.selected = self.filtered.len().saturating_sub(1);
    }

    pub fn move_up(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < self.filtered.len() {
            self.selected += 1;
        }
    }

    /// Get the currently selected theme name
    pub fn selected_name(&self) -> Option<&str> {
        self.filtered
            .get(self.selected)
            .and_then(|&idx| self.all_items.get(idx))
            .map(|(name, _)| name.as_str())
    }

    /// Get the items that should be displayed (filtered list)
    pub fn visible_items(&self) -> Vec<&(String, bool)> {
        self.filtered
            .iter()
            .filter_map(|&idx| self.all_items.get(idx))
            .collect()
    }

    /// Add a character to the search query and update filter. Typing
    /// always leaves the picker in Insert mode, as in the finder.
    pub fn add_char(&mut self, c: char) {
        self.input_mode = FinderInputMode::Insert;
        self.query.push(c);
        self.update_filter();
    }

    /// Add pasted text to the search query; ends in Insert mode even when
    /// the text is empty, as in the finder.
    pub fn insert_text(&mut self, text: &str) {
        self.input_mode = FinderInputMode::Insert;
        self.query.push_str(text);
        self.update_filter();
    }

    /// Remove a character from the search query and update filter
    pub fn delete_char(&mut self) {
        self.query.pop();
        self.update_filter();
    }

    /// Update the filtered list based on the current query
    fn update_filter(&mut self) {
        if self.query.is_empty() {
            self.filtered = (0..self.all_items.len()).collect();
        } else {
            let query_lower = self.query.to_lowercase();
            self.filtered = self
                .all_items
                .iter()
                .enumerate()
                .filter(|(_, (name, _))| name.to_lowercase().contains(&query_lower))
                .map(|(idx, _)| idx)
                .collect();
        }
        // Reset selection if out of bounds
        if self.selected >= self.filtered.len() {
            self.selected = self.filtered.len().saturating_sub(1);
        }
    }
}

fn evaluate_expression_register(input: &str) -> Result<String, String> {
    let expression = input.trim();
    if expression.is_empty() {
        return Err("empty expression".to_string());
    }

    if let Some(text) = parse_quoted_expression(expression)? {
        return Ok(text);
    }

    let mut parser = ExpressionParser::new(expression);
    let value = parser.parse_expression()?;
    parser.skip_ws();
    if !parser.is_done() {
        return Err("unexpected trailing input".to_string());
    }
    Ok(format_expression_number(value))
}

fn parse_quoted_expression(input: &str) -> Result<Option<String>, String> {
    let mut chars = input.chars();
    let Some(quote @ ('\'' | '"')) = chars.next() else {
        return Ok(None);
    };

    let mut output = String::new();
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if escaped {
            let resolved = match ch {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '\\' => '\\',
                '\'' => '\'',
                '"' => '"',
                other => other,
            };
            output.push(resolved);
            escaped = false;
            continue;
        }

        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == quote {
            if chars.as_str().trim().is_empty() {
                return Ok(Some(output));
            }
            return Err("unexpected trailing input".to_string());
        }
        output.push(ch);
    }

    Err("unterminated string".to_string())
}

fn format_expression_number(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    let normalized = if value.abs() < 1e-12 { 0.0 } else { value };
    if normalized.fract().abs() < 1e-12 {
        return format!("{}", normalized.trunc() as i64);
    }

    let mut text = format!("{:.12}", normalized);
    while text.contains('.') && text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

struct ExpressionParser<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> ExpressionParser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, pos: 0 }
    }

    fn is_done(&self) -> bool {
        self.pos >= self.input.len()
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    fn consume(&mut self, expected: char) -> bool {
        self.skip_ws();
        if self.peek() == Some(expected) {
            self.pos += expected.len_utf8();
            true
        } else {
            false
        }
    }

    fn parse_expression(&mut self) -> Result<f64, String> {
        let mut value = self.parse_term()?;
        loop {
            if self.consume('+') {
                value += self.parse_term()?;
            } else if self.consume('-') {
                value -= self.parse_term()?;
            } else {
                return Ok(value);
            }
        }
    }

    fn parse_term(&mut self) -> Result<f64, String> {
        let mut value = self.parse_factor()?;
        loop {
            if self.consume('*') {
                value *= self.parse_factor()?;
            } else if self.consume('/') {
                let divisor = self.parse_factor()?;
                if divisor.abs() < f64::EPSILON {
                    return Err("division by zero".to_string());
                }
                value /= divisor;
            } else {
                return Ok(value);
            }
        }
    }

    fn parse_factor(&mut self) -> Result<f64, String> {
        self.skip_ws();
        if self.consume('+') {
            return self.parse_factor();
        }
        if self.consume('-') {
            return Ok(-self.parse_factor()?);
        }
        if self.consume('(') {
            let value = self.parse_expression()?;
            if !self.consume(')') {
                return Err("expected ')'".to_string());
            }
            return Ok(value);
        }
        self.parse_number()
    }

    fn parse_number(&mut self) -> Result<f64, String> {
        self.skip_ws();
        let start = self.pos;
        let mut seen_digit = false;
        let mut seen_dot = false;

        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() {
                seen_digit = true;
                self.pos += ch.len_utf8();
            } else if ch == '.' && !seen_dot {
                seen_dot = true;
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }

        if !seen_digit {
            return Err("expected number".to_string());
        }

        self.input[start..self.pos]
            .parse::<f64>()
            .map_err(|_| "invalid number".to_string())
    }
}

impl Editor {
    pub fn new(settings: Settings) -> Self {
        let (keymap, keymap_errors) = KeymapLookup::from_settings(&settings.keymap);
        let finder = FuzzyFinder::from_settings(&settings.finder);
        let explorer_width = settings.explorer.width;

        // Initialize theme manager with bundled + user themes
        let mut theme_manager = ThemeManager::new();
        let theme_errors = theme_manager.load_user_themes();
        // Set initial theme from config
        theme_manager.set_theme(&settings.theme.colorscheme);

        // Collect startup errors from config parsing
        let mut startup_errors = keymap_errors;
        startup_errors.extend(theme_errors);

        // Create syntax manager and sync it with the UI theme
        let mut syntax = SyntaxManager::new();
        syntax.sync_theme(theme_manager.theme());

        // Create preview syntax manager for finder preview
        let mut preview_syntax = SyntaxManager::new();
        preview_syntax.sync_theme(theme_manager.theme());

        let first_pane = Pane::new(0);
        Self {
            buffers: vec![Buffer::new()],
            current_buffer_idx: 0,
            alternate_file_path: None,
            focused_pane_id: first_pane.id,
            previous_pane_id: None,
            panes: vec![first_pane],
            active_pane: 0,
            split_layout: SplitLayout::Vertical,
            cursor: Cursor::default(),
            desired_col: None,
            mode: Mode::default(),
            viewport_offset: 0,
            h_offset: 0,
            term_height: 24,
            term_width: 80,
            should_quit: false,
            status_message: None,
            status_level: MessageLevel::Info,
            registers: Registers::new(),
            input_state: InputState::new(),
            command_line: CommandLine::new(),
            undo_stack: UndoStack::new(),
            undo_stacks: vec![UndoStack::new()],
            search: SearchState::default(),
            last_substitute: None,
            visual: VisualSelection::default(),
            mouse: mouse::MouseState::default(),
            syntax,
            preview_syntax,
            last_syntax_version: 0,
            last_edit_at: None,
            settings,
            keymap,
            leader_sequence: None,
            explorer_key_sequence: None,
            leader_sequence_start: None,
            leader_pending_action: None,
            pending_external_command: None,
            pending_suspend: false,
            finder,
            lsp_status: None,
            lsp_state: crate::lsp::LspStatus::Stopped,
            lsp_spinner_idx: 0,
            diagnostics: HashMap::new(),
            diag_rollup: HashMap::new(),
            completion: CompletionState::default(),
            pending_lsp_action: None,
            applied_server_edit: None,
            jump_list: JumpList::default(),
            change_list: ChangeList::default(),
            hover: None,
            needs_completion_refresh: false,
            frecency: FrecencyDb::load(),
            recent_files: crate::recent_files::RecentFiles::load(),
            startup_ready_ms: None,
            dashboard_harpoon_pending: false,
            signature_help: None,
            signature_help_trigger: None,
            show_diagnostic_float: false,
            search_matches: Vec::new(),
            project_root: None,
            explorer: FileExplorer::with_width(explorer_width),
            harpoon: crate::harpoon::Harpoon::new(),
            save_state: save::SaveState::default(),
            references_picker: None,
            code_actions_picker: None,
            rename_input: String::new(),
            rename_original: String::new(),
            floating_terminal: crate::floating_terminal::FloatingTerminal::new(),
            pending_copilot_action: None,
            copilot_ghost: None,
            git_diffs: HashMap::new(),
            git_repo: None,
            git_branch: None,
            theme_manager,
            theme_picker: None,
            markdown_preview: None,
            flight_recorder: crate::perf::FlightRecorder::default(),
            git_status_receiver: None,
            git_status_generation: 0,
            git_diff_worker: None,
            git_head_cache: HashMap::new(),
            git_diff_requested: HashMap::new(),
            git_diff_epoch: 0,
            render_damage: crate::render_damage::RenderDamage::full(),
            project_replace_preview: None,
            labeled_jump: None,
            marks: Marks::new(),
            last_visual_selection: None,
            last_visual_dollar: false,
            pending_visual_block_edit: None,
            macros: MacroState::new(),
            dot_repeat: crate::dot_repeat::DotRepeat::default(),
            replay: crate::replay::ReplayState::default(),
            remap: crate::remap::RemapState::default(),
            last_insert_position: None,
            insert_session_start: (0, 0),
            last_inserted_text: None,
            current_inserted_text: String::new(),
            insert_session_repeat_count: 1,
            insert_session_open_line_indent: None,
            replace_session: ReplaceSession::default(),
            pending_insert_register: false,
            pending_insert_literal: false,
            pending_expression_register: None,
            expression_register_input: String::new(),
            expression_register_value: None,
            pending_insert_normal_once: false,
            insert_normal_eol_line: None,
            insert_normal_past_end: None,
            previous_jump_position: None,
            languages_config: crate::config::load_languages_config(),
            startup_errors,
        }
    }

    /// Visible leader continuations for the current leader prefix.
    pub fn leader_popup_items(&self) -> Vec<LeaderHint> {
        if !self.settings.keymap.show_leader_popup {
            return Vec::new();
        }
        if !matches!(self.mode, Mode::Normal | Mode::Explorer) {
            return Vec::new();
        }
        let Some(prefix) = self.leader_sequence.as_deref() else {
            return Vec::new();
        };
        self.keymap.leader_hints(prefix)
    }

    /// Take any startup errors (clears them after returning)
    pub fn take_startup_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.startup_errors)
    }

    /// Check for and display any clipboard errors via status message
    pub fn check_clipboard_error(&mut self) {
        if let Some(err) = self.registers.take_clipboard_error() {
            self.set_status(err);
        }
    }

    /// Refresh editor state that can change while the terminal is unfocused.
    pub fn handle_focus_gained(&mut self) -> Option<String> {
        let reload_result = self.check_and_reload_external_changes();
        if self.explorer.visible {
            self.explorer.refresh();
        }
        self.refresh_git_state();
        reload_result
    }

    /// Refresh editor state after returning from an external terminal command.
    pub fn handle_external_process_finished(&mut self) -> Option<String> {
        self.handle_focus_gained()
    }

    /// Set the project root directory
    pub fn set_project_root(&mut self, path: std::path::PathBuf) {
        self.project_root = Some(path.clone());
        self.explorer.set_root(path.clone());
        self.refresh_explorer_git_statuses();
        self.harpoon.set_project_root(path.clone());
        self.floating_terminal.set_working_dir(path);
    }

    /// Get the language name from a file extension
    /// Used for looking up language-specific config
    pub fn extension_to_language(ext: &str) -> String {
        let ext_lower = ext.to_lowercase();
        match ext_lower.as_str() {
            "rs" => "rust".to_string(),
            "ts" => "typescript".to_string(),
            "tsx" => "tsx".to_string(),
            "mts" | "cts" => "typescript".to_string(),
            "js" => "javascript".to_string(),
            "jsx" => "jsx".to_string(),
            "mjs" | "cjs" => "javascript".to_string(),
            "css" => "css".to_string(),
            "scss" => "scss".to_string(),
            "sass" => "sass".to_string(),
            "less" => "less".to_string(),
            "json" | "jsonc" => "json".to_string(),
            "toml" => "toml".to_string(),
            "md" | "markdown" => "markdown".to_string(),
            "html" | "htm" => "html".to_string(),
            "py" | "pyi" | "pyw" => "python".to_string(),
            "go" => "go".to_string(),
            // Keep in sync with the Ruby filetypes the LSP layer recognizes
            // (src/lsp/mod.rs) so `[ruby]` in languages.toml covers all of them.
            "rb" | "rake" | "gemspec" | "ru" | "podspec" => "ruby".to_string(),
            "yaml" | "yml" => "yaml".to_string(),
            "sh" | "bash" | "zsh" | "ksh" | "bats" => "shell".to_string(),
            _ => ext_lower,
        }
    }

    /// Get the effective tab width for the current buffer
    /// Returns language-specific override or falls back to editor default
    pub fn get_effective_tab_width(&self) -> usize {
        self.tab_width_for_path(self.buffer().path.as_deref())
    }

    /// Tab width for the buffer at `buffer_idx`, so a pane that is not
    /// focused still uses its own file's language override.
    pub fn tab_width_for_buffer(&self, buffer_idx: usize) -> usize {
        self.tab_width_for_path(self.buffer_at(buffer_idx).and_then(|b| b.path.as_deref()))
    }

    /// Tab width for a file at `path`: its language override from
    /// languages.toml, or the editor default.
    pub fn tab_width_for_path(&self, path: Option<&std::path::Path>) -> usize {
        path.and_then(Self::config_language_for_path)
            .and_then(|language| self.languages_config.get_tab_width(&language))
            .unwrap_or(self.settings.editor.tab_width)
    }

    fn config_language_for_path(path: &std::path::Path) -> Option<String> {
        if crate::syntax::is_shell_path(path) {
            return Some("shell".to_string());
        }
        path.extension()
            .and_then(|e| e.to_str())
            .map(Self::extension_to_language)
    }

    /// Get the current theme
    pub fn theme(&self) -> &crate::theme::Theme {
        self.theme_manager.theme()
    }

    /// Set theme by name and sync syntax highlighting
    pub fn set_theme(&mut self, name: &str) -> bool {
        if self.theme_manager.set_theme(name) {
            self.syntax.sync_theme(self.theme_manager.theme());
            true
        } else {
            false
        }
    }

    /// Open the theme picker
    pub fn open_theme_picker(&mut self) {
        let items = self.theme_manager.list_themes_sorted();
        self.theme_picker = Some(ThemePicker::new(items));
        self.theme_manager.start_preview();
    }

    /// Close the theme picker
    pub fn close_theme_picker(&mut self, confirm: bool) {
        if confirm {
            self.theme_manager.confirm_preview();
            // Sync syntax colors with confirmed theme
            self.syntax.sync_theme(self.theme_manager.theme());
        } else {
            self.theme_manager.cancel_preview();
            // Sync syntax colors with restored theme
            self.syntax.sync_theme(self.theme_manager.theme());
        }
        self.theme_picker = None;
    }

    /// Preview a theme in the picker
    pub fn preview_theme(&mut self, name: &str) {
        if self.theme_manager.preview_theme(name) {
            self.syntax.sync_theme(self.theme_manager.theme());
        }
    }

    /// Open a snapshot-based Markdown preview for the active buffer.
    pub fn open_markdown_preview(&mut self) -> Result<(), &'static str> {
        let is_markdown = self
            .buffer()
            .path
            .as_deref()
            .and_then(crate::lsp::LanguageId::from_path)
            == Some(crate::lsp::LanguageId::Markdown);

        if !is_markdown {
            return Err("Markdown preview is only available for Markdown buffers");
        }

        let rendered = crate::markdown_preview::render_markdown(&self.buffer().content());
        let width = crate::markdown_preview::preview_content_width(self.term_width);
        self.markdown_preview = Some(crate::markdown_preview::MarkdownPreviewState::new(
            rendered, width,
        ));
        Ok(())
    }

    /// Open a health report in a read-only virtual buffer.
    pub fn open_health_report(&mut self) {
        let report = crate::health::collect_health_report(
            &self.settings,
            &self.languages_config,
            Some(self.current_large_file_health()),
            self.lsp_status.clone(),
        );
        self.open_virtual_read_only_buffer("[health]", &report, Some("health.md"));
    }

    /// Open missing LSP/tool install guidance in a read-only virtual buffer.
    pub fn open_tool_install_report(&mut self) {
        let report = crate::tool_installer::collect_tool_install_report(
            &self.settings,
            &self.languages_config,
            crate::health::command_exists_on_path,
        )
        .render_markdown();
        self.open_virtual_read_only_buffer("[tool-installer]", &report, Some("tool-installer.md"));
    }

    /// Open recent performance timings in a read-only virtual buffer.
    pub fn open_flight_recorder_report(&mut self) {
        let report = self.flight_recorder.render_report();
        self.open_virtual_read_only_buffer(
            "[flight-recorder]",
            &report,
            Some("flight-recorder.md"),
        );
    }

    /// Open the macro-lens overview: every recorded register as vim notation.
    pub fn open_macros_view(&mut self) {
        let entries: Vec<(char, Result<String, String>)> = self
            .macros
            .recorded()
            .into_iter()
            .map(|(register, keys)| {
                (
                    register,
                    crate::input::key_notation::encode_key_sequence(keys),
                )
            })
            .collect();
        let content = crate::macro_lens::render_macros_view(&entries);
        self.open_virtual_read_only_buffer(
            crate::macro_lens::MACROS_VIEW_BUFFER_NAME,
            &content,
            Some("macros.md"),
        );
    }

    /// Open one macro register for editing as notation in a scratch buffer.
    /// An empty register opens empty, so new macros can be written from scratch.
    pub fn open_macro_edit_buffer(&mut self, register: char) -> Result<(), String> {
        if !MacroState::is_valid_register(register) {
            return Err(format!("Invalid macro register `{register}` (use a-z)"));
        }
        if self.macros.is_recording() {
            return Err("Cannot edit a macro while recording".to_string());
        }
        let notation = match self.macros.get_macro(register) {
            Some(keys) => crate::input::key_notation::encode_key_sequence(keys)
                .map_err(|reason| format!("Macro @{register} cannot be edited: {reason}"))?,
            None => String::new(),
        };
        self.open_virtual_writable_buffer(
            crate::macro_lens::edit_buffer_name(register),
            &notation,
            None,
        );
        Ok(())
    }

    /// Register behind the current buffer if it is a macro-edit buffer.
    pub fn macro_edit_register(&self) -> Option<char> {
        crate::macro_lens::register_from_edit_buffer_name(&self.buffer().display_name())
    }

    /// `:w` in a macro-edit buffer: parse the notation back into the register.
    /// The buffer stays dirty on parse errors so unsaved work isn't misreported.
    pub fn save_macro_edit_buffer(&mut self) -> Result<String, String> {
        let register = self
            .macro_edit_register()
            .ok_or_else(|| "Not a macro edit buffer".to_string())?;
        let notation = crate::macro_lens::notation_from_edit_content(&self.buffer().content());
        let keys = crate::input::key_notation::parse_key_sequence(&notation)?;
        let message = if keys.is_empty() {
            format!("Macro @{register} cleared")
        } else {
            format!("Macro @{register} updated ({} keys)", keys.len())
        };
        self.macros.set_macro(register, keys);
        let was_dirty = self.buffer().dirty;
        self.buffer_mut().dirty = false;
        self.mark_bufferline_if_dirty_changed(self.current_buffer_idx, was_dirty);
        Ok(message)
    }

    /// Gather persistable session state (macros, registers including "0 and
    /// the "1-"9 delete history, global marks, search history, jumplist) for the
    /// shada-lite file. Unencodable macros, clipboard-backed registers, and
    /// jumps in scratch buffers are session-only by design.
    pub fn export_shada(&self) -> crate::shada::ShadaState {
        let mut state = crate::shada::ShadaState {
            version: crate::shada::FORMAT_VERSION,
            ..Default::default()
        };

        for (register, keys) in self.macros.recorded() {
            if let Ok(notation) = crate::input::key_notation::encode_key_sequence(keys) {
                state.macros.insert(register, notation);
            }
        }

        for register in 'a'..='z' {
            if let Some(content) = self.registers.get(Some(register)) {
                state.registers.insert(register, content.to_shada_entry());
            }
        }
        state.unnamed_register = self
            .registers
            .get(None)
            .map(RegisterContent::to_shada_entry);
        for register in '0'..='9' {
            if let Some(content) = self.registers.get(Some(register)) {
                state
                    .numbered_registers
                    .insert(register, content.to_shada_entry());
            }
        }

        for (name, mark) in self.marks.get_global_marks() {
            if let Some(path) = &mark.path {
                state.global_marks.insert(
                    name,
                    crate::shada::MarkEntry {
                        path: path.clone(),
                        line: mark.line,
                        col: mark.col,
                    },
                );
            }
        }

        state.search_history = self.search.history.clone();

        state.jumplist = self
            .jump_list
            .entries()
            .iter()
            .filter_map(|jump| {
                jump.path.as_ref().map(|path| crate::shada::MarkEntry {
                    path: path.clone(),
                    line: jump.line,
                    col: jump.col,
                })
            })
            .collect();

        state
    }

    /// Restore a previous session's shada state. Entries that no longer parse
    /// (hand-edited macros) are skipped; everything else loads independently.
    pub fn apply_shada(&mut self, state: crate::shada::ShadaState) {
        for (register, notation) in state.macros {
            if let Ok(keys) = crate::input::key_notation::parse_key_sequence(&notation) {
                self.macros.set_macro(register, keys);
            }
        }

        for (register, entry) in state.registers {
            self.registers
                .set(Some(register), RegisterContent::from_shada_entry(entry));
        }
        if let Some(entry) = state.unnamed_register {
            self.registers
                .set(None, RegisterContent::from_shada_entry(entry));
        }

        for (register, entry) in state.numbered_registers {
            self.registers
                .restore_numbered(register, RegisterContent::from_shada_entry(entry));
        }

        for (name, mark) in state.global_marks {
            self.marks.set_global(name, mark.path, mark.line, mark.col);
        }

        self.search.history = state.search_history;

        self.jump_list.restore(
            state
                .jumplist
                .into_iter()
                .map(|entry| JumpLocation {
                    path: Some(entry.path),
                    line: entry.line,
                    col: entry.col,
                })
                .collect(),
        );
    }

    /// Build a project-wide replace preview and open it as a read-only buffer.
    pub fn preview_project_replace(
        &mut self,
        pattern: &str,
        replacement: &str,
        global: bool,
    ) -> Result<usize, String> {
        let root = self.working_directory();
        let files = crate::finder::FilePicker::from_settings(&self.settings.finder)
            .list_files(&root)
            .into_iter()
            .map(|item| item.path);
        let preview = crate::project_replace::build_project_replace_preview(
            &root,
            files,
            pattern,
            replacement,
            global,
            crate::project_replace::PROJECT_REPLACE_MAX_MATCHES,
        )?;
        let replacement_count = preview.total_replacements();
        let rendered = preview.render_markdown();
        self.project_replace_preview = if replacement_count > 0 {
            Some(preview)
        } else {
            None
        };
        self.open_virtual_read_only_buffer(
            "[project-replace]",
            &rendered,
            Some("project-replace.md"),
        );
        Ok(replacement_count)
    }

    /// Open named content that is not backed by a file and cannot be edited.
    pub fn open_virtual_read_only_buffer(
        &mut self,
        name: impl Into<String>,
        content: &str,
        syntax_hint_path: Option<&str>,
    ) {
        let new_buffer = Buffer::virtual_read_only(
            name,
            content,
            syntax_hint_path.map(std::path::PathBuf::from),
        );
        self.open_virtual_buffer(new_buffer);
    }

    pub fn open_virtual_writable_buffer(
        &mut self,
        name: impl Into<String>,
        content: &str,
        syntax_hint_path: Option<&str>,
    ) {
        let new_buffer = Buffer::virtual_writable(
            name,
            content,
            syntax_hint_path.map(std::path::PathBuf::from),
        );
        self.open_virtual_buffer(new_buffer);
    }

    fn open_virtual_buffer(&mut self, new_buffer: Buffer) {
        self.markdown_preview = None;

        if self.buffers[self.current_buffer_idx].is_empty()
            && self.buffers[self.current_buffer_idx].path.is_none()
        {
            self.buffers[self.current_buffer_idx] = new_buffer;
            self.reset_current_undo_stack();
        } else {
            self.remember_current_file_as_alternate();
            self.save_pane_state();
            self.buffers.push(new_buffer);
            self.undo_stacks.push(UndoStack::new());
            self.current_buffer_idx = self.buffers.len() - 1;
            self.load_current_undo_stack();
            if self.active_pane < self.panes.len() {
                self.panes[self.active_pane].buffer_idx = self.current_buffer_idx;
            }
        }

        self.cursor = Cursor::default();
        self.viewport_offset = 0;
        self.h_offset = 0;
        self.reset_current_undo_stack();

        if self.active_pane < self.panes.len() {
            self.panes[self.active_pane].cursor = self.cursor;
            self.panes[self.active_pane].viewport_offset = self.viewport_offset;
            self.panes[self.active_pane].h_offset = self.h_offset;
        }

        self.sync_syntax_to_current_buffer();
    }

    /// Open the user's config file, creating the default template first if needed.
    pub fn open_user_config_file(&mut self) -> Result<std::path::PathBuf, String> {
        let path = crate::config::ensure_config_file_exists()?;
        self.open_file(path.clone())
            .map_err(|e| format!("Failed to open config: {}", e))?;
        Ok(path)
    }

    /// Open the latest generated default config template in a read-only virtual buffer.
    pub fn open_config_defaults_preview(&mut self) {
        self.open_virtual_read_only_buffer(
            "[config-defaults]",
            crate::config::default_config_template_text(),
            Some("config.toml"),
        );
    }

    /// Start labeled jump navigation over the currently visible editor text.
    pub fn start_labeled_jump(&mut self) {
        self.labeled_jump = Some(crate::labeled_jump::LabeledJumpState::new());
        self.set_status("Jump: type 2 chars, label to jump, Esc cancels");
    }

    /// Cancel the active labeled jump prompt.
    pub fn cancel_labeled_jump(&mut self) {
        self.labeled_jump = None;
        self.set_status("Jump cancelled");
    }

    /// Add one character to the labeled jump query and refresh visible targets.
    pub fn push_labeled_jump_query_char(&mut self, ch: char) {
        let Some(state) = self.labeled_jump.as_mut() else {
            return;
        };

        if state.query.chars().count() >= 2 {
            self.set_status("Jump: press a label or Esc");
            return;
        }

        state.query.push(ch);
        let query = state.query.clone();
        let targets = if query.chars().count() >= 2 {
            self.collect_labeled_jump_targets(&query)
        } else {
            Vec::new()
        };

        if let Some(state) = self.labeled_jump.as_mut() {
            state.targets = targets;
        }

        self.set_labeled_jump_status();
    }

    /// Remove one character from the labeled jump query.
    pub fn pop_labeled_jump_query_char(&mut self) {
        let Some(state) = self.labeled_jump.as_mut() else {
            return;
        };

        state.query.pop();
        let query = state.query.clone();
        let targets = if query.chars().count() >= 2 {
            self.collect_labeled_jump_targets(&query)
        } else {
            Vec::new()
        };

        if let Some(state) = self.labeled_jump.as_mut() {
            state.targets = targets;
        }

        self.set_labeled_jump_status();
    }

    /// Jump to the target assigned to a label, if one exists.
    pub fn select_labeled_jump_label(&mut self, label: char) -> bool {
        let target = self
            .labeled_jump
            .as_ref()
            .and_then(|state| state.target_for_label(label).cloned());
        let Some(target) = target else {
            self.set_status(format!("Jump: no target for label '{}'", label));
            return false;
        };

        self.record_jump();
        self.cursor.line = target.line;
        self.cursor.col = target.col;
        self.clamp_cursor();
        self.scroll_to_cursor();
        self.labeled_jump = None;
        self.set_status("Jumped");
        true
    }

    /// Labels that should be drawn over one visible line.
    pub fn labeled_jump_labels_for_line(&self, line: usize) -> Vec<(usize, char)> {
        self.labeled_jump
            .as_ref()
            .map(|state| {
                state
                    .targets
                    .iter()
                    .filter_map(|target| {
                        (target.line == line).then_some((target.col, target.label))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn collect_labeled_jump_targets(
        &self,
        query: &str,
    ) -> Vec<crate::labeled_jump::LabeledJumpTarget> {
        let (viewport_offset, visible_rows) = self.visible_text_region();
        let end_line = viewport_offset
            .saturating_add(visible_rows)
            .min(self.buffer().len_lines());
        let lines: Vec<String> = (viewport_offset..end_line)
            .filter_map(|idx| {
                self.buffer()
                    .line(idx)
                    .map(|line| line.to_string().trim_end_matches('\n').to_string())
            })
            .collect();
        crate::labeled_jump::collect_visible_targets(&lines, viewport_offset, visible_rows, query)
    }

    fn visible_text_region(&self) -> (usize, usize) {
        let Some(pane) = self.panes.get(self.active_pane) else {
            return (self.viewport_offset, self.text_rows());
        };

        let rows = if pane.rect.height == 0 {
            self.text_rows()
        } else {
            pane.rect.height as usize
        };

        (pane.viewport_offset, rows)
    }

    fn set_labeled_jump_status(&mut self) {
        let Some(state) = self.labeled_jump.as_ref() else {
            return;
        };

        if state.query.is_empty() {
            self.set_status("Jump: type 2 chars, label to jump, Esc cancels");
        } else if state.query.chars().count() < 2 {
            self.set_status(format!("Jump: `{}`, type next char", state.query));
        } else if state.targets.is_empty() {
            self.set_status(format!("Jump: no matches for `{}`", state.query));
        } else {
            self.set_status(format!(
                "Jump: `{}` {} target(s), press label",
                state.query,
                state.targets.len()
            ));
        }
    }

    /// Close the floating Markdown preview.
    pub fn close_markdown_preview(&mut self) {
        self.markdown_preview = None;
    }

    /// Scroll the Markdown preview while clamping to its visible content range.
    pub fn scroll_markdown_preview(&mut self, delta: isize, visible_rows: usize) {
        let Some(preview) = &mut self.markdown_preview else {
            return;
        };

        let next = if delta.is_negative() {
            preview.scroll.saturating_sub(delta.unsigned_abs())
        } else {
            preview.scroll.saturating_add(delta as usize)
        };
        preview.scroll = next.min(preview.max_scroll(visible_rows));
    }

    /// Jump the Markdown preview to the first rendered row.
    pub fn jump_markdown_preview_to_top(&mut self) {
        if let Some(preview) = &mut self.markdown_preview {
            preview.scroll = 0;
        }
    }

    /// Jump the Markdown preview to the last rendered row that can start a page.
    pub fn jump_markdown_preview_to_bottom(&mut self, visible_rows: usize) {
        if let Some(preview) = &mut self.markdown_preview {
            preview.scroll = preview.max_scroll(visible_rows);
        }
    }

    /// Get the project root or current working directory
    pub fn working_directory(&self) -> std::path::PathBuf {
        self.project_root.clone().unwrap_or_else(|| {
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
        })
    }

    /// Record completion selection for frecency ranking
    pub fn record_completion_use(&mut self, label: &str) {
        self.frecency.record_use(label);
        self.frecency.save();
    }

    /// Show completion popup with frecency-aware sorting
    pub fn show_completions(
        &mut self,
        items: Vec<CompletionItem>,
        line: usize,
        col: usize,
        is_incomplete: bool,
    ) {
        self.completion.show(items, line, col, is_incomplete);
        self.completion.refilter_with_frecency(Some(&self.frecency));
    }

    /// Update completion filter with frecency-aware sorting
    pub fn update_completion_filter(&mut self, prefix: &str) {
        self.completion.update_filter(prefix);
        self.completion.refilter_with_frecency(Some(&self.frecency));
    }

    /// Update a completion item with resolved documentation and edits.
    pub fn update_completion_item_resolution(
        &mut self,
        item_id: u64,
        label: &str,
        documentation: Option<String>,
        detail: Option<String>,
        text_edit: Option<TextEdit>,
        additional_text_edits: Vec<TextEdit>,
    ) {
        for item in &mut self.completion.items {
            if item.item_id == item_id && item.label == label {
                if documentation.is_some() {
                    item.documentation = documentation;
                }
                if detail.is_some() {
                    item.detail = detail;
                }
                if text_edit.is_some() {
                    item.text_edit = text_edit;
                }
                if !additional_text_edits.is_empty() {
                    item.additional_text_edits = additional_text_edits;
                }
                break;
            }
        }
    }

    /// Glyph table for the resolved UI chrome style. A method rather than a
    /// stored field: resolution is two bool reads, and duplicated state on
    /// Editor has a history of desyncing (see the pane-mirroring invariant).
    pub fn ui_glyphs(&self) -> &'static crate::ui_glyphs::UiGlyphs {
        crate::ui_glyphs::UiGlyphs::for_minimal(self.settings.resolved_ui_style().is_minimal())
    }

    /// The filler drawn on rows past the end of the buffer: `fillchars`'
    /// `eob` when it is set, otherwise the UI style's glyph.
    pub fn eob_fill(&self) -> char {
        self.settings
            .editor
            .fillchars
            .eob
            .or_else(|| self.ui_glyphs().eob.chars().next())
            .unwrap_or(' ')
    }

    /// Set the LSP lifecycle state together with its status text, as
    /// returned by `MultiLspManager::status_and_lifecycle`.
    pub fn set_lsp_state(&mut self, (state, msg): (crate::lsp::LspStatus, String)) {
        self.lsp_state = state;
        self.set_lsp_status(msg);
    }

    /// Set the LSP status text only (persistent; shown by `:checkhealth`).
    /// The lifecycle state is left alone: diagnostics counts and server
    /// log messages say nothing about whether the server is up.
    pub fn set_lsp_status<S: Into<String>>(&mut self, msg: S) {
        // The spinner advances only here, event-driven, never on a timer.
        if self.lsp_busy() {
            self.lsp_spinner_idx = self.lsp_spinner_idx.wrapping_add(1);
        }
        self.lsp_status = Some(msg.into());
        self.render_damage.mark_statusline();
    }

    /// Server is spawning, indexing, or reporting progress.
    pub fn lsp_busy(&self) -> bool {
        self.lsp_state == crate::lsp::LspStatus::Starting
    }

    /// Current spinner frame for the statusline's LSP busy indicator
    pub fn lsp_spinner_frame(&self) -> &'static str {
        let frames = self.ui_glyphs().lsp_busy_frames;
        frames[self.lsp_spinner_idx % frames.len()]
    }

    /// Update diagnostics for a file URI
    pub fn set_diagnostics(&mut self, uri: String, diags: Vec<Diagnostic>) {
        let buffer_idx = self.buffers.iter().position(|buffer| {
            buffer.path.as_ref().map(crate::lsp::path_to_uri).as_deref() == Some(uri.as_str())
        });
        let diags = if let Some(buffer) = buffer_idx.and_then(|idx| self.buffers.get(idx)) {
            diags
                .into_iter()
                .map(|diag| Self::diagnostic_lsp_to_buffer_cols(buffer, diag))
                .collect()
        } else {
            diags
        };

        self.with_sign_column_repaint(buffer_idx, |editor| {
            for row in editor.diagnostic_render_rows_for_uri(
                &uri,
                editor.diagnostics.get(&uri).map(Vec::as_slice),
                &diags,
            ) {
                editor.render_damage.mark_editor_row(row);
            }

            editor.diagnostics.insert(uri, diags);
            editor.rebuild_diag_rollup();
        });
    }

    /// Run `update`, then force a full repaint if it changed the sign column
    /// width of `buffer_idx`. Only `sign_column = "auto"` can change it, and
    /// when it does every row moves, not just the rows the update marked.
    fn with_sign_column_repaint(
        &mut self,
        buffer_idx: Option<usize>,
        update: impl FnOnce(&mut Self),
    ) {
        let before = buffer_idx.map(|idx| self.sign_column_width(idx));
        update(self);
        if buffer_idx.is_some_and(|idx| Some(self.sign_column_width(idx)) != before) {
            self.sign_column_width_changed();
        }
    }

    /// The gutter just grew or shrank for a whole buffer. Every row moves, so
    /// the frame needs a full repaint, and the scroll offsets were computed
    /// against the old text width, so a cursor on the last visible column
    /// (or last wrapped row) would otherwise be drawn outside the pane.
    pub fn sign_column_width_changed(&mut self) {
        self.render_damage.mark_full();
        self.scroll_to_cursor();
    }

    /// Rebuild the per-path diagnostic rollup used by the explorer's folder
    /// badges. Event-driven (runs only when diagnostics arrive) so renders
    /// never aggregate; bounded by files-with-diagnostics × path depth.
    fn rebuild_diag_rollup(&mut self) {
        self.diag_rollup.clear();
        for (uri, diags) in &self.diagnostics {
            let mut errors = 0usize;
            let mut warnings = 0usize;
            for d in diags {
                match d.severity {
                    crate::lsp::DiagnosticSeverity::Error => errors += 1,
                    crate::lsp::DiagnosticSeverity::Warning => warnings += 1,
                    _ => {}
                }
            }
            if errors == 0 && warnings == 0 {
                continue;
            }
            let Some(path) = crate::lsp::uri_to_path(uri) else {
                continue;
            };
            let mut current = Some(path.as_path());
            while let Some(p) = current {
                let entry = self.diag_rollup.entry(p.to_path_buf()).or_insert((0, 0));
                entry.0 += errors;
                entry.1 += warnings;
                current = p.parent();
            }
        }
    }

    /// (errors, warnings) rolled up for a file or directory, if any.
    pub fn diag_counts_for_path(&self, path: &std::path::Path) -> Option<(usize, usize)> {
        self.diag_rollup.get(path).copied()
    }

    fn diagnostic_render_rows_for_uri(
        &self,
        uri: &str,
        old_diags: Option<&[Diagnostic]>,
        new_diags: &[Diagnostic],
    ) -> Vec<usize> {
        let mut rows = std::collections::BTreeSet::new();

        for pane in &self.panes {
            if pane.rect.height == 0 {
                continue;
            }

            let Some(buffer) = self.buffers.get(pane.buffer_idx) else {
                continue;
            };
            if buffer.path.as_ref().map(crate::lsp::path_to_uri).as_deref() != Some(uri) {
                continue;
            }

            let first_visible_line = pane.viewport_offset;
            let last_visible_line =
                pane.viewport_offset + pane.rect.height.saturating_sub(1) as usize;

            for diag in old_diags.unwrap_or(&[]).iter().chain(new_diags.iter()) {
                let diag_start = diag.line;
                let diag_end = diag.end_line.max(diag.line);
                let visible_start = diag_start.max(first_visible_line);
                let visible_end = diag_end.min(last_visible_line);
                if visible_start > visible_end {
                    continue;
                }

                for line in visible_start..=visible_end {
                    rows.insert(pane.rect.y as usize + line - pane.viewport_offset);
                }
            }
        }

        rows.into_iter().collect()
    }

    /// Apply text edits from LSP formatting (or other sources)
    /// Edits are applied in reverse order to preserve positions
    pub fn apply_text_edits(&mut self, edits: &[TextEdit]) {
        if edits.is_empty() {
            return;
        }

        // Begin an undo group for all formatting changes
        self.begin_change();

        // Apply each edit
        for edit in workspace_edit::from_the_end(edits) {
            let start_col = self.lsp_utf16_col_to_buffer_col(edit.start_line, edit.start_col);
            let end_col = self.lsp_utf16_col_to_buffer_col(edit.end_line, edit.end_col);

            // Get the text being replaced for undo
            // Note: get_range_text uses inclusive end, but LSP uses exclusive end
            let deleted_text = if edit.end_line > edit.start_line && end_col == 0 {
                // Multi-line edit ending at column 0 means we delete up to (but not including)
                // the start of end_line. Get text from start to end of the line before end_line,
                // including the newline character.
                let prev_line = edit.end_line - 1;
                let prev_line_len_with_newline =
                    self.buffers[self.current_buffer_idx].line_len_including_newline(prev_line);
                self.get_range_text(
                    edit.start_line,
                    start_col,
                    prev_line,
                    prev_line_len_with_newline.saturating_sub(1),
                )
            } else if end_col > 0 || edit.end_line > edit.start_line {
                // Normal case: convert exclusive end_col to inclusive by subtracting 1
                self.get_range_text(
                    edit.start_line,
                    start_col,
                    edit.end_line,
                    end_col.saturating_sub(1),
                )
            } else {
                String::new()
            };

            // Record the edit as one replacement for undo. As a delete plus
            // an insert, an edit over the whole document would hand the
            // insert an empty buffer, and record_change would add a second
            // final newline (#294).
            if !deleted_text.is_empty() || !edit.new_text.is_empty() {
                self.record_change(Change::new(
                    edit.start_line,
                    start_col,
                    deleted_text,
                    edit.new_text.clone(),
                ));
            }

            // Delete the range from the buffer (LSP end_col is exclusive)
            if end_col > 0 || edit.end_line > edit.start_line {
                self.buffers[self.current_buffer_idx].delete_range(
                    edit.start_line,
                    start_col,
                    edit.end_line,
                    end_col,
                );
            }

            // Insert the new text
            if !edit.new_text.is_empty() {
                // Insert the text using insert_str method
                self.buffers[self.current_buffer_idx].insert_str(
                    edit.start_line,
                    start_col,
                    &edit.new_text,
                );
            }
        }

        // Edits can leave the buffer without a final newline: a
        // whole-document edit whose text has none, or text inserted past the
        // last line. Neovim still writes one, so add it.
        let buffer = &self.buffers[self.current_buffer_idx];
        let last = buffer.addressable_line_count() - 1;
        let last_len = buffer.line_len(last);
        if last_len > 0 && buffer.line_len_including_newline(last) == last_len {
            self.record_change(Change::insert(last, last_len, "\n".to_string()));
            self.buffers[self.current_buffer_idx].insert_char(last, last_len, '\n');
        }

        // Mark buffer as modified and invalidate syntax
        self.mark_buffer_modified(self.current_buffer_idx);
        self.last_edit_at = Some(Instant::now());

        // End the undo group so LSP edits are a single undo operation
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);

        // Ensure cursor is in valid position
        self.clamp_cursor();
    }

    fn text_position_after_insert(
        start_line: usize,
        start_col: usize,
        inserted_text: &str,
    ) -> (usize, usize) {
        let mut line = start_line;
        let mut col = start_col;
        for ch in inserted_text.chars() {
            if ch == '\n' {
                line += 1;
                col = 0;
            } else {
                col += 1;
            }
        }
        (line, col)
    }

    fn text_edit_buffer_range(&self, edit: &TextEdit) -> ((usize, usize), (usize, usize)) {
        let start_col = self.lsp_utf16_col_to_buffer_col(edit.start_line, edit.start_col);
        let end_col = self.lsp_utf16_col_to_buffer_col(edit.end_line, edit.end_col);
        ((edit.start_line, start_col), (edit.end_line, end_col))
    }

    fn position_after_text_edit(
        &self,
        position: (usize, usize),
        edit: &TextEdit,
    ) -> (usize, usize) {
        let ((start_line, start_col), (end_line, end_col)) = self.text_edit_buffer_range(edit);
        let (pos_line, pos_col) = position;

        if (pos_line, pos_col) < (start_line, start_col) {
            return position;
        }

        let inserted_end = Self::text_position_after_insert(start_line, start_col, &edit.new_text);
        if (pos_line, pos_col) <= (end_line, end_col) {
            return inserted_end;
        }

        let replaced_line_count = end_line.saturating_sub(start_line);
        let inserted_line_count = inserted_end.0.saturating_sub(start_line);

        if pos_line == end_line {
            let trailing_col = pos_col.saturating_sub(end_col);
            (inserted_end.0, inserted_end.1 + trailing_col)
        } else {
            let line = if inserted_line_count >= replaced_line_count {
                pos_line + (inserted_line_count - replaced_line_count)
            } else {
                pos_line.saturating_sub(replaced_line_count - inserted_line_count)
            };
            (line, pos_col)
        }
    }

    fn completion_cursor_after_edit(
        &self,
        main_edit: &TextEdit,
        additional_edits: &[TextEdit],
    ) -> (usize, usize) {
        let ((start_line, start_col), _) = self.text_edit_buffer_range(main_edit);
        let mut position =
            Self::text_position_after_insert(start_line, start_col, &main_edit.new_text);

        let mut ordered_edits: Vec<&TextEdit> = additional_edits.iter().collect();
        ordered_edits.sort_by(|a, b| {
            let (a_start, _) = self.text_edit_buffer_range(a);
            let (b_start, _) = self.text_edit_buffer_range(b);
            a_start.cmp(&b_start)
        });

        for edit in ordered_edits {
            position = self.position_after_text_edit(position, edit);
        }

        position
    }

    /// Apply LSP completion edits, including auto-import companion edits.
    /// Returns the main inserted text when the completion had a server edit.
    pub fn apply_completion_item_edits(&mut self, item: &CompletionItem) -> Option<String> {
        let main_edit = item.text_edit.as_ref()?;
        let cursor_after =
            self.completion_cursor_after_edit(main_edit, &item.additional_text_edits);
        let mut edits = item.additional_text_edits.clone();
        edits.push(main_edit.clone());
        self.apply_text_edits(&edits);
        self.cursor.line = cursor_after.0;
        self.cursor.col = cursor_after.1;
        self.clamp_cursor();
        self.scroll_to_cursor();
        Some(main_edit.new_text.clone())
    }

    /// Jump to an LSP `Location`: `line` is 0-indexed and `utf16_col` is in
    /// UTF-16 code units, as sent by the server. The column is converted to a
    /// buffer character index and clamped into the line.
    pub fn goto_lsp_location(&mut self, line: usize, utf16_col: usize) {
        self.goto_line(line + 1);
        self.cursor.col = self.lsp_utf16_col_to_buffer_col(line, utf16_col);
        self.clamp_cursor();
        self.scroll_to_cursor();
    }

    /// Jump to an LSP location, opening its file if it is not the current
    /// buffer. A file that cannot be opened reports an error and leaves the
    /// buffer, cursor and jump list as they were.
    pub fn jump_to_lsp_location(
        &mut self,
        path: std::path::PathBuf,
        line: usize,
        utf16_col: usize,
    ) -> bool {
        let from = (self.cursor.line, self.cursor.col);
        let from_path = self.buffer().path.clone();
        if self.buffer_index_for_path(&path) != Some(self.current_buffer_idx) {
            if let Err(err) = self.open_file(path.clone()) {
                self.set_error(format!("Couldn't open {}: {err:#}", path.display()));
                return false;
            }
        }
        self.previous_jump_position = Some((from_path.clone(), from.0, from.1));
        self.jump_list.record(from_path, from.0, from.1);
        self.goto_lsp_location(line, utf16_col);
        true
    }

    fn lsp_utf16_col_to_buffer_col(&self, line: usize, utf16_col: usize) -> usize {
        Self::lsp_utf16_col_to_buffer_col_in_buffer(
            &self.buffers[self.current_buffer_idx],
            line,
            utf16_col,
        )
    }

    fn diagnostic_lsp_to_buffer_cols(buffer: &Buffer, mut diag: Diagnostic) -> Diagnostic {
        diag.col_start =
            Self::lsp_utf16_col_to_buffer_col_in_buffer(buffer, diag.line, diag.col_start);
        diag.col_end =
            Self::lsp_utf16_col_to_buffer_col_in_buffer(buffer, diag.end_line, diag.col_end);
        diag
    }

    fn lsp_utf16_col_to_buffer_col_in_buffer(
        buffer: &Buffer,
        line: usize,
        utf16_col: usize,
    ) -> usize {
        let Some(line) = buffer.line(line) else {
            return 0;
        };
        let line_text = line.to_string();
        let line_text = line_text.trim_end_matches('\n');
        crate::copilot::utf16_to_utf8_col(line_text, utf16_col as u32)
    }

    /// Get the URI for the current buffer (cached for performance during render)
    /// This avoids repeated string allocations when checking diagnostics
    pub fn current_buffer_uri(&self) -> Option<String> {
        self.buffer().path.as_ref().map(crate::lsp::path_to_uri)
    }

    /// Get diagnostics for the current buffer
    pub fn current_diagnostics(&self) -> &[Diagnostic] {
        if let Some(path) = &self.buffer().path {
            let uri = crate::lsp::path_to_uri(path);
            self.diagnostics
                .get(&uri)
                .map(|v| v.as_slice())
                .unwrap_or(&[])
        } else {
            &[]
        }
    }

    /// (errors, warnings) counts for the current buffer — statusline data.
    /// Information/Hint severities are excluded on purpose.
    pub fn current_diagnostic_counts(&self) -> (usize, usize) {
        let mut errors = 0;
        let mut warnings = 0;
        for d in self.current_diagnostics() {
            match d.severity {
                crate::lsp::DiagnosticSeverity::Error => errors += 1,
                crate::lsp::DiagnosticSeverity::Warning => warnings += 1,
                _ => {}
            }
        }
        (errors, warnings)
    }

    /// Get diagnostics for the current buffer using a pre-computed URI (avoids repeated allocations)
    pub fn current_diagnostics_cached(&self, uri: &str) -> &[Diagnostic] {
        self.diagnostics
            .get(uri)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// Get diagnostics for a specific line in the current buffer
    /// Handles multi-line diagnostics by checking if line falls within range
    pub fn diagnostics_for_line(&self, line: usize) -> Vec<&Diagnostic> {
        self.current_diagnostics()
            .iter()
            .filter(|d| line >= d.line && line <= d.end_line)
            .collect()
    }

    /// Get diagnostics for a line using a pre-computed URI (avoids repeated allocations during render)
    pub fn diagnostics_for_line_cached<'a>(
        &'a self,
        line: usize,
        uri: &str,
    ) -> Vec<&'a Diagnostic> {
        self.current_diagnostics_cached(uri)
            .iter()
            .filter(|d| line >= d.line && line <= d.end_line)
            .collect()
    }

    /// Get the first diagnostic message for the cursor line (for status display)
    pub fn diagnostic_at_cursor(&self) -> Option<&Diagnostic> {
        self.diagnostics_for_line(self.cursor.line)
            .into_iter()
            .next()
    }

    /// Get all diagnostics at cursor position (for code actions)
    pub fn all_diagnostics_at_cursor(&self) -> Vec<Diagnostic> {
        self.diagnostics_for_line(self.cursor.line)
            .into_iter()
            .filter(|d| d.col_start <= self.cursor.col && self.cursor.col <= d.col_end)
            .cloned()
            .collect()
    }

    /// Go to next diagnostic after cursor position
    /// Returns true if a diagnostic was found and cursor moved
    pub fn goto_next_diagnostic(&mut self) -> bool {
        let cursor_line = self.cursor.line;
        let cursor_col = self.cursor.col;

        // Find target position (copy the values to avoid borrow issues)
        let target_pos = {
            let diagnostics = self.current_diagnostics();
            if diagnostics.is_empty() {
                return false;
            }

            // Find first diagnostic after cursor (same line but later column, or later line)
            let next = diagnostics.iter().find(|d| {
                d.line > cursor_line || (d.line == cursor_line && d.col_start > cursor_col)
            });

            // If nothing found after cursor, wrap to first diagnostic
            let target = next.or_else(|| diagnostics.first());
            target.map(|d| (d.line, d.col_start))
        };

        if let Some((line, col)) = target_pos {
            self.cursor.line = line;
            self.cursor.col = col;
            self.scroll_to_cursor();
            true
        } else {
            false
        }
    }

    /// Go to previous diagnostic before cursor position
    /// Returns true if a diagnostic was found and cursor moved
    pub fn goto_prev_diagnostic(&mut self) -> bool {
        let cursor_line = self.cursor.line;
        let cursor_col = self.cursor.col;

        // Find target position (copy the values to avoid borrow issues)
        let target_pos = {
            let diagnostics = self.current_diagnostics();
            if diagnostics.is_empty() {
                return false;
            }

            // Find last diagnostic before cursor (same line but earlier column, or earlier line)
            let prev = diagnostics.iter().rev().find(|d| {
                d.line < cursor_line || (d.line == cursor_line && d.col_start < cursor_col)
            });

            // If nothing found before cursor, wrap to last diagnostic
            let target = prev.or_else(|| diagnostics.last());
            target.map(|d| (d.line, d.col_start))
        };

        if let Some((line, col)) = target_pos {
            self.cursor.line = line;
            self.cursor.col = col;
            self.scroll_to_cursor();
            true
        } else {
            false
        }
    }

    /// Go to the first diagnostic in the buffer, if it starts before the cursor.
    /// Like Neovim's `[D`, this never wraps, so it never moves forward.
    /// Returns false if the cursor did not move
    pub fn goto_first_diagnostic(&mut self) -> bool {
        let cursor = (self.cursor.line, self.cursor.col);
        let target = self
            .current_diagnostics()
            .iter()
            .map(|d| (d.line, d.col_start))
            .min()
            .filter(|&pos| pos < cursor);
        self.goto_diagnostic_position(target)
    }

    /// Go to the last diagnostic in the buffer, if it starts after the cursor.
    /// Like Neovim's `]D`, this never wraps, so it never moves back.
    /// Returns false if the cursor did not move
    pub fn goto_last_diagnostic(&mut self) -> bool {
        let cursor = (self.cursor.line, self.cursor.col);
        let target = self
            .current_diagnostics()
            .iter()
            .map(|d| (d.line, d.col_start))
            .max()
            .filter(|&pos| pos > cursor);
        self.goto_diagnostic_position(target)
    }

    fn goto_diagnostic_position(&mut self, target: Option<(usize, usize)>) -> bool {
        let Some((line, col)) = target else {
            return false;
        };
        self.cursor.line = line;
        self.cursor.col = col;
        self.scroll_to_cursor();
        true
    }

    // ============================================
    // Git Integration
    // ============================================

    /// Initialize git repository from project root
    pub fn init_git(&mut self) {
        if let Some(root) = &self.project_root {
            self.git_repo = crate::git::GitRepo::open(root);
        }
        self.invalidate_git_head_cache();
        self.git_branch = self.git_repo.as_ref().and_then(|r| r.branch_name());
        self.refresh_explorer_git_statuses();
    }

    /// Set git diff for a file path
    pub fn set_git_diff(&mut self, path: String, diff: crate::git::GitDiff) {
        let buffer_idx = self.buffer_idx_for_git_path(&path);
        self.with_sign_column_repaint(buffer_idx, |editor| {
            editor.git_diffs.insert(path, diff);
        });
    }

    fn buffer_idx_for_git_path(&self, path: &str) -> Option<usize> {
        self.buffers.iter().position(|buffer| {
            buffer
                .path
                .as_ref()
                .is_some_and(|p| p.to_string_lossy().as_ref() == path)
        })
    }

    /// Get git status for a specific line in the current buffer
    pub fn git_status_for_line(&self, line: usize) -> Option<crate::git::GitLineStatus> {
        let path = self.buffer().path.as_ref()?.to_string_lossy().to_string();
        let diff = self.git_diffs.get(&path)?;
        diff.status_for_line(line)
    }

    /// (added, modified) line counts for the current buffer's cached git
    /// diff — statusline data, derived from the same diff the gutter uses
    pub fn current_git_diff_totals(&self) -> Option<(usize, usize)> {
        let path = self.buffer().path.as_ref()?.to_string_lossy().to_string();
        self.git_diffs.get(&path).map(|d| d.totals())
    }

    /// Get git status for a specific line given a file path
    pub fn git_status_for_line_in_file(
        &self,
        path: &std::path::Path,
        line: usize,
    ) -> Option<crate::git::GitLineStatus> {
        let path_str = path.to_string_lossy().to_string();
        let diff = self.git_diffs.get(&path_str)?;
        diff.status_for_line(line)
    }

    /// Update git diff for the current buffer, synchronously. Edits go
    /// through request_git_diff instead, which diffs on a background thread.
    pub fn update_git_diff(&mut self) {
        self.update_git_diff_for_buffer(self.current_buffer_idx);
    }

    fn update_git_diff_for_buffer(&mut self, buffer_idx: usize) {
        let Some(repo) = &self.git_repo else { return };
        let buffer = &self.buffers[buffer_idx];

        // This reads HEAD fresh, so HEAD may have moved without a focus
        // change (a commit from another tmux pane). Drop the cached HEAD
        // text too, or the next background diff would bring back signs
        // against the old HEAD.
        if let Some(path) = buffer.path.as_ref() {
            self.git_head_cache.remove(path.to_string_lossy().as_ref());
        }

        if let Some((path, diff)) = Self::git_diff_for_buffer(repo, buffer) {
            // Mark this version as done so the main loop does not diff it
            // again, and so older in-flight results are dropped.
            let version = buffer.version();
            self.git_diff_requested.insert(path.clone(), version);
            self.set_git_diff(path, diff);
        } else if let Some(path) = buffer.path.as_ref() {
            // File not tracked by git or new file - clear any existing diff
            let key = path.to_string_lossy().to_string();
            self.with_sign_column_repaint(Some(buffer_idx), |editor| {
                editor.git_diffs.remove(&key);
            });
        }
    }

    /// Update git diffs for every open buffer.
    pub fn update_all_git_diffs(&mut self) {
        // Called when git state may have changed (commit, checkout, ...).
        self.invalidate_git_head_cache();
        let Some(repo) = &self.git_repo else {
            self.git_diffs.clear();
            return;
        };

        let mut git_diffs = HashMap::new();
        for buffer in &self.buffers {
            if let Some((path, diff)) = Self::git_diff_for_buffer(repo, buffer) {
                self.git_diff_requested
                    .insert(path.clone(), buffer.version());
                git_diffs.insert(path, diff);
            }
        }
        // Under sign_column = auto a buffer gaining or losing its last hunk
        // moves its whole gutter; callers of this refresh don't always repaint.
        let widths_before: Vec<usize> = (0..self.buffers.len())
            .map(|idx| self.sign_column_width(idx))
            .collect();
        self.git_diffs = git_diffs;
        let changed =
            (0..self.buffers.len()).any(|idx| self.sign_column_width(idx) != widths_before[idx]);
        if changed {
            self.sign_column_width_changed();
        }
    }

    /// Forget cached HEAD texts and invalidate in-flight diffs computed
    /// against them.
    fn invalidate_git_head_cache(&mut self) {
        self.git_head_cache.clear();
        self.git_diff_requested.clear();
        self.git_diff_epoch = self.git_diff_epoch.wrapping_add(1);
    }

    /// Queue a background diff for the current buffer if it changed since
    /// the last request. Called every main-loop pass; when nothing changed
    /// it is a single map lookup.
    pub fn request_git_diff(&mut self) {
        let Some(repo) = self.git_repo.as_ref() else {
            return;
        };
        let buffer = &self.buffers[self.current_buffer_idx];
        let Some(path) = buffer.path.as_ref() else {
            return;
        };
        let key = path.to_string_lossy().to_string();
        let version = buffer.version();
        if self.git_diff_requested.get(&key) == Some(&version) {
            return;
        }
        self.git_diff_requested.insert(key.clone(), version);

        // Disjoint field borrows: repo (git_repo) and buffer (buffers) stay
        // borrowed while git_head_cache is borrowed mutably.
        let head = self
            .git_head_cache
            .entry(key.clone())
            .or_insert_with(|| repo.head_content(path).map(std::sync::Arc::from))
            .clone();

        let Some(head) = head else {
            // Not in HEAD (untracked, new, binary): no signs, as before.
            if self.git_diffs.contains_key(&key) {
                let buffer_idx = Some(self.current_buffer_idx);
                self.with_sign_column_repaint(buffer_idx, |editor| {
                    editor.git_diffs.remove(&key);
                });
            }
            return;
        };

        let job = crate::git::diff_worker::DiffJob {
            path: key,
            version,
            epoch: self.git_diff_epoch,
            head,
            text: buffer.rope_snapshot(),
        };
        self.git_diff_worker
            .get_or_insert_with(crate::git::diff_worker::DiffWorker::spawn)
            .submit(job);
    }

    /// Apply finished background diffs. Returns true when a redraw is needed.
    pub fn poll_git_diffs(&mut self) -> bool {
        let mut changed = false;
        // Stale results (buffer changed again, or HEAD moved after the job
        // was sent) are dropped; a newer result is on its way or already set.
        while let Some(result) = self.git_diff_worker.as_ref().and_then(|w| w.try_recv()) {
            changed |= self.apply_git_diff_result(result);
        }
        changed
    }

    /// Apply one finished background diff. Returns true when the signs
    /// changed and a redraw is needed.
    fn apply_git_diff_result(&mut self, result: crate::git::diff_worker::DiffResult) -> bool {
        if result.epoch != self.git_diff_epoch
            || self.git_diff_requested.get(&result.path) != Some(&result.version)
        {
            return false;
        }
        // Typing within an already changed line yields the same hunks:
        // the gutter would not change, so skip the redraw.
        if self.git_diffs.get(&result.path) == Some(&result.diff) {
            return false;
        }
        self.set_git_diff(result.path, result.diff);
        true
    }

    fn git_diff_for_buffer(
        repo: &crate::git::GitRepo,
        buffer: &Buffer,
    ) -> Option<(String, crate::git::GitDiff)> {
        let path = buffer.path.as_ref()?;
        let head_content = repo.head_content(path)?;
        let current_content = buffer.content();
        let diff = crate::git::compute_diff(&head_content, &current_content);
        Some((path.to_string_lossy().to_string(), diff))
    }

    /// Refresh all git-derived editor state.
    pub fn refresh_git_state(&mut self) {
        self.update_all_git_diffs();
        self.git_branch = self.git_repo.as_ref().and_then(|r| r.branch_name());
        self.refresh_explorer_git_statuses();
    }

    /// Refresh git-backed explorer markers. The full-repo status scan runs on
    /// a background thread (54-141ms on large repos, and it used to block
    /// startup, every save, and opening the explorer); poll_git_state applies
    /// the result when it lands, so markers pop in a frame or two later.
    pub fn refresh_explorer_git_statuses(&mut self) {
        if self.git_repo.is_none() {
            self.explorer.clear_git_statuses();
            return;
        }
        let Some(root) = self.project_root.clone() else {
            self.explorer.clear_git_statuses();
            return;
        };

        // Stale scans (older generation, or from a root we already left) are
        // discarded on arrival. Rapid triggers just supersede each other.
        self.git_status_generation = self.git_status_generation.wrapping_add(1);
        let generation = self.git_status_generation;
        let (tx, rx) = std::sync::mpsc::channel();
        self.git_status_receiver = Some(rx);

        std::thread::spawn(move || {
            // git2 repositories are not shared across threads; opening by
            // path is cheap next to the scan itself.
            let Some(repo) = crate::git::GitRepo::open(&root) else {
                return;
            };
            let started = Instant::now();
            let statuses = repo.file_statuses();
            let _ = tx.send(GitStatusScan {
                generation,
                statuses,
                scan_duration: started.elapsed(),
            });
        });
    }

    /// Apply a finished background status scan, if one arrived. Returns true
    /// when explorer markers changed and a redraw is needed.
    pub fn poll_git_state(&mut self) -> bool {
        let Some(rx) = self.git_status_receiver.as_ref() else {
            return false;
        };
        let scan = match rx.try_recv() {
            Ok(scan) => scan,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.git_status_receiver = None;
                return false;
            }
        };
        self.git_status_receiver = None;
        if scan.generation != self.git_status_generation {
            return false;
        }

        self.flight_recorder
            .record("git_file_statuses", scan.scan_duration);

        // The dirty-buffer overlay uses the buffers as they are NOW, not as
        // they were when the scan started.
        let mut statuses = scan.statuses;
        for buffer in &self.buffers {
            if buffer.dirty {
                if let Some(path) = &buffer.path {
                    statuses.insert(path.clone(), crate::git::GitFileStatus::Modified);
                }
            }
        }
        self.explorer.rebuild_git_statuses_from(statuses);
        true
    }

    /// Get reference to the git repository (if available)
    pub fn git_repo(&self) -> Option<&crate::git::GitRepo> {
        self.git_repo.as_ref()
    }

    // ============================================
    // Buffer Accessors
    // ============================================

    /// Get a reference to the current buffer
    pub fn buffer(&self) -> &Buffer {
        &self.buffers[self.current_buffer_idx]
    }

    /// Get a mutable reference to the current buffer
    pub fn buffer_mut(&mut self) -> &mut Buffer {
        &mut self.buffers[self.current_buffer_idx]
    }

    pub fn current_large_file_health(&self) -> crate::health::LargeFileHealth {
        let buffer = self.buffer();
        let line_count = buffer.len_lines();
        let char_count = buffer.len_chars();

        crate::health::LargeFileHealth {
            buffer_name: buffer.display_name(),
            line_count,
            char_count,
            syntax_degraded: crate::syntax::exceeds_highlight_limits(line_count, char_count),
        }
    }

    pub fn current_buffer_large_file_mode_active(&self) -> bool {
        let buffer = self.buffer();
        crate::syntax::exceeds_highlight_limits(buffer.len_lines(), buffer.len_chars())
    }

    fn mark_buffer_modified(&mut self, buffer_idx: usize) {
        let was_dirty = self.buffers[buffer_idx].dirty;
        self.buffers[buffer_idx].mark_modified();
        self.mark_bufferline_if_dirty_changed(buffer_idx, was_dirty);
    }

    fn mark_bufferline_if_dirty_changed(&mut self, buffer_idx: usize, was_dirty: bool) {
        if self.buffers[buffer_idx].dirty != was_dirty {
            self.mark_bufferline_damage();
        }
    }

    pub fn mark_bufferline_damage(&mut self) {
        if self.settings.editor.bufferline {
            self.render_damage.mark_bufferline();
        }
    }

    fn reject_read_only_edit(&mut self) -> bool {
        if self.buffers[self.current_buffer_idx].is_read_only() {
            self.set_status("Buffer is read-only");
            return true;
        }
        false
    }

    fn sync_syntax_to_current_buffer(&mut self) {
        let syntax_hint = self.buffer().syntax_hint_path().cloned();
        let first_line = self.buffer().first_line_prefix();
        self.syntax.set_language_from_path_option_and_first_line(
            syntax_hint.as_ref(),
            first_line.as_deref(),
        );
        self.parse_current_buffer();
    }

    fn save_current_undo_stack(&mut self) {
        if let Some(stack) = self.undo_stacks.get_mut(self.current_buffer_idx) {
            *stack = self.undo_stack.clone();
        }
    }

    /// Make the current buffer's stack live after the editor moved to it.
    ///
    /// Vim ends a buffer's undo block when the buffer is left, so only the
    /// current buffer may keep a group open. Without this, a macro or counted
    /// `@:` that switches buffers leaves its compound group open where it
    /// started, and every later edit there undoes together. In Neovim a macro
    /// that leaves a buffer and comes back is more than one undo step, while
    /// one that only moves between windows on the same buffer is one.
    fn load_current_undo_stack(&mut self) {
        for (idx, stack) in self.undo_stacks.iter_mut().enumerate() {
            if idx != self.current_buffer_idx {
                stack.close_open_groups();
            }
        }
        self.restore_current_undo_stack();
    }

    /// Load the current buffer's stack without ending anything, for a
    /// visit that is not the user leaving a buffer (an edit applied to
    /// another open buffer must not cut an insert in progress).
    fn restore_current_undo_stack(&mut self) {
        self.undo_stack = self
            .undo_stacks
            .get(self.current_buffer_idx)
            .cloned()
            .unwrap_or_else(UndoStack::new);
    }

    fn reset_current_undo_stack(&mut self) {
        self.undo_stack.clear();
        if let Some(stack) = self.undo_stacks.get_mut(self.current_buffer_idx) {
            stack.clear();
        }
    }

    fn reset_undo_stack_for_buffer(&mut self, idx: usize) {
        if idx == self.current_buffer_idx {
            self.reset_current_undo_stack();
        } else if let Some(stack) = self.undo_stacks.get_mut(idx) {
            stack.clear();
        }
    }

    /// Replace the entire buffer content (used by external formatters)
    pub fn replace_buffer_content(&mut self, content: &str) {
        // Save cursor position
        let cursor_line = self.cursor.line;
        let cursor_col = self.cursor.col;

        // Replace content
        let was_dirty = self.buffer().dirty;
        self.buffer_mut().set_content(content);
        self.mark_bufferline_if_dirty_changed(self.current_buffer_idx, was_dirty);
        self.reset_current_undo_stack();

        // Try to restore cursor position (clamp to valid range)
        let max_line = self.buffer().addressable_line_count().saturating_sub(1);
        self.cursor.line = cursor_line.min(max_line);
        let max_col = self.buffer().line_len(self.cursor.line);
        self.cursor.col = cursor_col.min(max_col);

        // Increment syntax version to trigger re-parse
        self.last_syntax_version = 0;
    }

    /// Replace the current buffer content as a single undoable change.
    pub fn replace_buffer_content_with_undo(&mut self, content: &str) {
        let old_content = self.buffer().content();
        if old_content == content {
            return;
        }

        let cursor_line = self.cursor.line;
        let cursor_col = self.cursor.col;
        self.undo_stack.end_undo_group(cursor_line, cursor_col);
        self.undo_stack.begin_undo_group(cursor_line, cursor_col);

        // Record what actually lands in the buffer: set_content may append
        // a missing final newline, and the redo string must match it.
        let was_dirty = self.buffer().dirty;
        self.buffer_mut().set_content(content);
        self.mark_bufferline_if_dirty_changed(self.current_buffer_idx, was_dirty);
        let new_content = self.buffer().content();
        self.record_change(Change::new(0, 0, old_content, new_content));

        let max_line = self.buffer().addressable_line_count().saturating_sub(1);
        self.cursor.line = cursor_line.min(max_line);
        let max_col = self.buffer().line_len(self.cursor.line);
        self.cursor.col = cursor_col.min(max_col);

        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.save_current_undo_stack();
        self.last_syntax_version = 0;
    }

    /// Get the number of open buffers
    pub fn buffer_count(&self) -> usize {
        self.buffers.len()
    }

    /// Get the index of the current buffer
    pub fn current_buffer_index(&self) -> usize {
        self.current_buffer_idx
    }

    /// Get a reference to all panes
    pub fn panes(&self) -> &[Pane] {
        &self.panes
    }

    /// Get the index of the active pane
    pub fn active_pane_idx(&self) -> usize {
        self.active_pane
    }

    /// Get a reference to all buffers
    pub fn buffers(&self) -> &[Buffer] {
        &self.buffers
    }

    /// Get a reference to a specific buffer by index
    pub fn buffer_at(&self, idx: usize) -> Option<&Buffer> {
        self.buffers.get(idx)
    }

    /// Get the current split layout
    pub fn split_layout(&self) -> SplitLayout {
        self.split_layout
    }

    /// `[<Space>` / `]<Space>` (Neovim defaults): add `count` blank lines
    /// above or below the cursor line. Above pushes the cursor down with
    /// its text and keeps the column; one undo step either way.
    pub fn add_blank_lines(&mut self, count: usize, above: bool) {
        if self.reject_read_only_edit() {
            return;
        }
        let count = count.max(1);
        let line = self.cursor.line;
        let col = if above {
            0
        } else {
            self.buffers[self.current_buffer_idx].line_len(line)
        };
        let text = "\n".repeat(count);

        self.begin_change();
        self.record_change(Change::insert(line, col, text.clone()));
        self.buffers[self.current_buffer_idx].insert_str(line, col, &text);
        self.mark_buffer_modified(self.current_buffer_idx);
        if above {
            self.cursor.line += count;
        }
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.scroll_to_cursor();
    }

    /// Switch to the next buffer
    pub fn next_buffer(&mut self) {
        if self.buffers.len() > 1 {
            let next_idx = (self.current_buffer_idx + 1) % self.buffers.len();
            self.switch_to_buffer(next_idx);
        }
    }

    /// Switch to the previous buffer
    pub fn prev_buffer(&mut self) {
        if self.buffers.len() > 1 {
            let prev_idx = if self.current_buffer_idx == 0 {
                self.buffers.len() - 1
            } else {
                self.current_buffer_idx - 1
            };
            self.switch_to_buffer(prev_idx);
        }
    }

    /// Switch to the first buffer (`:bfirst`, `:brewind`, or `[B` without a count).
    pub fn first_buffer(&mut self) {
        self.switch_to_buffer(0);
    }

    /// Switch to the last buffer (`:blast` or `]B` without a count).
    pub fn last_buffer(&mut self) {
        if let Some(last) = self.buffers.len().checked_sub(1) {
            self.switch_to_buffer(last);
        }
    }

    fn remember_current_file_as_alternate(&mut self) {
        self.alternate_file_path = self.buffers[self.current_buffer_idx].path.clone();
    }

    /// `Ctrl-^`: edit the alternate file, the one this window showed before
    /// the current buffer (`:e #`). A closed alternate is read back from
    /// disk, as Vim re-edits an unlisted buffer.
    pub fn switch_to_alternate_buffer(&mut self) {
        let Some(path) = self.alternate_file_path.clone() else {
            self.set_status("No alternate file");
            return;
        };
        let open_idx = self
            .buffers
            .iter()
            .position(|buffer| buffer.path.as_ref() == Some(&path));
        match open_idx {
            Some(idx) if idx != self.current_buffer_idx => {
                self.switch_to_buffer(idx);
            }
            Some(_) => self.set_status("No alternate file"),
            None => {
                let shown = path.display().to_string();
                if let Err(err) = self.open_file(path) {
                    self.set_error(format!("Couldn't open {}: {}", shown, err));
                }
            }
        }
    }

    // ============================================
    // Pane Management
    // ============================================

    /// Get the number of panes
    pub fn pane_count(&self) -> usize {
        self.panes.len()
    }

    /// Get the active pane index
    pub fn active_pane_index(&self) -> usize {
        self.active_pane
    }

    /// Save current pane state before switching
    /// Copy the view state the renderer reads from the active pane (cursor,
    /// viewport, horizontal offset) out of the editor's working fields.
    /// The renderer draws the active window from the pane struct, so any
    /// editor method that moves the cursor or view without syncing leaves
    /// relative numbers, the cursor-line highlight, or the whole viewport
    /// one key behind. `handle_key` calls this after every key as the net
    /// under those methods.
    pub fn sync_active_pane_view(&mut self) {
        if let Some(pane) = self.panes.get_mut(self.active_pane) {
            pane.cursor = self.cursor;
            pane.viewport_offset = self.viewport_offset;
            pane.h_offset = self.h_offset;
        }
    }

    fn save_pane_state(&mut self) {
        self.save_current_undo_stack();
        if self.active_pane < self.panes.len() {
            self.panes[self.active_pane].cursor = self.cursor;
            self.panes[self.active_pane].desired_col = self.desired_col;
            self.panes[self.active_pane].viewport_offset = self.viewport_offset;
            self.panes[self.active_pane].h_offset = self.h_offset;
            self.panes[self.active_pane].buffer_idx = self.current_buffer_idx;
        }
    }

    /// Load pane state when switching to it
    fn load_pane_state(&mut self) {
        if self.active_pane < self.panes.len() {
            // Vim keeps `prevwin` when the window being left was closed.
            let id = self.panes[self.active_pane].id;
            let left = self.focused_pane_id;
            if id != left {
                if self.panes.iter().any(|pane| pane.id == left) {
                    self.previous_pane_id = Some(left);
                }
                self.focused_pane_id = id;
            }
            self.cursor = self.panes[self.active_pane].cursor;
            self.desired_col = self.panes[self.active_pane].desired_col;
            self.viewport_offset = self.panes[self.active_pane].viewport_offset;
            self.h_offset = self.panes[self.active_pane].h_offset;
            self.current_buffer_idx = self.panes[self.active_pane].buffer_idx;
            self.load_current_undo_stack();
            // Re-parse syntax for the buffer
            self.sync_syntax_to_current_buffer();
            // The restored offsets may predate a gutter or size change (#335).
            self.clamp_view_to_cursor();
        }
    }

    /// Create a vertical split (new pane to the right)
    pub fn vsplit(&mut self, file_path: Option<std::path::PathBuf>) -> anyhow::Result<()> {
        self.split_pane(file_path, SplitLayout::Vertical)
    }

    /// Create a horizontal split (new pane below)
    pub fn hsplit(&mut self, file_path: Option<std::path::PathBuf>) -> anyhow::Result<()> {
        self.split_pane(file_path, SplitLayout::Horizontal)
    }

    fn split_pane(
        &mut self,
        file_path: Option<std::path::PathBuf>,
        layout: SplitLayout,
    ) -> anyhow::Result<()> {
        // Determine which buffer the new pane shows
        let new_buffer_idx = if let Some(path) = file_path {
            if let Some(existing_idx) = self.buffer_index_for_path(&path) {
                existing_idx
            } else {
                let new_buffer = Buffer::from_file(path)?;
                self.buffers.push(new_buffer);
                self.undo_stacks.push(UndoStack::new());
                self.buffers.len() - 1
            }
        } else {
            // Same buffer as current pane
            self.current_buffer_idx
        };
        self.split_pane_showing(new_buffer_idx, layout);
        Ok(())
    }

    /// `Ctrl-w n` (`:new`): split and edit a new empty buffer.
    pub fn new_window(&mut self) {
        self.buffers.push(Buffer::new());
        self.undo_stacks.push(UndoStack::new());
        self.split_pane_showing(self.buffers.len() - 1, SplitLayout::Horizontal);
    }

    fn split_pane_showing(&mut self, new_buffer_idx: usize, layout: SplitLayout) {
        // Save current pane state
        self.save_pane_state();
        self.split_layout = layout;

        // Create new pane
        let new_pane = Pane::new(new_buffer_idx);
        self.panes.push(new_pane);
        self.reset_window_size_weights();

        // Update pane layout
        self.update_pane_rects();

        // Switch to new pane
        let new_pane_idx = self.panes.len() - 1;
        self.active_pane = new_pane_idx;
        self.load_pane_state();

        self.set_status(format!(
            "Pane {}/{}",
            self.active_pane + 1,
            self.panes.len()
        ));
    }

    /// Switch to the pane at `pane_idx` (`Ctrl-w t` is 0, `Ctrl-w b` the last).
    pub fn switch_to_pane(&mut self, pane_idx: usize) {
        if pane_idx < self.panes.len() && pane_idx != self.active_pane {
            self.save_pane_state();
            self.active_pane = pane_idx;
            self.load_pane_state();
            self.set_status(format!(
                "Pane {}/{}",
                self.active_pane + 1,
                self.panes.len()
            ));
        }
    }

    /// `Ctrl-w p`: go to the previously accessed window. Like Vim, nothing
    /// happens when there is none or it was closed.
    pub fn last_accessed_pane(&mut self) {
        if let Some(idx) = self
            .panes
            .iter()
            .position(|pane| Some(pane.id) == self.previous_pane_id)
        {
            self.switch_to_pane(idx);
        }
    }

    /// Switch to the next pane
    pub fn next_pane(&mut self) {
        if self.panes.len() > 1 {
            self.save_pane_state();
            self.active_pane = (self.active_pane + 1) % self.panes.len();
            self.load_pane_state();
            self.set_status(format!(
                "Pane {}/{}",
                self.active_pane + 1,
                self.panes.len()
            ));
        }
    }

    /// Switch to the previous pane
    /// Focus a pane by index (mouse click), preserving each pane's state.
    /// Unlike the cycling commands this stays quiet: vim does not announce
    /// window changes made with the mouse.
    pub fn focus_pane(&mut self, pane_idx: usize) {
        if pane_idx < self.panes.len() && pane_idx != self.active_pane {
            self.mouse = mouse::MouseState::default();
            self.save_pane_state();
            self.active_pane = pane_idx;
            self.load_pane_state();
        }
    }

    pub fn prev_pane(&mut self) {
        if self.panes.len() > 1 {
            self.save_pane_state();
            if self.active_pane == 0 {
                self.active_pane = self.panes.len() - 1;
            } else {
                self.active_pane -= 1;
            }
            self.load_pane_state();
            self.set_status(format!(
                "Pane {}/{}",
                self.active_pane + 1,
                self.panes.len()
            ));
        }
    }

    /// Close the current pane
    pub fn close_pane(&mut self) -> bool {
        if self.panes.len() > 1 {
            self.save_current_undo_stack();
            self.panes.remove(self.active_pane);
            if self.active_pane >= self.panes.len() {
                self.active_pane = self.panes.len() - 1;
            }
            self.reset_window_size_weights();
            self.update_pane_rects();
            self.load_pane_state();
            self.set_status(format!(
                "Pane {}/{}",
                self.active_pane + 1,
                self.panes.len()
            ));
            true
        } else {
            // Only one pane, can't close
            false
        }
    }

    /// Close all panes except current
    pub fn close_other_panes(&mut self) {
        if self.panes.len() > 1 {
            let current_pane = self.panes[self.active_pane].clone();
            self.panes = vec![current_pane];
            self.active_pane = 0;
            self.reset_window_size_weights();
            self.update_pane_rects();
            self.set_status("Only pane remaining");
        }
    }

    /// Make all pane rectangles equal according to the current split layout.
    pub fn equalize_windows(&mut self) {
        self.reset_window_size_weights();
        self.update_pane_rects();
        self.set_status("Windows equalized");
    }

    /// Increase current window height.
    pub fn increase_window_height(&mut self) {
        self.adjust_window_size(SplitLayout::Horizontal, true);
    }

    /// Decrease current window height.
    pub fn decrease_window_height(&mut self) {
        self.adjust_window_size(SplitLayout::Horizontal, false);
    }

    /// Increase current window width.
    pub fn increase_window_width(&mut self) {
        self.adjust_window_size(SplitLayout::Vertical, true);
    }

    /// Decrease current window width.
    pub fn decrease_window_width(&mut self) {
        self.adjust_window_size(SplitLayout::Vertical, false);
    }

    /// Maximize current window height.
    pub fn maximize_window_height(&mut self) {
        self.maximize_window_size(SplitLayout::Horizontal);
    }

    /// Maximize current window width.
    pub fn maximize_window_width(&mut self) {
        self.maximize_window_size(SplitLayout::Vertical);
    }

    fn adjust_window_size(&mut self, layout: SplitLayout, increase: bool) {
        if self.panes.len() <= 1 {
            self.set_status("Only one window");
            return;
        }
        if self.split_layout != layout {
            self.set_status(Self::split_axis_unavailable_status(layout));
            return;
        }

        self.capture_current_window_size_weights();
        let Some(neighbor) = self.window_resize_neighbor() else {
            self.set_status("Only one window");
            return;
        };

        let min_size = Self::minimum_window_axis_size(layout);
        let active = self.active_pane;
        let mut weights: Vec<u16> = self
            .panes
            .iter()
            .map(|pane| pane.size_weight.max(1))
            .collect();
        let amount = if increase {
            WINDOW_RESIZE_STEP.min(weights[neighbor].saturating_sub(min_size))
        } else {
            WINDOW_RESIZE_STEP.min(weights[active].saturating_sub(min_size))
        };

        if amount == 0 {
            self.set_status("Window size unchanged");
            return;
        }

        if increase {
            weights[active] = weights[active].saturating_add(amount);
            weights[neighbor] = weights[neighbor].saturating_sub(amount);
        } else {
            weights[active] = weights[active].saturating_sub(amount);
            weights[neighbor] = weights[neighbor].saturating_add(amount);
        }

        self.apply_window_size_weights(&weights);
        self.update_pane_rects();
        self.set_status("Window resized");
    }

    fn maximize_window_size(&mut self, layout: SplitLayout) {
        if self.panes.len() <= 1 {
            self.set_status("Only one window");
            return;
        }
        if self.split_layout != layout {
            self.set_status(Self::split_axis_unavailable_status(layout));
            return;
        }

        self.capture_current_window_size_weights();
        let min_size = Self::minimum_window_axis_size(layout);
        let total: u16 = self.panes.iter().map(|pane| pane.size_weight.max(1)).sum();
        let other_count = self.panes.len().saturating_sub(1) as u16;
        let min_total_for_others = min_size.saturating_mul(other_count);

        if total <= min_total_for_others {
            self.set_status("Window size unchanged");
            return;
        }

        let mut weights = vec![min_size; self.panes.len()];
        weights[self.active_pane] = total - min_total_for_others;
        self.apply_window_size_weights(&weights);
        self.update_pane_rects();
        self.set_status("Window maximized");
    }

    fn window_resize_neighbor(&self) -> Option<usize> {
        if self.active_pane + 1 < self.panes.len() {
            Some(self.active_pane + 1)
        } else {
            self.active_pane.checked_sub(1)
        }
    }

    fn reset_window_size_weights(&mut self) {
        for pane in &mut self.panes {
            pane.size_weight = 1;
        }
    }

    fn capture_current_window_size_weights(&mut self) {
        let layout = self.split_layout;
        for pane in &mut self.panes {
            pane.size_weight = match layout {
                SplitLayout::Vertical => pane.rect.width.max(1),
                SplitLayout::Horizontal => pane.rect.height.max(1),
            };
        }
    }

    fn apply_window_size_weights(&mut self, weights: &[u16]) {
        for (pane, weight) in self.panes.iter_mut().zip(weights.iter().copied()) {
            pane.size_weight = weight.max(1);
        }
    }

    fn minimum_window_axis_size(layout: SplitLayout) -> u16 {
        match layout {
            SplitLayout::Vertical => MIN_WINDOW_WIDTH,
            SplitLayout::Horizontal => MIN_WINDOW_HEIGHT,
        }
    }

    fn split_axis_unavailable_status(layout: SplitLayout) -> &'static str {
        match layout {
            SplitLayout::Vertical => "No vertical split",
            SplitLayout::Horizontal => "No horizontal split",
        }
    }

    /// Rotate pane order down/right according to the current split layout.
    pub fn rotate_windows_down_right(&mut self) {
        self.rotate_windows(true);
    }

    /// Rotate pane order up/left according to the current split layout.
    pub fn rotate_windows_up_left(&mut self) {
        self.rotate_windows(false);
    }

    fn rotate_windows(&mut self, down_right: bool) {
        let pane_count = self.panes.len();
        if pane_count <= 1 {
            self.set_status("Only one window");
            return;
        }

        self.save_pane_state();
        let old_active = self.active_pane;
        if down_right {
            self.panes.rotate_right(1);
            self.active_pane = (old_active + 1) % pane_count;
            self.set_status("Windows rotated");
        } else {
            self.panes.rotate_left(1);
            self.active_pane = if old_active == 0 {
                pane_count - 1
            } else {
                old_active - 1
            };
            self.set_status("Windows rotated reverse");
        }
        self.update_pane_rects();
        self.load_pane_state();
    }

    /// Exchange the current pane with the next pane, or previous if current is last.
    pub fn exchange_window_with_next(&mut self) {
        let pane_count = self.panes.len();
        if pane_count <= 1 {
            self.set_status("Only one window");
            return;
        }

        self.save_pane_state();
        let old_active = self.active_pane;
        let target = if old_active + 1 < pane_count {
            old_active + 1
        } else {
            old_active - 1
        };

        self.panes.swap(old_active, target);
        self.active_pane = target;
        self.update_pane_rects();
        self.load_pane_state();
        self.set_status("Windows exchanged");
    }

    /// Move the current window to the far left, switching to a vertical layout.
    pub fn move_window_far_left(&mut self) {
        self.move_window_to_edge(SplitLayout::Vertical, false, "Window moved far left");
    }

    /// Move the current window to the far right, switching to a vertical layout.
    pub fn move_window_far_right(&mut self) {
        self.move_window_to_edge(SplitLayout::Vertical, true, "Window moved far right");
    }

    /// Move the current window to the top, switching to a horizontal layout.
    pub fn move_window_top(&mut self) {
        self.move_window_to_edge(SplitLayout::Horizontal, false, "Window moved top");
    }

    /// Move the current window to the bottom, switching to a horizontal layout.
    pub fn move_window_bottom(&mut self) {
        self.move_window_to_edge(SplitLayout::Horizontal, true, "Window moved bottom");
    }

    fn move_window_to_edge(&mut self, layout: SplitLayout, to_end: bool, status: &'static str) {
        if self.panes.len() <= 1 {
            self.set_status("Only one window");
            return;
        }

        self.save_pane_state();
        let pane = self.panes.remove(self.active_pane);
        self.split_layout = layout;
        let target = if to_end { self.panes.len() } else { 0 };
        self.panes.insert(target, pane);
        self.active_pane = target;
        self.reset_window_size_weights();
        self.update_pane_rects();
        self.load_pane_state();
        self.set_status(status);
    }

    /// Move to a pane in the specified direction
    pub fn move_to_pane_direction(&mut self, direction: PaneDirection) {
        // Special case: if moving left with only one pane and explorer is visible, focus explorer
        if self.panes.len() <= 1 {
            if direction == PaneDirection::Left && self.explorer.visible {
                self.focus_explorer();
            }
            return;
        }

        let current_rect = &self.panes[self.active_pane].rect;
        let current_center_x = current_rect.x + current_rect.width / 2;
        let current_center_y = current_rect.y + current_rect.height / 2;

        // Find the best candidate pane in the given direction
        let mut best_pane: Option<usize> = None;
        let mut best_distance = u16::MAX;

        for (idx, pane) in self.panes.iter().enumerate() {
            if idx == self.active_pane {
                continue;
            }

            let rect = &pane.rect;
            let center_x = rect.x + rect.width / 2;
            let center_y = rect.y + rect.height / 2;

            // Check if this pane is in the correct direction
            let is_valid = match direction {
                PaneDirection::Left => center_x < current_center_x,
                PaneDirection::Right => center_x > current_center_x,
                PaneDirection::Up => center_y < current_center_y,
                PaneDirection::Down => center_y > current_center_y,
            };

            if !is_valid {
                continue;
            }

            // Calculate distance (Manhattan distance in the direction)
            let distance = match direction {
                PaneDirection::Left | PaneDirection::Right => current_center_x.abs_diff(center_x),
                PaneDirection::Up | PaneDirection::Down => current_center_y.abs_diff(center_y),
            };

            if distance < best_distance {
                best_distance = distance;
                best_pane = Some(idx);
            }
        }

        if let Some(new_pane) = best_pane {
            self.save_pane_state();
            self.active_pane = new_pane;
            self.load_pane_state();
            self.set_status(format!(
                "Pane {}/{}",
                self.active_pane + 1,
                self.panes.len()
            ));
        } else if direction == PaneDirection::Left && self.explorer.visible {
            // If moving left and no pane found, focus the explorer
            self.focus_explorer();
        }
    }

    /// Open a file in the editor (replaces current buffer or adds new one)
    pub fn open_file(&mut self, path: std::path::PathBuf) -> anyhow::Result<()> {
        self.open_file_with_read_only(path, false)
    }

    /// Open a file as read-only.
    pub fn open_file_read_only(&mut self, path: std::path::PathBuf) -> anyhow::Result<()> {
        self.open_file_with_read_only(path, true)
    }

    /// The buffer holding `path`, matched after resolving symlinks and
    /// relative components, so the same file reached two ways is one buffer.
    pub(crate) fn buffer_index_for_path(&self, path: &std::path::Path) -> Option<usize> {
        let comparable_path = comparable_file_path(path);
        self.buffers.iter().position(|buffer| {
            buffer
                .path
                .as_deref()
                .is_some_and(|buffer_path| comparable_file_path(buffer_path) == comparable_path)
        })
    }

    fn open_file_with_read_only(
        &mut self,
        path: std::path::PathBuf,
        read_only: bool,
    ) -> anyhow::Result<()> {
        // Check if file is already open in an existing buffer
        if let Some(existing_idx) = self.buffer_index_for_path(&path) {
            // File already open, switch to that buffer
            if existing_idx != self.current_buffer_idx {
                self.remember_current_file_as_alternate();
            }
            self.save_pane_state();
            self.current_buffer_idx = existing_idx;
            self.load_current_undo_stack();
            self.cursor = Cursor::default();
            self.viewport_offset = 0;
            self.h_offset = 0;
            if read_only && self.buffers[existing_idx].is_file_backed() {
                self.buffers[existing_idx].set_read_only(true);
            }
            // Sync active pane state
            if self.active_pane < self.panes.len() {
                self.panes[self.active_pane].buffer_idx = existing_idx;
                self.panes[self.active_pane].cursor = self.cursor;
                self.panes[self.active_pane].viewport_offset = self.viewport_offset;
                self.panes[self.active_pane].h_offset = self.h_offset;
            }
            // Re-parse syntax for this buffer
            let first_line = self.buffer().first_line_prefix();
            self.syntax
                .set_language_from_path_and_first_line(&path, first_line.as_deref());
            self.parse_current_buffer();
            // Update git diff for this buffer
            self.update_git_diff();
            self.recent_files.record(&path);
            self.mark_bufferline_damage();
            return Ok(());
        }

        let new_buffer = if read_only {
            Buffer::from_file_read_only(path.clone())?
        } else {
            Buffer::from_file(path.clone())?
        };

        // If current buffer is empty and unnamed, replace it; otherwise add new buffer
        if self.buffers[self.current_buffer_idx].is_empty()
            && self.buffers[self.current_buffer_idx].path.is_none()
        {
            self.buffers[self.current_buffer_idx] = new_buffer;
            self.reset_current_undo_stack();
            // Update active pane's buffer_idx (it's already pointing to current_buffer_idx)
        } else {
            self.remember_current_file_as_alternate();
            self.save_pane_state();
            self.buffers.push(new_buffer);
            self.undo_stacks.push(UndoStack::new());
            self.current_buffer_idx = self.buffers.len() - 1;
            self.load_current_undo_stack();
            // Update active pane to point to the new buffer
            if self.active_pane < self.panes.len() {
                self.panes[self.active_pane].buffer_idx = self.current_buffer_idx;
            }
        }

        self.cursor = Cursor::default();
        self.viewport_offset = 0;
        self.h_offset = 0;
        self.reset_current_undo_stack();

        // Sync active pane's cursor and viewport
        if self.active_pane < self.panes.len() {
            self.panes[self.active_pane].cursor = self.cursor;
            self.panes[self.active_pane].viewport_offset = self.viewport_offset;
            self.panes[self.active_pane].h_offset = self.h_offset;
        }

        // Set up syntax highlighting from path, then shebang if needed
        let first_line = self.buffer().first_line_prefix();
        self.syntax
            .set_language_from_path_and_first_line(&path, first_line.as_deref());

        // Parse the buffer for syntax highlighting
        self.parse_current_buffer();

        // Update git diff for the newly opened file
        self.update_git_diff();

        self.recent_files.record(&path);

        self.mark_bufferline_damage();

        Ok(())
    }

    /// Close the current buffer
    pub fn close_current_buffer(&mut self) {
        self.save_current_undo_stack();
        let removed_idx = self.current_buffer_idx;

        if self.buffers.len() <= 1 {
            // If it's the last buffer, just create a new empty one
            self.buffers[0] = Buffer::new();
            self.undo_stacks = vec![UndoStack::new()];
            self.current_buffer_idx = 0;
            self.cursor = Cursor::default();
            self.viewport_offset = 0;
            self.h_offset = 0;
            self.load_current_undo_stack();
            for pane in &mut self.panes {
                pane.buffer_idx = 0;
                pane.cursor = Cursor::default();
                pane.viewport_offset = 0;
                pane.h_offset = 0;
            }
        } else {
            // The closed file becomes the alternate, as in Vim, so Ctrl-^
            // can bring it straight back.
            self.remember_current_file_as_alternate();
            // Remove the current buffer
            self.buffers.remove(removed_idx);
            self.undo_stacks.remove(removed_idx);

            // Adjust current_buffer_idx if needed
            if self.current_buffer_idx >= self.buffers.len() {
                self.current_buffer_idx = self.buffers.len() - 1;
            }

            // Keep every pane pointing at a valid buffer after the Vec index shift.
            for pane in &mut self.panes {
                if pane.buffer_idx == removed_idx {
                    pane.buffer_idx = self.current_buffer_idx;
                    pane.cursor = Cursor::default();
                    pane.viewport_offset = 0;
                    pane.h_offset = 0;
                } else if pane.buffer_idx > removed_idx {
                    pane.buffer_idx -= 1;
                }
            }

            // Reset cursor state
            self.cursor = Cursor::default();
            self.viewport_offset = 0;
            self.h_offset = 0;
            self.load_current_undo_stack();
        }

        // Sync pane state
        if self.active_pane < self.panes.len() {
            self.panes[self.active_pane].cursor = self.cursor;
            self.panes[self.active_pane].viewport_offset = self.viewport_offset;
            self.panes[self.active_pane].h_offset = self.h_offset;
        }

        self.mark_bufferline_damage();
        // The syntax tree still describes the closed buffer. Reparse for
        // whichever buffer is current now, exactly like a buffer switch:
        // the version-only staleness checks in maybe_update_syntax and the
        // auto-indent path cannot tell two buffers apart.
        self.sync_syntax_to_current_buffer();
    }

    /// Set the path of the current buffer (for rename operations)
    pub fn set_buffer_path(&mut self, path: std::path::PathBuf) {
        self.buffer_mut().set_file_path(path.clone());
        self.mark_bufferline_damage();
        // Update syntax highlighting for new filename
        let first_line = self.buffer().first_line_prefix();
        self.syntax
            .set_language_from_path_and_first_line(&path, first_line.as_deref());
        self.parse_current_buffer();
    }

    /// Set terminal size
    pub fn set_size(&mut self, width: u16, height: u16) {
        // A pty whose size was never set reports 0x0. That means "unknown",
        // not "no cells", so assume the classic 80x24 like Vim and ncurses
        // do. Every size passes through here, and the layout math subtracts
        // from these without checking.
        let width = if width == 0 {
            FALLBACK_TERM_WIDTH
        } else {
            width
        };
        let height = if height == 0 {
            FALLBACK_TERM_HEIGHT
        } else {
            height
        };
        let size_changed = self.term_width != width || self.term_height != height;
        self.term_width = width;
        self.term_height = height;
        if size_changed {
            self.cancel_mouse_drag();
            self.render_damage.mark_full();
        }
        if let Some(preview) = &mut self.markdown_preview {
            preview.reflow(crate::markdown_preview::preview_content_width(width));
        }
        if let Some(hover) = &mut self.hover {
            if size_changed {
                hover.relayout(width);
            }
        }
        self.update_pane_rects();
        self.sync_floating_terminal_size();
    }

    /// Keep the PTY dimensions aligned with the floating terminal content area.
    pub fn sync_floating_terminal_size(&mut self) {
        let terminal = &self.settings.terminal;
        let (rows, cols) = crate::floating_terminal::content_size_for_screen(
            self.term_width,
            self.term_height,
            terminal.popup_width_ratio,
            terminal.popup_height_ratio,
        );
        self.floating_terminal.resize(rows, cols);
    }

    /// Get the number of rows available for text (excluding status line)
    pub fn text_rows(&self) -> usize {
        self.term_height
            .saturating_sub(2 + self.settings.editor.bufferline as u16) as usize // 1 for status, 1 for command line, 1 for bufferline (if active)
    }

    fn active_pane_text_rows(&self) -> usize {
        self.panes
            .get(self.active_pane)
            .map(|pane| pane.rect.height as usize)
            .filter(|height| *height > 0)
            .unwrap_or_else(|| self.text_rows())
            .max(1)
    }

    /// Update pane rects based on current layout
    pub fn update_pane_rects(&mut self) {
        let text_height = self.text_rows() as u16;
        let num_panes = self.panes.len() as u16;
        let bufferline_offset = self.settings.editor.bufferline as u16;

        if num_panes == 0 {
            return;
        }

        // Account for explorer sidebar width
        let explorer_offset = if self.explorer.visible {
            self.explorer.width + 1 // +1 for separator
        } else {
            0
        };

        let available_width = self.term_width.saturating_sub(explorer_offset);
        let weights: Vec<u16> = self
            .panes
            .iter()
            .map(|pane| pane.size_weight.max(1))
            .collect();

        match self.split_layout {
            SplitLayout::Vertical => {
                // Side-by-side panes
                let widths = Self::split_lengths_by_weights(available_width, &weights);

                let mut x = explorer_offset;
                for (pane, w) in self.panes.iter_mut().zip(widths) {
                    if pane.rect.height != text_height {
                        pane.half_page_scroll_rows = None;
                    }
                    pane.rect = Rect::new(x, bufferline_offset, w, text_height);
                    x += w;
                }
            }
            SplitLayout::Horizontal => {
                // Stacked panes, with a row for the separator below each pane
                // but the last, so the separator doesn't cover the first line
                // of the pane under it.
                let separator_rows = num_panes - 1;
                let heights = Self::split_lengths_by_weights(
                    text_height.saturating_sub(separator_rows),
                    &weights,
                );

                let mut y = bufferline_offset;
                for (pane, h) in self.panes.iter_mut().zip(heights) {
                    if pane.rect.height != h {
                        pane.half_page_scroll_rows = None;
                    }
                    pane.rect = Rect::new(explorer_offset, y, available_width, h);
                    y += h + 1;
                }
            }
        }
    }

    fn split_lengths_by_weights(total: u16, weights: &[u16]) -> Vec<u16> {
        if weights.is_empty() {
            return Vec::new();
        }

        let weight_sum: u32 = weights.iter().map(|weight| (*weight).max(1) as u32).sum();
        if weight_sum == 0 {
            return vec![0; weights.len()];
        }

        let mut lengths: Vec<u16> = weights
            .iter()
            .map(|weight| {
                ((total as u32 * (*weight).max(1) as u32) / weight_sum).min(u16::MAX as u32) as u16
            })
            .collect();
        let assigned: u16 = lengths.iter().copied().sum();
        if let Some(last) = lengths.last_mut() {
            *last = last.saturating_add(total.saturating_sub(assigned));
        }
        lengths
    }

    /// Clamp cursor to valid buffer positions
    pub fn clamp_cursor(&mut self) {
        // Clamp line
        let max_line = self.buffers[self.current_buffer_idx]
            .addressable_line_count()
            .saturating_sub(1);
        if self.cursor.line > max_line {
            self.cursor.line = max_line;
        }

        // Clamp column to line length
        let line_len = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);
        let max_col = if self.mode == Mode::Insert {
            line_len // In insert mode, can be at end of line
        } else {
            line_len.saturating_sub(1) // In normal mode, on last char
        };

        if self.cursor.col > max_col && line_len > 0 {
            self.cursor.col = max_col;
            if self.pending_insert_normal_once {
                self.insert_normal_past_end = Some((self.cursor.line, max_col));
            }
        } else if line_len == 0 {
            self.cursor.col = 0;
        }
    }

    fn enter_insert_mode_at_change(&mut self, line: usize, col: usize) {
        if self.reject_read_only_edit() {
            return;
        }
        self.mode = Mode::Insert;
        self.cursor.line = line.min(
            self.buffers[self.current_buffer_idx]
                .addressable_line_count()
                .saturating_sub(1),
        );
        self.cursor.col = col.min(self.buffers[self.current_buffer_idx].line_len(self.cursor.line));
        self.last_insert_position = Some((self.cursor.line, self.cursor.col));
        // After the cursor is placed, so the session (and '[) starts there.
        self.begin_insert_session();
        self.clamp_cursor();
        self.scroll_to_cursor();
    }

    /// Ensure cursor is visible by adjusting viewport. Vertically this follows
    /// Neovim: the least scroll for a short move, the cursor line centered
    /// after a far jump (see topline.rs).
    pub fn scroll_to_cursor(&mut self) {
        let scroll_off = self.settings.editor.scroll_off;
        self.scroll_to_cursor_with_margin(scroll_off);
    }

    /// Bring the cursor back inside the view with no margin. Runs when a pane
    /// becomes active: its stored offsets were computed against the text area
    /// it had when it was last active, and the gutter width or terminal size
    /// may have changed since (`:set signcolumn`, a diagnostic under
    /// `sign_column = auto`, a resize). Vim does not re-apply 'scrolloff' on
    /// window entry, so this only moves the view when the cursor is actually
    /// outside it.
    fn clamp_view_to_cursor(&mut self) {
        self.scroll_to_cursor_with_margin(0);
    }

    fn scroll_to_cursor_with_margin(&mut self, scroll_off: usize) {
        let text_rows = self.active_pane_text_rows();
        self.viewport_offset = topline::follow_cursor(
            self.viewport_offset,
            self.cursor.line,
            text_rows,
            scroll_off,
            last_addressable_line(self.buffer()),
        );

        if self.settings.editor.wrap {
            // A centered cursor sits (rows - 1) / 2 rows from an edge, so a
            // larger margin here would undo the centering.
            let scroll_off = scroll_off.min(text_rows.saturating_sub(1) / 2);
            self.scroll_wrapped_view_to_cursor(text_rows, scroll_off);
        }

        // Horizontal scrolling (only in non-wrap mode)
        if !self.settings.editor.wrap {
            let text_area_width = self.text_area_width();
            if text_area_width > 0 {
                // Scroll right if cursor is past visible area
                if self.cursor.col >= self.h_offset + text_area_width {
                    self.h_offset = self.cursor.col - text_area_width + 1;
                }
                // Scroll left if cursor is before visible area
                if self.cursor.col < self.h_offset {
                    self.h_offset = self.cursor.col;
                }
            }
        }

        // Sync to active pane
        if self.active_pane < self.panes.len() {
            self.panes[self.active_pane].viewport_offset = self.viewport_offset;
            self.panes[self.active_pane].h_offset = self.h_offset;
            self.panes[self.active_pane].cursor = self.cursor;
        }
    }

    fn scroll_wrapped_view_to_cursor(&mut self, text_rows: usize, scroll_off: usize) {
        let wrap_width = self.effective_wrap_width();
        if text_rows == 0 || wrap_width == 0 {
            self.h_offset = 0;
            return;
        }

        let tab_width = self.get_effective_tab_width();
        let cursor_segment_idx = self.cursor_wrapped_segment_idx(wrap_width, tab_width);
        let cursor_visual_row =
            self.cursor_wrapped_visual_row_from_viewport(cursor_segment_idx, wrap_width, tab_width);

        if cursor_visual_row < scroll_off {
            if self.cursor.line == self.viewport_offset {
                self.h_offset = cursor_segment_idx.saturating_sub(scroll_off);
            } else {
                self.h_offset = 0;
            }
            return;
        }

        // As in follow_cursor, the margin stops at the last line, so the last
        // line may sit on the bottom row.
        let lines_below = last_addressable_line(self.buffer()).saturating_sub(self.cursor.line);
        let bottom_margin = scroll_off.min(lines_below);
        if cursor_visual_row + bottom_margin >= text_rows {
            self.viewport_offset = self.cursor.line;
            let bottom_margin = bottom_margin.min(text_rows.saturating_sub(1));
            let rows_above_cursor = text_rows.saturating_sub(bottom_margin + 1);
            self.h_offset = cursor_segment_idx.saturating_sub(rows_above_cursor);

            // Scroll no further than needed: keep the whole lines that fit
            // above the cursor.
            let mut free_rows = rows_above_cursor.saturating_sub(cursor_segment_idx);
            while free_rows > 0 && self.viewport_offset > 0 {
                let Some(line) = self.buffer().line(self.viewport_offset - 1) else {
                    break;
                };
                let (rows, _) =
                    Self::capped_wrapped_segment_rows(line, wrap_width, tab_width, free_rows + 1);
                if rows > free_rows {
                    break;
                }
                free_rows -= rows;
                self.viewport_offset -= 1;
            }
            return;
        }

        if self.cursor.line != self.viewport_offset {
            self.h_offset = 0;
        }
    }

    fn pack_viewport_at_eof(&mut self) {
        let text_rows = self.active_pane_text_rows();
        let last_line = last_addressable_line(self.buffer());

        if !self.settings.editor.wrap {
            self.viewport_offset = last_line.saturating_add(1).saturating_sub(text_rows);
            self.h_offset = 0;
            return;
        }

        let wrap_width = self.effective_wrap_width();
        if text_rows == 0 || wrap_width == 0 {
            self.viewport_offset = last_line;
            self.h_offset = 0;
            return;
        }

        let tab_width = self.get_effective_tab_width();
        let mut remaining_rows = text_rows;
        let mut line_idx = last_line;

        loop {
            let Some(line) = self
                .buffers
                .get(self.current_buffer_idx)
                .and_then(|buffer| buffer.line(line_idx))
            else {
                self.viewport_offset = last_line;
                self.h_offset = 0;
                return;
            };
            let (segment_count, capped) =
                Self::capped_wrapped_segment_rows(line, wrap_width, tab_width, remaining_rows);

            if capped {
                self.viewport_offset = last_line;
                self.h_offset = 0;
                return;
            }

            if segment_count >= remaining_rows {
                self.viewport_offset = line_idx;
                self.h_offset = 0;
                return;
            }

            remaining_rows = remaining_rows.saturating_sub(segment_count);
            if line_idx == 0 {
                self.viewport_offset = 0;
                self.h_offset = 0;
                return;
            }
            line_idx -= 1;
        }
    }

    fn capped_wrapped_segment_rows(
        line: ropey::RopeSlice<'_>,
        max_width: usize,
        tab_width: usize,
        cap: usize,
    ) -> (usize, bool) {
        if cap == 0 {
            return (0, true);
        }
        if max_width == 0 {
            return (1, false);
        }

        let mut indent_width = 0;
        for ch in line.chars() {
            if ch == '\n' || !ch.is_whitespace() {
                break;
            }
            let ch_width = Self::display_char_width(ch, tab_width);
            if indent_width + ch_width >= max_width {
                break;
            }
            indent_width += ch_width;
        }

        let mut rows = 0;
        let mut row_width = 0;
        let mut row_has_content = false;
        let mut is_first = true;

        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\n' {
                break;
            }

            loop {
                let available_width = if is_first {
                    max_width
                } else {
                    max_width.saturating_sub(indent_width)
                };

                if available_width == 0 {
                    rows += 1;
                    if rows >= cap {
                        return (cap, matches!(chars.peek(), Some(next) if *next != '\n'));
                    }
                    is_first = false;
                    row_width = 0;
                    row_has_content = false;
                    break;
                }

                let ch_width = Self::display_char_width(ch, tab_width);
                if row_has_content && row_width + ch_width > available_width {
                    rows += 1;
                    if rows >= cap {
                        return (cap, true);
                    }
                    is_first = false;
                    row_width = 0;
                    row_has_content = false;
                    continue;
                }

                row_width += ch_width;
                row_has_content = true;
                break;
            }
        }

        if row_has_content {
            rows += 1;
        }

        if rows == 0 { (1, false) } else { (rows, false) }
    }

    fn cursor_wrapped_segment_idx(&self, wrap_width: usize, tab_width: usize) -> usize {
        let line = self
            .buffers
            .get(self.current_buffer_idx)
            .and_then(|buffer| buffer.line(self.cursor.line))
            .map(|line| line.to_string())
            .unwrap_or_default();
        let segments = Self::display_line_segments(&line, wrap_width, tab_width);
        let (segment_idx, _) =
            Self::display_segment_for_col(&line, &segments, self.cursor.col, tab_width);
        segment_idx
    }

    fn cursor_wrapped_visual_row_from_viewport(
        &self,
        cursor_segment_idx: usize,
        wrap_width: usize,
        tab_width: usize,
    ) -> usize {
        if self.cursor.line < self.viewport_offset {
            return 0;
        }

        let mut visual_row = 0usize;
        for line_idx in self.viewport_offset..self.cursor.line {
            let line = self
                .buffers
                .get(self.current_buffer_idx)
                .and_then(|buffer| buffer.line(line_idx))
                .map(|line| line.to_string())
                .unwrap_or_default();
            let segment_count = Self::display_line_segments(&line, wrap_width, tab_width).len();
            if line_idx == self.viewport_offset {
                visual_row = visual_row.saturating_add(segment_count.saturating_sub(self.h_offset));
            } else {
                visual_row = visual_row.saturating_add(segment_count);
            }
        }

        if self.cursor.line == self.viewport_offset {
            visual_row.saturating_add(cursor_segment_idx.saturating_sub(self.h_offset))
        } else {
            visual_row.saturating_add(cursor_segment_idx)
        }
    }

    /// Calculate the text area width (columns available for text) for the active pane
    fn text_area_width(&self) -> usize {
        self.pane_text_area_width(self.active_pane)
    }

    /// Text area width for an arbitrary pane (its rect minus the gutter).
    fn pane_text_area_width(&self, pane_idx: usize) -> usize {
        let (pane_width, buffer_idx) = if pane_idx < self.panes.len() {
            (
                self.panes[pane_idx].rect.width as usize,
                self.panes[pane_idx].buffer_idx,
            )
        } else {
            (self.term_width as usize, self.current_buffer_idx)
        };
        pane_width.saturating_sub(self.gutter_width(buffer_idx))
    }

    /// Cells the sign column takes for `buffer_idx`: 2 (git marker, then
    /// diagnostic glyph) or 0, per `[editor] sign_column`. Mirrors nvim's
    /// `signcolumn`: `yes` always reserves it so text never shifts, `no`
    /// never draws it, `auto` shows it only while the buffer has a sign.
    /// Decided per buffer, not per pane, so a split never changes it.
    pub fn sign_column_width(&self, buffer_idx: usize) -> usize {
        use crate::config::SignColumn;
        match self.settings.editor.sign_column {
            SignColumn::Yes => SIGN_COLUMN_WIDTH,
            SignColumn::No => 0,
            SignColumn::Auto if self.buffer_has_signs(buffer_idx) => SIGN_COLUMN_WIDTH,
            SignColumn::Auto => 0,
        }
    }

    fn buffer_has_signs(&self, buffer_idx: usize) -> bool {
        let Some(path) = self.buffers.get(buffer_idx).and_then(|b| b.path.as_ref()) else {
            return false;
        };
        let has_git_hunk = self
            .git_diffs
            .get(&path.to_string_lossy().to_string())
            .is_some_and(|diff| !diff.hunks.is_empty());
        has_git_hunk
            || self
                .diagnostics
                .get(&crate::lsp::path_to_uri(path))
                .is_some_and(|diags| !diags.is_empty())
    }

    /// Pane-relative column where buffer text starts: the sign column plus,
    /// when line numbers are on, the number width and its separator space.
    /// Every gutter/text boundary (render fill, cursor placement, popup
    /// anchors, mouse hit-testing) must go through this so they agree.
    pub fn gutter_width(&self, buffer_idx: usize) -> usize {
        let mut width = self.sign_column_width(buffer_idx);
        if self.settings.editor.line_numbers {
            if let Some(buffer) = self.buffers.get(buffer_idx) {
                width += buffer.addressable_line_count().to_string().len().max(3) + 1;
            }
        }
        width
    }

    fn effective_wrap_width(&self) -> usize {
        self.settings.editor.wrap_width.min(self.text_area_width())
    }

    fn display_char_width(ch: char, tab_width: usize) -> usize {
        if ch == '\t' {
            tab_width.max(1)
        } else if ch.is_control() {
            1
        } else {
            UnicodeWidthChar::width(ch).unwrap_or(0)
        }
    }

    /// The character covering screen column `display_col` in `chars`, like
    /// Vim's `ins_copychar`: a tab or wide character that spans the column
    /// is returned whole. None once the line ends before the column.
    fn char_at_display_col(
        chars: impl Iterator<Item = char>,
        display_col: usize,
        tab_width: usize,
    ) -> Option<char> {
        let mut width = 0;
        for ch in chars.take_while(|ch| *ch != '\n') {
            if width >= display_col {
                return Some(ch);
            }
            width += Self::display_char_width(ch, tab_width);
            if width > display_col {
                return Some(ch);
            }
        }
        None
    }

    fn display_width_between_cols(
        line: &str,
        start_col: usize,
        end_col: usize,
        tab_width: usize,
    ) -> usize {
        if end_col <= start_col {
            return 0;
        }

        line.chars()
            .enumerate()
            .skip(start_col)
            .take(end_col - start_col)
            .take_while(|(_, ch)| *ch != '\n')
            .map(|(_, ch)| Self::display_char_width(ch, tab_width))
            .sum()
    }

    fn display_line_segments(
        line: &str,
        max_width: usize,
        tab_width: usize,
    ) -> Vec<DisplayLineSegment> {
        let line = line.trim_end_matches('\n');
        let chars: Vec<char> = line.chars().collect();

        if chars.is_empty() {
            return vec![DisplayLineSegment {
                start_col: 0,
                end_col: 0,
                indent_width: 0,
            }];
        }

        if max_width == 0
            || Self::display_width_between_cols(line, 0, chars.len(), tab_width) <= max_width
        {
            return vec![DisplayLineSegment {
                start_col: 0,
                end_col: chars.len(),
                indent_width: 0,
            }];
        }

        let mut indent_width = 0;
        for ch in chars.iter().take_while(|c| c.is_whitespace()) {
            let ch_width = Self::display_char_width(*ch, tab_width);
            if indent_width + ch_width >= max_width {
                break;
            }
            indent_width += ch_width;
        }

        let mut segments = Vec::new();
        let mut current_col = 0;
        let mut is_first = true;

        while current_col < chars.len() {
            let segment_indent_width = if is_first { 0 } else { indent_width };
            let available_width = if is_first {
                max_width
            } else {
                max_width.saturating_sub(indent_width)
            };

            let mut take_count = 0;
            let mut segment_width = 0;

            if available_width == 0 {
                take_count = 1;
            } else {
                while current_col + take_count < chars.len() {
                    let ch = chars[current_col + take_count];
                    let ch_width = Self::display_char_width(ch, tab_width);
                    if segment_width + ch_width > available_width {
                        if take_count == 0 {
                            take_count = 1;
                        }
                        break;
                    }
                    segment_width += ch_width;
                    take_count += 1;
                }
            }

            segments.push(DisplayLineSegment {
                start_col: current_col,
                end_col: (current_col + take_count).min(chars.len()),
                indent_width: segment_indent_width,
            });
            current_col += take_count;
            is_first = false;
        }

        segments
    }

    fn display_segment_for_col(
        line: &str,
        segments: &[DisplayLineSegment],
        col: usize,
        tab_width: usize,
    ) -> (usize, usize) {
        let line_len = line.trim_end_matches('\n').chars().count();
        if line_len == 0 {
            return (0, 0);
        }

        let target_col = col.min(line_len.saturating_sub(1));
        for (idx, segment) in segments.iter().enumerate() {
            if target_col >= segment.start_col && target_col < segment.end_col {
                let display_col = segment.indent_width
                    + Self::display_width_between_cols(
                        line,
                        segment.start_col,
                        target_col,
                        tab_width,
                    );
                return (idx, display_col);
            }
        }

        let last_idx = segments.len().saturating_sub(1);
        let last = &segments[last_idx];
        let display_col = last.indent_width
            + Self::display_width_between_cols(line, last.start_col, target_col, tab_width);
        (last_idx, display_col)
    }

    fn display_col_to_buffer_col(
        line: &str,
        segment: DisplayLineSegment,
        desired_display_col: usize,
        tab_width: usize,
    ) -> usize {
        if segment.end_col <= segment.start_col {
            return segment.start_col;
        }

        let desired = desired_display_col.saturating_sub(segment.indent_width);
        let mut width = 0;
        for (idx, ch) in line
            .chars()
            .enumerate()
            .skip(segment.start_col)
            .take(segment.end_col - segment.start_col)
        {
            if width >= desired {
                return idx;
            }
            let ch_width = Self::display_char_width(ch, tab_width);
            if width + ch_width > desired {
                return idx;
            }
            width += ch_width;
        }

        segment.end_col.saturating_sub(1)
    }

    /// Get the text in a range (for yank/delete operations)
    pub fn get_range_text(
        &self,
        start_line: usize,
        start_col: usize,
        end_line: usize,
        end_col: usize,
    ) -> String {
        let mut result = String::new();

        if start_line == end_line {
            // Same line
            if let Some(line) = self.buffers[self.current_buffer_idx].line(start_line) {
                let start = start_col.min(line.len_chars());
                let end = (end_col + 1).min(line.len_chars());
                if start < end {
                    for ch in line.chars().skip(start).take(end - start) {
                        result.push(ch);
                    }
                }
            }
        } else {
            // Multiple lines
            for l in start_line..=end_line {
                if let Some(line) = self.buffers[self.current_buffer_idx].line(l) {
                    if l == start_line {
                        for ch in line.chars().skip(start_col) {
                            result.push(ch);
                        }
                    } else if l == end_line {
                        for ch in line.chars().take(end_col + 1) {
                            result.push(ch);
                        }
                    } else {
                        for ch in line.chars() {
                            result.push(ch);
                        }
                    }
                }
            }
        }

        result
    }

    /// Get full lines as text (for line-wise operations)
    pub fn get_lines_text(&self, start_line: usize, end_line: usize) -> String {
        let mut result = String::new();
        for l in start_line..=end_line {
            if let Some(line) = self.buffers[self.current_buffer_idx].line(l) {
                for ch in line.chars() {
                    result.push(ch);
                }
            }
        }
        result
    }

    /// Delete a range of text and return it
    pub fn delete_range(
        &mut self,
        start_line: usize,
        start_col: usize,
        end_line: usize,
        end_col: usize,
    ) -> String {
        let text = self.get_range_text(start_line, start_col, end_line, end_col);

        // Delete from buffer (end to start to preserve positions)
        self.buffers[self.current_buffer_idx].delete_range(
            start_line,
            start_col,
            end_line,
            end_col + 1,
        );

        // Move cursor to start of deleted range
        self.cursor.line = start_line;
        self.cursor.col = start_col;
        self.clamp_cursor();
        self.scroll_to_cursor();

        text
    }

    /// Delete lines and return them
    pub fn delete_lines(&mut self, start_line: usize, count: usize) -> String {
        let end_line = (start_line + count - 1).min(
            self.buffers[self.current_buffer_idx]
                .len_lines()
                .saturating_sub(1),
        );
        let text = self.get_lines_text(start_line, end_line);

        // Delete from start of first line to end of last line (including newline)
        let end_col = self.buffers[self.current_buffer_idx].line_len_including_newline(end_line);
        self.buffers[self.current_buffer_idx].delete_range(start_line, 0, end_line, end_col);

        // Position cursor
        self.cursor.line = start_line.min(
            self.buffers[self.current_buffer_idx]
                .len_lines()
                .saturating_sub(1),
        );
        self.cursor.col = 0;
        self.clamp_cursor();
        self.scroll_to_cursor();

        text
    }

    /// Delete from cursor to motion target
    pub fn delete_motion(&mut self, motion: Motion, count: usize, register: Option<char>) {
        if let Some((start_line, start_col, end_line, mut end_col)) =
            self.motion_range(motion, count)
        {
            // A linewise motion is dd over the covered lines; the cursor
            // keeps its column like Neovim's nostartofline.
            if Self::motion_is_linewise(motion) {
                let original_col = self.cursor.col;
                self.cursor.line = start_line;
                self.delete_line(end_line - start_line + 1, register);
                self.cursor.col = original_col;
                self.clamp_cursor();
                self.scroll_to_cursor();
                return;
            }
            // Neovim promotes a counted d$ from column zero to a linewise
            // deletion, including the target line's trailing newline.
            let counted_line_end_is_linewise =
                motion == Motion::LineEnd && count > 1 && start_col == 0;
            let linewise = counted_line_end_is_linewise;
            if counted_line_end_is_linewise {
                end_col = self.buffers[self.current_buffer_idx]
                    .line_len_including_newline(end_line)
                    .saturating_sub(1);
            }
            let original_col = self.cursor.col;
            let text = self.get_range_text(start_line, start_col, end_line, end_col);

            // Record for undo
            self.begin_change();
            self.record_change(Change::delete(start_line, start_col, text.clone()));

            let deleted = self.delete_range(start_line, start_col, end_line, end_col);

            self.undo_stack
                .end_undo_group(self.cursor.line, self.cursor.col);

            if linewise {
                self.cursor.col = original_col;
                self.clamp_cursor();
                self.scroll_to_cursor();
                self.registers
                    .delete(register, RegisterContent::Lines(deleted), false);
            } else {
                let is_small = !deleted.contains('\n');
                self.registers
                    .delete(register, RegisterContent::Chars(deleted), is_small);
            }
        }
    }

    /// Delete count lines (dd operation)
    pub fn delete_line(&mut self, count: usize, register: Option<char>) {
        let start_line = self.cursor.line;
        let end_line = (start_line + count - 1).min(
            self.buffers[self.current_buffer_idx]
                .len_lines()
                .saturating_sub(1),
        );
        let text = self.get_lines_text(start_line, end_line);

        // Record for undo
        self.begin_change();
        self.record_change(Change::delete(start_line, 0, text.clone()));

        let deleted = self.delete_lines(self.cursor.line, count);

        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);

        self.registers
            .delete(register, RegisterContent::Lines(deleted), false);
    }

    /// Yank from cursor to motion target
    pub fn yank_motion(&mut self, motion: Motion, count: usize, register: Option<char>) {
        if let Some((start_line, start_col, end_line, end_col)) = self.motion_range(motion, count) {
            // A linewise motion is yy over the covered lines; like Vim the
            // cursor moves to the first of them (yk goes up) and keeps its
            // column.
            if Self::motion_is_linewise(motion) {
                self.cursor.line = start_line;
                self.yank_line(end_line - start_line + 1, register);
                self.clamp_cursor();
                self.scroll_to_cursor();
                return;
            }
            let text = self.get_range_text(start_line, start_col, end_line, end_col);
            self.registers.yank(register, RegisterContent::Chars(text));
            self.set_yank_marks(start_line, start_col, end_line, end_col, false);
            // Like Vim, the cursor goes to the start of the yanked text, so
            // a backward motion such as y% or yb moves it.
            self.cursor.line = start_line;
            self.cursor.col = start_col;
            self.scroll_to_cursor();
            self.set_status("Yanked");
        }
    }

    /// Yank count lines (yy operation)
    pub fn yank_line(&mut self, count: usize, register: Option<char>) {
        let end_line = (self.cursor.line + count - 1).min(
            self.buffers[self.current_buffer_idx]
                .len_lines()
                .saturating_sub(1),
        );
        let text = self.get_lines_text(self.cursor.line, end_line);
        self.registers.yank(register, RegisterContent::Lines(text));
        self.set_yank_marks(self.cursor.line, 0, end_line, 0, true);

        let msg = if count == 1 {
            "1 line yanked".to_string()
        } else {
            format!("{} lines yanked", count)
        };
        self.set_status(msg);
    }

    /// Change from cursor to motion target (delete + insert mode)
    pub fn change_motion(&mut self, motion: Motion, count: usize, register: Option<char>) {
        // Vim's cw/cW special case (:h cw): on a non-blank, the change stops
        // at the end of the word rather than including the trailing
        // whitespace the w motion would cover.
        let range = match motion {
            Motion::WordForward | Motion::BigWordForward => change_word_end(
                &self.buffers[self.current_buffer_idx],
                self.cursor.line,
                self.cursor.col,
                count,
                motion == Motion::BigWordForward,
            )
            .map(|(end_line, end_col)| (self.cursor.line, self.cursor.col, end_line, end_col)),
            _ => None,
        }
        .or_else(|| self.motion_range(motion, count));

        if let Some((start_line, start_col, end_line, end_col)) = range {
            // A linewise motion is cc over the covered lines: they collapse
            // to one line that keeps the first line's indent.
            if Self::motion_is_linewise(motion) {
                self.cursor.line = start_line;
                self.change_line(end_line - start_line + 1, register);
                return;
            }
            let text = self.get_range_text(start_line, start_col, end_line, end_col);

            // Begin undo group (will include the delete and subsequent inserts)
            self.begin_change();
            self.record_change(Change::delete(start_line, start_col, text.clone()));

            let deleted = self.delete_range(start_line, start_col, end_line, end_col);

            let is_small = !deleted.contains('\n');
            self.registers
                .delete(register, RegisterContent::Chars(deleted), is_small);

            // Enter insert mode (don't start new undo group, reuse the one from change)
            self.enter_insert_mode_at_change(start_line, start_col);
        }
    }

    /// Substitute count characters under the cursor and enter insert mode.
    pub fn substitute_chars_at(&mut self, count: usize, register: Option<char>) {
        let line = self.cursor.line;
        let line_len = self.buffers[self.current_buffer_idx].line_len(line);
        let start_col = self.cursor.col.min(line_len.saturating_sub(1));

        self.begin_change();

        if line_len > 0 {
            let end_col = (start_col + count.max(1) - 1).min(line_len.saturating_sub(1));
            let deleted = self.get_range_text(line, start_col, line, end_col);

            if !deleted.is_empty() {
                self.record_change(Change::delete(line, start_col, deleted.clone()));
                self.buffers[self.current_buffer_idx].delete_range(
                    line,
                    start_col,
                    line,
                    end_col + 1,
                );
                self.registers
                    .delete(register, RegisterContent::Chars(deleted), true);
            }
        }

        self.enter_insert_mode_at_change(line, start_col);
    }

    /// Change count lines (cc operation)
    pub fn change_line(&mut self, count: usize, register: Option<char>) {
        let indentation = self.buffers[self.current_buffer_idx]
            .line(self.cursor.line)
            .map(|line| {
                line.chars()
                    .take_while(|ch| ch.is_whitespace() && *ch != '\n')
                    .collect::<String>()
            })
            .unwrap_or_default();
        let indentation_len = indentation.chars().count();
        let end_line = (self.cursor.line + count - 1).min(
            self.buffers[self.current_buffer_idx]
                .len_lines()
                .saturating_sub(1),
        );

        // Replace the changed lines with one line containing the original
        // indentation. Modeling the operation as one replacement keeps the
        // retained newline and undo/redo history consistent.
        let text = self.get_lines_text(self.cursor.line, end_line);
        let replacement = if text.ends_with('\n') {
            format!("{indentation}\n")
        } else {
            indentation.clone()
        };

        // Vim anchors both undo and redo for cc at the retained indentation.
        self.cursor.col = indentation_len;
        self.begin_change();
        self.undo_stack
            .prefer_current_cursor_after(self.cursor.line, indentation_len);
        self.record_change(Change::new(
            self.cursor.line,
            0,
            text.clone(),
            replacement.clone(),
        ));

        self.buffers[self.current_buffer_idx].apply_change(
            self.cursor.line,
            0,
            &text,
            &replacement,
        );
        self.registers
            .delete(register, RegisterContent::Lines(text), false);

        // Enter insert mode (don't start new undo group, reuse the one from change)
        self.enter_insert_mode_at_change(self.cursor.line, indentation_len);
    }

    /// Paste after cursor from a register
    pub fn paste_after(&mut self, register: Option<char>) {
        self.paste_after_with_cursor_after(register, false);
    }

    /// Paste after cursor and leave cursor after the pasted text.
    pub fn paste_after_move(&mut self, register: Option<char>) {
        self.paste_after_with_cursor_after(register, true);
    }

    fn register_content_for_paste(&mut self, register: Option<char>) -> Option<RegisterContent> {
        match register {
            Some('%') => self
                .buffer()
                .path
                .as_ref()
                .map(|path| RegisterContent::Chars(path.to_string_lossy().to_string())),
            Some(':') => self
                .command_line
                .history
                .last()
                .cloned()
                .map(RegisterContent::Chars),
            Some('#') => self
                .alternate_file_path
                .as_ref()
                .map(|path| RegisterContent::Chars(path.to_string_lossy().to_string())),
            Some('.') => self
                .last_inserted_text
                .as_ref()
                .filter(|text| !text.is_empty())
                .cloned()
                .map(RegisterContent::Chars),
            Some('=') => self
                .expression_register_value
                .as_ref()
                .filter(|text| !text.is_empty())
                .cloned()
                .map(RegisterContent::Chars),
            _ => self.registers.get_content(register),
        }
    }

    fn paste_after_with_cursor_after(&mut self, register: Option<char>, cursor_after: bool) {
        if let Some(content) = self.register_content_for_paste(register) {
            self.paste_content_after(content, cursor_after, None);
        }
        self.check_clipboard_error();
    }

    fn paste_content_after(
        &mut self,
        content: RegisterContent,
        cursor_after: bool,
        preferred_redo_cursor: Option<(usize, usize)>,
    ) {
        self.begin_change();
        if let Some((line, col)) = preferred_redo_cursor {
            self.undo_stack.prefer_current_cursor_after(line, col);
        }

        match content {
            RegisterContent::Lines(text) => {
                // Paste on new line below
                let line_len = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);
                // An empty buffer gets its terminator from record_change.
                let buffer = &self.buffers[self.current_buffer_idx];
                let line_has_terminator = buffer.is_empty()
                    || buffer.line_len_including_newline(self.cursor.line) > line_len;
                let trimmed = text.strip_suffix('\n').unwrap_or(&text);
                let inserted_block = if line_has_terminator {
                    trimmed.to_string()
                } else {
                    format!("{trimmed}\n")
                };

                // Record the insertion for undo
                let insert_text = format!("\n{inserted_block}");
                self.record_change(Change::insert(self.cursor.line, line_len, insert_text));

                self.buffers[self.current_buffer_idx].insert_char(self.cursor.line, line_len, '\n');
                self.cursor.line += 1;
                self.cursor.col = 0;
                let first_inserted_line = self.cursor.line;
                let inserted_line_count = Self::linewise_paste_line_count(trimmed);

                // The existing line terminator separates a following line. At EOF,
                // the inserted block supplies its own terminator instead.
                self.buffers[self.current_buffer_idx].insert_str(
                    self.cursor.line,
                    0,
                    &inserted_block,
                );
                if cursor_after {
                    self.cursor.line = (first_inserted_line + inserted_line_count).min(
                        self.buffers[self.current_buffer_idx]
                            .addressable_line_count()
                            .saturating_sub(1),
                    );
                    self.cursor.col = 0;
                } else {
                    self.cursor.col = self.find_first_non_blank(first_inserted_line);
                }

                self.scroll_to_cursor();
            }
            RegisterContent::Chars(text) => {
                // Paste after cursor
                let insert_line = self.cursor.line;
                let line_len = self.buffers[self.current_buffer_idx].line_len(insert_line);
                let insert_col = if line_len > 0 {
                    (self.cursor.col + 1).min(line_len)
                } else {
                    0
                };

                // Record the insertion for undo
                self.record_change(Change::insert(insert_line, insert_col, text.clone()));

                self.buffers[self.current_buffer_idx].insert_str(insert_line, insert_col, &text);
                if text.contains('\n') {
                    if cursor_after {
                        (self.cursor.line, self.cursor.col) =
                            Self::text_position_after_insert(insert_line, insert_col, &text);
                    } else {
                        // Vim leaves the cursor on the first pasted character
                        // when the text spans lines (single-line puts end on
                        // the last one).
                        self.cursor.line = insert_line;
                        self.cursor.col = insert_col;
                    }
                } else {
                    let pasted_len = text.chars().count();
                    self.cursor.col = insert_col
                        + if cursor_after {
                            pasted_len
                        } else {
                            pasted_len.saturating_sub(1)
                        };
                }
                self.clamp_cursor();
            }
        }

        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
    }

    /// Paste after cursor count times.
    pub fn paste_after_count(&mut self, register: Option<char>, count: usize) {
        if let Some(content) = self.register_content_for_paste(register) {
            let count = count.max(1);
            let redo_cursor = (count > 1).then_some((self.cursor.line, self.cursor.col));
            self.paste_content_after(
                Self::repeat_register_content(content, count),
                false,
                redo_cursor,
            );
        }
        self.check_clipboard_error();
    }

    /// Paste after cursor count times and leave cursor after the pasted text.
    pub fn paste_after_move_count(&mut self, register: Option<char>, count: usize) {
        if let Some(content) = self.register_content_for_paste(register) {
            let count = count.max(1);
            let redo_cursor = (count > 1).then_some((self.cursor.line, self.cursor.col));
            self.paste_content_after(
                Self::repeat_register_content(content, count),
                true,
                redo_cursor,
            );
        }
        self.check_clipboard_error();
    }

    /// Vim's `]p` / `[p`: paste like `p` / `P`, but shift a linewise
    /// register so its first non-empty line takes the current line's indent
    /// and the rest keep their indent relative to it (see
    /// `indent::reindent_block`). Characterwise registers paste unchanged,
    /// as in Vim. A count repeats the already adjusted block, which is what
    /// Vim's per-copy fix produces too.
    pub fn paste_with_adjusted_indent(
        &mut self,
        register: Option<char>,
        count: usize,
        after: bool,
    ) {
        if let Some(content) = self.register_content_for_paste(register) {
            let tab_width = self.get_effective_tab_width();
            let current = self.buffer().get_line_indent(self.cursor.line);
            let target = crate::indent::indent_width(&current, tab_width);
            let content = match content {
                RegisterContent::Lines(text) => {
                    RegisterContent::Lines(crate::indent::reindent_block(&text, target, tab_width))
                }
                // Vim merges the first line of a charwise register into the
                // current line untouched and fixes the indent of the rest.
                // (Its last line is assumed to carry text; see the oracle
                // note for the empty-last-line edge.)
                RegisterContent::Chars(text) if text.contains('\n') => {
                    let (head, rest) = text.split_once('\n').unwrap_or((&text, ""));
                    let rest = crate::indent::reindent_block(rest, target, tab_width);
                    RegisterContent::Chars(format!("{head}\n{rest}"))
                }
                chars => chars,
            };
            let count = count.max(1);
            let redo_cursor = (count > 1).then_some((self.cursor.line, self.cursor.col));
            let content = Self::repeat_register_content(content, count);
            if after {
                self.paste_content_after(content, false, redo_cursor);
            } else {
                self.paste_content_before(content, false, redo_cursor);
            }
        }
        self.check_clipboard_error();
    }

    /// Paste before cursor from a register
    pub fn paste_before(&mut self, register: Option<char>) {
        self.paste_before_with_cursor_after(register, false);
    }

    /// Paste before cursor and leave cursor after the pasted text.
    pub fn paste_before_move(&mut self, register: Option<char>) {
        self.paste_before_with_cursor_after(register, true);
    }

    fn paste_before_with_cursor_after(&mut self, register: Option<char>, cursor_after: bool) {
        if let Some(content) = self.register_content_for_paste(register) {
            self.paste_content_before(content, cursor_after, None);
        }
        self.check_clipboard_error();
    }

    fn paste_content_before(
        &mut self,
        content: RegisterContent,
        cursor_after: bool,
        preferred_redo_cursor: Option<(usize, usize)>,
    ) {
        self.begin_change();
        if let Some((line, col)) = preferred_redo_cursor {
            self.undo_stack.prefer_current_cursor_after(line, col);
        }

        match content {
            RegisterContent::Lines(text) => {
                // Paste on new line above
                let insert_line = self.cursor.line;
                let inserted_line_count = Self::linewise_paste_line_count(&text);
                let insert_text = if text.ends_with('\n') {
                    text.clone()
                } else {
                    format!("{}\n", text)
                };

                // Record the insertion for undo
                self.record_change(Change::insert(self.cursor.line, 0, insert_text.clone()));

                self.buffers[self.current_buffer_idx].insert_str(self.cursor.line, 0, &text);
                if !text.ends_with('\n') {
                    self.buffers[self.current_buffer_idx].insert_char(
                        self.cursor.line,
                        text.len(),
                        '\n',
                    );
                }
                self.cursor.col = 0;
                if cursor_after {
                    self.cursor.line = (insert_line + inserted_line_count).min(
                        self.buffers[self.current_buffer_idx]
                            .addressable_line_count()
                            .saturating_sub(1),
                    );
                } else {
                    self.cursor.col = self.find_first_non_blank(insert_line);
                }
                self.scroll_to_cursor();
            }
            RegisterContent::Chars(text) => {
                let insert_line = self.cursor.line;
                let insert_col = self.cursor.col;
                // Record the insertion for undo
                self.record_change(Change::insert(insert_line, insert_col, text.clone()));

                // Paste before cursor
                self.buffers[self.current_buffer_idx].insert_str(insert_line, insert_col, &text);
                if text.contains('\n') {
                    if cursor_after {
                        (self.cursor.line, self.cursor.col) =
                            Self::text_position_after_insert(insert_line, insert_col, &text);
                    } else {
                        self.cursor.line = insert_line;
                        self.cursor.col = insert_col;
                    }
                } else {
                    let pasted_len = text.chars().count();
                    self.cursor.col = insert_col
                        + if cursor_after {
                            pasted_len
                        } else {
                            pasted_len.saturating_sub(1)
                        };
                }
                self.clamp_cursor();
            }
        }

        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
    }

    /// Paste before cursor count times.
    pub fn paste_before_count(&mut self, register: Option<char>, count: usize) {
        if let Some(content) = self.register_content_for_paste(register) {
            let count = count.max(1);
            let redo_cursor = (count > 1).then_some((self.cursor.line, self.cursor.col));
            self.paste_content_before(
                Self::repeat_register_content(content, count),
                false,
                redo_cursor,
            );
        }
        self.check_clipboard_error();
    }

    /// Paste before cursor count times and leave cursor after the pasted text.
    pub fn paste_before_move_count(&mut self, register: Option<char>, count: usize) {
        if let Some(content) = self.register_content_for_paste(register) {
            let count = count.max(1);
            let redo_cursor = (count > 1).then_some((self.cursor.line, self.cursor.col));
            self.paste_content_before(
                Self::repeat_register_content(content, count),
                true,
                redo_cursor,
            );
        }
        self.check_clipboard_error();
    }

    fn repeat_register_content(content: RegisterContent, count: usize) -> RegisterContent {
        match content {
            RegisterContent::Chars(text) => RegisterContent::Chars(text.repeat(count.max(1))),
            RegisterContent::Lines(text) => {
                let block = if text.ends_with('\n') {
                    text
                } else {
                    format!("{text}\n")
                };
                RegisterContent::Lines(block.repeat(count.max(1)))
            }
        }
    }

    fn linewise_paste_line_count(text: &str) -> usize {
        text.strip_suffix('\n')
            .unwrap_or(text)
            .split('\n')
            .count()
            .max(1)
    }

    /// Enter insert mode
    pub fn enter_insert_mode(&mut self) {
        if self.reject_read_only_edit() {
            return;
        }
        self.last_insert_position = Some((self.cursor.line, self.cursor.col));
        self.mode = Mode::Insert;
        self.begin_insert_session();
        self.begin_change();
    }

    /// Enter insert mode after cursor
    pub fn enter_insert_mode_append(&mut self) {
        if self.reject_read_only_edit() {
            return;
        }
        let line_len = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);
        if line_len > 0 {
            self.cursor.col = (self.cursor.col + 1).min(line_len);
        }
        self.last_insert_position = Some((self.cursor.line, self.cursor.col));
        self.mode = Mode::Insert;
        self.begin_insert_session();
        self.begin_change();
    }

    /// Enter insert mode at end of line
    pub fn enter_insert_mode_end(&mut self) {
        if self.reject_read_only_edit() {
            return;
        }
        self.cursor.col = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);
        self.last_insert_position = Some((self.cursor.line, self.cursor.col));
        self.mode = Mode::Insert;
        self.begin_insert_session();
        self.begin_change();
        self.undo_stack
            .prefer_current_cursor_after(self.cursor.line, self.cursor.col);
    }

    /// Vim's counted insert: `3ix<Esc>` types the session's text three
    /// times. Shared by every insert entry point (i, a, I, A, o, O) so none
    /// of them can drop the count; a no-op when entry was refused.
    pub fn set_insert_repeat_count(&mut self, count: usize) {
        if self.mode == Mode::Insert {
            self.insert_session_repeat_count = count.max(1);
        }
    }

    /// Vim drops the count of `3i` once the cursor is moved with an arrow
    /// key in Insert mode: text typed afterwards is inserted once.
    pub fn drop_insert_repeat_count(&mut self) {
        self.insert_session_repeat_count = 1;
    }

    /// Enter insert mode at start of line (first non-blank)
    pub fn enter_insert_mode_start(&mut self) {
        if self.reject_read_only_edit() {
            return;
        }
        // Find first non-blank character
        let line_len = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);
        for col in 0..line_len {
            if let Some(ch) = self.buffers[self.current_buffer_idx].char_at(self.cursor.line, col) {
                if !ch.is_whitespace() {
                    self.cursor.col = col;
                    self.last_insert_position = Some((self.cursor.line, self.cursor.col));
                    self.mode = Mode::Insert;
                    self.begin_insert_session();
                    self.begin_change();
                    self.undo_stack
                        .prefer_current_cursor_after(self.cursor.line, self.cursor.col);
                    return;
                }
            }
        }
        self.cursor.col = line_len;
        self.last_insert_position = Some((self.cursor.line, self.cursor.col));
        self.mode = Mode::Insert;
        self.begin_insert_session();
        self.begin_change();
        self.undo_stack
            .prefer_current_cursor_after(self.cursor.line, self.cursor.col);
    }

    /// Temporarily leave insert mode so the next normal command can run.
    pub fn enter_insert_normal_once(&mut self) {
        self.pending_insert_register = false;
        self.pending_insert_normal_once = true;
        let col = self.cursor.col;
        let at_eol = col >= self.buffer().line_len(self.cursor.line);
        self.enter_normal_mode();
        self.insert_normal_eol_line = at_eol.then_some(self.cursor.line);
        self.insert_normal_past_end = None;
        // Vim's curswant: at the end of the line `j`/`k` aim past the last
        // character. Elsewhere they start from the current column, not from one
        // set before this insert.
        if at_eol {
            self.desired_col = Some(self.desired_col_record(col));
        } else {
            self.desired_col = None;
        }
    }

    /// Resume at the cursor's column even if `<C-o>` was at the end of the line.
    pub(crate) fn forget_insert_normal_eol(&mut self) {
        self.insert_normal_eol_line = None;
    }

    /// Return to insert mode after the one-shot normal command has completed.
    pub fn finish_insert_normal_once(&mut self) {
        self.pending_insert_normal_once = false;
        // Vim `:h i_CTRL-O`: on the last character, Insert resumes after it if
        // `<C-o>` was pressed at the end of this line, or the cursor wants to
        // be further right than the line allows.
        let line_len = self.buffer().line_len(self.cursor.line);
        let past_end =
            self.insert_normal_past_end.take() == Some((self.cursor.line, self.cursor.col));
        let after_dollar = self.desired_col.is_some_and(|d| {
            d.goal == usize::MAX
                && d.at == self.cursor
                && d.buffer_idx == self.current_buffer_idx
                && d.buffer_version == self.buffer().version()
        });
        let at_eol_line = self.insert_normal_eol_line.take() == Some(self.cursor.line);
        if self.cursor.col + 1 == line_len && (at_eol_line || past_end || after_dollar) {
            self.cursor.col = line_len;
        }
        // Back in Insert mode, a later `j`/`k` starts from where typing ends.
        self.desired_col = None;
        self.last_insert_position = Some((self.cursor.line, self.cursor.col));
        self.mode = Mode::Insert;
        self.begin_insert_session();
        self.begin_change();
        self.clamp_cursor();
        self.scroll_to_cursor();
        let version = self.buffer().version();
        self.dot_repeat
            .resume_insert(version, self.current_buffer_idx);
    }

    fn begin_insert_session(&mut self) {
        self.insert_session_start = (self.cursor.line, self.cursor.col);
        self.current_inserted_text.clear();
        self.insert_session_repeat_count = 1;
        self.insert_session_open_line_indent = None;
    }

    fn finish_insert_session(&mut self) {
        let repeat_count = std::mem::replace(&mut self.insert_session_repeat_count, 1);
        if repeat_count > 1 && !self.current_inserted_text.is_empty() {
            let repeated = if let Some(indent) = self.insert_session_open_line_indent.take() {
                let structural_len = indent.len() + 1;
                let typed_text = self
                    .current_inserted_text
                    .get(structural_len..)
                    .unwrap_or_default();
                format!("\n{indent}{typed_text}").repeat(repeat_count - 1)
            } else {
                self.current_inserted_text.repeat(repeat_count - 1)
            };
            self.insert_text_at_cursor(&repeated);
        } else {
            self.insert_session_open_line_indent = None;
        }

        if !self.current_inserted_text.is_empty() {
            self.last_inserted_text = Some(std::mem::take(&mut self.current_inserted_text));
        } else {
            self.current_inserted_text.clear();
        }
    }

    fn record_inserted_text(&mut self, text: &str) {
        if self.mode == Mode::Insert {
            self.current_inserted_text.push_str(text);
        }
    }

    fn record_inserted_char(&mut self, ch: char) {
        if self.mode == Mode::Insert {
            self.current_inserted_text.push(ch);
        }
    }

    fn insert_text_at_cursor(&mut self, text: &str) {
        let start_line = self.cursor.line;
        let start_col = self.cursor.col;
        self.record_change(Change::insert(start_line, start_col, text.to_string()));
        self.buffers[self.current_buffer_idx].insert_str(start_line, start_col, text);
        self.record_inserted_text(text);
        let (end_line, end_col) = Self::text_position_after_insert(start_line, start_col, text);
        self.cursor.line = end_line;
        self.cursor.col = end_col;
        self.scroll_to_cursor();
    }

    /// Insert text from a register at the cursor while in insert mode.
    pub fn insert_register_text(&mut self, register: char) -> bool {
        let Some(content) = self.register_content_for_paste(Some(register)) else {
            return false;
        };
        let text = match content {
            RegisterContent::Chars(text) | RegisterContent::Lines(text) => text,
        };
        if text.is_empty() {
            return false;
        }

        self.insert_text_at_cursor(&text);
        true
    }

    /// Insert text from a register at the command-line cursor.
    pub fn insert_register_text_into_command_line(&mut self, register: char) -> bool {
        let Some(content) = self.register_content_for_paste(Some(register)) else {
            return false;
        };
        let text = match content {
            RegisterContent::Chars(text) | RegisterContent::Lines(text) => text,
        };
        if text.is_empty() {
            return false;
        }

        self.command_line.insert_text(&text);
        true
    }

    /// Insert text from a register at the search prompt cursor.
    pub fn insert_register_text_into_search_prompt(&mut self, register: char) -> bool {
        let Some(content) = self.register_content_for_paste(Some(register)) else {
            return false;
        };
        let text = match content {
            RegisterContent::Chars(text) | RegisterContent::Lines(text) => text,
        };
        if text.is_empty() {
            return false;
        }

        self.search.insert_text(&text);
        true
    }

    /// Begin collecting expression-register input.
    pub fn start_expression_register(&mut self, target: ExpressionRegisterTarget) {
        self.pending_expression_register = Some(target);
        self.expression_register_input.clear();
        self.set_status("=");
    }

    /// Append one typed character to the expression-register prompt.
    pub fn push_expression_register_char(&mut self, ch: char) {
        self.expression_register_input.push(ch);
        self.set_status(format!("={}", self.expression_register_input));
    }

    /// Remove the last character from the expression-register prompt.
    pub fn pop_expression_register_char(&mut self) {
        self.expression_register_input.pop();
        self.set_status(format!("={}", self.expression_register_input));
    }

    /// Cancel expression-register input and clear the pending target.
    pub fn cancel_expression_register(&mut self) {
        self.pending_expression_register = None;
        self.expression_register_input.clear();
        self.input_state.selected_register = None;
        self.clear_status();
    }

    /// Evaluate the pending expression and route the result to normal/insert behavior.
    pub fn submit_expression_register(&mut self) -> bool {
        let Some(target) = self.pending_expression_register.take() else {
            return false;
        };
        let expression = std::mem::take(&mut self.expression_register_input);
        let result = match evaluate_expression_register(&expression) {
            Ok(result) => result,
            Err(err) => {
                self.input_state.selected_register = None;
                self.set_error(format!("Expression error: {}", err));
                return false;
            }
        };

        self.expression_register_value = Some(result.clone());
        match target {
            ExpressionRegisterTarget::Normal => {
                self.input_state.selected_register = Some('=');
                self.set_status(format!("={}", expression));
            }
            ExpressionRegisterTarget::Insert => {
                self.insert_text_at_cursor(&result);
                self.clear_status();
            }
        }
        true
    }

    /// Insert the text from the previous completed insert session.
    pub fn insert_last_inserted_text(&mut self) -> bool {
        let Some(text) = self
            .last_inserted_text
            .as_ref()
            .filter(|text| !text.is_empty())
            .cloned()
        else {
            return false;
        };

        self.insert_text_at_cursor(&text);
        true
    }

    /// Enter rename prompt mode with the text prepareRename asked for, like
    /// Neovim's `vim.lsp.buf.rename()`: placeholder, then range text, then the
    /// word under the cursor.
    pub fn open_rename_prompt(&mut self, outcome: PrepareRenameOutcome) {
        let text = match outcome {
            PrepareRenameOutcome::NotRenameable => {
                self.set_status("Nothing to rename here");
                return;
            }
            PrepareRenameOutcome::Placeholder(text) => Some(text),
            PrepareRenameOutcome::Range {
                line,
                start_col,
                end_col,
            } => {
                let start = self.lsp_utf16_col_to_buffer_col(line, start_col);
                let end = self.lsp_utf16_col_to_buffer_col(line, end_col);
                self.buffer()
                    .line(line)
                    .map(|text| text.chars().skip(start).take(end.saturating_sub(start)))
                    .map(String::from_iter)
                    .filter(|text| !text.is_empty())
            }
            PrepareRenameOutcome::WordUnderCursor => None,
        };
        let text = text
            .or_else(|| self.get_word_under_cursor())
            .unwrap_or_default();
        self.rename_original = text.clone();
        self.rename_input = text;
        self.mode = Mode::RenamePrompt;
    }

    /// Exit rename prompt mode and trigger rename if confirmed
    pub fn confirm_rename(&mut self) {
        if !self.rename_input.is_empty() && self.rename_input != self.rename_original {
            self.pending_lsp_action = Some(LspAction::RenameSymbol(self.rename_input.clone()));
        } else if self.rename_input.is_empty() {
            self.set_status("Rename cancelled: empty name");
        } else {
            self.set_status("Rename cancelled: same name");
        }
        self.rename_input.clear();
        self.rename_original.clear();
        self.mode = Mode::Normal;
    }

    /// Cancel rename prompt and return to normal mode
    pub fn cancel_rename(&mut self) {
        self.rename_input.clear();
        self.rename_original.clear();
        self.mode = Mode::Normal;
    }

    /// Handle character input in rename prompt
    pub fn rename_input_char(&mut self, ch: char) {
        self.rename_input.push(ch);
    }

    /// Handle backspace in rename prompt
    pub fn rename_input_backspace(&mut self) {
        self.rename_input.pop();
    }

    /// Clear rename input
    pub fn rename_input_clear(&mut self) {
        self.rename_input.clear();
    }

    /// Exit to normal mode
    pub fn enter_normal_mode(&mut self) {
        let mut visual_block_exit_cursor = None;
        if self.mode == Mode::Insert {
            // Vim's `^` mark: where insert STOPPED, captured before the Esc
            // cursor shift so gi resumes typing at exactly that spot (the
            // column may be one past the last character).
            self.last_insert_position = Some((self.cursor.line, self.cursor.col));
            visual_block_exit_cursor = self.replay_pending_visual_block_edit();
            self.finish_insert_session();
            // '[ and ']: from where the insert began to where typing
            // stopped, which may sit one past the last inserted character.
            self.undo_stack.set_op_marks(
                self.insert_session_start,
                (self.cursor.line, self.cursor.col),
            );
        } else if self.mode == Mode::Replace {
            self.last_insert_position = Some((self.cursor.line, self.cursor.col));
            self.finish_replace_session();
        }

        // End any current undo group
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);

        // Hide any active popups
        self.completion.hide();
        self.signature_help = None;
        self.signature_help_trigger = None;
        self.show_diagnostic_float = false;

        self.mode = Mode::Normal;
        // Block `I`/`A` return the cursor to the block's top-left corner (:h
        // v_b_A). Ctrl-O keeps its column except at line end (:h i_CTRL-O).
        if let Some((line, col)) = visual_block_exit_cursor {
            self.cursor.line = line;
            self.cursor.col = col;
        } else if !self.pending_insert_normal_once && self.cursor.col > 0 {
            self.cursor.col -= 1;
        }
        self.clamp_cursor();
    }

    fn replay_pending_visual_block_edit(&mut self) -> Option<(usize, usize)> {
        let Some(block_edit) = self.pending_visual_block_edit.take() else {
            return None;
        };
        let exit_cursor = block_edit
            .replay_lines
            .is_none()
            .then_some((block_edit.top, block_edit.left_col));
        let inserted_text = self.current_inserted_text.clone();
        if inserted_text.is_empty() {
            return None;
        }

        if let Some(lines) = block_edit.replay_lines.as_ref() {
            for &line_idx in lines {
                self.replay_visual_block_line(line_idx, &block_edit, &inserted_text);
            }
        } else {
            for line_idx in (block_edit.top..=block_edit.bottom).rev() {
                self.replay_visual_block_line(line_idx, &block_edit, &inserted_text);
            }
        }
        exit_cursor
    }

    fn replay_visual_block_line(
        &mut self,
        line_idx: usize,
        block_edit: &VisualBlockEdit,
        inserted_text: &str,
    ) {
        if line_idx == block_edit.primary_line {
            return;
        }

        let line_len = self.buffers[self.current_buffer_idx].line_len(line_idx);
        let insert_col = if block_edit.pad_short_lines {
            self.visual_block_pad_line_to_column(line_idx, block_edit.insert_col);
            block_edit.insert_col
        } else if block_edit.append_at_each_line_end {
            line_len
        } else {
            block_edit.insert_col.min(line_len)
        };
        self.record_change(Change::insert(
            line_idx,
            insert_col,
            inserted_text.to_string(),
        ));
        self.buffers[self.current_buffer_idx].insert_str(line_idx, insert_col, inserted_text);
    }

    fn visual_block_pad_line_to_column(&mut self, line_idx: usize, target_col: usize) {
        let line_len = self.buffers[self.current_buffer_idx].line_len(line_idx);
        if line_len >= target_col {
            return;
        }
        let padding = " ".repeat(target_col - line_len);
        self.record_change(Change::insert(line_idx, line_len, padding.clone()));
        self.buffers[self.current_buffer_idx].insert_str(line_idx, line_len, &padding);
    }

    /// Vim's insert-mode `Ctrl+y` / `Ctrl+e`: insert the character that sits
    /// in the cursor's screen column on the line above / below, and return
    /// it. Matching by display width means the copied character is the one
    /// the eye sees under the cursor even past tabs or wide characters.
    /// Nothing happens when there is no such line or it ends before the
    /// column (Vim beeps). Inserted like a literal, so no auto pair fires.
    pub fn insert_char_from_adjacent_line(&mut self, above: bool) -> Option<char> {
        let source_line = if above {
            self.cursor.line.checked_sub(1)?
        } else {
            self.cursor.line + 1
        };
        let tab_width = self.get_effective_tab_width();
        let buffer = self.buffer();
        if source_line >= buffer.addressable_line_count() {
            return None;
        }
        let display_col: usize = buffer
            .line(self.cursor.line)?
            .chars()
            .take(self.cursor.col)
            .map(|ch| Self::display_char_width(ch, tab_width))
            .sum();
        let ch =
            Self::char_at_display_col(buffer.line(source_line)?.chars(), display_col, tab_width)?;
        self.insert_char(ch);
        Some(ch)
    }

    /// Insert a character at cursor position
    pub fn insert_char(&mut self, ch: char) {
        if self.reject_read_only_edit() {
            return;
        }
        if ch == '\n' && self.settings.editor.auto_indent {
            self.insert_newline_with_indent();
        } else if matches!(ch, '}' | ']' | ')') && self.settings.editor.auto_indent {
            self.insert_closing_bracket(ch);
        } else {
            // Standard character insertion
            self.record_change(Change::insert(
                self.cursor.line,
                self.cursor.col,
                ch.to_string(),
            ));

            if ch == '\n' {
                self.buffers[self.current_buffer_idx].insert_char(
                    self.cursor.line,
                    self.cursor.col,
                    '\n',
                );
                self.cursor.line += 1;
                self.cursor.col = 0;
            } else {
                self.buffers[self.current_buffer_idx].insert_char(
                    self.cursor.line,
                    self.cursor.col,
                    ch,
                );
                self.cursor.col += 1;
            }
            self.record_inserted_char(ch);
        }
        self.scroll_to_cursor();
    }

    /// Insert newline with smart indentation using tree-sitter when available
    fn insert_newline_with_indent(&mut self) {
        let tab_width = self.get_effective_tab_width();
        let language = self.syntax.language_name().map(|s| s.to_string());

        // Check if cursor is between matching brackets like {|} or [|] or (|)
        let between_brackets = self.is_cursor_between_brackets();

        // Try tree-sitter based indentation for supported languages
        if matches!(
            language.as_deref(),
            Some("javascript" | "typescript" | "tsx" | "css" | "json" | "toml" | "html")
        ) {
            if let Some((tree, source)) = self.syntax.get_tree_and_source() {
                if let Some(cursor_byte) = self
                    .syntax
                    .position_to_byte(self.cursor.line, self.cursor.col)
                {
                    let indent_spaces =
                        crate::indent::calculate_indent(tree, source, cursor_byte, tab_width);
                    let indent = " ".repeat(indent_spaces);

                    if between_brackets {
                        // Bracket expansion: insert two newlines
                        // First line: indented content line (where cursor goes)
                        // Second line: closing bracket at base indent
                        let base_indent =
                            self.buffers[self.current_buffer_idx].get_line_indent(self.cursor.line);
                        let insert_text = format!("\n{}\n{}", indent, base_indent);

                        self.record_change(Change::insert(
                            self.cursor.line,
                            self.cursor.col,
                            insert_text.clone(),
                        ));

                        self.buffers[self.current_buffer_idx].insert_str(
                            self.cursor.line,
                            self.cursor.col,
                            &insert_text,
                        );
                        self.record_inserted_text(&insert_text);

                        // Move cursor to the indented middle line
                        self.cursor.line += 1;
                        self.cursor.col = indent.len();
                    } else {
                        // Regular newline with indent
                        let insert_text = format!("\n{}", indent);
                        self.record_change(Change::insert(
                            self.cursor.line,
                            self.cursor.col,
                            insert_text.clone(),
                        ));

                        self.buffers[self.current_buffer_idx].insert_str(
                            self.cursor.line,
                            self.cursor.col,
                            &insert_text,
                        );
                        self.record_inserted_text(&insert_text);

                        self.cursor.line += 1;
                        self.cursor.col = indent.len();
                    }
                    return;
                }
            }
        }

        // Fallback to basic indentation
        self.insert_newline_basic_indent_with_expansion(between_brackets);
    }

    /// Check if cursor is positioned between matching brackets like {|} or [|] or (|)
    fn is_cursor_between_brackets(&self) -> bool {
        let buffer = &self.buffers[self.current_buffer_idx];
        let Some(line) = buffer.line(self.cursor.line) else {
            return false;
        };

        let chars: Vec<char> = line.chars().collect();
        let col = self.cursor.col;

        // Need at least one char before and one after cursor
        if col == 0 || col >= chars.len() {
            return false;
        }

        let char_before = chars[col - 1];
        let char_after = chars[col];

        matches!(
            (char_before, char_after),
            ('{', '}') | ('[', ']') | ('(', ')')
        )
    }

    /// Basic indentation fallback for non-tree-sitter languages
    fn insert_newline_basic_indent_with_expansion(&mut self, between_brackets: bool) {
        let buffer = &self.buffers[self.current_buffer_idx];
        let base_indent = buffer.get_line_indent(self.cursor.line);
        let ends_with_brace = buffer.line_ends_with(self.cursor.line, '{');
        let tab_width = self.get_effective_tab_width();

        // Calculate the full indent for the new line
        let mut indent = base_indent.clone();
        if ends_with_brace || between_brackets {
            // Add one level of indentation after { or between brackets
            indent.push_str(&" ".repeat(tab_width));
        }

        if between_brackets {
            // Bracket expansion: insert two newlines
            let insert_text = format!("\n{}\n{}", indent, base_indent);
            self.record_change(Change::insert(
                self.cursor.line,
                self.cursor.col,
                insert_text.clone(),
            ));

            self.buffers[self.current_buffer_idx].insert_str(
                self.cursor.line,
                self.cursor.col,
                &insert_text,
            );
            self.record_inserted_text(&insert_text);

            // Move cursor to the indented middle line
            self.cursor.line += 1;
            self.cursor.col = indent.len();
        } else {
            // Regular newline with indent
            let insert_text = format!("\n{}", indent);
            self.record_change(Change::insert(
                self.cursor.line,
                self.cursor.col,
                insert_text.clone(),
            ));

            self.buffers[self.current_buffer_idx].insert_str(
                self.cursor.line,
                self.cursor.col,
                &insert_text,
            );
            self.record_inserted_text(&insert_text);

            self.cursor.line += 1;
            self.cursor.col = indent.len();
        }
    }

    /// Insert closing bracket with smart auto-dedent
    ///
    /// Handles }, ], and ) characters with tree-sitter based dedent detection
    fn insert_closing_bracket(&mut self, bracket: char) {
        let tab_width = self.get_effective_tab_width();
        let language = self.syntax.language_name().map(|s| s.to_string());

        // Try tree-sitter based dedent for supported languages
        if matches!(
            language.as_deref(),
            Some("javascript" | "typescript" | "tsx" | "css" | "json" | "toml" | "html")
        ) {
            if let Some((tree, source)) = self.syntax.get_tree_and_source() {
                if let Some(cursor_byte) = self
                    .syntax
                    .position_to_byte(self.cursor.line, self.cursor.col)
                {
                    let dedent_amount = crate::indent::get_dedent_amount(
                        tree,
                        source,
                        cursor_byte,
                        bracket,
                        tab_width,
                    );

                    if dedent_amount > 0 && self.cursor.col >= dedent_amount {
                        let delete_start = self.cursor.col - dedent_amount;

                        // Record the deletion for undo
                        let deleted_text = " ".repeat(dedent_amount);
                        self.record_change(Change::delete(
                            self.cursor.line,
                            delete_start,
                            deleted_text,
                        ));

                        // Delete the indent
                        for _ in 0..dedent_amount {
                            self.cursor.col -= 1;
                            self.buffers[self.current_buffer_idx]
                                .delete_char(self.cursor.line, self.cursor.col);
                        }
                    }

                    // Insert the bracket
                    self.record_change(Change::insert(
                        self.cursor.line,
                        self.cursor.col,
                        bracket.to_string(),
                    ));
                    self.buffers[self.current_buffer_idx].insert_char(
                        self.cursor.line,
                        self.cursor.col,
                        bracket,
                    );
                    self.cursor.col += 1;
                    self.record_inserted_char(bracket);
                    return;
                }
            }
        }

        // Fallback to basic dedent logic (only for closing brace)
        if bracket == '}' {
            let should_dedent = self.should_dedent_for_brace();

            if should_dedent && self.cursor.col >= tab_width {
                // Delete one level of indent before inserting }
                let delete_start = self.cursor.col - tab_width;

                // Record the deletion for undo
                let deleted_text = " ".repeat(tab_width);
                self.record_change(Change::delete(self.cursor.line, delete_start, deleted_text));

                // Delete the indent
                for _ in 0..tab_width {
                    self.cursor.col -= 1;
                    self.buffers[self.current_buffer_idx]
                        .delete_char(self.cursor.line, self.cursor.col);
                }
            }
        }

        // Record and insert the bracket
        self.record_change(Change::insert(
            self.cursor.line,
            self.cursor.col,
            bracket.to_string(),
        ));
        self.buffers[self.current_buffer_idx].insert_char(
            self.cursor.line,
            self.cursor.col,
            bracket,
        );
        self.cursor.col += 1;
        self.record_inserted_char(bracket);
    }

    /// Check if cursor is preceded only by whitespace on current line
    fn should_dedent_for_brace(&self) -> bool {
        let buffer = &self.buffers[self.current_buffer_idx];
        let Some(line) = buffer.line(self.cursor.line) else {
            return false;
        };

        // Check if all characters before cursor are whitespace
        for (i, ch) in line.chars().enumerate() {
            if i >= self.cursor.col {
                break;
            }
            if ch != ' ' && ch != '\t' {
                return false;
            }
        }
        true
    }

    /// Delete character before cursor (backspace)
    pub fn delete_char_before(&mut self) {
        if self.cursor.col > 0 {
            self.cursor.col -= 1;
            // Record the deleted character for undo
            let deleted = self.buffers[self.current_buffer_idx]
                .get_char_str(self.cursor.line, self.cursor.col);
            self.record_change(Change::delete(self.cursor.line, self.cursor.col, deleted));
            self.buffers[self.current_buffer_idx].delete_char(self.cursor.line, self.cursor.col);
        } else if self.cursor.line > 0 {
            // Join with previous line
            let prev_line_len =
                self.buffers[self.current_buffer_idx].line_len(self.cursor.line - 1);
            self.cursor.line -= 1;
            self.cursor.col = prev_line_len;
            // Record the deleted newline for undo
            self.record_change(Change::delete(
                self.cursor.line,
                self.cursor.col,
                "\n".to_string(),
            ));
            // Delete the newline at end of previous line
            self.buffers[self.current_buffer_idx].delete_char(self.cursor.line, self.cursor.col);
        }
        self.scroll_to_cursor();
    }

    /// Delete the character under the insert-mode cursor, or the line break at
    /// the end of a line (`:h i_<Del>`). No register is written, unlike `x`.
    pub fn delete_char_under_insert_cursor(&mut self) {
        let (line, col) = (self.cursor.line, self.cursor.col);
        let buffer = &self.buffers[self.current_buffer_idx];
        let deleted = if col < buffer.line_len(line) {
            buffer.get_char_str(line, col)
        } else if line + 1 < buffer.addressable_line_count() {
            "\n".to_string()
        } else {
            return;
        };
        self.record_change(Change::delete(line, col, deleted));
        self.buffers[self.current_buffer_idx].delete_char(line, col);
    }

    /// Delete character at cursor (x in normal mode)
    pub fn delete_char_at(&mut self) {
        self.delete_chars_at(1, None);
    }

    /// Delete count characters at cursor (x with count)
    pub fn delete_chars_at(&mut self, count: usize, register: Option<char>) {
        let count = count.max(1);
        let line_len = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);
        if line_len == 0 || self.cursor.col >= line_len {
            return;
        }

        let start_col = self.cursor.col;
        let end_col = (start_col + count - 1).min(line_len.saturating_sub(1));
        let deleted = self.get_range_text(self.cursor.line, start_col, self.cursor.line, end_col);
        if deleted.is_empty() {
            return;
        }

        self.begin_change();
        self.record_change(Change::delete(self.cursor.line, start_col, deleted.clone()));
        self.buffers[self.current_buffer_idx].delete_range(
            self.cursor.line,
            start_col,
            self.cursor.line,
            end_col + 1,
        );
        self.cursor.col = start_col;
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.registers
            .delete(register, RegisterContent::Chars(deleted), true);
        self.clamp_cursor();
    }

    /// Delete character at cursor as part of an already-open undo group.
    pub fn delete_char_at_in_current_group(&mut self) {
        let line_len = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);
        if line_len > 0 {
            if let Some(ch) =
                self.buffers[self.current_buffer_idx].char_at(self.cursor.line, self.cursor.col)
            {
                self.record_change(Change::delete(
                    self.cursor.line,
                    self.cursor.col,
                    ch.to_string(),
                ));
                self.registers
                    .delete(None, RegisterContent::Chars(ch.to_string()), true);
            }
            self.buffers[self.current_buffer_idx].delete_char(self.cursor.line, self.cursor.col);
            self.clamp_cursor();
        }
    }

    /// Delete character before cursor in normal mode (X)
    pub fn delete_char_before_normal(&mut self) {
        self.delete_chars_before_normal(1, None);
    }

    /// Delete count characters before cursor in normal mode (X with count)
    pub fn delete_chars_before_normal(&mut self, count: usize, register: Option<char>) {
        if self.cursor.col == 0 {
            return;
        }

        let count = count.max(1);
        let end_col = self.cursor.col - 1;
        let start_col = self.cursor.col.saturating_sub(count);
        let deleted = self.get_range_text(self.cursor.line, start_col, self.cursor.line, end_col);
        if deleted.is_empty() {
            return;
        }

        self.begin_change();
        self.record_change(Change::delete(self.cursor.line, start_col, deleted.clone()));
        self.buffers[self.current_buffer_idx].delete_range(
            self.cursor.line,
            start_col,
            self.cursor.line,
            end_col + 1,
        );
        self.cursor.col = start_col;
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.registers
            .delete(register, RegisterContent::Chars(deleted), true);
    }

    /// Delete word before cursor (Ctrl+w in insert mode)
    /// Deletes backwards to the start of the current word
    pub fn delete_word_before(&mut self) {
        if self.cursor.col == 0 {
            // At start of line, join with previous line (like backspace)
            self.delete_char_before();
            return;
        }

        let Some(line) = self.buffer().line(self.cursor.line) else {
            return;
        };
        let chars: Vec<char> = line.chars().collect();
        let start_col = self.cursor.col;
        let mut col = start_col;

        // Skip whitespace backwards
        while col > 0
            && chars
                .get(col - 1)
                .map(|c| c.is_whitespace())
                .unwrap_or(false)
        {
            col -= 1;
        }

        // Skip word characters backwards (or non-whitespace non-word chars)
        if col > 0 {
            let is_word_char = chars
                .get(col - 1)
                .map(|c| c.is_alphanumeric() || *c == '_')
                .unwrap_or(false);
            if is_word_char {
                // Delete word characters
                while col > 0
                    && chars
                        .get(col - 1)
                        .map(|c| c.is_alphanumeric() || *c == '_')
                        .unwrap_or(false)
                {
                    col -= 1;
                }
            } else {
                // Delete non-word, non-whitespace characters
                while col > 0 {
                    let c = chars.get(col - 1);
                    if c.map(|c| c.is_whitespace() || c.is_alphanumeric() || *c == '_')
                        .unwrap_or(true)
                    {
                        break;
                    }
                    col -= 1;
                }
            }
        }

        // Delete from col to start_col
        if col < start_col {
            let deleted: String = chars[col..start_col].iter().collect();
            self.cursor.col = col;

            // Record for undo
            self.record_change(Change::delete(self.cursor.line, self.cursor.col, deleted));

            // Delete the characters
            for _ in 0..(start_col - col) {
                self.buffers[self.current_buffer_idx].delete_char(self.cursor.line, col);
            }
        }
    }

    /// Delete to start of line (Ctrl+u in insert mode)
    pub fn delete_to_line_start(&mut self) {
        if self.cursor.col == 0 {
            return;
        }

        let Some(line) = self.buffer().line(self.cursor.line) else {
            return;
        };
        let chars: Vec<char> = line.chars().collect();
        let deleted: String = chars[..self.cursor.col].iter().collect();
        let delete_col = self.cursor.col;

        // Record for undo
        self.record_change(Change::delete(self.cursor.line, 0, deleted));

        // Delete from start to cursor
        for _ in 0..delete_col {
            self.buffers[self.current_buffer_idx].delete_char(self.cursor.line, 0);
        }

        self.cursor.col = 0;
    }

    /// Open a new line below and enter insert mode
    pub fn open_line_below(&mut self) {
        let redo_cursor = (self.cursor.line, self.cursor.col);
        let line_len = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);

        // Calculate indent for new line
        let indent = if self.settings.editor.auto_indent {
            let buffer = &self.buffers[self.current_buffer_idx];
            let base_indent = buffer.get_line_indent(self.cursor.line);
            let ends_with_brace = buffer.line_ends_with(self.cursor.line, '{');
            let tab_width = self.get_effective_tab_width();

            let mut indent = base_indent;
            if ends_with_brace {
                indent.push_str(&" ".repeat(tab_width));
            }
            indent
        } else {
            String::new()
        };

        // Start undo group and record the insertion
        let insert_text = format!("\n{}", indent);
        self.begin_change();
        self.undo_stack
            .prefer_current_cursor_after(redo_cursor.0, redo_cursor.1);
        self.record_change(Change::insert(
            self.cursor.line,
            line_len,
            insert_text.clone(),
        ));

        self.buffers[self.current_buffer_idx].insert_str(self.cursor.line, line_len, &insert_text);
        self.cursor.line += 1;
        self.cursor.col = indent.len();
        self.last_insert_position = Some((self.cursor.line, self.cursor.col));
        self.mode = Mode::Insert;
        self.begin_insert_session();
        self.insert_session_open_line_indent = Some(indent);
        self.record_inserted_text(&insert_text);
        self.scroll_to_cursor();
    }

    /// Open a new line above and enter insert mode
    pub fn open_line_above(&mut self) {
        let redo_cursor = (self.cursor.line, self.cursor.col);
        // Calculate indent for new line (match current line's indent)
        let indent = if self.settings.editor.auto_indent {
            let buffer = &self.buffers[self.current_buffer_idx];
            buffer.get_line_indent(self.cursor.line)
        } else {
            String::new()
        };

        // Start undo group and record the insertion
        let insert_text = format!("{}\n", indent);
        self.begin_change();
        self.undo_stack
            .prefer_current_cursor_after(redo_cursor.0, redo_cursor.1);
        self.record_change(Change::insert(self.cursor.line, 0, insert_text.clone()));

        self.buffers[self.current_buffer_idx].insert_str(self.cursor.line, 0, &insert_text);
        // Cursor stays on same line number (which is now the new line with indent)
        self.cursor.col = indent.len();
        self.last_insert_position = Some((self.cursor.line, self.cursor.col));
        self.mode = Mode::Insert;
        self.begin_insert_session();
        self.insert_session_open_line_indent = Some(indent);
        self.record_inserted_text(&insert_text);
        self.scroll_to_cursor();
    }

    /// Set a status message
    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.set_message(MessageLevel::Info, msg);
    }

    /// Something worked only partly, e.g. a theme applied but not saved.
    pub fn set_warning(&mut self, msg: impl Into<String>) {
        self.set_message(MessageLevel::Warning, msg);
    }

    /// Something failed. Lead with what failed in plain words ("Couldn't
    /// open ..."); the command line adds the error color and glyph.
    pub fn set_error(&mut self, msg: impl Into<String>) {
        self.set_message(MessageLevel::Error, msg);
    }

    fn set_message(&mut self, level: MessageLevel, msg: impl Into<String>) {
        self.status_message = Some(msg.into());
        self.status_level = level;
        self.render_damage.mark_command_line();
    }

    /// Clear status message
    pub fn clear_status(&mut self) {
        self.status_message = None;
        self.render_damage.mark_command_line();
    }

    /// Enter command mode
    pub fn enter_command_mode(&mut self) {
        self.mode = Mode::Command;
        self.command_line.begin_prompt();
        self.render_damage.mark_command_line();
    }

    /// Enter command mode with prefilled input.
    pub fn enter_command_mode_with_input(&mut self, input: impl Into<String>) {
        self.mode = Mode::Command;
        self.command_line.begin_prompt_with_input(input);
        self.render_damage.mark_command_line();
    }

    /// Exit command mode back to normal
    pub fn exit_command_mode(&mut self) {
        self.mode = Mode::Normal;
        self.command_line.clear();
        self.render_damage.mark_full();
    }

    /// Go to a specific line number (1-indexed)
    pub fn goto_line(&mut self, line: usize) {
        let target = line.saturating_sub(1).min(
            self.buffers[self.current_buffer_idx]
                .len_lines()
                .saturating_sub(1),
        );
        self.cursor.line = target;
        self.cursor.col = 0;
        self.clamp_cursor();
        self.scroll_to_cursor();
    }

    /// Record current position in jump list (call before jumping)
    pub fn record_jump(&mut self) {
        self.record_jump_at(self.cursor.line, self.cursor.col);
    }

    /// Record a jump from `line`/`col` in the current buffer, for motions
    /// that only count as a jump once they have moved the cursor.
    fn record_jump_at(&mut self, line: usize, col: usize) {
        let path = self.buffer().path.clone();
        // Save the position as "previous jump position" for '' command
        self.previous_jump_position = Some((path.clone(), line, col));
        self.jump_list.record(path, line, col);
    }

    /// Go back in the jump list (Ctrl+o). A count goes back that many entries;
    /// if the count exceeds the list, the cursor stays put (:h CTRL-O).
    pub fn jump_back(&mut self, count: usize) -> bool {
        let count = count.max(1);
        let current_path = self.buffer().path.clone();
        let current_line = self.cursor.line;
        let current_col = self.cursor.col;

        if !self
            .jump_list
            .can_go_back(current_path.clone(), current_line, current_col, count)
        {
            return false;
        }

        let Some(loc) =
            self.jump_list
                .go_back_steps(current_path, current_line, current_col, count)
        else {
            return false;
        };
        self.jump_to_list_location(loc)
    }

    /// Go forward in the jump list (Ctrl+i). Same count rules as jump_back.
    pub fn jump_forward(&mut self, count: usize) -> bool {
        let count = count.max(1);

        if !self.jump_list.can_go_forward(count) {
            return false;
        }

        let Some(loc) = self.jump_list.go_forward_steps(count) else {
            return false;
        };
        self.jump_to_list_location(loc)
    }

    fn jump_to_list_location(&mut self, loc: JumpLocation) -> bool {
        if loc.path != self.buffer().path {
            if let Some(path) = loc.path {
                if self.open_file(path).is_err() {
                    return false;
                }
            }
        }
        self.cursor.line = loc.line;
        self.cursor.col = loc.col;
        self.clamp_cursor();
        self.scroll_to_cursor();
        true
    }

    /// Jump to the line of the previous position ('' command).
    pub fn jump_to_previous_position_line(&mut self) -> bool {
        self.jump_to_previous_position(false)
    }

    /// Jump to the exact previous position (`` command).
    pub fn jump_to_previous_position_exact(&mut self) -> bool {
        self.jump_to_previous_position(true)
    }

    /// Jump to previous position and toggle back on repeated use.
    fn jump_to_previous_position(&mut self, exact: bool) -> bool {
        if let Some((prev_path, prev_line, prev_col)) = self.previous_jump_position.take() {
            // Save current position so we can toggle back
            let current_path = self.buffer().path.clone();
            let current_line = self.cursor.line;
            let current_col = self.cursor.col;
            self.previous_jump_position = Some((current_path.clone(), current_line, current_col));

            // Check if we need to switch files
            if prev_path != current_path {
                if let Some(path) = prev_path {
                    if self.open_file(path).is_err() {
                        return false;
                    }
                }
            }

            self.cursor.line = prev_line;
            self.cursor.col = if exact {
                prev_col
            } else {
                self.find_first_non_blank(self.cursor.line)
            };
            self.clamp_cursor();
            self.scroll_to_cursor();
            true
        } else {
            false
        }
    }

    /// Go to older change position (g;)
    pub fn change_list_older(&mut self) -> bool {
        if let Some(loc) = self.change_list.go_older().cloned() {
            self.cursor.line = loc.line;
            self.cursor.col = loc.col;
            self.clamp_cursor();
            self.scroll_to_cursor();
            true
        } else {
            false
        }
    }

    /// Go to newer change position (g,)
    pub fn change_list_newer(&mut self) -> bool {
        if let Some(loc) = self.change_list.go_newer().cloned() {
            self.cursor.line = loc.line;
            self.cursor.col = loc.col;
            self.clamp_cursor();
            self.scroll_to_cursor();
            true
        } else {
            false
        }
    }

    /// Jump to the line of the last change ('. command).
    pub fn jump_to_last_change_line(&mut self) -> bool {
        self.jump_to_last_change(false)
    }

    /// Jump to the exact position of the last change (`. command).
    pub fn jump_to_last_change_exact(&mut self) -> bool {
        self.jump_to_last_change(true)
    }

    fn jump_to_last_change(&mut self, exact: bool) -> bool {
        if let Some(loc) = self.change_list.latest().cloned() {
            self.cursor.line = loc.line;
            self.cursor.col = if exact {
                loc.col
            } else {
                self.find_first_non_blank(loc.line)
            };
            self.clamp_cursor();
            self.scroll_to_cursor();
            true
        } else {
            false
        }
    }

    /// Jump to the line of the last insert ('^ command).
    pub fn jump_to_last_insert_line(&mut self) -> bool {
        self.jump_to_last_insert(false)
    }

    /// Jump to the exact position of the last insert (`^ command).
    pub fn jump_to_last_insert_exact(&mut self) -> bool {
        self.jump_to_last_insert(true)
    }

    fn jump_to_last_insert(&mut self, exact: bool) -> bool {
        if let Some((line, col)) = self.last_insert_position {
            self.cursor.line = line;
            self.cursor.col = if exact {
                col
            } else {
                self.find_first_non_blank(line)
            };
            self.clamp_cursor();
            self.scroll_to_cursor();
            true
        } else {
            false
        }
    }

    /// `'[` `']` `'<` `'>` and their backtick forms. The change marks
    /// bracket the last changed or yanked text and default to the whole
    /// buffer, as Vim sets them when a file is read; the visual marks are
    /// the last selection in buffer order. Returns false when unset.
    pub fn jump_to_special_mark(&mut self, mark: char, exact: bool) -> bool {
        let last_line = self.buffer().addressable_line_count().saturating_sub(1);
        let (start, end) = match mark {
            '[' | ']' => self
                .undo_stack
                .op_marks()
                .unwrap_or(((0, 0), (last_line, 0))),
            '<' | '>' => match &self.last_visual_selection {
                Some(selection) => selection.bounds(),
                None => return false,
            },
            _ => return false,
        };
        let (line, col) = if matches!(mark, '[' | '<') {
            start
        } else {
            end
        };
        self.cursor.line = line.min(last_line);
        self.cursor.col = if exact {
            col
        } else {
            self.find_first_non_blank(self.cursor.line)
        };
        self.clamp_cursor();
        self.scroll_to_cursor();
        true
    }

    /// Begin an undo group and record change position
    /// This should be called before making changes to the buffer
    pub fn begin_change(&mut self) {
        let line = self.cursor.line;
        let col = self.cursor.col;
        let new_group = self.undo_stack.begin_undo_group(line, col);
        if new_group {
            // Record to change list when starting a new undo group
            self.change_list.record(line, col);
        }
    }

    /// Record a change that is about to be applied to the current buffer.
    /// An empty buffer has no line terminator for new text to go in front
    /// of, so text typed into it would be saved without a final newline
    /// (#294). Give it its one empty line first and fold that newline into
    /// the recorded change, so undo still returns to the empty buffer.
    pub fn record_change(&mut self, mut change: Change) {
        let buffer = &mut self.buffers[self.current_buffer_idx];
        if buffer.is_empty()
            && !buffer.is_read_only()
            && change.old_text.is_empty()
            && !change.new_text.is_empty()
        {
            buffer.insert_char(0, 0, '\n');
            // Text recorded at the start of the line lands in front of the
            // new terminator; any later position lands behind it.
            if (change.start_line, change.start_col) == (0, 0) {
                change.new_text.push('\n');
            } else {
                change.new_text.insert(0, '\n');
            }
            change.start_line = 0;
            change.start_col = 0;
        }
        self.undo_stack.record_change(change);
    }

    /// Reload the current file
    pub fn reload(&mut self) -> anyhow::Result<()> {
        if let Some(path) = self.buffers[self.current_buffer_idx].path.clone() {
            self.buffers[self.current_buffer_idx] = Buffer::from_file(path)?;
            self.cursor = Cursor::default();
            self.viewport_offset = 0;
            self.h_offset = 0;
            self.reset_current_undo_stack();
            self.parse_current_buffer();
            self.set_status("File reloaded");
            Ok(())
        } else {
            anyhow::bail!("No file to reload")
        }
    }

    /// Check for external changes to open buffers and reload if safe
    /// Returns a status message if any action was taken
    pub fn check_and_reload_external_changes(&mut self) -> Option<String> {
        let mut reloaded = Vec::new();
        let mut warnings = Vec::new();

        let mut reloaded_indices = Vec::new();
        for i in 0..self.buffers.len() {
            if self.buffers[i].has_external_changes() {
                if let Some(path) = &self.buffers[i].path {
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("file")
                        .to_string();

                    if !self.buffers[i].dirty {
                        // Buffer is clean, safe to auto-reload
                        if self.buffers[i].reload().is_ok() {
                            reloaded_indices.push(i);
                            reloaded.push(name);
                        }
                    } else {
                        // Buffer has unsaved changes, warn user
                        warnings.push(name);
                    }
                }
            }
        }

        for idx in reloaded_indices {
            self.reset_undo_stack_for_buffer(idx);
        }

        // Re-parse current buffer if it was reloaded
        if !reloaded.is_empty() {
            self.parse_current_buffer();
        }

        // Build status message
        if !reloaded.is_empty() && !warnings.is_empty() {
            Some(format!(
                "Reloaded: {}. Warning: {} changed externally (unsaved)",
                reloaded.join(", "),
                warnings.join(", ")
            ))
        } else if !reloaded.is_empty() {
            Some(format!("Reloaded: {}", reloaded.join(", ")))
        } else if !warnings.is_empty() {
            Some(format!(
                "Warning: {} changed externally (unsaved changes)",
                warnings.join(", ")
            ))
        } else {
            None
        }
    }

    /// Check if buffer has unsaved changes
    pub fn has_unsaved_changes(&self) -> bool {
        self.buffers[self.current_buffer_idx].dirty
    }

    /// Check if any buffer has unsaved changes
    pub fn has_any_unsaved_changes(&self) -> bool {
        self.buffers.iter().any(|b| b.dirty)
    }

    /// Get list of buffers with unsaved changes (for error messages)
    pub fn unsaved_buffer_names(&self) -> Vec<String> {
        self.buffers
            .iter()
            .filter(|b| b.dirty)
            .map(|b| b.display_name())
            .collect()
    }

    /// Vim's last-window rule (`check_changed_any`): exiting needs every
    /// buffer accounted for. When another buffer still has unsaved changes,
    /// drop the current one (the caller has saved it or chosen to discard
    /// it) and show the first modified buffer instead; returns its name.
    /// None means nothing else is modified and exiting is fine.
    pub fn show_first_other_modified_buffer(&mut self) -> Option<String> {
        let current = self.current_buffer_idx;
        let another_is_modified = self
            .buffers
            .iter()
            .enumerate()
            .any(|(idx, buffer)| idx != current && buffer.dirty);
        if !another_is_modified {
            return None;
        }
        self.close_current_buffer();
        let idx = self.buffers.iter().position(|buffer| buffer.dirty)?;
        self.switch_to_buffer(idx);
        Some(self.buffers[idx].display_name())
    }

    /// Undo the last change
    pub fn undo(&mut self) {
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        if let Some(entry) = self.undo_stack.pop_undo() {
            // Apply changes in reverse order
            for change in entry.changes.iter().rev() {
                // To undo: we need the inverse operation
                // If it was an insert (old_text empty, new_text has content), we delete new_text
                // If it was a delete (old_text has content, new_text empty), we insert old_text
                self.buffers[self.current_buffer_idx].apply_change(
                    change.start_line,
                    change.start_col,
                    &change.new_text, // Remove what was inserted
                    &change.old_text, // Restore what was deleted
                );
            }

            // '[ and '] bracket the restored lines at column zero, like Vim.
            let (first, last) = entry.touched_lines(true);
            self.undo_stack.set_op_marks((first, 0), (last, 0));

            // Restore cursor position
            self.cursor.line = entry.cursor_before.0;
            self.cursor.col = entry.cursor_before.1;
            self.clamp_cursor();
            self.scroll_to_cursor();

            let count = self.undo_stack.undo_count();
            self.set_status(format!("Undo: {} change(s) remaining", count));
        } else {
            self.set_status("Already at oldest change");
        }
    }

    /// Redo the last undone change
    pub fn redo(&mut self) {
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        if let Some(entry) = self.undo_stack.pop_redo() {
            // Apply changes in forward order
            for change in entry.changes.iter() {
                // To redo: apply the original change
                self.buffers[self.current_buffer_idx].apply_change(
                    change.start_line,
                    change.start_col,
                    &change.old_text, // Remove old text
                    &change.new_text, // Insert new text
                );
            }

            let (first, last) = entry.touched_lines(false);
            self.undo_stack.set_op_marks((first, 0), (last, 0));

            // Restore cursor position
            self.cursor.line = entry.cursor_after.0;
            self.cursor.col = entry.cursor_after.1;
            self.clamp_cursor();
            self.scroll_to_cursor();

            let count = self.undo_stack.redo_count();
            self.set_status(format!("Redo: {} change(s) remaining", count));
        } else {
            self.set_status("Already at newest change");
        }
    }

    /// Enter search mode (forward search)
    pub fn enter_search_forward(&mut self) {
        self.mode = Mode::Search;
        self.search.start(SearchDirection::Forward);
        self.record_search_origin();
        self.render_damage.mark_full();
    }

    /// Enter search mode (backward search)
    pub fn enter_search_backward(&mut self) {
        self.mode = Mode::Search;
        self.search.start(SearchDirection::Backward);
        self.record_search_origin();
        self.render_damage.mark_full();
    }

    fn record_search_origin(&mut self) {
        self.search.origin = Some(SearchOrigin {
            line: self.cursor.line,
            col: self.cursor.col,
            viewport_offset: self.viewport_offset,
            h_offset: self.h_offset,
        });
    }

    /// Put the cursor and view back where the search prompt opened.
    fn restore_search_origin(&mut self) {
        if let Some(origin) = self.search.origin {
            self.cursor.line = origin.line;
            self.cursor.col = origin.col;
            self.viewport_offset = origin.viewport_offset;
            self.h_offset = origin.h_offset;
        }
    }

    /// Exit search mode without executing (Esc / Ctrl+c), restoring the
    /// position the prompt opened from like Vim's incsearch cancel.
    pub fn exit_search_mode(&mut self) {
        self.mode = Mode::Normal;
        self.restore_search_origin();
        self.search.clear();
        self.search_matches.clear();
        self.render_damage.mark_full();
    }

    /// Clear search highlights (called on non-search movement)
    pub fn clear_search_highlights(&mut self) {
        // The counter shares the highlight lifecycle, and matches can all be
        // off-screen (empty visible list) while the counter is still shown.
        let had_stats = self.search.match_stats.take().is_some();
        if !self.search_matches.is_empty() || had_stats {
            self.search_matches.clear();
            self.render_damage.mark_full();
        }
    }

    /// Update incremental search matches based on current search input.
    /// Search navigation still scans the whole buffer, but highlight storage
    /// is limited to visible rows so rendering stays bounded.
    pub fn update_incremental_search(&mut self) {
        let pattern = self.search.input.clone();
        // Vim keeps two positions while the prompt is open: where it opened
        // (`origin`, what Esc returns to) and where the pattern is evaluated
        // from. Emptying the pattern drops a step, so the next search starts
        // from the origin again.
        if pattern.is_empty() {
            self.search.step_start = None;
            self.restore_search_origin();
            self.search_matches.clear();
            self.render_damage.mark_full();
            return;
        }
        // Evaluate the whole pattern from the search start every keystroke:
        // the origin, or the start a `Ctrl+g` / `Ctrl+t` step set. When the
        // pattern stops matching, the cursor goes back to that start. The
        // origin is left intact, so Esc still returns to where the prompt
        // opened.
        let inclusive = self.move_to_search_start();

        let found = self.find_search_target(&pattern, self.search.direction, true, inclusive);
        if let Some((line, col, _)) = found {
            self.cursor.line = line;
            self.cursor.col = col;
        }
        if found.is_some() || self.search.step_start.is_some() {
            self.scroll_to_cursor();
        }

        self.refresh_visible_search_matches(&pattern);
        self.render_damage.mark_full();
    }

    /// Put the cursor on the prompt's search start: the step start when a
    /// step set one, otherwise the origin. Returns whether a match starting
    /// exactly there counts.
    fn move_to_search_start(&mut self) -> bool {
        match self.search.step_start {
            Some(start) => {
                self.cursor.line = start.line;
                self.cursor.col = start.col;
                start.inclusive
            }
            None => {
                self.restore_search_origin();
                false
            }
        }
    }

    /// Step to the next or previous match of the prompt's pattern without
    /// closing the prompt (`Ctrl+g` / `Ctrl+t` there, as in Vim). The step is
    /// taken from the cursor, so repeated presses walk the matches, and it
    /// moves the search start that typing and Enter evaluate from. The
    /// origin stays put, so Esc still returns to where the prompt opened.
    pub fn search_prompt_step(&mut self, direction: SearchDirection) {
        let pattern = self.search.input.clone();
        if pattern.is_empty() {
            return;
        }
        let left = (self.cursor.line, self.cursor.col);
        if self.do_search(&pattern, direction, true, false) {
            let landed = (self.cursor.line, self.cursor.col);
            let wrapped = direction == SearchDirection::Forward && landed < left;
            // Vim's rule (`may_do_command_line_next_incsearch`): a step the
            // same way as the prompt that did not wrap starts the search from
            // the match it left, so an exclusive search finds the stepped
            // match again. Any other step starts from the new match itself.
            // Vim writes that second case as one position before (`/`) or
            // after (`?`) the match with an exclusive search. The inclusive
            // form is used instead because a backward search here only
            // accepts a match that ends at or before the cursor, and because
            // Vim's "one before" cannot go before the first character of the
            // buffer, which makes `/foo`, Ctrl+t, Enter skip a match at the
            // very start of the file.
            self.search.step_start = Some(if direction == self.search.direction && !wrapped {
                SearchStepStart {
                    line: left.0,
                    col: left.1,
                    inclusive: false,
                }
            } else {
                SearchStepStart {
                    line: landed.0,
                    col: landed.1,
                    inclusive: true,
                }
            });
        }
        self.refresh_visible_search_matches(&pattern);
    }

    /// Execute the current search
    pub fn execute_search(&mut self) {
        self.render_damage.mark_full();
        let direction = self.search.direction;
        if let Some(pattern) = self.search.execute() {
            self.mode = Mode::Normal;
            // The final search runs from the same search start as the
            // incremental preview (the origin, or where a `Ctrl+g` / `Ctrl+t`
            // step set it): the match the user saw is the match they get, and
            // a failed pattern leaves the cursor on that start.
            self.restore_search_origin();
            let (origin_line, origin_col) = (self.cursor.line, self.cursor.col);
            let stepped = self.search.step_start.is_some();
            let inclusive = self.move_to_search_start();
            let found = self.do_search(&pattern, direction, true, inclusive);
            // Search is a jump motion (:h jump-motions): record the origin so
            // Ctrl+o returns to where the search started. A plain search that
            // finds nothing does not move, so it records no jump, but a step
            // already moved away from the origin, so Vim records it anyway.
            if found || stepped {
                self.record_jump_at(origin_line, origin_col);
            }
            if found {
                self.refresh_visible_search_matches(&pattern);
                self.update_search_match_stats(&pattern);
            } else {
                if stepped {
                    self.scroll_to_cursor();
                }
                self.search_matches.clear();
                self.search.match_stats = None;
                self.set_status(format!("Pattern not found: {}", pattern));
            }
        } else {
            self.mode = Mode::Normal;
            self.set_status("No previous search pattern");
        }
        self.search.origin = None;
        self.search.step_start = None;
    }

    /// Search for next occurrence (n)
    pub fn search_next(&mut self, count: usize) {
        let direction = self.search.last_direction;
        self.repeat_search(direction, count);
    }

    /// Search for previous occurrence (N)
    pub fn search_prev(&mut self, count: usize) {
        let direction = match self.search.last_direction {
            SearchDirection::Forward => SearchDirection::Backward,
            SearchDirection::Backward => SearchDirection::Forward,
        };
        self.repeat_search(direction, count);
    }

    /// Shared n/N body: `count` search hops, recorded as at most one jump.
    fn repeat_search(&mut self, direction: SearchDirection, count: usize) {
        self.render_damage.mark_full();
        if let Some(pattern) = self.search.last_pattern.clone() {
            let origin = (self.cursor.line, self.cursor.col);
            let mut found = true;
            for _ in 0..count.max(1) {
                if !self.do_search(&pattern, direction, true, false) {
                    found = false;
                    break;
                }
            }
            // `n` and `N` are jump motions only when they move the cursor:
            // a failed search must leave the jump list alone.
            if (self.cursor.line, self.cursor.col) != origin {
                self.record_jump_at(origin.0, origin.1);
            }
            if found {
                self.refresh_visible_search_matches(&pattern);
                self.update_search_match_stats(&pattern);
            } else {
                self.search_matches.clear();
                self.search.match_stats = None;
                self.set_status(format!("Pattern not found: {}", pattern));
            }
        } else {
            self.set_status("No previous search pattern");
        }
    }

    /// Parse a search pattern and apply `ignorecase` and `smartcase` to it,
    /// so the jump, the highlights and the counter match the same text.
    fn search_pattern<'a>(&self, pattern: &'a str) -> SearchPattern<'a> {
        // While the prompt is open the pattern is the one being typed, not
        // the one `*` or `#` stored.
        let typed = self.mode == Mode::Search || !self.search.no_smartcase;
        self.with_search_case(SearchPattern::parse(pattern), typed)
    }

    /// `ignorecase` makes a pattern match any case. `smartcase` takes that
    /// back for a typed pattern that has an uppercase letter.
    fn with_search_case<'a>(&self, pattern: SearchPattern<'a>, typed: bool) -> SearchPattern<'a> {
        let settings = &self.settings.editor;
        let match_case = settings.smart_case && typed && pattern.has_uppercase();
        pattern.ignoring_case(settings.ignore_case && !match_case)
    }

    /// Recompute the `[current/total]` statusline counter after a search jump.
    /// Event-driven only (/, ?, n, N, *, #) — never called from render, and
    /// skipped in large-file mode so search stays a single buffer pass there.
    fn update_search_match_stats(&mut self, pattern: &str) {
        self.search.match_stats = None;
        let pattern = self.search_pattern(pattern);
        if pattern.is_empty() || self.current_buffer_large_file_mode_active() {
            return;
        }

        let mut total = 0usize;
        let mut current = None;
        let total_lines = self.buffers[self.current_buffer_idx].len_lines();
        for line_idx in 0..total_lines {
            let Some(line) = self.buffers[self.current_buffer_idx].line(line_idx) else {
                continue;
            };
            let line_str: String = line.chars().collect();
            let mut search_from = 0;
            while let Some(match_byte_start) = pattern.find(&line_str, search_from) {
                total += 1;
                // Byte→char conversion only matters on the cursor's line.
                if line_idx == self.cursor.line
                    && Self::byte_to_char_idx(&line_str, match_byte_start) == self.cursor.col
                {
                    current = Some(total);
                }
                search_from = pattern.match_end(&line_str, match_byte_start);
            }
        }

        // The cursor sits on a match start after every search jump; if it
        // doesn't, the count would mislead, so show nothing.
        if let Some(current) = current {
            self.search.match_stats = Some((current, total));
        }
    }

    /// Update search matches from a pattern string (used for n/N/*/#)
    fn update_search_matches_from_pattern(&mut self, pattern: &str) {
        self.search_matches.clear();
        self.render_damage.mark_full();

        let pattern = self.search_pattern(pattern);
        if pattern.is_empty() {
            return;
        }

        let total_lines = self.buffers[self.current_buffer_idx].len_lines();
        if total_lines == 0 {
            return;
        }

        let pattern_len = pattern.text.chars().count();

        // Find all matches in the buffer
        for line_idx in 0..total_lines {
            if let Some(line) = self.buffers[self.current_buffer_idx].line(line_idx) {
                let line_str: String = line.chars().collect();

                // Find all occurrences in this line
                let mut search_from = 0;
                while search_from < line_str.len() {
                    if let Some(match_byte_start) = pattern.find(&line_str, search_from) {
                        let match_byte_end = pattern.match_end(&line_str, match_byte_start);

                        // Convert byte positions to char positions
                        let start_col = Self::byte_to_char_idx(&line_str, match_byte_start);
                        let end_col = start_col + pattern_len;

                        self.search_matches.push((line_idx, start_col, end_col));

                        // Move past this match to find more
                        search_from = match_byte_end;
                    } else {
                        break;
                    }
                }
            }
        }
    }

    fn refresh_visible_search_matches(&mut self, pattern: &str) {
        self.search_matches.clear();
        self.render_damage.mark_full();

        let pattern = self.search_pattern(pattern);
        if pattern.is_empty() {
            return;
        }

        let total_lines = self.buffers[self.current_buffer_idx].len_lines();
        if total_lines == 0 {
            return;
        }

        let (viewport_offset, visible_rows) = self.visible_text_region();
        let end_line = viewport_offset
            .saturating_add(visible_rows)
            .min(total_lines);
        let pattern_len = pattern.text.chars().count();

        'lines: for line_idx in viewport_offset..end_line {
            if let Some(line) = self.buffers[self.current_buffer_idx].line(line_idx) {
                let line_str: String = line.chars().collect();
                let mut search_from = 0;

                while search_from < line_str.len() {
                    if let Some(match_byte_start) = pattern.find(&line_str, search_from) {
                        let match_byte_end = pattern.match_end(&line_str, match_byte_start);
                        let start_col = Self::byte_to_char_idx(&line_str, match_byte_start);
                        let end_col = start_col + pattern_len;

                        self.search_matches.push((line_idx, start_col, end_col));
                        if self.search_matches.len() >= MAX_VISIBLE_SEARCH_MATCHES {
                            break 'lines;
                        }

                        search_from = match_byte_end;
                    } else {
                        break;
                    }
                }
            }
        }
    }

    pub fn refresh_visible_search_matches_for_last_pattern(&mut self) {
        if self.search_matches.is_empty() {
            return;
        }

        if let Some(pattern) = self.search.last_pattern.clone() {
            self.refresh_visible_search_matches(&pattern);
        }
    }

    /// Search for word under cursor forward (*)
    pub fn search_word_forward(&mut self) {
        self.search_word_under_cursor(SearchDirection::Forward, true);
    }

    /// Search for word under cursor backward (#)
    pub fn search_word_backward(&mut self) {
        self.search_word_under_cursor(SearchDirection::Backward, true);
    }

    /// g*: like `*` but the match may sit inside a longer word.
    pub fn search_word_forward_anywhere(&mut self) {
        self.search_word_under_cursor(SearchDirection::Forward, false);
    }

    /// g#: like `#` but the match may sit inside a longer word.
    pub fn search_word_backward_anywhere(&mut self) {
        self.search_word_under_cursor(SearchDirection::Backward, false);
    }

    /// Shared `*`/`#`/`g*`/`g#` body. Like Vim, the recorded pattern is
    /// `\<word\>` for the whole-word forms and the bare word for the `g`
    /// forms, and it goes into the search history, so `n`, `gn`, and `/`
    /// followed by Up all see the same pattern.
    fn search_word_under_cursor(&mut self, direction: SearchDirection, whole_word: bool) {
        self.render_damage.mark_full();
        let Some(word) = self.get_word_under_cursor() else {
            self.set_status("No word under cursor");
            return;
        };
        let pattern = if whole_word {
            SearchPattern::whole_word(&word)
        } else {
            word
        };
        self.search.record_history(pattern.clone());
        self.search.last_pattern = Some(pattern.clone());
        self.search.last_direction = direction;
        self.search.no_smartcase = true;
        let (origin_line, origin_col) = (self.cursor.line, self.cursor.col);
        if self.do_search(&pattern, direction, true, false) {
            // `*` and `#` are jump motions too, like `n` and `/`.
            self.record_jump_at(origin_line, origin_col);
            self.refresh_visible_search_matches(&pattern);
            self.update_search_match_stats(&pattern);
        } else {
            self.search_matches.clear();
            self.search.match_stats = None;
            self.set_status(format!("Pattern not found: {}", pattern));
        }
    }

    /// `{Visual}*` / `{Visual}#` (`:h v_star-default`). Neovim's default
    /// mapping stores the selection as a `\V` (literal) pattern in the
    /// search register and history without touching any other register,
    /// then types `<Esc>{count}n`. So the text matches literally, also
    /// inside longer words, and `n` / `N` keep using it. The text is stored
    /// behind `\V` so a selection such as `\<foo\>` is not read as the
    /// whole-word `foo`.
    ///
    /// Forward, `n` starts from the cursor end of the selection. Backward,
    /// Neovim adds one to the count when the cursor is not at the start of
    /// the selection so the selection itself is skipped; starting from the
    /// selection start gives the same match.
    pub fn search_visual_selection(&mut self, direction: SearchDirection, count: usize) {
        let (start_line, start_col, end_line, end_col) = self.get_visual_range();
        let text: Option<String> = if start_line != end_line {
            None
        } else if self.mode == Mode::VisualLine {
            self.buffer().line(start_line).map(|line| {
                line.chars()
                    .filter(|ch| !matches!(ch, '\n' | '\r'))
                    .collect()
            })
        } else {
            Some(self.get_range_text(start_line, start_col, end_line, end_col))
        };
        self.exit_visual_mode();
        self.render_damage.mark_full();
        let text = match text {
            // Search matches within one line, so a selection spanning lines
            // (Neovim joins them with `\n`) cannot be searched yet.
            None => {
                self.set_status("Searching for a multi-line selection is not supported");
                return;
            }
            // On an empty line the selection is just the line break, which
            // Neovim treats as no text at all.
            Some(text) if text.trim_end_matches(['\n', '\r']).is_empty() => {
                self.set_status("E348: No string under cursor");
                return;
            }
            Some(text) => text,
        };
        let pattern = SearchPattern::literal(&text);
        self.search.record_history(pattern.clone());
        self.search.last_pattern = Some(pattern);
        self.search.last_direction = direction;
        self.search.no_smartcase = false;
        if direction == SearchDirection::Backward {
            self.cursor.line = start_line;
            self.cursor.col = start_col;
        }
        self.search_next(count);
    }

    /// Search forward for the last pattern and select the match (gn).
    pub fn search_select_next(&mut self, count: usize) {
        self.search_select_match(SearchDirection::Forward, count);
    }

    /// Search backward for the last pattern and select the match (gN).
    pub fn search_select_prev(&mut self, count: usize) {
        self.search_select_match(SearchDirection::Backward, count);
    }

    fn search_select_match(&mut self, direction: SearchDirection, count: usize) {
        let Some(pattern) = self.search.last_pattern.clone() else {
            self.set_status("No previous search pattern");
            return;
        };

        self.update_search_matches_from_pattern(&pattern);

        let Some((line, start_col, end_col)) =
            self.search_match_from_cursor(direction, count.max(1))
        else {
            self.set_status(format!("Pattern not found: {}", pattern));
            return;
        };

        self.record_jump();
        self.mode = Mode::Visual;
        let last_col = end_col.saturating_sub(1).max(start_col);
        match direction {
            // gn anchors at the match start and puts the cursor on its end;
            // gN mirrors that (cursor on the start, anchored at the end).
            SearchDirection::Forward => {
                self.visual = VisualSelection::new(line, start_col);
                self.cursor.col = last_col;
            }
            SearchDirection::Backward => {
                self.visual = VisualSelection::new(line, last_col);
                self.cursor.col = start_col;
            }
        }
        self.cursor.line = line;
        self.scroll_to_cursor();
    }

    fn search_match_from_cursor(
        &self,
        direction: SearchDirection,
        count: usize,
    ) -> Option<(usize, usize, usize)> {
        if self.search_matches.is_empty() {
            return None;
        }

        let cursor_line = self.cursor.line;
        let cursor_col = self.cursor.col;
        let mut ordered = Vec::with_capacity(self.search_matches.len());

        match direction {
            SearchDirection::Forward => {
                ordered.extend(
                    self.search_matches
                        .iter()
                        .copied()
                        .filter(|(line, _, end_col)| {
                            *line > cursor_line || (*line == cursor_line && *end_col > cursor_col)
                        }),
                );
                ordered.extend(
                    self.search_matches
                        .iter()
                        .copied()
                        .filter(|(line, _, end_col)| {
                            !(*line > cursor_line
                                || (*line == cursor_line && *end_col > cursor_col))
                        }),
                );
            }
            SearchDirection::Backward => {
                ordered.extend(self.search_matches.iter().rev().copied().filter(
                    |(line, start_col, _)| {
                        *line < cursor_line || (*line == cursor_line && *start_col <= cursor_col)
                    },
                ));
                ordered.extend(self.search_matches.iter().rev().copied().filter(
                    |(line, start_col, _)| {
                        !(*line < cursor_line || (*line == cursor_line && *start_col <= cursor_col))
                    },
                ));
            }
        }

        ordered.get((count - 1) % ordered.len()).copied()
    }

    /// Get the word under the cursor
    pub fn get_word_under_cursor(&self) -> Option<String> {
        let (start, end) = self.word_range_under_cursor()?;
        let line = self.buffers[self.current_buffer_idx].line(self.cursor.line)?;
        Some(line.chars().skip(start).take(end - start).collect())
    }

    /// First column and the column after the last of the word under the cursor.
    pub fn word_range_under_cursor(&self) -> Option<(usize, usize)> {
        let line = self.buffers[self.current_buffer_idx].line(self.cursor.line)?;
        let col = self.cursor.col;

        // Check if cursor is on a word character
        let chars: Vec<char> = line.chars().collect();
        if col >= chars.len() {
            return None;
        }
        if !Self::is_word_char(chars[col]) {
            return None;
        }

        // Find word start (go backward)
        let mut start = col;
        while start > 0 && Self::is_word_char(chars[start - 1]) {
            start -= 1;
        }

        // Find word end (go forward)
        let mut end = col;
        while end < chars.len() && Self::is_word_char(chars[end]) {
            end += 1;
        }

        Some((start, end))
    }

    /// Resolve a path-like token under the cursor for `gf`.
    pub fn file_path_under_cursor(&self) -> Option<std::path::PathBuf> {
        let token = self.get_file_token_under_cursor()?;
        let primary = self.resolve_cursor_file_token(&token);
        if primary.exists() {
            return Some(primary);
        }

        let trimmed = token.trim_end_matches(|ch| matches!(ch, '.' | ',' | ';' | ':'));
        if trimmed != token {
            let fallback = self.resolve_cursor_file_token(trimmed);
            if fallback.exists() {
                return Some(fallback);
            }
        }

        Some(primary)
    }

    pub fn open_file_under_cursor(&mut self) -> Result<std::path::PathBuf, String> {
        let path = self
            .file_path_under_cursor()
            .ok_or_else(|| "No file under cursor".to_string())?;
        if !path.exists() {
            return Err(format!("File not found: {}", path.display()));
        }

        self.open_file(path.clone())
            .map_err(|err| format!("Error opening file: {}", err))?;
        Ok(path)
    }

    /// Open the URL under the cursor using the platform default browser.
    pub fn open_url_under_cursor(&mut self) -> Result<String, String> {
        self.open_url_under_cursor_with(Self::open_url_external)
    }

    /// Open the URL under the cursor with an injected opener.
    pub fn open_url_under_cursor_with<F>(&mut self, mut opener: F) -> Result<String, String>
    where
        F: FnMut(&str) -> Result<(), String>,
    {
        let url = self
            .url_under_cursor()
            .ok_or_else(|| "No URL under cursor".to_string())?;
        opener(&url)?;
        Ok(url)
    }

    /// Resolve the URL token under the cursor for `gx`.
    pub fn url_under_cursor(&self) -> Option<String> {
        let line = self.buffers[self.current_buffer_idx].line(self.cursor.line)?;
        let chars: Vec<char> = line.chars().collect();
        if chars.is_empty() {
            return None;
        }

        let col = self.cursor.col.min(chars.len().saturating_sub(1));
        if Self::is_url_delimiter(chars[col]) {
            return None;
        }

        let mut start = col;
        while start > 0 && !Self::is_url_delimiter(chars[start - 1]) {
            start -= 1;
        }

        let mut end = col;
        while end < chars.len() && !Self::is_url_delimiter(chars[end]) {
            end += 1;
        }

        let token: String = chars[start..end].iter().collect();
        Self::trim_url_token(&token)
    }

    fn trim_url_token(token: &str) -> Option<String> {
        let trimmed = token
            .trim_start_matches(|ch| matches!(ch, '(' | '[' | '{' | '<' | '"' | '\''))
            .trim_end_matches(|ch| {
                matches!(
                    ch,
                    '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '>' | '"' | '\''
                )
            });

        crate::url_open::is_supported_url(trimmed).then(|| trimmed.to_string())
    }

    fn is_url_delimiter(ch: char) -> bool {
        ch.is_whitespace()
    }

    fn open_url_external(url: &str) -> Result<(), String> {
        crate::url_open::open(url)
    }

    fn get_file_token_under_cursor(&self) -> Option<String> {
        let line = self.buffers[self.current_buffer_idx].line(self.cursor.line)?;
        let chars: Vec<char> = line.chars().collect();
        if chars.is_empty() {
            return None;
        }

        let col = self.cursor.col.min(chars.len().saturating_sub(1));
        if !Self::is_file_path_char(chars[col]) {
            return None;
        }

        let mut start = col;
        while start > 0 && Self::is_file_path_char(chars[start - 1]) {
            start -= 1;
        }

        let mut end = col;
        while end < chars.len() && Self::is_file_path_char(chars[end]) {
            end += 1;
        }

        (start < end).then(|| chars[start..end].iter().collect())
    }

    fn resolve_cursor_file_token(&self, token: &str) -> std::path::PathBuf {
        let path = std::path::PathBuf::from(token);
        if path.is_absolute() {
            return path;
        }

        let base = self
            .buffer()
            .path
            .as_ref()
            .and_then(|path| path.parent().map(std::path::Path::to_path_buf))
            .unwrap_or_else(|| self.working_directory());
        base.join(path)
    }

    fn is_file_path_char(ch: char) -> bool {
        ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | '\\' | '~')
    }

    /// Check if a character is a word character (alphanumeric or underscore)
    fn is_word_char(ch: char) -> bool {
        ch.is_alphanumeric() || ch == '_'
    }

    /// `Ctrl-a` / `Ctrl-x`: add `delta` to the number at or after the cursor.
    /// One undo step, cursor on the last digit like Vim; no number on the
    /// rest of the line is a silent no-op.
    pub fn add_to_number_at_cursor(&mut self, delta: i64) {
        if self.reject_read_only_edit() {
            return;
        }
        let Some(line) = self.buffers[self.current_buffer_idx].line(self.cursor.line) else {
            return;
        };
        let line_str: String = line.chars().collect();
        let chars: Vec<char> = line_str.chars().collect();
        let Some(change) = increment::add_to_number(&chars, self.cursor.col, delta) else {
            return;
        };
        let new_line = change.apply(&chars);

        self.begin_change();
        self.record_change(Change::replace_line(
            self.cursor.line,
            line_str,
            new_line.clone(),
        ));
        self.buffers[self.current_buffer_idx].replace_line(self.cursor.line, &new_line);
        self.mark_buffer_modified(self.current_buffer_idx);
        self.cursor.col = change.cursor_col();
        // A number can grow by many chars (0x0 minus one is 18 wide), so
        // with wrap off the view has to follow the cursor like any motion.
        self.scroll_to_cursor();
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
    }

    /// Search and replace text
    /// Returns the number of replacements made
    pub fn substitute(
        &mut self,
        pattern: &str,
        replacement: &str,
        entire_file: bool,
        global: bool,
    ) -> usize {
        let (start_line, end_line) = if entire_file {
            (0, self.buffers[self.current_buffer_idx].len_lines())
        } else {
            (self.cursor.line, self.cursor.line + 1)
        };
        self.substitute_lines(pattern, replacement, start_line, end_line, global)
    }

    /// `&`: repeat the last `:s` on the cursor line, or on `count` lines
    /// from it, with its flags (Neovim's default `&` is `:&&`). A count
    /// that runs past the last line is refused like Vim's `:.,.+N` range
    /// (E16), not clamped. Returns the substitution count, or the message
    /// to show when nothing could run.
    pub fn repeat_substitute(&mut self, count: usize) -> Result<usize, &'static str> {
        let last = self
            .last_substitute
            .clone()
            .ok_or("No previous substitute")?;
        let start = self.cursor.line;
        let end = start + count.max(1);
        if end > self.buffer().addressable_line_count() {
            return Err("Invalid range");
        }
        Ok(self.substitute_lines(&last.pattern, &last.replacement, start, end, last.global))
    }

    /// `g&`: repeat the last `:s` on every line, keeping its flags
    /// (Vim's `:%s//~/&`).
    pub fn repeat_substitute_all(&mut self) -> Result<usize, &'static str> {
        let last = self
            .last_substitute
            .clone()
            .ok_or("No previous substitute")?;
        let end = self.buffer().len_lines();
        Ok(self.substitute_lines(&last.pattern, &last.replacement, 0, end, last.global))
    }

    /// Replace `pattern` on lines `start_line..end_line` and remember the
    /// substitute for `&`. Like Vim, the cursor ends on the first non-blank
    /// of the last line that changed, and stays put when nothing matched.
    fn substitute_lines(
        &mut self,
        pattern: &str,
        replacement: &str,
        start_line: usize,
        end_line: usize,
        global: bool,
    ) -> usize {
        if pattern.is_empty() {
            return 0;
        }
        self.last_substitute = Some(LastSubstitute {
            pattern: pattern.to_string(),
            replacement: replacement.to_string(),
            global,
        });

        // Begin undo group for all replacements
        self.begin_change();

        let mut total_replacements = 0;
        let mut last_changed_line = None;
        let pattern = self.with_search_case(SearchPattern::plain(pattern), true);

        for line_idx in start_line..end_line {
            if let Some(line) = self.buffers[self.current_buffer_idx].line(line_idx) {
                let line_str: String = line.chars().collect();
                let mut new_line = String::new();
                let mut last_end = 0;
                let mut search_from = 0;
                let mut line_replacements = 0;

                // Find all matches in this line
                while search_from < line_str.len() {
                    if let Some(match_start) = pattern.find(&line_str, search_from) {
                        let match_end = pattern.match_end(&line_str, match_start);

                        // Copy text before match
                        new_line.push_str(&line_str[last_end..match_start]);
                        // Add replacement
                        new_line.push_str(replacement);

                        last_end = match_end;
                        search_from = match_end;
                        line_replacements += 1;
                        total_replacements += 1;

                        // If not global, only replace first occurrence on line
                        if !global {
                            break;
                        }
                    } else {
                        break;
                    }
                }

                // If we made replacements, update the line
                if line_replacements > 0 {
                    // Copy remaining text after last match
                    new_line.push_str(&line_str[last_end..]);

                    // Record undo
                    self.record_change(crate::editor::undo::Change::replace_line(
                        line_idx,
                        line_str.clone(),
                        new_line.clone(),
                    ));

                    // Replace the line in buffer
                    self.buffers[self.current_buffer_idx].replace_line(line_idx, &new_line);
                    last_changed_line = Some(line_idx);
                }
            }
        }

        if let Some(line) = last_changed_line {
            self.cursor.line = line;
            self.cursor.col = self.find_first_non_blank(line);
            self.scroll_to_cursor();
        }

        // End undo group
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);

        // Mark buffer as modified if changes were made
        if total_replacements > 0 {
            self.mark_buffer_modified(self.current_buffer_idx);
        }

        total_replacements
    }

    /// Perform the actual search
    /// Returns true if found, false otherwise
    fn do_search(
        &mut self,
        pattern: &str,
        direction: SearchDirection,
        wrap: bool,
        inclusive: bool,
    ) -> bool {
        let Some((line, col, wrapped)) =
            self.find_search_target(pattern, direction, wrap, inclusive)
        else {
            return false;
        };

        self.cursor.line = line;
        self.cursor.col = col;
        self.scroll_to_cursor();

        if wrapped {
            match direction {
                SearchDirection::Forward => {
                    self.set_status("search hit BOTTOM, continuing at TOP");
                }
                SearchDirection::Backward => {
                    self.set_status("search hit TOP, continuing at BOTTOM");
                }
            }
        }

        true
    }

    fn find_search_target(
        &self,
        pattern: &str,
        direction: SearchDirection,
        wrap: bool,
        inclusive: bool,
    ) -> Option<(usize, usize, bool)> {
        let total_lines = self.buffers[self.current_buffer_idx].len_lines();
        let pattern = self.search_pattern(pattern);
        if total_lines == 0 || pattern.is_empty() {
            return None;
        }
        let pattern_len = pattern.text.chars().count();

        match direction {
            SearchDirection::Forward => {
                // Search from current position forward
                // First check rest of current line after cursor
                if let Some(line) = self.buffers[self.current_buffer_idx].line(self.cursor.line) {
                    let line_str: String = line.chars().collect();
                    // `inclusive` (set only by a search prompt step start)
                    // lets the pattern match starting at the cursor instead
                    // of only after it.
                    let search_start = if inclusive {
                        self.cursor.col
                    } else {
                        self.cursor.col + 1
                    };
                    let search_start_byte = Self::char_to_byte_idx(&line_str, search_start);
                    if search_start_byte < line_str.len() {
                        if let Some(byte_pos) = pattern.find(&line_str, search_start_byte) {
                            return Some((
                                self.cursor.line,
                                Self::byte_to_char_idx(&line_str, byte_pos),
                                false,
                            ));
                        }
                    }
                }

                // Search subsequent lines
                for line_idx in (self.cursor.line + 1)..total_lines {
                    if let Some(line) = self.buffers[self.current_buffer_idx].line(line_idx) {
                        let line_str: String = line.chars().collect();
                        if let Some(pos) = pattern.find(&line_str, 0) {
                            return Some((line_idx, Self::byte_to_char_idx(&line_str, pos), false));
                        }
                    }
                }

                // Wrap around if enabled. On the cursor's line only a match
                // starting at or before the cursor counts; the search is run
                // on the whole line so the word boundary after the match is
                // checked against the real neighbor, not a sliced end.
                if wrap {
                    for line_idx in 0..=self.cursor.line {
                        if let Some(line) = self.buffers[self.current_buffer_idx].line(line_idx) {
                            let line_str: String = line.chars().collect();
                            let end_col = if line_idx == self.cursor.line {
                                self.cursor.col.saturating_add(pattern_len)
                            } else {
                                line_str.chars().count()
                            };
                            let end_byte = Self::char_to_byte_idx(&line_str, end_col);
                            if let Some(pos) = pattern
                                .find(&line_str, 0)
                                .filter(|&pos| pattern.match_end(&line_str, pos) <= end_byte)
                            {
                                return Some((
                                    line_idx,
                                    Self::byte_to_char_idx(&line_str, pos),
                                    true,
                                ));
                            }
                        }
                    }
                }
            }
            SearchDirection::Backward => {
                // Search from current position backward
                // First check current line before cursor
                if let Some(line) = self.buffers[self.current_buffer_idx].line(self.cursor.line) {
                    let line_str: String = line.chars().collect();
                    if self.cursor.col > 0 || inclusive {
                        // `inclusive` also accepts a match that starts at the
                        // cursor and runs past it.
                        let end_col = if inclusive {
                            self.cursor.col + pattern_len
                        } else {
                            self.cursor.col
                        };
                        let end_byte = Self::char_to_byte_idx(&line_str, end_col);
                        if let Some(pos) = pattern.rfind(&line_str, end_byte) {
                            return Some((
                                self.cursor.line,
                                Self::byte_to_char_idx(&line_str, pos),
                                false,
                            ));
                        }
                    }
                }

                // Search previous lines
                for line_idx in (0..self.cursor.line).rev() {
                    if let Some(line) = self.buffers[self.current_buffer_idx].line(line_idx) {
                        let line_str: String = line.chars().collect();
                        if let Some(pos) = pattern.rfind(&line_str, line_str.len()) {
                            return Some((line_idx, Self::byte_to_char_idx(&line_str, pos), false));
                        }
                    }
                }

                // Wrap around if enabled. Same whole-line reasoning as the
                // forward wrap: the last match is taken, then filtered to
                // start at or after the cursor.
                if wrap {
                    for line_idx in (self.cursor.line..total_lines).rev() {
                        if let Some(line) = self.buffers[self.current_buffer_idx].line(line_idx) {
                            let line_str: String = line.chars().collect();
                            let start_col = if line_idx == self.cursor.line {
                                self.cursor.col
                            } else {
                                0
                            };
                            let start_byte = Self::char_to_byte_idx(&line_str, start_col);
                            if let Some(pos) = pattern
                                .rfind(&line_str, line_str.len())
                                .filter(|&pos| pos >= start_byte)
                            {
                                return Some((
                                    line_idx,
                                    Self::byte_to_char_idx(&line_str, pos),
                                    true,
                                ));
                            }
                        }
                    }
                }
            }
        }

        None
    }

    /// Convert a character index to a byte index in a string
    fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
        if char_idx == 0 {
            return 0;
        }
        s.char_indices()
            .nth(char_idx)
            .map(|(idx, _)| idx)
            .unwrap_or_else(|| s.len())
    }

    /// Convert a byte index to a character index in a string
    fn byte_to_char_idx(s: &str, byte_idx: usize) -> usize {
        s[..byte_idx.min(s.len())].chars().count()
    }

    /// Enter visual mode (character-wise)
    pub fn enter_visual_mode(&mut self) {
        self.mode = Mode::Visual;
        self.visual = VisualSelection::new(self.cursor.line, self.cursor.col);
        self.render_damage.mark_full();
    }

    /// Enter visual line mode
    pub fn enter_visual_line_mode(&mut self) {
        self.mode = Mode::VisualLine;
        self.visual = VisualSelection::new(self.cursor.line, self.cursor.col);
        self.render_damage.mark_full();
    }

    /// Enter visual block mode
    pub fn enter_visual_block_mode(&mut self) {
        self.mode = Mode::VisualBlock;
        self.visual = VisualSelection::new(self.cursor.line, self.cursor.col);
        self.render_damage.mark_full();
    }

    /// Column for visual-block corners when the cursor sits on a line shorter
    /// than the block width (Vim curswant / virtual block column).
    fn visual_block_effective_col(&self) -> usize {
        let line_len = self.buffer().line_len(self.cursor.line);
        let mut col = self.cursor.col;
        if let Some(desired) = self.desired_col.as_ref() {
            if desired.goal == usize::MAX {
                // `$` on a short line still contributes the anchor column to
                // the block edge (virtual column past EOL).
                col = col.max(self.visual.anchor_col.min(line_len));
            } else {
                col = col.max(desired.goal.min(line_len));
            }
        }
        col
    }

    /// `$` leaves curswant at MAXCOL, unlike moving to the last character.
    fn visual_dollar_curswant(&self) -> bool {
        self.desired_col.is_some_and(|desired| {
            desired.goal == usize::MAX
                && desired.at == self.cursor
                && desired.buffer_idx == self.current_buffer_idx
                && desired.buffer_version == self.buffers[self.current_buffer_idx].version()
        })
    }

    /// Enter insert mode for a Visual Block `I` or `A` edit.
    pub fn enter_visual_block_insert_mode(&mut self, append: bool) {
        if self.mode != Mode::VisualBlock {
            return;
        }

        let (top, left, bottom, right) = self
            .visual
            .get_block_range(self.cursor.line, self.visual_block_effective_col());
        let insert_col = if append {
            right.saturating_add(1)
        } else {
            left
        };
        let primary_line = top.min(
            self.buffers[self.current_buffer_idx]
                .len_lines()
                .saturating_sub(1),
        );
        let append_at_each_line_end = append && self.visual_dollar_curswant();
        let pad_short_lines = append && !append_at_each_line_end;

        self.save_last_visual_selection();
        self.pending_visual_block_edit = Some(VisualBlockEdit {
            top,
            bottom,
            left_col: left,
            insert_col,
            primary_line,
            replay_lines: None,
            pad_short_lines,
            append_at_each_line_end,
        });

        self.mode = Mode::Insert;
        self.render_damage.mark_full();
        self.begin_insert_session();
        self.cursor.line = primary_line;
        let primary_line_len = self.buffers[self.current_buffer_idx].line_len(primary_line);
        let primary_col = if pad_short_lines {
            insert_col.min(primary_line_len)
        } else if append_at_each_line_end {
            primary_line_len
        } else {
            insert_col.min(primary_line_len)
        };
        self.cursor.col = primary_col;
        self.last_insert_position = Some((self.cursor.line, self.cursor.col));
        self.begin_change();
        if pad_short_lines {
            self.visual_block_pad_line_to_column(primary_line, insert_col);
            self.cursor.col = insert_col;
        }
        self.scroll_to_cursor();
    }

    fn save_last_visual_selection(&mut self) {
        if self.mode.is_visual() {
            self.last_visual_dollar = self.visual_dollar_curswant();
            self.last_visual_selection = Some(LastVisualSelection {
                mode: self.mode,
                anchor_line: self.visual.anchor_line,
                anchor_col: self.visual.anchor_col,
                cursor_line: self.cursor.line,
                cursor_col: self.cursor.col,
            });
        }
    }

    /// Exit visual mode
    pub fn exit_visual_mode(&mut self) {
        // Save the visual selection for gv command
        self.save_last_visual_selection();
        self.input_state.count = None;
        self.mode = Mode::Normal;
        self.clamp_cursor();
        self.render_damage.mark_full();
    }

    /// Reselect the last visual selection (gv command)
    pub fn reselect_visual(&mut self) {
        if let Some(ref sel) = self.last_visual_selection.clone() {
            self.visual = VisualSelection::new(sel.anchor_line, sel.anchor_col);
            self.cursor.line = sel.cursor_line.min(last_addressable_line(self.buffer()));
            self.cursor.col = sel.cursor_col.min(self.buffer().line_len(self.cursor.line));
            self.mode = sel.mode;
            self.desired_col = self
                .last_visual_dollar
                .then(|| self.desired_col_record(usize::MAX));
            self.render_damage.mark_full();
        }
    }

    /// Toggle between visual and visual line mode
    pub fn toggle_visual_line(&mut self) {
        match self.mode {
            Mode::Visual | Mode::VisualBlock => self.mode = Mode::VisualLine,
            Mode::VisualLine => self.mode = Mode::Visual,
            _ => {}
        }
        self.render_damage.mark_full();
    }

    /// Toggle to visual block mode
    pub fn toggle_visual_block(&mut self) {
        match self.mode {
            Mode::Visual | Mode::VisualLine => self.mode = Mode::VisualBlock,
            Mode::VisualBlock => self.mode = Mode::Visual,
            _ => {}
        }
        self.render_damage.mark_full();
    }

    /// Get the current visual selection range
    /// Returns (start_line, start_col, end_line, end_col) inclusive
    pub fn get_visual_range(&self) -> (usize, usize, usize, usize) {
        match self.mode {
            Mode::Visual => {
                let (start_line, start_col, end_line, mut end_col) =
                    self.visual.get_range(self.cursor.line, self.cursor.col);
                let buffer = self.buffer();
                if end_line == last_addressable_line(buffer) {
                    // Vim's final file newline is not an extra selectable
                    // character, even when the mouse rests past the last line.
                    end_col = end_col.min(buffer.line_len(end_line).saturating_sub(1));
                }
                (start_line, start_col, end_line, end_col)
            }
            Mode::VisualLine => {
                let (start_line, end_line) = self.visual.get_line_range(self.cursor.line);
                let end_col = self.buffers[self.current_buffer_idx].line_len(end_line);
                (start_line, 0, end_line, end_col)
            }
            Mode::VisualBlock => {
                // A block ending in `$` reaches each line's own end (:h v_b_$).
                let (top, left, bottom, right) = self
                    .visual
                    .get_block_range(self.cursor.line, self.cursor.col);
                let right = if top != bottom && self.visual_dollar_curswant() {
                    usize::MAX
                } else {
                    right
                };
                (top, left, bottom, right)
            }
            _ => (
                self.cursor.line,
                self.cursor.col,
                self.cursor.line,
                self.cursor.col,
            ),
        }
    }

    /// Delete visual selection
    pub fn visual_delete(&mut self) {
        if self.reject_read_only_edit() {
            self.exit_visual_mode();
            return;
        }
        let (start_line, start_col, end_line, end_col) = self.get_visual_range();

        match self.mode {
            Mode::VisualLine => self.visual_delete_linewise(),
            Mode::Visual => {
                // Character-wise delete
                let text = self.get_range_text(start_line, start_col, end_line, end_col);
                self.exit_visual_mode();

                // Record for undo
                self.cursor = Cursor {
                    line: start_line,
                    col: start_col,
                };
                self.begin_change();
                self.record_change(Change::delete(start_line, start_col, text.clone()));

                self.buffers[self.current_buffer_idx].delete_range(
                    start_line,
                    start_col,
                    end_line,
                    end_col + 1,
                );

                self.undo_stack.end_undo_group(start_line, start_col);

                self.cursor.line = start_line;
                self.cursor.col = start_col;
                self.clamp_cursor();

                let is_small = !text.contains('\n');
                self.registers
                    .delete(None, RegisterContent::Chars(text), is_small);
                self.scroll_to_cursor();
            }
            Mode::VisualBlock => self.visual_delete_block(false),
            _ => {}
        }
    }

    /// Delete selected lines linewise in `v`/`V`, or delete the block in `Ctrl-v`
    /// (`{Visual}X`, :h v_X).
    pub fn visual_delete_linewise(&mut self) {
        if self.mode == Mode::VisualBlock {
            self.visual_delete();
            return;
        }
        if self.reject_read_only_edit() {
            self.exit_visual_mode();
            return;
        }
        let (start_line, _, end_line, _) = self.get_visual_range();
        let count = end_line - start_line + 1;
        let text = self.get_lines_text(start_line, end_line);
        let original_col = if self.visual_dollar_curswant() {
            usize::MAX
        } else {
            self.cursor.col
        };
        self.exit_visual_mode();

        // Undo returns to start_line col 0 like Neovim, while post-delete
        // cursor keeps the pre-delete column under `nostartofline`.
        self.cursor.line = start_line;
        self.cursor.col = 0;
        self.begin_change();
        self.record_change(Change::delete(start_line, 0, text));

        let deleted = self.delete_lines(start_line, count);
        self.cursor.col = original_col;
        self.clamp_cursor();
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);

        self.registers
            .delete(None, RegisterContent::Lines(deleted), false);
        self.scroll_to_cursor();
    }

    /// Delete visual selection to the end of each line (`{Visual}D`).
    /// Linewise in `v`/`V`; deletes from the block's left edge to EOL in `Ctrl-v` (:h v_b_D).
    pub fn visual_delete_to_line_end(&mut self) {
        if self.mode == Mode::VisualBlock {
            self.visual_delete_block(true);
        } else {
            self.visual_delete_linewise();
        }
    }

    fn visual_delete_block(&mut self, to_line_end: bool) {
        if self.reject_read_only_edit() {
            self.exit_visual_mode();
            return;
        }
        let (top, left, bottom, right) = self.get_visual_range();
        self.exit_visual_mode();

        self.cursor.line = top;
        self.cursor.col = left;
        self.clamp_cursor();
        self.begin_change();

        let block_text = self.delete_visual_block_range(top, left, bottom, right, to_line_end);

        self.cursor.line = top;
        self.cursor.col = left;
        self.clamp_cursor();
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);

        self.registers
            .delete(None, RegisterContent::Chars(block_text), false);
        self.scroll_to_cursor();
    }

    /// Delete a block of columns across `top..=bottom` inside an open undo group,
    /// returning the deleted text joined by newlines in top-to-bottom order.
    fn delete_visual_block_range(
        &mut self,
        top: usize,
        left: usize,
        bottom: usize,
        right: usize,
        to_line_end: bool,
    ) -> String {
        let mut deleted_lines: Vec<String> = Vec::new();
        for line_idx in (top..=bottom).rev() {
            let line_len = self.buffers[self.current_buffer_idx].line_len(line_idx);
            if left < line_len {
                let actual_right = if to_line_end {
                    line_len - 1
                } else {
                    right.min(line_len - 1)
                };
                if left <= actual_right {
                    let deleted = self.get_range_text(line_idx, left, line_idx, actual_right);
                    deleted_lines.push(deleted.clone());
                    self.record_change(Change::delete(line_idx, left, deleted));
                    self.buffers[self.current_buffer_idx].delete_range(
                        line_idx,
                        left,
                        line_idx,
                        actual_right + 1,
                    );
                } else {
                    deleted_lines.push(String::new());
                }
            } else if to_line_end {
                deleted_lines.push(String::new());
            }
        }
        deleted_lines.reverse();
        deleted_lines.join("\n")
    }

    /// Yank visual selection
    pub fn visual_yank(&mut self) {
        let (start_line, start_col, end_line, end_col) = self.get_visual_range();

        match self.mode {
            Mode::VisualLine => {
                self.visual_yank_linewise();
                return;
            }
            Mode::Visual => {
                // Character-wise yank
                let text = self.get_range_text(start_line, start_col, end_line, end_col);
                self.registers.yank(None, RegisterContent::Chars(text));
                self.set_yank_marks(start_line, start_col, end_line, end_col, false);
                self.set_status("Yanked");
            }
            Mode::VisualBlock => {
                // Block-wise yank
                let (top, left, bottom, right) = (start_line, start_col, end_line, end_col);

                // Collect text from each line in the block
                let mut yanked_lines: Vec<String> = Vec::new();
                for line_idx in top..=bottom {
                    let line_len = self.buffers[self.current_buffer_idx].line_len(line_idx);
                    if left < line_len {
                        let actual_right = right.min(line_len.saturating_sub(1));
                        if left <= actual_right {
                            let text: String = (left..=actual_right)
                                .filter_map(|c| {
                                    self.buffers[self.current_buffer_idx].char_at(line_idx, c)
                                })
                                .collect();
                            yanked_lines.push(text);
                        } else {
                            yanked_lines.push(String::new());
                        }
                    } else {
                        yanked_lines.push(String::new());
                    }
                }

                let block_text = yanked_lines.join("\n");
                self.registers
                    .yank(None, RegisterContent::Chars(block_text));
                let count = bottom - top + 1;
                self.set_status(format!("block of {} line(s) yanked", count));
                self.set_yank_marks(top, left, bottom, right, false);

                // Leave Visual mode before moving so '< and '> keep the
                // selection; for block yank the cursor goes to top-left.
                self.exit_visual_mode();
                self.cursor.line = top;
                self.cursor.col = left;
                self.clamp_cursor();
                self.scroll_to_cursor();
                return;
            }
            _ => {}
        }

        // Leave Visual mode before moving so '< and '> keep the selection,
        // then put the cursor at its start.
        self.exit_visual_mode();
        self.cursor.line = start_line;
        self.cursor.col = start_col;
        self.scroll_to_cursor();
    }

    /// Yank the selected lines linewise in `v`/`V`, or yank the block in `Ctrl-v`
    /// (`{Visual}Y`, :h v_Y).
    pub fn visual_yank_linewise(&mut self) {
        if self.mode == Mode::VisualBlock {
            self.visual_yank();
            return;
        }
        let (start_line, _, end_line, _) = self.get_visual_range();
        let text = self.get_lines_text(start_line, end_line);
        self.registers.yank(None, RegisterContent::Lines(text));
        self.set_yank_marks(start_line, 0, end_line, 0, true);
        let count = end_line - start_line + 1;
        self.set_status(format!("{} line(s) yanked", count));

        self.exit_visual_mode();
        self.cursor.line = start_line;
        self.cursor.col = 0;
        self.clamp_cursor();
        self.scroll_to_cursor();
    }

    /// Change visual selection (delete + insert mode)
    pub fn visual_change(&mut self) {
        if self.reject_read_only_edit() {
            self.exit_visual_mode();
            return;
        }
        let (start_line, start_col, end_line, end_col) = self.get_visual_range();

        match self.mode {
            Mode::VisualLine => self.visual_change_linewise(),
            Mode::Visual => {
                // Character-wise change
                let text = self.get_range_text(start_line, start_col, end_line, end_col);
                self.save_last_visual_selection();

                // Begin undo group
                self.cursor = Cursor {
                    line: start_line,
                    col: start_col,
                };
                self.begin_change();
                self.record_change(Change::delete(start_line, start_col, text.clone()));

                self.buffers[self.current_buffer_idx].delete_range(
                    start_line,
                    start_col,
                    end_line,
                    end_col + 1,
                );

                let is_small = !text.contains('\n');
                self.registers
                    .delete(None, RegisterContent::Chars(text), is_small);

                self.enter_insert_mode_at_change(start_line, start_col);
            }
            Mode::VisualBlock => self.visual_change_block(false),
            _ => {}
        }
    }

    /// Change the selected lines linewise and enter Insert mode (`{Visual}R`, and `C` in `v`/`V`).
    /// :h v_R
    pub fn visual_change_linewise(&mut self) {
        if self.reject_read_only_edit() {
            self.exit_visual_mode();
            return;
        }
        let (start_line, _, end_line, _) = self.get_visual_range();
        let text = self.get_lines_text(start_line, end_line);
        let replacement = if text.ends_with('\n') {
            "\n".to_string()
        } else {
            String::new()
        };

        self.save_last_visual_selection();
        // Record the undo group before moving to start_line so `u` restores
        // the cursor to where C/R was invoked, matching Neovim.
        self.begin_change();
        self.cursor.line = start_line;
        self.cursor.col = 0;
        // Replace all selected lines with one empty line so undo restores the
        // exact original newlines without leaving an extra blank line.
        self.record_change(Change::new(
            start_line,
            0,
            text.clone(),
            replacement.clone(),
        ));
        self.buffers[self.current_buffer_idx].apply_change(start_line, 0, &text, &replacement);
        self.registers
            .delete(None, RegisterContent::Lines(text), false);

        self.enter_insert_mode_at_change(start_line, 0);
    }

    /// Change from the left edge of a Visual Block to the end of each line (`{Visual}C`),
    /// or change selected lines linewise in `v`/`V` (:h v_b_C).
    pub fn visual_change_to_line_end(&mut self) {
        if self.mode == Mode::VisualBlock {
            self.visual_change_block(true);
        } else {
            self.visual_change_linewise();
        }
    }

    fn visual_change_block(&mut self, to_line_end: bool) {
        if self.reject_read_only_edit() {
            self.exit_visual_mode();
            return;
        }
        let (top, left, bottom, right) = self.get_visual_range();
        self.save_last_visual_selection();

        let primary_line = top.min(
            self.buffers[self.current_buffer_idx]
                .len_lines()
                .saturating_sub(1),
        );
        let primary_col = left.min(self.buffers[self.current_buffer_idx].line_len(primary_line));
        self.cursor.line = primary_line;
        self.cursor.col = primary_col;
        // Keep the undo group open so insert typing and block replay commit as one change.
        self.begin_change();

        // Replay typed insert text onto every line reaching at least `left`
        // (matching Vim/Neovim `is_short = vcol < start_vcol`), recorded before
        // deletion shrinks affected lines.
        let replay_lines: Vec<usize> = (top..=bottom)
            .rev()
            .filter(|&line_idx| self.buffer().line_len(line_idx) >= left)
            .collect();
        let block_text = self.delete_visual_block_range(top, left, bottom, right, to_line_end);
        self.registers
            .delete(None, RegisterContent::Chars(block_text), false);

        self.pending_visual_block_edit = Some(VisualBlockEdit {
            top,
            bottom,
            left_col: left,
            insert_col: left,
            primary_line,
            replay_lines: Some(replay_lines),
            pad_short_lines: false,
            append_at_each_line_end: false,
        });
        self.enter_insert_mode_at_change(primary_line, primary_col);
    }

    /// Paste over the current visual selection (`{Visual}p`), storing the
    /// replaced text in the unnamed register.
    pub fn visual_paste(&mut self, register: Option<char>) {
        self.visual_paste_with_register_policy(register, true);
    }

    /// Paste over the current visual selection without changing any register
    /// (`{Visual}P`, :h v_P).
    pub fn visual_paste_keep_register(&mut self, register: Option<char>) {
        self.visual_paste_with_register_policy(register, false);
    }

    fn visual_paste_with_register_policy(
        &mut self,
        register: Option<char>,
        save_replaced_to_unnamed: bool,
    ) {
        if self.reject_read_only_edit() {
            self.exit_visual_mode();
            return;
        }
        let Some(content) = self.register_content_for_paste(register) else {
            self.check_clipboard_error();
            self.exit_visual_mode();
            return;
        };
        self.check_clipboard_error();

        let mode = self.mode;
        let (start_line, start_col, _, _) = self.get_visual_range();
        self.save_last_visual_selection();
        let text = content.as_str().to_string();
        let Some((deleted, is_small)) = self.replace_visual_selection_with(text.clone()) else {
            return;
        };

        match mode {
            Mode::Visual if !text.contains('\n') => {
                let pasted_len = text.chars().count();
                self.cursor.line = start_line;
                self.cursor.col = start_col + pasted_len.saturating_sub(1);
                self.clamp_cursor();
                self.scroll_to_cursor();
            }
            Mode::VisualLine => {
                self.cursor.line = start_line.min(
                    self.buffers[self.current_buffer_idx]
                        .addressable_line_count()
                        .saturating_sub(1),
                );
                self.cursor.col = self.find_first_non_blank(self.cursor.line);
                self.clamp_cursor();
                self.scroll_to_cursor();
            }
            _ => {}
        }

        if save_replaced_to_unnamed {
            self.registers.delete(None, deleted, is_small);
        }
    }

    /// Replace the visual selection with `replacement` and return to Normal
    /// mode. Returns the replaced text for the caller to put in a register.
    fn replace_visual_selection_with(
        &mut self,
        replacement: String,
    ) -> Option<(RegisterContent, bool)> {
        let mode = self.mode;
        let (start_line, start_col, end_line, end_col) = self.get_visual_range();

        let deleted = match mode {
            Mode::VisualLine => {
                let deleted = self.get_lines_text(start_line, end_line);
                let count = end_line - start_line + 1;
                // Lines are replaced by whole lines: characterwise text gets
                // its own line, as in Vim.
                let replacement = if replacement.ends_with('\n') {
                    replacement
                } else {
                    format!("{replacement}\n")
                };

                self.cursor.line = start_line;
                self.cursor.col = 0;
                self.begin_change();
                // One replacement, so the insert never lands in a buffer the
                // delete just emptied (see record_change, #294).
                self.record_change(Change::new(
                    start_line,
                    0,
                    deleted.clone(),
                    replacement.clone(),
                ));
                self.delete_lines(start_line, count);
                self.buffers[self.current_buffer_idx].insert_str(start_line, 0, &replacement);
                self.cursor.line = start_line.min(
                    self.buffers[self.current_buffer_idx]
                        .len_lines()
                        .saturating_sub(1),
                );
                self.cursor.col = 0;
                self.undo_stack
                    .end_undo_group(self.cursor.line, self.cursor.col);
                (RegisterContent::Lines(deleted), false)
            }
            Mode::Visual => {
                let deleted = self.get_range_text(start_line, start_col, end_line, end_col);

                self.cursor.line = start_line;
                self.cursor.col = start_col;
                self.begin_change();
                self.record_change(Change::delete(start_line, start_col, deleted.clone()));
                self.buffers[self.current_buffer_idx].delete_range(
                    start_line,
                    start_col,
                    end_line,
                    end_col + 1,
                );
                self.record_change(Change::insert(start_line, start_col, replacement.clone()));
                self.buffers[self.current_buffer_idx].insert_str(
                    start_line,
                    start_col,
                    &replacement,
                );
                self.cursor.line = start_line;
                self.cursor.col = start_col;
                self.undo_stack
                    .end_undo_group(self.cursor.line, self.cursor.col);

                let is_small = !deleted.contains('\n');
                (RegisterContent::Chars(deleted), is_small)
            }
            Mode::VisualBlock => {
                let (top, left, bottom, right) = (start_line, start_col, end_line, end_col);
                let replacement_lines: Vec<&str> = replacement.lines().collect();
                let mut deleted_lines = Vec::new();

                self.cursor.line = top;
                self.cursor.col = left.min(self.buffers[self.current_buffer_idx].line_len(top));
                self.begin_change();
                for line_idx in (top..=bottom).rev() {
                    let line_len = self.buffers[self.current_buffer_idx].line_len(line_idx);
                    let insert_col = left.min(line_len);
                    let replacement_line = if replacement_lines.len() > 1 {
                        replacement_lines.get(line_idx - top).copied().unwrap_or("")
                    } else {
                        replacement_lines.first().copied().unwrap_or("")
                    };
                    if left < line_len {
                        let actual_right = right.min(line_len.saturating_sub(1));
                        let deleted = self.get_range_text(line_idx, left, line_idx, actual_right);
                        deleted_lines.push(deleted.clone());
                        self.record_change(Change::delete(line_idx, left, deleted));
                        self.buffers[self.current_buffer_idx].delete_range(
                            line_idx,
                            left,
                            line_idx,
                            actual_right + 1,
                        );
                    } else {
                        deleted_lines.push(String::new());
                    }

                    self.record_change(Change::insert(
                        line_idx,
                        insert_col,
                        replacement_line.to_string(),
                    ));
                    self.buffers[self.current_buffer_idx].insert_str(
                        line_idx,
                        insert_col,
                        replacement_line,
                    );
                }

                deleted_lines.reverse();
                self.cursor.line = top;
                self.cursor.col = left;
                self.undo_stack
                    .end_undo_group(self.cursor.line, self.cursor.col);
                (RegisterContent::Chars(deleted_lines.join("\n")), false)
            }
            _ => return None,
        };

        self.mode = Mode::Normal;
        self.clamp_cursor();
        self.scroll_to_cursor();
        Some(deleted)
    }

    /// Surround the current visual selection.
    pub fn surround_visual_selection(&mut self, surround_char: char) {
        let (open, close) = Self::get_surround_pair(surround_char);
        let mode = self.mode;
        let (start_line, start_col, end_line, end_col) = self.get_visual_range();

        self.begin_change();
        match mode {
            Mode::VisualLine => {
                let close_col = self.buffers[self.current_buffer_idx].line_len(end_line);
                self.record_change(Change::insert(end_line, close_col, close.to_string()));
                self.buffers[self.current_buffer_idx].insert_char(end_line, close_col, close);
                self.record_change(Change::insert(start_line, 0, open.to_string()));
                self.buffers[self.current_buffer_idx].insert_char(start_line, 0, open);
                self.cursor.line = start_line;
                self.cursor.col = 0;
            }
            Mode::Visual => {
                self.record_change(Change::insert(end_line, end_col + 1, close.to_string()));
                self.buffers[self.current_buffer_idx].insert_char(end_line, end_col + 1, close);
                self.record_change(Change::insert(start_line, start_col, open.to_string()));
                self.buffers[self.current_buffer_idx].insert_char(start_line, start_col, open);
                self.cursor.line = start_line;
                self.cursor.col = start_col;
            }
            Mode::VisualBlock => {
                let (top, left, bottom, right) = (start_line, start_col, end_line, end_col);
                for line_idx in (top..=bottom).rev() {
                    let line_len = self.buffers[self.current_buffer_idx].line_len(line_idx);
                    let close_col = right.saturating_add(1).min(line_len);
                    let open_col = left.min(line_len);
                    self.record_change(Change::insert(line_idx, close_col, close.to_string()));
                    self.buffers[self.current_buffer_idx].insert_char(line_idx, close_col, close);
                    self.record_change(Change::insert(line_idx, open_col, open.to_string()));
                    self.buffers[self.current_buffer_idx].insert_char(line_idx, open_col, open);
                }
                self.cursor.line = top;
                self.cursor.col = left;
            }
            _ => return,
        }

        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.mode = Mode::Normal;
        self.clamp_cursor();
        self.scroll_to_cursor();
    }

    // ============================================
    // Text Object Operations
    // ============================================

    /// Find the range of a text object at the cursor position
    /// Returns Option<(start_line, start_col, end_line, end_col)>
    pub fn find_text_object_range(
        &self,
        text_object: TextObject,
    ) -> Option<(usize, usize, usize, usize)> {
        self.find_text_object_range_with_count(text_object, 1)
    }

    fn find_text_object_range_with_count(
        &self,
        text_object: TextObject,
        count: usize,
    ) -> Option<(usize, usize, usize, usize)> {
        match text_object.object_type {
            TextObjectType::Word => self.find_word_object(text_object.modifier, false, count),
            TextObjectType::BigWord => self.find_word_object(text_object.modifier, true, count),
            TextObjectType::DoubleQuote => self.find_quote_object(text_object.modifier, '"'),
            TextObjectType::SingleQuote => self.find_quote_object(text_object.modifier, '\''),
            TextObjectType::BackTick => self.find_quote_object(text_object.modifier, '`'),
            TextObjectType::Paren => self.find_bracket_object(text_object.modifier, '(', ')'),
            TextObjectType::Brace => self.find_bracket_object(text_object.modifier, '{', '}'),
            TextObjectType::Bracket => self.find_bracket_object(text_object.modifier, '[', ']'),
            TextObjectType::AngleBracket => {
                self.find_bracket_object(text_object.modifier, '<', '>')
            }
            TextObjectType::Paragraph => self.find_paragraph_object(text_object.modifier),
            TextObjectType::Sentence => self.find_sentence_object(text_object.modifier),
            TextObjectType::Tag => self.find_tag_object(text_object.modifier),
        }
    }

    /// Find word text object boundaries
    fn find_word_object(
        &self,
        modifier: TextObjectModifier,
        big_word: bool,
        count: usize,
    ) -> Option<(usize, usize, usize, usize)> {
        let line = self.cursor.line;
        let col = self.cursor.col;
        let line_text: String = self.buffers[self.current_buffer_idx]
            .line(line)?
            .chars()
            .collect();

        if line_text.is_empty() {
            return None;
        }

        let col = col.min(line_text.len().saturating_sub(1));

        let is_word_char = |c: char| -> bool {
            if big_word {
                !c.is_whitespace()
            } else {
                c.is_alphanumeric() || c == '_'
            }
        };

        let chars: Vec<char> = line_text.chars().collect();

        // Find start of word
        let mut start = col;
        let current_char = chars.get(col)?;
        let in_word = is_word_char(*current_char);
        let in_whitespace = current_char.is_whitespace();

        if in_word {
            // Move back to start of word
            while start > 0 && is_word_char(chars[start - 1]) {
                start -= 1;
            }
        } else if !in_whitespace {
            // In punctuation - find bounds of punctuation sequence
            while start > 0 && !is_word_char(chars[start - 1]) && !chars[start - 1].is_whitespace()
            {
                start -= 1;
            }
        } else {
            // In whitespace - for "inner", return the whitespace
            // For "around", this is an edge case
            while start > 0 && chars[start - 1].is_whitespace() {
                start -= 1;
            }
        }

        // Find end of word
        let mut end = col;
        if in_word {
            while end < chars.len() - 1 && is_word_char(chars[end + 1]) {
                end += 1;
            }
        } else if !in_whitespace {
            while end < chars.len() - 1
                && !is_word_char(chars[end + 1])
                && !chars[end + 1].is_whitespace()
            {
                end += 1;
            }
        } else {
            while end < chars.len() - 1 && chars[end + 1].is_whitespace() {
                end += 1;
            }
        }

        // A count extends the object through subsequent words while retaining
        // the whitespace between them. Around-whitespace is applied once at
        // the final boundary, matching Neovim's 2caw/c2aw behavior.
        for _ in 1..count.max(1) {
            let mut next = end.saturating_add(1);
            while next < chars.len() && chars[next].is_whitespace() {
                next += 1;
            }
            if next >= chars.len() {
                break;
            }

            let next_is_word = is_word_char(chars[next]);
            let next_is_whitespace = chars[next].is_whitespace();
            end = next;
            while end + 1 < chars.len() {
                let following = chars[end + 1];
                let same_class = if next_is_word {
                    is_word_char(following)
                } else if next_is_whitespace {
                    following.is_whitespace()
                } else {
                    !is_word_char(following) && !following.is_whitespace()
                };
                if !same_class {
                    break;
                }
                end += 1;
            }
        }

        // For "around", include trailing whitespace (or leading if at end)
        if modifier == TextObjectModifier::Around {
            // Prefer trailing whitespace on the same line, never the line break.
            let mut trailing = end + 1;
            while trailing < chars.len()
                && chars[trailing] != '\n'
                && chars[trailing].is_whitespace()
            {
                trailing += 1;
            }
            if trailing > end + 1 {
                end = trailing - 1;
            } else {
                // No trailing whitespace, try leading
                let mut leading = start;
                while leading > 0 && chars[leading - 1].is_whitespace() {
                    leading -= 1;
                }
                // Leave indentation alone when this is the only word on the line.
                if leading > 0 && leading < start {
                    start = leading;
                }
            }
        }

        Some((line, start, line, end))
    }

    /// Find paragraph text object boundaries separated by blank lines.
    fn find_paragraph_object(
        &self,
        modifier: TextObjectModifier,
    ) -> Option<(usize, usize, usize, usize)> {
        let buffer = &self.buffers[self.current_buffer_idx];
        let line_count = buffer.len_lines();
        if line_count == 0 {
            return None;
        }

        let is_blank = |line: usize| -> bool {
            buffer
                .line(line)
                .map(|text| text.chars().all(char::is_whitespace))
                .unwrap_or(true)
        };

        let last_line = buffer.addressable_line_count().saturating_sub(1);
        let cursor_line = self.cursor.line.min(last_line);

        // Vim on a blank line: ip selects the blank-line run itself, and ap
        // selects the blank run plus the following paragraph (:h ap).
        if is_blank(cursor_line) {
            let mut start_line = cursor_line;
            while start_line > 0 && is_blank(start_line - 1) {
                start_line -= 1;
            }
            let mut end_line = cursor_line;
            while end_line + 1 <= last_line && is_blank(end_line + 1) {
                end_line += 1;
            }
            if modifier == TextObjectModifier::Around {
                while end_line + 1 <= last_line && !is_blank(end_line + 1) {
                    end_line += 1;
                }
            }
            return Some((start_line, 0, end_line, buffer.line_len(end_line)));
        }

        let mut start_line = cursor_line;
        while start_line > 0 && !is_blank(start_line - 1) {
            start_line -= 1;
        }

        let mut end_line = cursor_line;
        while end_line + 1 <= last_line && !is_blank(end_line + 1) {
            end_line += 1;
        }

        if modifier == TextObjectModifier::Around {
            // Vim's ap takes ALL trailing blank lines, or all leading ones
            // when there are none trailing.
            if end_line + 1 <= last_line && is_blank(end_line + 1) {
                while end_line + 1 <= last_line && is_blank(end_line + 1) {
                    end_line += 1;
                }
            } else {
                while start_line > 0 && is_blank(start_line - 1) {
                    start_line -= 1;
                }
            }
        }

        Some((start_line, 0, end_line, buffer.line_len(end_line)))
    }

    /// Find sentence text object boundaries.
    fn find_sentence_object(
        &self,
        modifier: TextObjectModifier,
    ) -> Option<(usize, usize, usize, usize)> {
        let buffer = &self.buffers[self.current_buffer_idx];
        let chars: Vec<char> = buffer.content().chars().collect();
        if chars.is_empty() {
            return None;
        }

        let ranges = Self::sentence_object_ranges(&chars);
        if ranges.is_empty() {
            return None;
        }

        let cursor_idx = buffer
            .line_col_to_char(self.cursor.line, self.cursor.col)
            .min(chars.len().saturating_sub(1));
        let &(start, body_end, around_end) = ranges
            .iter()
            .find(|(start, _, around_end)| cursor_idx >= *start && cursor_idx <= *around_end)
            .or_else(|| ranges.iter().find(|(start, _, _)| *start > cursor_idx))
            .or_else(|| ranges.last())?;

        let end = if modifier == TextObjectModifier::Around {
            around_end
        } else {
            body_end
        };
        let (start_line, start_col) = Self::char_index_to_line_col(buffer, start);
        let (end_line, end_col) = Self::char_index_to_line_col(buffer, end);
        Some((start_line, start_col, end_line, end_col))
    }

    fn sentence_object_ranges(chars: &[char]) -> Vec<(usize, usize, usize)> {
        let mut ranges = Vec::new();
        let Some(mut start) = Self::skip_sentence_space(chars, 0) else {
            return ranges;
        };

        while start < chars.len() {
            let mut scan = start;
            let mut body_end = None;
            while scan < chars.len() {
                if Self::is_sentence_end(chars[scan]) {
                    let after_closers = Self::skip_sentence_closers(chars, scan + 1);
                    if after_closers >= chars.len() || chars[after_closers].is_whitespace() {
                        body_end = Some(after_closers.saturating_sub(1));
                        break;
                    }
                    scan = after_closers;
                } else {
                    scan += 1;
                }
            }

            let body_end = body_end.unwrap_or_else(|| {
                let mut end = chars.len().saturating_sub(1);
                while end > start && chars[end].is_whitespace() {
                    end -= 1;
                }
                end
            });
            let mut around_end = body_end;
            while around_end + 1 < chars.len() && chars[around_end + 1].is_whitespace() {
                around_end += 1;
            }
            ranges.push((start, body_end, around_end));

            let Some(next_start) = Self::skip_sentence_space(chars, around_end + 1) else {
                break;
            };
            if next_start <= start {
                break;
            }
            start = next_start;
        }

        ranges
    }

    fn is_sentence_end(ch: char) -> bool {
        matches!(ch, '.' | '!' | '?')
    }

    fn skip_sentence_closers(chars: &[char], mut idx: usize) -> usize {
        while idx < chars.len() && matches!(chars[idx], '"' | '\'' | ')' | ']' | '}') {
            idx += 1;
        }
        idx
    }

    fn skip_sentence_space(chars: &[char], mut idx: usize) -> Option<usize> {
        while idx < chars.len() && chars[idx].is_whitespace() {
            idx += 1;
        }
        (idx < chars.len()).then_some(idx)
    }

    fn char_index_to_line_col(buffer: &Buffer, char_idx: usize) -> (usize, usize) {
        let mut remaining = char_idx;
        for line in 0..buffer.len_lines() {
            let len = buffer.line_len_including_newline(line);
            if remaining < len {
                return (line, remaining.min(buffer.line_len(line)));
            }
            remaining = remaining.saturating_sub(len);
        }

        let last_line = buffer.len_lines().saturating_sub(1);
        (last_line, buffer.line_len(last_line))
    }

    /// Find HTML/XML-style tag text object boundaries.
    fn find_tag_object(
        &self,
        modifier: TextObjectModifier,
    ) -> Option<(usize, usize, usize, usize)> {
        let buffer = &self.buffers[self.current_buffer_idx];
        let chars: Vec<char> = buffer.content().chars().collect();
        if chars.is_empty() {
            return None;
        }

        let tokens = Self::tag_tokens(&chars);
        let pairs = Self::tag_pairs(&tokens);
        let cursor_idx = buffer
            .line_col_to_char(self.cursor.line, self.cursor.col)
            .min(chars.len().saturating_sub(1));
        let &(open_idx, close_idx) = pairs
            .iter()
            .filter(|(open_idx, close_idx)| {
                cursor_idx >= tokens[*open_idx].start && cursor_idx <= tokens[*close_idx].end
            })
            .min_by_key(|(open_idx, close_idx)| {
                tokens[*close_idx]
                    .end
                    .saturating_sub(tokens[*open_idx].start)
            })?;

        let open = &tokens[open_idx];
        let close = &tokens[close_idx];
        let (start, end) = match modifier {
            TextObjectModifier::Inner => {
                let start = open.end + 1;
                let end = close.start.checked_sub(1)?;
                if start > end {
                    return None;
                }
                (start, end)
            }
            TextObjectModifier::Around => (open.start, close.end),
        };

        let (start_line, start_col) = Self::char_index_to_line_col(buffer, start);
        let (end_line, end_col) = Self::char_index_to_line_col(buffer, end);
        Some((start_line, start_col, end_line, end_col))
    }

    fn tag_pairs(tokens: &[TagToken]) -> Vec<(usize, usize)> {
        let mut stack: Vec<usize> = Vec::new();
        let mut pairs = Vec::new();

        for (idx, token) in tokens.iter().enumerate() {
            match token.kind {
                TagTokenKind::Open => stack.push(idx),
                TagTokenKind::SelfClosing => {}
                TagTokenKind::Close => {
                    if let Some(open_pos) = stack
                        .iter()
                        .rposition(|&open_idx| tokens[open_idx].name == token.name)
                    {
                        let open_idx = stack.remove(open_pos);
                        pairs.push((open_idx, idx));
                    }
                }
            }
        }

        pairs
    }

    fn tag_tokens(chars: &[char]) -> Vec<TagToken> {
        let mut tokens = Vec::new();
        let mut idx = 0;

        while idx < chars.len() {
            if chars[idx] != '<' {
                idx += 1;
                continue;
            }

            let Some(end) = (idx + 1..chars.len()).find(|&candidate| chars[candidate] == '>')
            else {
                break;
            };

            if let Some(token) = Self::parse_tag_token(chars, idx, end) {
                tokens.push(token);
            }
            idx = end + 1;
        }

        tokens
    }

    fn parse_tag_token(chars: &[char], start: usize, end: usize) -> Option<TagToken> {
        let mut idx = start + 1;
        while idx < end && chars[idx].is_whitespace() {
            idx += 1;
        }

        if idx >= end || matches!(chars[idx], '!' | '?') {
            return None;
        }

        let closing = chars[idx] == '/';
        if closing {
            idx += 1;
            while idx < end && chars[idx].is_whitespace() {
                idx += 1;
            }
        }

        let name_start = idx;
        while idx < end && Self::is_tag_name_char(chars[idx]) {
            idx += 1;
        }
        if idx == name_start {
            return None;
        }

        let name: String = chars[name_start..idx].iter().collect();
        let kind = if closing {
            TagTokenKind::Close
        } else if Self::is_self_closing_tag(chars, start, end) {
            TagTokenKind::SelfClosing
        } else {
            TagTokenKind::Open
        };

        Some(TagToken {
            name,
            start,
            end,
            kind,
        })
    }

    fn is_tag_name_char(ch: char) -> bool {
        ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ':')
    }

    fn is_self_closing_tag(chars: &[char], start: usize, end: usize) -> bool {
        let mut idx = end;
        while idx > start && chars[idx - 1].is_whitespace() {
            idx -= 1;
        }
        idx > start && chars[idx - 1] == '/'
    }

    /// Find quote text object boundaries
    fn find_quote_object(
        &self,
        modifier: TextObjectModifier,
        quote: char,
    ) -> Option<(usize, usize, usize, usize)> {
        let line = self.cursor.line;
        let col = self.cursor.col;
        let line_text: String = self.buffers[self.current_buffer_idx]
            .line(line)?
            .chars()
            .collect();

        let chars: Vec<char> = line_text.chars().collect();

        // Find opening quote (search backward and forward from cursor)
        let mut open_pos = None;
        let mut close_pos = None;

        // Check if we're inside quotes by finding quote pairs
        let mut in_quotes = false;
        let mut last_quote = None;

        for (i, &c) in chars.iter().enumerate() {
            if c == quote {
                if !in_quotes {
                    last_quote = Some(i);
                    in_quotes = true;
                } else {
                    // Found a pair. Vim takes the pair containing the cursor
                    // OR the first pair after it — quote objects seek
                    // forward on the line (:h a').
                    if let Some(start) = last_quote {
                        if col <= i {
                            open_pos = Some(start);
                            close_pos = Some(i);
                            break;
                        }
                    }
                    in_quotes = false;
                    last_quote = None;
                }
            }
        }

        let open = open_pos?;
        let close = close_pos?;

        match modifier {
            TextObjectModifier::Inner => {
                if close > open + 1 {
                    Some((line, open + 1, line, close - 1))
                } else {
                    // Empty quotes
                    None
                }
            }
            TextObjectModifier::Around => {
                // Vim's a" spans through trailing whitespace, or leading
                // whitespace when there is none trailing (:h a').
                let mut end = close;
                while chars.get(end + 1).is_some_and(|c| *c == ' ' || *c == '\t') {
                    end += 1;
                }
                let mut start = open;
                if end == close {
                    while start > 0
                        && chars
                            .get(start - 1)
                            .is_some_and(|c| *c == ' ' || *c == '\t')
                    {
                        start -= 1;
                    }
                }
                Some((line, start, line, end))
            }
        }
    }

    /// Find bracket text object boundaries with nesting support
    fn find_bracket_object(
        &self,
        modifier: TextObjectModifier,
        open_bracket: char,
        close_bracket: char,
    ) -> Option<(usize, usize, usize, usize)> {
        let cursor_line = self.cursor.line;
        let cursor_col = self.cursor.col;

        // Search backward for opening bracket
        let mut open_pos = None;
        let mut depth = 0;

        // First, search backward from cursor
        'outer: for line_idx in (0..=cursor_line).rev() {
            let line_text: String = self.buffers[self.current_buffer_idx]
                .line(line_idx)?
                .chars()
                .collect();
            let chars: Vec<char> = line_text.chars().collect();

            let start_col = if line_idx == cursor_line {
                cursor_col.min(chars.len().saturating_sub(1))
            } else {
                chars.len().saturating_sub(1)
            };

            for col in (0..=start_col).rev() {
                if col >= chars.len() {
                    continue;
                }
                let c = chars[col];
                if c == close_bracket {
                    depth += 1;
                } else if c == open_bracket {
                    if depth == 0 {
                        open_pos = Some((line_idx, col));
                        break 'outer;
                    }
                    depth -= 1;
                }
            }
        }

        let (open_line, open_col) = open_pos?;

        // Search forward for closing bracket
        let mut close_pos = None;
        depth = 0;

        'outer: for line_idx in open_line..self.buffers[self.current_buffer_idx].len_lines() {
            let line_text: String = self.buffers[self.current_buffer_idx]
                .line(line_idx)?
                .chars()
                .collect();
            let chars: Vec<char> = line_text.chars().collect();

            let start_col = if line_idx == open_line { open_col } else { 0 };

            for col in start_col..chars.len() {
                let c = chars[col];
                if c == open_bracket {
                    depth += 1;
                } else if c == close_bracket {
                    if depth == 1 {
                        close_pos = Some((line_idx, col));
                        break 'outer;
                    }
                    depth -= 1;
                }
            }
        }

        let (close_line, close_col) = close_pos?;

        match modifier {
            TextObjectModifier::Inner => {
                if close_line == open_line && close_col <= open_col + 1 {
                    // Empty brackets
                    None
                } else if close_line == open_line {
                    Some((open_line, open_col + 1, close_line, close_col - 1))
                } else {
                    // Multi-line
                    Some((
                        open_line,
                        open_col + 1,
                        close_line,
                        close_col.saturating_sub(1),
                    ))
                }
            }
            TextObjectModifier::Around => Some((open_line, open_col, close_line, close_col)),
        }
    }

    /// Delete text object
    pub fn delete_text_object(
        &mut self,
        text_object: TextObject,
        count: usize,
        register: Option<char>,
    ) {
        if let Some((start_line, start_col, end_line, end_col)) =
            self.find_text_object_range_with_count(text_object, count)
        {
            // Get text for register
            let text = self.get_range_text(start_line, start_col, end_line, end_col);

            // Record for undo
            self.begin_change();
            self.record_change(Change::delete(start_line, start_col, text.clone()));

            // Delete the range (inclusive)
            self.buffers[self.current_buffer_idx].delete_range(
                start_line,
                start_col,
                end_line,
                end_col + 1,
            );

            self.undo_stack.end_undo_group(start_line, start_col);

            // Store in register
            let is_small = !text.contains('\n');
            self.registers
                .delete(register, RegisterContent::Chars(text), is_small);

            // Move cursor to start
            self.cursor.line = start_line;
            self.cursor.col = start_col;
            self.clamp_cursor();
            self.scroll_to_cursor();
        }
    }

    /// Change text object (delete and enter insert mode)
    pub fn change_text_object(
        &mut self,
        text_object: TextObject,
        count: usize,
        register: Option<char>,
    ) {
        if let Some((start_line, start_col, end_line, end_col)) =
            self.find_text_object_range_with_count(text_object, count)
        {
            // Get text for register
            let text = self.get_range_text(start_line, start_col, end_line, end_col);

            // Record for undo (will be continued in insert mode)
            self.begin_change();
            self.record_change(Change::delete(start_line, start_col, text.clone()));

            // Delete the range (inclusive)
            self.buffers[self.current_buffer_idx].delete_range(
                start_line,
                start_col,
                end_line,
                end_col + 1,
            );

            // Store in register
            let is_small = !text.contains('\n');
            self.registers
                .delete(register, RegisterContent::Chars(text), is_small);

            // Enter insert mode (undo group stays open)
            self.enter_insert_mode_at_change(start_line, start_col);
        }
    }

    /// Yank text object
    pub fn yank_text_object(
        &mut self,
        text_object: TextObject,
        count: usize,
        register: Option<char>,
    ) {
        if let Some((start_line, start_col, end_line, end_col)) =
            self.find_text_object_range_with_count(text_object, count)
        {
            let text = self.get_range_text(start_line, start_col, end_line, end_col);
            self.registers.yank(register, RegisterContent::Chars(text));
            self.set_yank_marks(start_line, start_col, end_line, end_col, false);
            self.set_status("Yanked");
        }
    }

    /// `'[` and `']` around yanked text; a linewise yank spans whole lines.
    fn set_yank_marks(
        &mut self,
        start_line: usize,
        start_col: usize,
        end_line: usize,
        end_col: usize,
        linewise: bool,
    ) {
        let (start, end) = if linewise {
            ((start_line, 0), (end_line, usize::MAX))
        } else {
            ((start_line, start_col), (end_line, end_col))
        };
        self.undo_stack.set_op_marks(start, end);
    }

    /// Select text object in visual mode
    pub fn select_text_object(&mut self, text_object: TextObject) {
        // The line break is past the last word, so the selection stays as it is.
        if self.mode.is_visual()
            && self.cursor.col == self.buffer().line_len(self.cursor.line)
            && matches!(
                text_object.object_type,
                TextObjectType::Word | TextObjectType::BigWord
            )
        {
            return;
        }
        if let Some((start_line, start_col, end_line, end_col)) =
            self.find_text_object_range(text_object)
        {
            // Set visual selection to cover the text object
            self.visual.anchor_line = start_line;
            self.visual.anchor_col = start_col;
            self.cursor.line = end_line;
            self.cursor.col = end_col;

            // Make sure we're in visual mode
            if !self.mode.is_visual() {
                self.mode = Mode::Visual;
            }

            self.scroll_to_cursor();
        }
    }

    // ============================================
    // New Commands (r, J, zz/zt/zb, .)
    // ============================================

    /// Join current line with next line (J command)
    pub fn join_lines(&mut self) {
        // Use the addressable count: raw addressable_line_count() includes the trailing
        // rope sentinel, and joining "into" it silently eats the file's
        // final newline (found by fuzzing; Vim treats J on the last line
        // as a no-op).
        let total_lines = self.buffers[self.current_buffer_idx].addressable_line_count();
        if self.cursor.line >= total_lines.saturating_sub(1) {
            // Already on last line, nothing to join
            return;
        }

        // Get current line length (before newline)
        let current_line_len = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);

        // Find the position of the newline at end of current line
        // We need to delete that newline and leading whitespace from next line

        // Get the next line's content
        let next_line: String = self.buffers[self.current_buffer_idx]
            .line(self.cursor.line + 1)
            .map(|l| l.chars().collect())
            .unwrap_or_default();

        // Count leading whitespace to strip
        let leading_ws = next_line
            .chars()
            .take_while(|c| c.is_whitespace() && *c != '\n')
            .count();

        // Begin undo group
        self.begin_change();

        // Record deletion of the newline at end of current line (always happens)
        self.record_change(Change::delete(
            self.cursor.line,
            current_line_len,
            "\n".to_string(),
        ));

        // Record deletion of leading whitespace from next line (if any)
        if leading_ws > 0 {
            let ws: String = next_line.chars().take(leading_ws).collect();
            self.record_change(Change::delete(self.cursor.line, current_line_len, ws));
        }

        // Record insertion of single space ONLY if we will actually insert one
        // (space is only inserted when current line is non-empty AND next line has content)
        if current_line_len > 0
            && !next_line.is_empty()
            && !next_line.chars().all(|c| c.is_whitespace())
        {
            self.record_change(Change::insert(
                self.cursor.line,
                current_line_len,
                " ".to_string(),
            ));
        }

        // Delete the newline character at end of current line
        // This joins the lines together
        self.buffers[self.current_buffer_idx].delete_char(self.cursor.line, current_line_len);

        // Now the next line is joined. Remove leading whitespace and add single space
        if leading_ws > 0 {
            // Delete leading whitespace
            for _ in 0..leading_ws {
                self.buffers[self.current_buffer_idx]
                    .delete_char(self.cursor.line, current_line_len);
            }
        }

        // Insert a single space if the current line didn't end at column 0
        if current_line_len > 0
            && !next_line.is_empty()
            && !next_line.chars().all(|c| c.is_whitespace())
        {
            self.buffers[self.current_buffer_idx].insert_char(
                self.cursor.line,
                current_line_len,
                ' ',
            );
            // Position cursor at the space
            self.cursor.col = current_line_len;
        } else if current_line_len > 0 {
            self.cursor.col = current_line_len.saturating_sub(1);
        } else {
            self.cursor.col = 0;
        }

        self.set_join_marks(current_line_len);
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.clamp_cursor();
    }

    /// Vim's marks after J and gJ: `'[` at the end of the first line's
    /// original text, `']` at the end of the joined line.
    fn set_join_marks(&mut self, first_line_len: usize) {
        let line = self.cursor.line;
        let joined_len = self.buffers[self.current_buffer_idx].line_len(line);
        self.undo_stack
            .set_op_marks((line, first_line_len), (line, joined_len));
    }

    /// Join count lines total, matching Vim's J count behavior.
    pub fn join_lines_count(&mut self, count: usize) {
        let joins = count.max(2).saturating_sub(1);
        // One change for the whole count, so a single undo restores every
        // line like Vim; each join opens its own group otherwise.
        let first_line_len = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);
        self.undo_stack
            .begin_compound_group(self.cursor.line, self.cursor.col);
        for _ in 0..joins {
            let before = self.buffers[self.current_buffer_idx].len_lines();
            self.join_lines();
            if self.buffers[self.current_buffer_idx].len_lines() == before {
                break;
            }
        }
        self.set_join_marks(first_line_len);
        self.undo_stack
            .end_compound_group(self.cursor.line, self.cursor.col);
    }

    /// Join current line with next line without inserting space (gJ command)
    pub fn join_lines_no_space(&mut self) {
        // Addressable count, not len_lines(): see join_lines().
        let total_lines = self.buffers[self.current_buffer_idx].addressable_line_count();
        if self.cursor.line >= total_lines.saturating_sub(1) {
            // Already on last line, nothing to join
            return;
        }

        // Get current line length (before newline)
        let current_line_len = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);

        // Begin undo group
        self.begin_change();

        // Record the deletion of newline for undo
        self.record_change(Change::delete(
            self.cursor.line,
            current_line_len,
            "\n".to_string(),
        ));

        // Delete the newline character at end of current line
        // This joins the lines together without adding space or removing whitespace
        self.buffers[self.current_buffer_idx].delete_char(self.cursor.line, current_line_len);

        // Position cursor at the join point
        self.cursor.col = current_line_len;

        self.set_join_marks(current_line_len);
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.clamp_cursor();
    }

    /// Join count lines total without inserting spaces, matching gJ with count.
    pub fn join_lines_no_space_count(&mut self, count: usize) {
        let joins = count.max(2).saturating_sub(1);
        let first_line_len = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);
        self.undo_stack
            .begin_compound_group(self.cursor.line, self.cursor.col);
        for _ in 0..joins {
            let before = self.buffers[self.current_buffer_idx].len_lines();
            self.join_lines_no_space();
            if self.buffers[self.current_buffer_idx].len_lines() == before {
                break;
            }
        }
        self.set_join_marks(first_line_len);
        self.undo_stack
            .end_compound_group(self.cursor.line, self.cursor.col);
    }

    // ============================================
    // Surround operations (vim-surround style)
    // ============================================

    /// Delete surrounding pair (ds command)
    pub fn delete_surrounding(&mut self, surround_char: char) {
        let (open, close) = Self::get_surround_pair(surround_char);

        // Find the surrounding pair
        if let Some((start_pos, end_pos)) = self.find_surrounding_pair(open, close) {
            self.begin_change();

            // Delete closing char first (so positions don't shift)
            self.record_change(Change::delete(end_pos.0, end_pos.1, close.to_string()));
            self.buffers[self.current_buffer_idx].delete_char(end_pos.0, end_pos.1);

            // Delete opening char
            self.record_change(Change::delete(start_pos.0, start_pos.1, open.to_string()));
            self.buffers[self.current_buffer_idx].delete_char(start_pos.0, start_pos.1);

            // Adjust cursor if needed
            if self.cursor.line == start_pos.0 && self.cursor.col > start_pos.1 {
                self.cursor.col = self.cursor.col.saturating_sub(1);
            }

            self.undo_stack
                .end_undo_group(self.cursor.line, self.cursor.col);
            self.clamp_cursor();
        } else {
            self.set_status(format!("No surrounding {} found", surround_char));
        }
    }

    /// Change surrounding pair (cs command)
    pub fn change_surrounding(&mut self, old_char: char, new_char: char) {
        let (old_open, old_close) = Self::get_surround_pair(old_char);
        let (new_open, new_close) = Self::get_surround_pair(new_char);

        // Find the surrounding pair
        if let Some((start_pos, end_pos)) = self.find_surrounding_pair(old_open, old_close) {
            self.begin_change();

            // Replace closing char first (so positions don't shift for same-line pairs)
            self.record_change(Change::delete(end_pos.0, end_pos.1, old_close.to_string()));
            self.buffers[self.current_buffer_idx].delete_char(end_pos.0, end_pos.1);
            self.record_change(Change::insert(end_pos.0, end_pos.1, new_close.to_string()));
            self.buffers[self.current_buffer_idx].insert_char(end_pos.0, end_pos.1, new_close);

            // Replace opening char
            self.record_change(Change::delete(
                start_pos.0,
                start_pos.1,
                old_open.to_string(),
            ));
            self.buffers[self.current_buffer_idx].delete_char(start_pos.0, start_pos.1);
            self.record_change(Change::insert(
                start_pos.0,
                start_pos.1,
                new_open.to_string(),
            ));
            self.buffers[self.current_buffer_idx].insert_char(start_pos.0, start_pos.1, new_open);

            self.undo_stack
                .end_undo_group(self.cursor.line, self.cursor.col);
        } else {
            self.set_status(format!("No surrounding {} found", old_char));
        }
    }

    /// Add surrounding to text object (ys command)
    pub fn add_surrounding(&mut self, text_object: crate::input::TextObject, surround_char: char) {
        let (open, close) = Self::get_surround_pair(surround_char);

        // Find the range of the text object
        if let Some((start_line, start_col, end_line, end_col)) =
            self.find_text_object_range(text_object)
        {
            self.begin_change();

            // Insert closing char first (so start position doesn't shift if on same line)
            let close_col = if start_line == end_line {
                end_col + 1
            } else {
                end_col + 1
            };
            self.record_change(Change::insert(end_line, close_col, close.to_string()));
            self.buffers[self.current_buffer_idx].insert_char(end_line, close_col, close);

            // Insert opening char
            self.record_change(Change::insert(start_line, start_col, open.to_string()));
            self.buffers[self.current_buffer_idx].insert_char(start_line, start_col, open);

            self.undo_stack
                .end_undo_group(self.cursor.line, self.cursor.col);
        } else {
            self.set_status("Could not find text object");
        }
    }

    /// Add surrounding to a motion range (ys{motion}{char}).
    pub fn add_surrounding_motion(&mut self, motion: Motion, count: usize, surround_char: char) {
        let (open, close) = Self::get_surround_pair(surround_char);

        if let Some((start_line, start_col, end_line, end_col)) = self.motion_range(motion, count) {
            self.begin_change();
            self.record_change(Change::insert(end_line, end_col + 1, close.to_string()));
            self.buffers[self.current_buffer_idx].insert_char(end_line, end_col + 1, close);
            self.record_change(Change::insert(start_line, start_col, open.to_string()));
            self.buffers[self.current_buffer_idx].insert_char(start_line, start_col, open);
            self.cursor.line = start_line;
            self.cursor.col = start_col;
            self.undo_stack
                .end_undo_group(self.cursor.line, self.cursor.col);
            self.clamp_cursor();
            self.scroll_to_cursor();
        }
    }

    /// Add surrounding to the current line (yss{char}).
    pub fn add_surrounding_line(&mut self, surround_char: char) {
        let (open, close) = Self::get_surround_pair(surround_char);
        let line = self.cursor.line;
        let line_len = self.buffers[self.current_buffer_idx].line_len(line);

        self.begin_change();
        self.record_change(Change::insert(line, line_len, close.to_string()));
        self.buffers[self.current_buffer_idx].insert_char(line, line_len, close);
        self.record_change(Change::insert(line, 0, open.to_string()));
        self.buffers[self.current_buffer_idx].insert_char(line, 0, open);
        self.cursor.col = 0;
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.clamp_cursor();
    }

    // ============================================
    // Comment toggle operations (gcc, gc{motion})
    // ============================================

    /// Toggle comment on the current line (gcc command)
    pub fn toggle_comment_line(&mut self) {
        self.toggle_comment_lines(self.cursor.line, self.cursor.line);
    }

    /// Toggle comment on a range of lines (gc{motion} command)
    /// Uses the vim convention: if any line is uncommented, comment all; otherwise uncomment all
    pub fn toggle_comment_lines(&mut self, start_line: usize, end_line: usize) {
        let language = self.syntax.language_name();
        let comment_start = crate::syntax::get_comment_string(language);
        let comment_end = crate::syntax::get_comment_end(language);
        let buffer = &self.buffers[self.current_buffer_idx];

        // Determine if we should comment or uncomment
        // If any line is not commented, we comment all; if all are commented, uncomment all
        let mut all_commented = true;
        for line_num in start_line..=end_line {
            if line_num >= buffer.len_lines() {
                break;
            }
            if !self.is_line_commented(line_num, comment_start) {
                all_commented = false;
                break;
            }
        }

        self.begin_change();

        if all_commented {
            // Uncomment all lines
            for line_num in start_line..=end_line {
                if line_num >= self.buffers[self.current_buffer_idx].len_lines() {
                    break;
                }
                self.uncomment_line(line_num, comment_start, comment_end);
            }
        } else {
            // Comment all lines
            for line_num in start_line..=end_line {
                if line_num >= self.buffers[self.current_buffer_idx].len_lines() {
                    break;
                }
                self.comment_line(line_num, comment_start, comment_end);
            }
        }

        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.mark_buffer_modified(self.current_buffer_idx);
    }

    /// Check if a line is commented
    fn is_line_commented(&self, line_num: usize, comment_start: &str) -> bool {
        let buffer = &self.buffers[self.current_buffer_idx];
        if let Some(line) = buffer.line(line_num) {
            let line_str: String = line.chars().collect();
            let trimmed = line_str.trim_start();
            // Empty lines are considered "commented" for the all_commented check
            if trimmed.is_empty() {
                return true;
            }
            trimmed.starts_with(comment_start.trim_end())
        } else {
            true
        }
    }

    /// Comment a single line
    fn comment_line(&mut self, line_num: usize, comment_start: &str, comment_end: Option<&str>) {
        let buffer = &self.buffers[self.current_buffer_idx];
        if let Some(line) = buffer.line(line_num) {
            let line_str: String = line.chars().collect();
            let line_str = line_str.trim_end_matches('\n');

            // Find the indentation
            let indent_len = line_str.len() - line_str.trim_start().len();

            // Skip empty lines
            if line_str.trim().is_empty() {
                return;
            }

            // Record deletion of entire line content
            self.record_change(Change::delete(line_num, 0, line_str.to_string()));

            // Build new line with comment
            let indent = &line_str[..indent_len];
            let content = &line_str[indent_len..];
            let new_line = if let Some(end) = comment_end {
                format!("{}{}{}{}", indent, comment_start, content, end)
            } else {
                format!("{}{}{}", indent, comment_start, content)
            };

            // Delete old content and insert new
            let old_len = self.buffers[self.current_buffer_idx].line_len(line_num);
            for _ in 0..old_len {
                self.buffers[self.current_buffer_idx].delete_char(line_num, 0);
            }

            self.record_change(Change::insert(line_num, 0, new_line.clone()));
            self.buffers[self.current_buffer_idx].insert_str(line_num, 0, &new_line);
        }
    }

    /// Uncomment a single line
    fn uncomment_line(&mut self, line_num: usize, comment_start: &str, comment_end: Option<&str>) {
        let buffer = &self.buffers[self.current_buffer_idx];
        if let Some(line) = buffer.line(line_num) {
            let line_str: String = line.chars().collect();
            let line_str = line_str.trim_end_matches('\n');
            let trimmed = line_str.trim_start();

            // Check if line is commented
            let comment_prefix = comment_start.trim_end();
            if !trimmed.starts_with(comment_prefix) {
                return;
            }

            let indent_len = line_str.len() - trimmed.len();
            let indent = &line_str[..indent_len];

            // Remove comment prefix
            let mut content = &trimmed[comment_prefix.len()..];

            // Remove leading space after comment if present
            if content.starts_with(' ') {
                content = &content[1..];
            }

            // Remove comment suffix if present
            if let Some(end) = comment_end {
                let end_trimmed = end.trim_start();
                if content.ends_with(end_trimmed) {
                    content = &content[..content.len() - end_trimmed.len()];
                    // Remove trailing space before comment end
                    content = content.trim_end();
                }
            }

            // Record deletion of entire line content
            self.record_change(Change::delete(line_num, 0, line_str.to_string()));

            let new_line = format!("{}{}", indent, content);

            // Delete old content and insert new
            let old_len = self.buffers[self.current_buffer_idx].line_len(line_num);
            for _ in 0..old_len {
                self.buffers[self.current_buffer_idx].delete_char(line_num, 0);
            }

            self.record_change(Change::insert(line_num, 0, new_line.clone()));
            self.buffers[self.current_buffer_idx].insert_str(line_num, 0, &new_line);
        }
    }

    // ============================================
    // Indent/Dedent operations
    // ============================================

    /// Indent a range of lines by one level
    pub fn indent_lines(&mut self, start_line: usize, end_line: usize) {
        let indent_str = " ".repeat(self.get_effective_tab_width());
        let buffer = &self.buffers[self.current_buffer_idx];
        let max_line = buffer.len_lines().saturating_sub(1);
        let end_line = end_line.min(max_line);

        self.begin_change();

        for line_num in start_line..=end_line {
            // Get current line content
            if let Some(line) = self.buffers[self.current_buffer_idx].line(line_num) {
                let line_str: String = line.chars().collect();
                let line_str = line_str.trim_end_matches('\n');

                // Skip empty lines
                if line_str.is_empty() {
                    continue;
                }

                // Record insertion for undo
                self.record_change(Change::insert(line_num, 0, indent_str.clone()));

                // Insert the indentation at the beginning
                self.buffers[self.current_buffer_idx].insert_str(line_num, 0, &indent_str);
            }
        }

        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.mark_buffer_modified(self.current_buffer_idx);

        // Move cursor to first non-blank of first line
        self.cursor.line = start_line;
        self.cursor.col = self.find_first_non_blank(start_line);
        self.clamp_cursor();
    }

    /// Dedent a range of lines by one level
    pub fn dedent_lines(&mut self, start_line: usize, end_line: usize) {
        let tab_width = self.get_effective_tab_width();
        let buffer = &self.buffers[self.current_buffer_idx];
        let max_line = buffer.len_lines().saturating_sub(1);
        let end_line = end_line.min(max_line);

        self.begin_change();

        for line_num in start_line..=end_line {
            // Get current line content
            if let Some(line) = self.buffers[self.current_buffer_idx].line(line_num) {
                let line_str: String = line.chars().collect();

                // Count leading whitespace
                let mut spaces_to_remove = 0;
                for ch in line_str.chars() {
                    if ch == ' ' && spaces_to_remove < tab_width {
                        spaces_to_remove += 1;
                    } else if ch == '\t' && spaces_to_remove < tab_width {
                        // Treat tab as filling to tab_width
                        spaces_to_remove = tab_width;
                        break;
                    } else {
                        break;
                    }
                }

                if spaces_to_remove == 0 {
                    continue;
                }

                // Record deletion for undo
                let deleted_text: String = line_str.chars().take(spaces_to_remove).collect();
                self.record_change(Change::delete(line_num, 0, deleted_text));

                // Delete the leading whitespace
                for _ in 0..spaces_to_remove {
                    self.buffers[self.current_buffer_idx].delete_char(line_num, 0);
                }
            }
        }

        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.mark_buffer_modified(self.current_buffer_idx);

        // Move cursor to first non-blank of first line
        self.cursor.line = start_line;
        self.cursor.col = self.find_first_non_blank(start_line);
        self.clamp_cursor();
    }

    /// Indent with motion (>{motion})
    pub fn indent_motion(&mut self, motion: Motion, count: usize) {
        // Get the line range affected by the motion
        if let Some((start_line, _, end_line, _)) = self.motion_range(motion, count) {
            self.indent_lines(start_line, end_line);
        }
    }

    /// Dedent with motion (<{motion})
    pub fn dedent_motion(&mut self, motion: Motion, count: usize) {
        // Get the line range affected by the motion
        if let Some((start_line, _, end_line, _)) = self.motion_range(motion, count) {
            self.dedent_lines(start_line, end_line);
        }
    }

    /// Auto-indent a range of lines based on surrounding delimiters and syntax when available.
    pub fn auto_indent_lines(&mut self, start_line: usize, end_line: usize) {
        let buffer = &self.buffers[self.current_buffer_idx];
        if buffer.len_lines() == 0 {
            return;
        }

        let max_line = buffer.len_lines().saturating_sub(1);
        let start_line = start_line.min(max_line);
        let end_line = end_line.min(max_line);
        if start_line > end_line {
            return;
        }

        self.begin_change();
        let mut changed = false;
        // Carried down the range so each line is counted once. Re-indenting
        // only touches leading blanks, so the count stays right as lines change.
        let mut next_level = self.bracket_level_before_line(start_line);

        for line_num in start_line..=end_line {
            let Some(line) = self.buffers[self.current_buffer_idx].line(line_num) else {
                continue;
            };
            let line_str: String = line.chars().collect();
            let line_without_newline = line_str.trim_end_matches('\n');
            let bracket_level = next_level;
            next_level = Self::bracket_level_after_line(bracket_level, &line_str);

            if line_without_newline.trim().is_empty() {
                continue;
            }

            let old_indent_len = line_without_newline
                .chars()
                .take_while(|ch| *ch == ' ' || *ch == '\t')
                .count();
            let old_indent: String = line_without_newline.chars().take(old_indent_len).collect();
            let new_indent =
                " ".repeat(self.expected_auto_indent_for_line(line_num, bracket_level));

            if old_indent == new_indent {
                continue;
            }

            if !old_indent.is_empty() {
                self.record_change(Change::delete(line_num, 0, old_indent.clone()));
                self.buffers[self.current_buffer_idx].delete_range(
                    line_num,
                    0,
                    line_num,
                    old_indent_len,
                );
            }

            if !new_indent.is_empty() {
                self.record_change(Change::insert(line_num, 0, new_indent.clone()));
                self.buffers[self.current_buffer_idx].insert_str(line_num, 0, &new_indent);
            }

            changed = true;
        }

        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);

        if changed {
            self.mark_buffer_modified(self.current_buffer_idx);
            self.parse_current_buffer();
        }

        self.cursor.line = start_line;
        self.cursor.col = self.find_first_non_blank(start_line);
        self.clamp_cursor();
    }

    /// `bracket_level` is the number of unclosed brackets above `line_num`.
    fn expected_auto_indent_for_line(&mut self, line_num: usize, bracket_level: usize) -> usize {
        let tab_width = self.get_effective_tab_width();
        if tab_width == 0 {
            return 0;
        }

        let fallback = self.delimiter_auto_indent_for_line(line_num, bracket_level);

        if line_num == 0 {
            return if self.line_starts_with_closing_delimiter(line_num) {
                fallback.saturating_sub(tab_width)
            } else {
                fallback
            };
        }

        // Reparse only when the buffer actually changed since the last parse.
        // During a range re-indent every changed line bumps the version, so
        // this still parses per changed line, but incrementally (microseconds
        // instead of a full parse); clean lines cost nothing.
        if self.buffers[self.current_buffer_idx].version() != self.last_syntax_version {
            self.parse_current_buffer();
        }

        let prev_line = line_num.saturating_sub(1);
        let prev_col = self.buffers[self.current_buffer_idx].line_len(prev_line);
        let Some(cursor_byte) = self.syntax.position_to_byte(prev_line, prev_col) else {
            return fallback;
        };
        let Some((tree, source)) = self.syntax.get_tree_and_source() else {
            return fallback;
        };

        let mut indent = crate::indent::calculate_indent(tree, source, cursor_byte, tab_width);

        if let Some(bracket) = self.line_start_closing_delimiter(line_num) {
            if let Some(current_byte) = self.syntax.position_to_byte(line_num, 0) {
                indent = crate::indent::calculate_closing_bracket_indent(
                    tree,
                    source,
                    current_byte,
                    bracket,
                )
                .unwrap_or_else(|| indent.saturating_sub(tab_width));
            } else {
                indent = indent.saturating_sub(tab_width);
            }
        }

        if indent == 0 && fallback > 0 {
            fallback
        } else {
            indent
        }
    }

    fn delimiter_auto_indent_for_line(&self, line_num: usize, bracket_level: usize) -> usize {
        // A leading closer dedents its own line only. The level carried to the
        // next line counts that closer with the rest of the line.
        let level = if self.line_starts_with_closing_delimiter(line_num) {
            bracket_level.saturating_sub(1)
        } else {
            bracket_level
        };

        level * self.get_effective_tab_width()
    }

    /// Unclosed brackets in the lines above `line_num`.
    fn bracket_level_before_line(&self, line_num: usize) -> usize {
        let buffer = &self.buffers[self.current_buffer_idx];
        (0..line_num)
            .filter_map(|idx| buffer.line(idx))
            .fold(0, |level, line| {
                Self::bracket_level_after_line(level, &std::borrow::Cow::from(line))
            })
    }

    /// The bracket level below `line`, given the level above it. A closer with
    /// nothing to close leaves the level at 0, so lines must be fed in order.
    fn bracket_level_after_line(level: usize, line: &str) -> usize {
        Self::code_portion_before_line_comment(line)
            .chars()
            .fold(level, |level, ch| match ch {
                '{' | '[' | '(' => level.saturating_add(1),
                '}' | ']' | ')' => level.saturating_sub(1),
                _ => level,
            })
    }

    fn line_starts_with_closing_delimiter(&self, line_num: usize) -> bool {
        self.line_start_closing_delimiter(line_num).is_some()
    }

    fn line_start_closing_delimiter(&self, line_num: usize) -> Option<char> {
        let line = self.buffers[self.current_buffer_idx].line(line_num)?;
        let line_str: String = line.chars().collect();
        line_str
            .trim_start()
            .chars()
            .next()
            .and_then(|ch| match ch {
                '}' | ']' | ')' => Some(ch),
                _ => None,
            })
    }

    fn code_portion_before_line_comment(line: &str) -> &str {
        line.split_once("//")
            .map(|(code, _)| code)
            .unwrap_or(line)
            .trim_end_matches('\n')
    }

    /// Auto-indent with motion (={motion}).
    pub fn auto_indent_motion(&mut self, motion: Motion, count: usize) {
        // Same range as > and <: the pure apply_motion has no viewport, so
        // =H, =M and =L would reindent from the top of the file.
        if let Some((start_line, _, end_line, _)) = self.motion_range(motion, count) {
            self.auto_indent_lines(start_line, end_line);
        }
    }

    /// Indent current line and count-1 lines below (>> operation)
    pub fn indent_line(&mut self, count: usize) {
        let start_line = self.cursor.line;
        let end_line = start_line + count.saturating_sub(1);
        self.indent_lines(start_line, end_line);
    }

    /// Auto-indent current line and count-1 lines below (== operation).
    pub fn auto_indent_line(&mut self, count: usize) {
        let start_line = self.cursor.line;
        let end_line = start_line + count.saturating_sub(1);
        self.auto_indent_lines(start_line, end_line);
    }

    /// Increase indentation of the current line while preserving insert position.
    pub fn indent_current_line_in_insert_mode(&mut self) {
        let tab_width = self.get_effective_tab_width();
        if tab_width == 0 {
            return;
        }

        let line = self.cursor.line;
        if line >= self.buffers[self.current_buffer_idx].len_lines() {
            return;
        }

        let indent = " ".repeat(tab_width);
        self.record_change(Change::insert(line, 0, indent.clone()));
        self.buffers[self.current_buffer_idx].insert_str(line, 0, &indent);
        self.cursor.col += tab_width;
        self.scroll_to_cursor();
    }

    /// Dedent current line and count-1 lines below (<< operation)
    pub fn dedent_line(&mut self, count: usize) {
        let start_line = self.cursor.line;
        let end_line = start_line + count.saturating_sub(1);
        self.dedent_lines(start_line, end_line);
    }

    /// Decrease indentation of the current line while preserving insert position.
    pub fn dedent_current_line_in_insert_mode(&mut self) {
        let tab_width = self.get_effective_tab_width();
        if tab_width == 0 {
            return;
        }

        let line = self.cursor.line;
        let Some(line_text) = self.buffers[self.current_buffer_idx].line(line) else {
            return;
        };

        let mut chars_to_remove = 0;
        let mut indent_width = 0;
        for ch in line_text.chars() {
            if indent_width >= tab_width {
                break;
            }

            match ch {
                ' ' => {
                    chars_to_remove += 1;
                    indent_width += 1;
                }
                '\t' => {
                    chars_to_remove += 1;
                    break;
                }
                _ => break,
            }
        }

        if chars_to_remove == 0 {
            return;
        }

        let deleted_text: String = line_text.chars().take(chars_to_remove).collect();
        self.record_change(Change::delete(line, 0, deleted_text));

        for _ in 0..chars_to_remove {
            self.buffers[self.current_buffer_idx].delete_char(line, 0);
        }

        self.cursor.col = self.cursor.col.saturating_sub(chars_to_remove);
        self.scroll_to_cursor();
    }

    /// Indent text object
    pub fn indent_text_object(&mut self, text_object: TextObject) {
        if let Some((start_line, _, end_line, _)) = self.find_text_object_range(text_object) {
            self.indent_lines(start_line, end_line);
        }
    }

    /// Dedent text object
    pub fn dedent_text_object(&mut self, text_object: TextObject) {
        if let Some((start_line, _, end_line, _)) = self.find_text_object_range(text_object) {
            self.dedent_lines(start_line, end_line);
        }
    }

    /// Auto-indent text object.
    pub fn auto_indent_text_object(&mut self, text_object: TextObject) {
        if let Some((start_line, _, end_line, _)) = self.find_text_object_range(text_object) {
            self.auto_indent_lines(start_line, end_line);
        }
    }

    // ============================================
    // Case transformation operations
    // ============================================

    /// Transform the case of text in a range
    pub fn transform_case(
        &mut self,
        start_line: usize,
        start_col: usize,
        end_line: usize,
        end_col: usize,
        op: CaseOperator,
    ) {
        let text = self.get_range_text(start_line, start_col, end_line, end_col);
        if text.is_empty() {
            return;
        }

        let transformed: String = match op {
            CaseOperator::Lowercase => text.to_lowercase(),
            CaseOperator::Uppercase => text.to_uppercase(),
            CaseOperator::ToggleCase => text
                .chars()
                .map(|c| {
                    if c.is_lowercase() {
                        c.to_uppercase().next().unwrap_or(c)
                    } else if c.is_uppercase() {
                        c.to_lowercase().next().unwrap_or(c)
                    } else {
                        c
                    }
                })
                .collect(),
        };

        if text == transformed {
            return;
        }

        self.begin_change();

        // Record one replacement. As a delete plus an insert, a range that
        // covers the whole buffer would hand the insert an empty buffer,
        // and record_change would add a second final newline (#294).
        self.record_change(Change::new(
            start_line,
            start_col,
            text.clone(),
            transformed.clone(),
        ));

        // Replace the original text
        self.buffers[self.current_buffer_idx].delete_range(
            start_line,
            start_col,
            end_line,
            end_col + 1,
        );
        self.buffers[self.current_buffer_idx].insert_str(start_line, start_col, &transformed);

        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.mark_buffer_modified(self.current_buffer_idx);
        self.clamp_cursor();
    }

    /// Case transformation with motion (gu{motion}, gU{motion}, g~{motion})
    pub fn case_motion(&mut self, op: CaseOperator, motion: Motion, count: usize) {
        if let Some((start_line, start_col, end_line, end_col)) = self.motion_range(motion, count) {
            let original_col = self.cursor.col;
            self.transform_case(start_line, start_col, end_line, end_col, op);
            // Move cursor to start of range; a linewise motion keeps the
            // column (gUj leaves the cursor where it was).
            self.cursor.line = start_line;
            self.cursor.col = if Self::motion_is_linewise(motion) {
                original_col
            } else {
                start_col
            };
            self.clamp_cursor();
        }
    }

    /// Toggle case for count characters from cursor (~ command).
    pub fn toggle_case_chars(&mut self, count: usize) {
        let line_len = self.buffers[self.current_buffer_idx].line_len(self.cursor.line);
        if line_len == 0 || self.cursor.col >= line_len {
            return;
        }

        let start_col = self.cursor.col;
        let end_col = (start_col + count.max(1) - 1).min(line_len.saturating_sub(1));
        self.transform_case(
            self.cursor.line,
            start_col,
            self.cursor.line,
            end_col,
            CaseOperator::ToggleCase,
        );
        // Vim advances the cursor one past the last toggled char, clamped
        // to the line's last character (:h ~).
        self.cursor.col = (end_col + 1).min(line_len.saturating_sub(1));
        self.clamp_cursor();
    }

    /// Case transformation on current line (guu, gUU, g~~)
    pub fn case_line(&mut self, op: CaseOperator, count: usize) {
        let start_line = self.cursor.line;
        let buffer = &self.buffers[self.current_buffer_idx];
        let end_line =
            (start_line + count.saturating_sub(1)).min(buffer.len_lines().saturating_sub(1));

        self.begin_change();

        for line_num in start_line..=end_line {
            if let Some(line) = self.buffers[self.current_buffer_idx].line(line_num) {
                let line_str: String = line.chars().collect();
                let line_str = line_str.trim_end_matches('\n');
                if line_str.is_empty() {
                    continue;
                }

                let transformed: String = match op {
                    CaseOperator::Lowercase => line_str.to_lowercase(),
                    CaseOperator::Uppercase => line_str.to_uppercase(),
                    CaseOperator::ToggleCase => line_str
                        .chars()
                        .map(|c| {
                            if c.is_lowercase() {
                                c.to_uppercase().next().unwrap_or(c)
                            } else if c.is_uppercase() {
                                c.to_lowercase().next().unwrap_or(c)
                            } else {
                                c
                            }
                        })
                        .collect(),
                };

                if line_str != transformed {
                    // Record deletion
                    self.record_change(Change::delete(line_num, 0, line_str.to_string()));

                    // Delete old content
                    let old_len = self.buffers[self.current_buffer_idx].line_len(line_num);
                    for _ in 0..old_len {
                        self.buffers[self.current_buffer_idx].delete_char(line_num, 0);
                    }

                    // Record and insert new content
                    self.record_change(Change::insert(line_num, 0, transformed.clone()));
                    self.buffers[self.current_buffer_idx].insert_str(line_num, 0, &transformed);
                }
            }
        }

        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        self.mark_buffer_modified(self.current_buffer_idx);

        // Move cursor to first non-blank of start line
        self.cursor.line = start_line;
        self.cursor.col = self.find_first_non_blank(start_line);
        self.clamp_cursor();
    }

    /// Case transformation on text object (guiw, gUaw, etc.)
    pub fn case_text_object(&mut self, op: CaseOperator, text_object: TextObject) {
        if let Some((start_line, start_col, end_line, end_col)) =
            self.find_text_object_range(text_object)
        {
            self.transform_case(start_line, start_col, end_line, end_col, op);
            // Move cursor to start of text object
            self.cursor.line = start_line;
            self.cursor.col = start_col;
        }
    }

    /// Case transformation on visual selection
    pub fn case_visual(&mut self, op: CaseOperator) {
        self.map_visual_selection_chars(|c| match op {
            CaseOperator::Lowercase => c.to_lowercase().collect(),
            CaseOperator::Uppercase => c.to_uppercase().collect(),
            CaseOperator::ToggleCase => {
                if c.is_lowercase() {
                    c.to_uppercase().collect()
                } else if c.is_uppercase() {
                    c.to_lowercase().collect()
                } else {
                    c.to_string()
                }
            }
        });
    }

    /// `{Visual}r{char}`: every selected character becomes `ch`.
    pub fn replace_visual_selection(&mut self, ch: char) {
        self.map_visual_selection_chars(|_| ch.to_string());
    }

    fn map_visual_selection_chars(&mut self, map: impl Fn(char) -> String) {
        let range = self.get_visual_range();
        self.map_visual_selection(self.mode, range, false, |line, from, to| {
            Some(
                line.chars()
                    .enumerate()
                    .map(|(col, c)| {
                        if col >= from && col <= to {
                            map(c)
                        } else {
                            c.to_string()
                        }
                    })
                    .collect(),
            )
        });
    }

    /// Give each line and the inclusive columns selected on it to `map`.
    /// Returning None skips the line. One undo group, cursor at the start.
    fn map_visual_selection(
        &mut self,
        mode: Mode,
        (start_line, start_col, end_line, end_col): (usize, usize, usize, usize),
        keep_empty: bool,
        mut map: impl FnMut(&str, usize, usize) -> Option<String>,
    ) {
        let linewise = mode == Mode::VisualLine;
        let block = mode == Mode::VisualBlock;
        let buffer_idx = self.current_buffer_idx;
        self.exit_visual_mode();

        // Cursor first, so both the change and its undo land on the
        // selection start like Vim.
        self.cursor.line = start_line;
        self.cursor.col = if linewise { 0 } else { start_col };
        self.begin_change();
        let mut changed = false;
        for line_idx in start_line..=end_line {
            let Some(line) = self.buffers[buffer_idx].line(line_idx) else {
                continue;
            };
            let line_str: String = line.chars().collect();
            let content_len = self.buffers[buffer_idx].line_len(line_idx);
            if content_len == 0 {
                continue;
            }
            let last = content_len - 1;
            let (from, to) = if linewise {
                (0, last)
            } else if block {
                (start_col, end_col.min(last))
            } else {
                let from = if line_idx == start_line { start_col } else { 0 };
                let to = if line_idx == end_line {
                    end_col.min(last)
                } else {
                    last
                };
                (from, to)
            };
            if from > to {
                continue;
            }
            let Some(new_line) = map(&line_str, from, to) else {
                continue;
            };
            if new_line != line_str {
                self.record_change(Change::replace_line(line_idx, line_str, new_line.clone()));
                self.buffers[buffer_idx].replace_line(line_idx, &new_line);
                changed = true;
            }
        }

        if keep_empty && !changed {
            self.undo_stack.keep_empty_group(start_line, end_line);
        }
        self.undo_stack
            .end_undo_group(self.cursor.line, self.cursor.col);
        if changed {
            self.mark_buffer_modified(buffer_idx);
        }
        self.clamp_cursor();
    }

    /// `{Visual}J` / `{Visual}gJ`: join the selected lines, at least two.
    pub fn join_visual(&mut self, with_spaces: bool) {
        let (start_line, _, end_line, _) = self.get_visual_range();
        let count = (end_line - start_line + 1).max(2);
        self.exit_visual_mode();
        self.cursor.line = start_line;
        if with_spaces {
            self.join_lines_count(count);
        } else {
            self.join_lines_no_space_count(count);
        }
    }

    /// `{Visual}=`: re-indent the selected lines, cursor on the first
    /// non-blank of the first one.
    pub fn auto_indent_visual(&mut self) {
        let (start_line, _, end_line, _) = self.get_visual_range();
        self.exit_visual_mode();
        self.auto_indent_lines(start_line, end_line);
        let buffer = &self.buffers[self.current_buffer_idx];
        let first_non_blank = (0..buffer.line_len(start_line))
            .find(|&col| {
                buffer
                    .char_at(start_line, col)
                    .is_some_and(|ch| !ch.is_whitespace())
            })
            .unwrap_or(0);
        self.cursor.line = start_line;
        self.cursor.col = first_non_blank;
        self.clamp_cursor();
    }

    // ============================================
    // Mark operations
    // ============================================

    /// Get a unique key for the current buffer (used for local marks)
    fn buffer_key(&self) -> String {
        if let Some(ref path) = self.buffers[self.current_buffer_idx].path {
            path.to_string_lossy().to_string()
        } else {
            format!("__unnamed_{}", self.current_buffer_idx)
        }
    }

    /// Set a mark at the current cursor position
    pub fn set_mark(&mut self, name: char) {
        if !Marks::is_valid_mark(name) {
            self.set_status(format!("Invalid mark: {}", name));
            return;
        }

        let buffer_key = self.buffer_key();
        let path = self.buffers[self.current_buffer_idx].path.clone();

        self.marks
            .set(&buffer_key, path, name, self.cursor.line, self.cursor.col);
        self.set_status(format!("Mark '{}' set", name));
    }

    /// Jump to the line of a mark (first non-blank character)
    pub fn goto_mark_line(&mut self, name: char) {
        if !Marks::is_valid_mark(name) {
            self.set_status(format!("Invalid mark: {}", name));
            return;
        }

        let buffer_key = self.buffer_key();

        // For global marks, we might need to open a different file
        if name.is_uppercase() {
            if let Some(mark) = self.marks.get_global(name) {
                if let Some(ref path) = mark.path {
                    // Check if we need to open a different file
                    let current_path = self.buffers[self.current_buffer_idx].path.as_ref();
                    if current_path != Some(path) {
                        // Store the mark info before opening file
                        let target_line = mark.line;
                        let path_clone = path.clone();

                        // Try to open the file (will be handled by main loop if needed)
                        if let Err(e) = self.open_file(path_clone) {
                            self.set_error(format!("Couldn't open the file for that mark: {}", e));
                            return;
                        }

                        // Jump to the line
                        self.cursor.line = target_line.min(
                            self.buffers[self.current_buffer_idx]
                                .len_lines()
                                .saturating_sub(1),
                        );
                        self.cursor.col = self.find_first_non_blank(self.cursor.line);
                        self.clamp_cursor();
                        self.scroll_to_cursor();
                        return;
                    }
                }
            }
        }

        // Local mark or global mark in current file
        if let Some(mark) = self.marks.get(&buffer_key, name) {
            // Record jump in jump list
            let current_path = self.buffers[self.current_buffer_idx].path.clone();
            self.jump_list
                .record(current_path, self.cursor.line, self.cursor.col);

            self.cursor.line = mark.line.min(
                self.buffers[self.current_buffer_idx]
                    .len_lines()
                    .saturating_sub(1),
            );
            self.cursor.col = self.find_first_non_blank(self.cursor.line);
            self.clamp_cursor();
            self.scroll_to_cursor();
        } else {
            self.set_status(format!("Mark '{}' not set", name));
        }
    }

    /// Jump to the exact position of a mark (line and column)
    pub fn goto_mark_exact(&mut self, name: char) {
        if !Marks::is_valid_mark(name) {
            self.set_status(format!("Invalid mark: {}", name));
            return;
        }

        let buffer_key = self.buffer_key();

        // For global marks, we might need to open a different file
        if name.is_uppercase() {
            if let Some(mark) = self.marks.get_global(name) {
                if let Some(ref path) = mark.path {
                    // Check if we need to open a different file
                    let current_path = self.buffers[self.current_buffer_idx].path.as_ref();
                    if current_path != Some(path) {
                        // Store the mark info before opening file
                        let target_line = mark.line;
                        let target_col = mark.col;
                        let path_clone = path.clone();

                        // Try to open the file
                        if let Err(e) = self.open_file(path_clone) {
                            self.set_error(format!("Couldn't open the file for that mark: {}", e));
                            return;
                        }

                        // Jump to the exact position
                        self.cursor.line = target_line.min(
                            self.buffers[self.current_buffer_idx]
                                .len_lines()
                                .saturating_sub(1),
                        );
                        self.cursor.col = target_col;
                        self.clamp_cursor();
                        self.scroll_to_cursor();
                        return;
                    }
                }
            }
        }

        // Local mark or global mark in current file
        if let Some(mark) = self.marks.get(&buffer_key, name) {
            // Record jump in jump list
            let current_path = self.buffers[self.current_buffer_idx].path.clone();
            self.jump_list
                .record(current_path, self.cursor.line, self.cursor.col);

            self.cursor.line = mark.line.min(
                self.buffers[self.current_buffer_idx]
                    .len_lines()
                    .saturating_sub(1),
            );
            self.cursor.col = mark.col;
            self.clamp_cursor();
            self.scroll_to_cursor();
        } else {
            self.set_status(format!("Mark '{}' not set", name));
        }
    }

    /// Get the open and close characters for a surround pair
    fn get_surround_pair(c: char) -> (char, char) {
        match c {
            '(' | ')' => ('(', ')'),
            '[' | ']' => ('[', ']'),
            '{' | '}' => ('{', '}'),
            '<' | '>' => ('<', '>'),
            '"' => ('"', '"'),
            '\'' => ('\'', '\''),
            '`' => ('`', '`'),
            _ => (c, c), // Default to same char for both
        }
    }

    /// Find the positions of a surrounding pair around the cursor
    /// Returns (start_pos, end_pos) where pos is (line, col)
    fn find_surrounding_pair(
        &self,
        open: char,
        close: char,
    ) -> Option<((usize, usize), (usize, usize))> {
        let buffer = &self.buffers[self.current_buffer_idx];
        let line = self.cursor.line;
        let col = self.cursor.col;

        // For same open/close chars (quotes), use simpler logic
        if open == close {
            // Look on current line for quote pairs
            let line_content: String = buffer.line(line)?.chars().collect();
            let chars: Vec<char> = line_content.chars().collect();

            // Find all positions of the quote char
            let positions: Vec<usize> = chars
                .iter()
                .enumerate()
                .filter(|(_, c)| **c == open)
                .map(|(i, _)| i)
                .collect();

            // Find a pair that contains the cursor
            for i in (0..positions.len()).step_by(2) {
                if i + 1 < positions.len() {
                    let start = positions[i];
                    let end = positions[i + 1];
                    if col >= start && col <= end {
                        return Some(((line, start), (line, end)));
                    }
                }
            }
            return None;
        }

        // For bracket pairs, use balance counting
        // Search backward for opening bracket
        let mut depth = 0;
        let mut start_pos = None;

        // Search on current line from cursor backward
        let line_content: String = buffer.line(line)?.chars().collect();
        let chars: Vec<char> = line_content.chars().collect();

        let on_close = chars.get(col) == Some(&close);
        let escaped = |chars: &[char], i: usize| {
            on_close
                && (chars[i] == open || chars[i] == close || chars[i] == '"')
                && chars[..i].iter().rev().take_while(|&&c| c == '\\').count() % 2 == 1
        };

        for i in (0..(col + 1).min(chars.len())).rev() {
            if escaped(&chars, i) {
                continue;
            }
            if chars[i] == close && i != col {
                depth += 1;
            } else if chars[i] == open {
                if depth == 0 {
                    start_pos = Some((line, i));
                    break;
                }
                depth -= 1;
            }
        }

        // If not found on current line, search previous lines
        if start_pos.is_none() {
            for l in (0..line).rev() {
                let line_content: String = buffer.line(l)?.chars().collect();
                let chars: Vec<char> = line_content.chars().collect();
                for i in (0..chars.len()).rev() {
                    if escaped(&chars, i) {
                        continue;
                    }
                    if chars[i] == close {
                        depth += 1;
                    } else if chars[i] == open {
                        if depth == 0 {
                            start_pos = Some((l, i));
                            break;
                        }
                        depth -= 1;
                    }
                }
                if start_pos.is_some() {
                    break;
                }
            }
        }

        let start_pos = start_pos?;

        // Search forward for closing bracket
        depth = 0;
        let mut end_pos = None;

        // Start search from position after open bracket
        let start_search_line = start_pos.0;
        let start_search_col = start_pos.1 + 1;

        for l in start_search_line..buffer.len_lines() {
            let line_content: String = buffer.line(l)?.chars().collect();
            let chars: Vec<char> = line_content.chars().collect();
            let start_col = if l == start_search_line {
                start_search_col
            } else {
                0
            };

            // From a closing bracket, ignore quoted text only on the forward search.
            let literal = |i: usize| {
                on_close && i > 0 && chars[i - 1] == '\'' && chars.get(i + 1) == Some(&'\'')
            };
            let balanced_quotes = on_close
                && (0..chars.len())
                    .filter(|&i| chars[i] == '"' && !escaped(&chars, i) && !literal(i))
                    .count()
                    % 2
                    == 0;
            let mut quoted = false;
            for i in start_col..chars.len() {
                if escaped(&chars, i) || literal(i) {
                    continue;
                }
                if balanced_quotes && chars[i] == '"' {
                    quoted = !quoted;
                }
                if quoted {
                    continue;
                }
                if chars[i] == open {
                    depth += 1;
                } else if chars[i] == close {
                    if depth == 0 {
                        end_pos = Some((l, i));
                        break;
                    }
                    depth -= 1;
                }
            }
            if end_pos.is_some() {
                break;
            }
        }

        Some((start_pos, end_pos?))
    }

    /// Scroll viewport so cursor is at center of screen (zz command)
    pub fn scroll_cursor_center(&mut self) {
        let text_rows = self.active_pane_text_rows();
        let half = text_rows.saturating_sub(1) / 2;

        if self.cursor.line >= half {
            self.viewport_offset = self.cursor.line - half;
        } else {
            self.viewport_offset = 0;
        }
        // Sync to active pane for rendering
        if self.active_pane < self.panes.len() {
            self.panes[self.active_pane].viewport_offset = self.viewport_offset;
        }
    }

    /// Scroll viewport so cursor is near the top, respecting scrolloff (zt command)
    pub fn scroll_cursor_top(&mut self) {
        let text_rows = self.active_pane_text_rows();
        let scroll_off = self
            .settings
            .editor
            .scroll_off
            .min(text_rows.saturating_sub(1) / 2);
        self.viewport_offset = self.cursor.line.saturating_sub(scroll_off);
        // Sync to active pane for rendering
        if self.active_pane < self.panes.len() {
            self.panes[self.active_pane].viewport_offset = self.viewport_offset;
        }
    }

    /// Scroll viewport so cursor is near the bottom, respecting scrolloff (zb command)
    pub fn scroll_cursor_bottom(&mut self) {
        let text_rows = self.active_pane_text_rows();
        let scroll_off = self
            .settings
            .editor
            .scroll_off
            .min(text_rows.saturating_sub(1) / 2);
        let target_row = text_rows.saturating_sub(1).saturating_sub(scroll_off);
        self.viewport_offset = self.cursor.line.saturating_sub(target_row);
        // Sync to active pane for rendering
        if self.active_pane < self.panes.len() {
            self.panes[self.active_pane].viewport_offset = self.viewport_offset;
        }
    }

    /// Shared prelude of the `z` scroll keys (nvim's nv_zet): a count first
    /// goes to that line, so `5zt` puts line 5 at the top, and the `z<CR>`
    /// `z.` `z-` spellings then move to the first non-blank where `zt` `zz`
    /// `zb` keep the column.
    pub fn prepare_scroll_target(&mut self, count: Option<usize>, first_non_blank: bool) {
        if let Some(line) = count {
            let last = self.buffer().addressable_line_count().saturating_sub(1);
            self.cursor.line = line.saturating_sub(1).min(last);
            self.clamp_cursor();
        }
        if first_non_blank {
            self.cursor.col = self.find_first_non_blank(self.cursor.line);
        }
        // The renderer reads the pane mirror for relative numbers and the
        // cursor-line highlight, so a cursor move must sync it (the scroll
        // functions after this only sync the viewport).
        if self.active_pane < self.panes.len() {
            self.panes[self.active_pane].cursor = self.cursor;
        }
    }

    /// `zh` / `zl`: scroll the view `delta` columns (negative = left) with
    /// 'wrap' off. Like Vim's leftcol_changed, the cursor is pulled to the
    /// nearest visible column, and when its line ends before the new offset
    /// the view stops at that last character instead.
    pub fn scroll_columns(&mut self, delta: isize) {
        if self.settings.editor.wrap {
            return;
        }
        let width = self.text_area_width().max(1);
        self.h_offset = self.h_offset.saturating_add_signed(delta);
        let line_end = self.buffer().line_len(self.cursor.line).saturating_sub(1);
        self.cursor.col = self
            .cursor
            .col
            .max(self.h_offset)
            .min(self.h_offset + width - 1)
            .min(line_end);
        // Pulls h_offset back to the cursor when the line was too short,
        // and syncs the pane mirror.
        self.scroll_to_cursor();
    }

    /// `zH` / `zL`: scroll half a text width per count, left when negative.
    pub fn scroll_half_screen_columns(&mut self, count: isize) {
        let half = (self.text_area_width() / 2).max(1) as isize;
        self.scroll_columns(count.saturating_mul(half));
    }

    /// `zs`: scroll so the cursor column is the left edge of the screen.
    pub fn scroll_cursor_to_screen_start(&mut self) {
        if self.settings.editor.wrap {
            return;
        }
        self.h_offset = self.cursor.col;
        self.scroll_to_cursor();
    }

    /// `ze`: scroll so the cursor column is the right edge of the screen.
    pub fn scroll_cursor_to_screen_end(&mut self) {
        if self.settings.editor.wrap {
            return;
        }
        let width = self.text_area_width().max(1);
        self.h_offset = (self.cursor.col + 1).saturating_sub(width);
        self.scroll_to_cursor();
    }

    /// Target line of H, M and L in the active window. M is the middle of
    /// the lines actually shown, so a buffer shorter than the window
    /// centres on its own lines like Vim. H and L stay inside 'scrolloff'
    /// when moving, but an operator reaches the true top and bottom lines
    /// (:h H: "unless an operator is pending").
    fn screen_motion_target_line(
        &self,
        motion: Motion,
        count: usize,
        honour_scroll_off: bool,
    ) -> usize {
        if self.settings.editor.wrap && self.effective_wrap_width() > 0 {
            return self.wrapped_screen_motion_target_line(motion, count, honour_scroll_off);
        }
        let text_rows = self.active_pane_text_rows();
        let top = self.viewport_offset;
        let last = last_addressable_line(self.buffer());
        let (safe_top, safe_bottom) = if honour_scroll_off {
            self.screen_motion_safe_line_range()
        } else {
            (0, last)
        };
        match motion {
            Motion::ScreenTop => top
                .saturating_add(count.saturating_sub(1))
                .clamp(safe_top, safe_bottom),
            Motion::ScreenBottom => top
                .saturating_add(text_rows.saturating_sub(1))
                .saturating_sub(count.saturating_sub(1))
                .clamp(safe_top, safe_bottom),
            _ => {
                let shown = text_rows.min(last.saturating_sub(top) + 1).max(1);
                (top + (shown + 1) / 2 - 1).min(last)
            }
        }
    }

    /// `screen_motion_target_line` for 'wrap', where a line can take several
    /// rows. L is the last line that fits whole, like Vim.
    fn wrapped_screen_motion_target_line(
        &self,
        motion: Motion,
        count: usize,
        honour_scroll_off: bool,
    ) -> usize {
        let text_rows = self.active_pane_text_rows();
        let last = last_addressable_line(self.buffer());
        let top = self.viewport_offset.min(last);
        let row_ends = self.wrapped_line_row_ends(top, last, text_rows);
        let bottom = top + row_ends.len().saturating_sub(1);

        let (safe_top, safe_bottom) = if honour_scroll_off {
            let scroll_off = self.settings.editor.scroll_off;
            // Same margin as scroll_wrapped_view_to_cursor, so that landing
            // here does not scroll.
            let margin = scroll_off.min(text_rows.saturating_sub(1) / 2);
            let safe_bottom = (top + 1..=bottom)
                .rev()
                .find(|line| row_ends[line - top - 1] + margin.min(last - line) < text_rows)
                .unwrap_or(top);
            let safe_top = if top == 0 {
                0
            } else {
                (top + scroll_off.min(text_rows / 2)).min(safe_bottom)
            };
            (safe_top, safe_bottom)
        } else {
            (0, last)
        };

        match motion {
            Motion::ScreenTop => top
                .saturating_add(count.saturating_sub(1))
                .clamp(safe_top, safe_bottom),
            Motion::ScreenBottom => bottom
                .saturating_sub(count.saturating_sub(1))
                .clamp(safe_top, safe_bottom),
            _ => {
                let used_rows = match row_ends.last() {
                    Some(&end) if bottom == last => end.min(text_rows),
                    _ => text_rows,
                };
                let middle = used_rows.div_ceil(2);
                (top + row_ends.partition_point(|&end| end < middle)).min(bottom)
            }
        }
    }

    /// Rows used from the top of the view through the end of each line, for
    /// the lines from `top` that fit whole in `text_rows`.
    fn wrapped_line_row_ends(&self, top: usize, last: usize, text_rows: usize) -> Vec<usize> {
        let wrap_width = self.effective_wrap_width();
        let tab_width = self.get_effective_tab_width();
        // With 'wrap', h_offset is the number of rows of the top line
        // scrolled off above the view.
        let hidden_rows = self.h_offset;
        let mut row_ends = Vec::new();
        let mut end = 0;
        for line_idx in top..=last {
            let Some(line) = self.buffer().line(line_idx) else {
                break;
            };
            let hidden = if line_idx == top { hidden_rows } else { 0 };
            let cap = text_rows + hidden + 1;
            let (rows, _) = Self::capped_wrapped_segment_rows(line, wrap_width, tab_width, cap);
            end += rows.saturating_sub(hidden);
            if end > text_rows {
                break;
            }
            row_ends.push(end);
        }
        row_ends
    }

    /// Repeat last change (. command)

    /// Apply motion with screen-relative awareness
    /// This overrides basic motion for H, M, L which need viewport info
    pub fn apply_motion(&mut self, motion: Motion, count: usize) {
        // Record jump for "jump motions" (motions that move cursor significantly)
        // These are motions that should be tracked in the jump list for Ctrl+o/Ctrl+i
        let is_jump_motion = matches!(
            motion,
            Motion::FileStart
                | Motion::FileEnd
                | Motion::GotoLine(_)
                | Motion::ScreenTop
                | Motion::ScreenMiddle
                | Motion::ScreenBottom
                | Motion::ParagraphForward
                | Motion::ParagraphBackward
                | Motion::MatchingBracket
        );
        if is_jump_motion {
            self.record_jump();
        }

        // Handle screen-relative motions specially
        match motion {
            // Vim leaves a visual endpoint alone when there is no line to move to.
            Motion::Up | Motion::HalfPageUp if self.mode.is_visual() && self.cursor.line == 0 => {}
            Motion::Down | Motion::HalfPageDown
                if self.mode.is_visual()
                    && self.cursor.line == last_addressable_line(self.buffer()) => {}
            Motion::Right if self.mode.is_visual() => {
                let end = self.buffer().line_len(self.cursor.line);
                if self.cursor.col < end {
                    self.cursor.col = self.cursor.col.saturating_add(count).min(end);
                    self.desired_col = None;
                    self.scroll_to_cursor();
                }
            }
            Motion::ScreenTop | Motion::ScreenMiddle | Motion::ScreenBottom => {
                self.cursor.line = self.screen_motion_target_line(motion, count, true);
                // Move to first non-blank
                self.cursor.col = self.find_first_non_blank(self.cursor.line);
                self.clamp_cursor();
                self.scroll_to_cursor();
            }
            Motion::DisplayLineDown => {
                self.move_display_lines(true, count);
            }
            Motion::DisplayLineUp => {
                self.move_display_lines(false, count);
            }
            Motion::DisplayLineStart => {
                self.move_to_display_line_position(DisplayLineTarget::Start);
            }
            Motion::DisplayLineEnd => {
                self.move_to_display_line_position(DisplayLineTarget::End);
            }
            Motion::DisplayLineFirstNonBlank => {
                self.move_to_display_line_position(DisplayLineTarget::FirstNonBlank);
            }
            Motion::DisplayLineMiddle => {
                self.move_to_display_line_position(DisplayLineTarget::Middle);
            }
            Motion::Method(boundary) => {
                let started = Instant::now();
                if let Some((line, col)) = self.method_motion_target(boundary, count) {
                    self.cursor.line = line;
                    self.cursor.col = col;
                    self.clamp_cursor();
                    self.scroll_to_cursor();
                }
                self.flight_recorder
                    .record("method_motion", started.elapsed());
            }
            Motion::PageDown if !self.settings.editor.wrap => {
                self.scroll_full_page(true, count);
            }
            Motion::PageUp if !self.settings.editor.wrap => {
                self.scroll_full_page(false, count);
            }
            Motion::HalfPageDown if !self.settings.editor.wrap => {
                self.scroll_half_page(true, count);
            }
            Motion::HalfPageUp if !self.settings.editor.wrap => {
                self.scroll_half_page(false, count);
            }
            _ => {
                // Vim curswant: j/k aim for the column of the last deliberate
                // horizontal position, so moving through short/blank lines
                // comes back out at the original column. Only real cursor
                // movement gets this — operator ranges (dj, yk) never route
                // through here.
                let vertical = matches!(motion, Motion::Up | Motion::Down);
                let goal = match self.desired_col {
                    Some(desired)
                        if vertical
                            && desired.at == self.cursor
                            && desired.buffer_idx == self.current_buffer_idx
                            && desired.buffer_version
                                == self.buffers[self.current_buffer_idx].version() =>
                    {
                        desired.goal
                    }
                    _ => self.cursor.col,
                };
                // Use standard motion handling
                if let Some((new_line, new_col)) = apply_motion(
                    &self.buffers[self.current_buffer_idx],
                    motion,
                    self.cursor.line,
                    self.cursor.col,
                    count,
                    self.active_pane_text_rows(),
                ) {
                    self.cursor.line = new_line;
                    self.cursor.col = if vertical { goal } else { new_col };
                    // Unlike a normal cursor, a visual endpoint can include the line break.
                    if self.mode.is_visual()
                        && (motion == Motion::LineEnd || (vertical && goal == usize::MAX))
                    {
                        self.cursor.col = self.buffer().line_len(new_line);
                    } else {
                        self.clamp_cursor();
                    }
                    self.desired_col = if vertical {
                        Some(self.desired_col_record(goal))
                    } else if matches!(motion, Motion::LineEnd) {
                        // Vim: after $, vertical motion sticks to end of line.
                        Some(self.desired_col_record(usize::MAX))
                    } else {
                        None
                    };
                    let reaches_eof = matches!(motion, Motion::FileEnd)
                        || matches!(motion, Motion::GotoLine(_))
                            && self.cursor.line == last_addressable_line(self.buffer());
                    if reaches_eof {
                        self.pack_viewport_at_eof();
                        if self.active_pane < self.panes.len() {
                            self.panes[self.active_pane].viewport_offset = self.viewport_offset;
                            self.panes[self.active_pane].h_offset = self.h_offset;
                            self.panes[self.active_pane].cursor = self.cursor;
                        }
                    } else {
                        self.scroll_to_cursor();
                    }
                }
            }
        }
    }

    /// Snapshot the state a sticky column ([`DesiredCol`]) is valid for.
    fn desired_col_record(&self, goal: usize) -> DesiredCol {
        DesiredCol {
            goal,
            at: self.cursor,
            buffer_idx: self.current_buffer_idx,
            buffer_version: self.buffers[self.current_buffer_idx].version(),
        }
    }

    pub fn apply_page_motion(&mut self, motion: Motion, explicit_count: Option<usize>) {
        match motion {
            Motion::PageDown | Motion::PageUp => {
                let count = explicit_count.unwrap_or(1);
                let travel_rows = self.active_pane_text_rows().saturating_mul(count);
                if self.page_motion_range_has_no_wrapped_lines(motion, travel_rows) {
                    self.scroll_full_page(matches!(motion, Motion::PageDown), count);
                } else {
                    self.apply_motion(motion, count);
                }
            }
            Motion::HalfPageDown | Motion::HalfPageUp => {
                let default_rows = (self.active_pane_text_rows() / 2).max(1);
                let stored_rows = self
                    .panes
                    .get(self.active_pane)
                    .and_then(|pane| pane.half_page_scroll_rows);
                let distance = explicit_count
                    .unwrap_or(stored_rows.unwrap_or(default_rows))
                    .max(1);

                if let Some(count) = explicit_count
                    && let Some(pane) = self.panes.get_mut(self.active_pane)
                {
                    pane.half_page_scroll_rows = Some(count.max(1));
                }

                if self.page_motion_range_has_no_wrapped_lines(motion, distance) {
                    self.scroll_half_page_by(matches!(motion, Motion::HalfPageDown), distance);
                } else {
                    self.apply_motion(motion, explicit_count.unwrap_or(1));
                }
            }
            _ => self.apply_motion(motion, explicit_count.unwrap_or(1)),
        }
    }

    fn page_motion_range_has_no_wrapped_lines(&self, motion: Motion, travel_rows: usize) -> bool {
        if !self.settings.editor.wrap {
            return true;
        }

        let wrap_width = self.effective_wrap_width();
        if wrap_width == 0 {
            return false;
        }

        let last_line = last_addressable_line(self.buffer());
        let viewport_top = self.viewport_offset.min(last_line);
        let span = travel_rows.saturating_add(self.active_pane_text_rows());
        let moving_up = matches!(motion, Motion::PageUp | Motion::HalfPageUp);
        let mut start = if moving_up {
            viewport_top.saturating_sub(span)
        } else {
            viewport_top
        };
        let mut end = if moving_up {
            viewport_top.saturating_add(self.active_pane_text_rows())
        } else {
            viewport_top.saturating_add(span)
        }
        .min(last_line);
        start = start.min(self.cursor.line.min(last_line));
        end = end.max(self.cursor.line.min(last_line));

        let tab_width = self.get_effective_tab_width();
        (start..=end).all(|line_idx| {
            self.buffer()
                .line(line_idx)
                .map(|line| {
                    let (rows, capped) =
                        Self::capped_wrapped_segment_rows(line, wrap_width, tab_width, 2);
                    rows == 1 && !capped
                })
                .unwrap_or(true)
        })
    }

    fn scroll_full_page(&mut self, down: bool, count: usize) {
        let text_rows = self.active_pane_text_rows();
        let page_rows = match text_rows {
            0 | 1 => 1,
            2 => 2,
            _ => text_rows.saturating_sub(2).max(3),
        };
        let last_line = last_addressable_line(self.buffer());
        let scroll_off = self.settings.editor.scroll_off;

        for _ in 0..count.max(1) {
            let previous_top = self.viewport_offset;
            if down {
                let eof_visible =
                    self.viewport_offset.saturating_add(text_rows) >= last_line.saturating_add(1);
                self.viewport_offset = if eof_visible {
                    last_line
                } else {
                    self.viewport_offset
                        .saturating_add(page_rows)
                        .min(last_line)
                };
                if self.viewport_offset == previous_top {
                    break;
                }

                let top_margin = scroll_off.min(text_rows.saturating_sub(1) / 2);
                self.cursor.line = self
                    .viewport_offset
                    .saturating_add(top_margin)
                    .min(last_line);
            } else {
                if self.viewport_offset == 0 {
                    let visible_bottom = text_rows.saturating_sub(1).min(last_line);
                    let bottom_margin = if visible_bottom == last_line {
                        0
                    } else {
                        scroll_off.min(text_rows / 2)
                    };
                    self.cursor.line = self
                        .cursor
                        .line
                        .min(visible_bottom.saturating_sub(bottom_margin));
                    break;
                }

                let distance = if self.viewport_offset == last_line {
                    text_rows.max(1)
                } else {
                    page_rows
                };
                self.viewport_offset = self.viewport_offset.saturating_sub(distance);
                let visible_bottom = self
                    .viewport_offset
                    .saturating_add(text_rows.saturating_sub(1))
                    .min(last_line);
                let bottom_margin = if visible_bottom == last_line {
                    0
                } else {
                    scroll_off.min(text_rows / 2)
                };
                self.cursor.line = visible_bottom.saturating_sub(bottom_margin);
            }
        }

        self.finish_page_scroll();
    }

    fn scroll_half_page(&mut self, down: bool, count: usize) {
        let text_rows = self.active_pane_text_rows();
        // Vim treats an explicit count as the new half-page distance. Nevi's
        // input layer cannot distinguish an explicit count of one from the
        // default command, so the default remains half a viewport.
        let distance = if count > 1 { count } else { text_rows / 2 }.max(1);
        self.scroll_half_page_by(down, distance);
    }

    fn scroll_half_page_by(&mut self, down: bool, distance: usize) {
        let text_rows = self.active_pane_text_rows();
        let last_line = last_addressable_line(self.buffer());
        let last_packed_top = last_line.saturating_add(1).saturating_sub(text_rows);
        if down {
            self.cursor.line = self.cursor.line.saturating_add(distance).min(last_line);
            let furthest_top = last_packed_top.max(self.viewport_offset);
            self.viewport_offset = self
                .viewport_offset
                .saturating_add(distance)
                .min(furthest_top);
        } else {
            self.cursor.line = self.cursor.line.saturating_sub(distance);
            self.viewport_offset = self.viewport_offset.saturating_sub(distance);
        }

        self.finish_page_scroll();
    }

    /// Scroll one pane's viewport by `delta` lines (mouse wheel, <C-e>/<C-y>).
    /// Vim semantics: the view moves, the cursor moves only when it would
    /// leave the visible area, kept `scroll_off` lines from the edge; the
    /// bottom margin collapses when the last line is visible, and the view
    /// can scroll until the last line sits at the top. The active pane goes
    /// through the Editor mirror; inactive panes are mutated directly.
    pub fn scroll_pane_viewport(&mut self, pane_idx: usize, delta: isize) {
        if pane_idx >= self.panes.len() {
            return;
        }
        let buffer_idx = self.panes[pane_idx].buffer_idx;
        let last_line = last_addressable_line(&self.buffers[buffer_idx]);
        let rows = (self.panes[pane_idx].rect.height as usize).max(1);
        let scroll_off = self.settings.editor.scroll_off;

        let offset = self.panes[pane_idx]
            .viewport_offset
            .saturating_add_signed(delta)
            .min(last_line);
        // Vim relaxes the scrolloff margin at the buffer boundaries: with the
        // view at the top of the file the cursor may sit inside the margin
        // (mirrored below for the last line at the bottom).
        let top_margin = if offset == 0 {
            0
        } else {
            scroll_off.min(rows.saturating_sub(1) / 2)
        };
        let visible_bottom = offset.saturating_add(rows.saturating_sub(1)).min(last_line);
        let bottom_margin = if visible_bottom == last_line {
            0
        } else {
            scroll_off.min(rows / 2)
        };
        let lo = offset.saturating_add(top_margin).min(visible_bottom);
        let hi = visible_bottom.saturating_sub(bottom_margin).max(lo);

        if pane_idx == self.active_pane {
            self.viewport_offset = offset;
            self.cursor.line = self.cursor.line.clamp(lo, hi);
            self.finish_page_scroll();
        } else {
            let line = self.panes[pane_idx].cursor.line.clamp(lo, hi);
            let max_col = self.buffers[buffer_idx].line_len(line).saturating_sub(1);
            let pane = &mut self.panes[pane_idx];
            pane.viewport_offset = offset;
            pane.cursor.line = line;
            pane.cursor.col = pane.cursor.col.min(max_col);
        }
    }

    /// Scroll one pane's view horizontally by `delta` columns (horizontal
    /// wheel). No-op with wrap on. The cursor is dragged along only when it
    /// would leave the visible columns; the view clamps to the longest
    /// visible line so it cannot scroll into permanently blank space.
    pub fn scroll_pane_columns(&mut self, pane_idx: usize, delta: isize) {
        if pane_idx >= self.panes.len() || self.settings.editor.wrap {
            return;
        }
        let width = self.pane_text_area_width(pane_idx).max(1);
        let buffer_idx = self.panes[pane_idx].buffer_idx;
        let rows = (self.panes[pane_idx].rect.height as usize).max(1);
        let top = self.panes[pane_idx].viewport_offset;
        let buffer = &self.buffers[buffer_idx];
        let last_line = last_addressable_line(buffer);
        // Bounded scan: visible rows only, per the hot-path rules.
        let longest_visible = (top..=(top + rows - 1).min(last_line))
            .map(|line| buffer.line_len(line))
            .max()
            .unwrap_or(0);
        let max_offset = longest_visible.saturating_sub(1);

        let offset = self.panes[pane_idx]
            .h_offset
            .saturating_add_signed(delta)
            .min(max_offset);
        let lo = offset;
        let hi = offset + width - 1;

        if pane_idx == self.active_pane {
            let line_cap = self.buffers[buffer_idx]
                .line_len(self.cursor.line)
                .saturating_sub(1);
            self.h_offset = offset;
            self.cursor.col = self.cursor.col.clamp(lo, hi).min(line_cap);
            // finish_page_scroll would re-derive h_offset from the cursor,
            // undoing the scroll; sync the pane mirror directly instead.
            self.panes[pane_idx].h_offset = self.h_offset;
            self.panes[pane_idx].cursor = self.cursor;
        } else {
            let line = self.panes[pane_idx].cursor.line;
            let line_cap = self.buffers[buffer_idx].line_len(line).saturating_sub(1);
            let pane = &mut self.panes[pane_idx];
            pane.h_offset = offset;
            pane.cursor.col = pane.cursor.col.clamp(lo, hi).min(line_cap);
        }
    }

    fn finish_page_scroll(&mut self) {
        self.clamp_cursor();
        if !self.settings.editor.wrap {
            let text_area_width = self.text_area_width();
            if text_area_width > 0 {
                if self.cursor.col >= self.h_offset.saturating_add(text_area_width) {
                    self.h_offset = self.cursor.col - text_area_width + 1;
                } else if self.cursor.col < self.h_offset {
                    self.h_offset = self
                        .cursor
                        .col
                        .saturating_sub(text_area_width.saturating_sub(1));
                }
            }
        }
        if self.active_pane < self.panes.len() {
            self.panes[self.active_pane].viewport_offset = self.viewport_offset;
            self.panes[self.active_pane].h_offset = self.h_offset;
            self.panes[self.active_pane].cursor = self.cursor;
        }
    }

    fn screen_motion_safe_line_range(&self) -> (usize, usize) {
        let text_rows = self.active_pane_text_rows();
        let scroll_off = self.settings.editor.scroll_off.min(text_rows / 2);
        let last_line = last_addressable_line(self.buffer());
        let viewport_top = self.viewport_offset.min(last_line);
        let viewport_bottom = viewport_top
            .saturating_add(text_rows.saturating_sub(1))
            .min(last_line);
        let safe_top = if viewport_top == 0 {
            viewport_top
        } else {
            viewport_top.saturating_add(scroll_off).min(viewport_bottom)
        };
        let safe_bottom = if viewport_bottom == last_line {
            viewport_bottom
        } else {
            viewport_bottom.saturating_sub(scroll_off).max(viewport_top)
        };

        if safe_top > safe_bottom {
            (safe_top, safe_top)
        } else {
            (safe_top, safe_bottom)
        }
    }

    fn move_display_lines(&mut self, down: bool, count: usize) {
        if !self.settings.editor.wrap || self.effective_wrap_width() == 0 {
            let fallback = if down { Motion::Down } else { Motion::Up };
            if let Some((new_line, new_col)) = apply_motion(
                &self.buffers[self.current_buffer_idx],
                fallback,
                self.cursor.line,
                self.cursor.col,
                count,
                self.active_pane_text_rows(),
            ) {
                self.cursor.line = new_line;
                self.cursor.col = new_col;
                self.clamp_cursor();
                self.scroll_to_cursor();
            }
            return;
        }

        for _ in 0..count.max(1) {
            if !self.move_display_line_once(down) {
                break;
            }
        }

        self.clamp_cursor();
        self.scroll_to_cursor();
    }

    fn move_display_line_once(&mut self, down: bool) -> bool {
        let tab_width = self.get_effective_tab_width();
        let wrap_width = self.effective_wrap_width();
        let current_line = self.cursor.line;
        let current_text = self
            .buffers
            .get(self.current_buffer_idx)
            .and_then(|buffer| buffer.line(current_line))
            .map(|line| line.to_string())
            .unwrap_or_default();
        let current_segments = Self::display_line_segments(&current_text, wrap_width, tab_width);
        let (segment_idx, display_col) = Self::display_segment_for_col(
            &current_text,
            &current_segments,
            self.cursor.col,
            tab_width,
        );

        if down {
            if segment_idx + 1 < current_segments.len() {
                let target_segment = current_segments[segment_idx + 1];
                self.cursor.col = Self::display_col_to_buffer_col(
                    &current_text,
                    target_segment,
                    display_col,
                    tab_width,
                );
                return true;
            }

            let next_line = current_line + 1;
            if next_line >= self.buffers[self.current_buffer_idx].len_lines() {
                return false;
            }

            let next_text = self
                .buffers
                .get(self.current_buffer_idx)
                .and_then(|buffer| buffer.line(next_line))
                .map(|line| line.to_string())
                .unwrap_or_default();
            let next_segments = Self::display_line_segments(&next_text, wrap_width, tab_width);
            self.cursor.line = next_line;
            self.cursor.col = Self::display_col_to_buffer_col(
                &next_text,
                next_segments[0],
                display_col,
                tab_width,
            );
            return true;
        }

        if segment_idx > 0 {
            let target_segment = current_segments[segment_idx - 1];
            self.cursor.col = Self::display_col_to_buffer_col(
                &current_text,
                target_segment,
                display_col,
                tab_width,
            );
            return true;
        }

        let Some(prev_line) = current_line.checked_sub(1) else {
            return false;
        };

        let prev_text = self
            .buffers
            .get(self.current_buffer_idx)
            .and_then(|buffer| buffer.line(prev_line))
            .map(|line| line.to_string())
            .unwrap_or_default();
        let prev_segments = Self::display_line_segments(&prev_text, wrap_width, tab_width);
        let target_segment = prev_segments[prev_segments.len().saturating_sub(1)];
        self.cursor.line = prev_line;
        self.cursor.col =
            Self::display_col_to_buffer_col(&prev_text, target_segment, display_col, tab_width);
        true
    }

    fn move_to_display_line_position(&mut self, target: DisplayLineTarget) {
        if !self.settings.editor.wrap || self.effective_wrap_width() == 0 {
            // Vim gm: half a screenwidth right of the screen-line start, or
            // as much as possible. No pure-motion fallback exists because
            // the target depends on the pane's text width.
            if let DisplayLineTarget::Middle = target {
                self.cursor.col = self.h_offset + self.text_area_width() / 2;
                self.clamp_cursor();
                self.scroll_to_cursor();
                return;
            }
            let fallback = match target {
                DisplayLineTarget::Start => Motion::LineStart,
                DisplayLineTarget::End => Motion::LineEnd,
                DisplayLineTarget::FirstNonBlank | DisplayLineTarget::Middle => {
                    Motion::FirstNonBlank
                }
            };
            if let Some((new_line, new_col)) = apply_motion(
                &self.buffers[self.current_buffer_idx],
                fallback,
                self.cursor.line,
                self.cursor.col,
                1,
                self.text_rows(),
            ) {
                self.cursor.line = new_line;
                self.cursor.col = new_col;
                self.clamp_cursor();
                self.scroll_to_cursor();
            }
            return;
        }

        let tab_width = self.get_effective_tab_width();
        let wrap_width = self.effective_wrap_width();
        let current_line = self.cursor.line;
        let current_text = self
            .buffers
            .get(self.current_buffer_idx)
            .and_then(|buffer| buffer.line(current_line))
            .map(|line| line.to_string())
            .unwrap_or_default();
        let segments = Self::display_line_segments(&current_text, wrap_width, tab_width);
        let (segment_idx, _) =
            Self::display_segment_for_col(&current_text, &segments, self.cursor.col, tab_width);
        let segment = segments[segment_idx];

        self.cursor.col = match target {
            DisplayLineTarget::Start => segment.start_col,
            DisplayLineTarget::End => segment.end_col.saturating_sub(1),
            DisplayLineTarget::FirstNonBlank => {
                Self::display_line_first_non_blank_col(&current_text, segment, tab_width)
            }
            // gm: half a screenwidth right of the display-line start,
            // clamped to the segment (Vim: "or as much as possible").
            DisplayLineTarget::Middle => {
                Self::display_col_to_buffer_col(&current_text, segment, wrap_width / 2, tab_width)
            }
        };
        self.clamp_cursor();
        self.scroll_to_cursor();
    }

    fn display_line_first_non_blank_col(
        line: &str,
        segment: DisplayLineSegment,
        tab_width: usize,
    ) -> usize {
        if segment.end_col <= segment.start_col {
            return segment.start_col;
        }

        line.chars()
            .enumerate()
            .skip(segment.start_col)
            .take(segment.end_col - segment.start_col)
            .find_map(|(idx, ch)| {
                if ch == '\n' {
                    None
                } else if Self::display_char_width(ch, tab_width) > 0 && !ch.is_whitespace() {
                    Some(idx)
                } else {
                    None
                }
            })
            .unwrap_or(segment.start_col)
    }

    /// Find first non-blank character on a line
    fn find_first_non_blank(&self, line: usize) -> usize {
        let line_len = self.buffers[self.current_buffer_idx].line_len(line);
        for col in 0..line_len {
            if let Some(ch) = self.buffers[self.current_buffer_idx].char_at(line, col) {
                if !ch.is_whitespace() {
                    return col;
                }
            }
        }
        0
    }

    // ============================================
    // Fuzzy Finder
    // ============================================

    /// Open the fuzzy finder in file mode
    pub fn open_finder_files(&mut self) {
        let root = self.working_directory();
        // The walk streams in the background; the finder_list_files metric is
        // recorded by the main loop when the walk finishes.
        self.finder.open_files(&root);
        self.mode = Mode::Finder;
        // Initialize preview for the first selected item
        self.update_finder_preview();
    }

    /// Open the fuzzy finder in git changes mode
    pub fn open_finder_git_changes(&mut self) {
        use crate::finder::FinderItem;

        let Some(repo) = &self.git_repo else {
            self.set_status("Not in a Git repository");
            return;
        };

        let Some(workdir) = repo.workdir() else {
            self.set_status("Not in a Git repository");
            return;
        };

        let mut statuses: Vec<_> = repo.file_statuses().into_iter().collect();
        statuses.sort_by(|(left_path, left_status), (right_path, right_status)| {
            left_status
                .picker_sort_rank()
                .cmp(&right_status.picker_sort_rank())
                .then_with(|| left_path.cmp(right_path))
        });

        let items: Vec<_> = statuses
            .into_iter()
            .map(|(path, status)| {
                let relative_path = path.strip_prefix(workdir).unwrap_or(&path);
                let display = format!(
                    "{} {}",
                    status.picker_prefix(),
                    relative_path.to_string_lossy()
                );
                FinderItem::new(display, path)
                    .with_git_status(status)
                    .with_icon("GT")
            })
            .collect();

        if items.is_empty() {
            self.set_status("No Git changes");
            return;
        }

        self.finder.open_git_changes(items);
        self.mode = Mode::Finder;
        self.update_finder_preview();
    }

    /// Open the fuzzy finder in buffer mode
    pub fn open_finder_buffers(&mut self) {
        let buffer_info: Vec<(usize, String, std::path::PathBuf)> = self
            .buffers
            .iter()
            .enumerate()
            .map(|(idx, buf)| {
                let name = buf.display_name().to_string();
                let path = buf.path.clone().unwrap_or_default();
                (idx, name, path)
            })
            .collect();
        self.finder.open_buffers(buffer_info);
        self.mode = Mode::Finder;
    }

    /// Open the fuzzy finder with lines from the current buffer.
    pub fn open_finder_buffer_lines(&mut self) {
        let buffer_idx = self.current_buffer_idx;
        let buffer = &self.buffers[buffer_idx];
        let path = buffer.path.clone().unwrap_or_default();
        let lines: Vec<(usize, String)> = (0..buffer.len_lines())
            .map(|line_idx| {
                let text = buffer
                    .line(line_idx)
                    .map(|line| line.to_string().trim_end_matches('\n').to_string())
                    .unwrap_or_default();
                (line_idx, text)
            })
            .collect();

        self.finder.open_buffer_lines(buffer_idx, path, lines);
        self.mode = Mode::Finder;
    }

    /// Open the fuzzy finder in grep mode (live search)
    pub fn open_finder_grep(&mut self) {
        let root = self.working_directory();
        self.finder.open_grep(&root);
        self.mode = Mode::Finder;
    }

    /// Open the fuzzy finder in harpoon mode
    pub fn open_finder_harpoon(&mut self) {
        let files: Vec<_> = self.harpoon.files().to_vec();
        self.finder.open_harpoon(files);
        self.mode = Mode::Finder;
    }

    /// Open the fuzzy finder in terminal session mode
    pub fn open_terminal_picker(&mut self) {
        use crate::finder::FinderItem;

        let terminal_items: Vec<FinderItem> = self
            .floating_terminal
            .session_infos()
            .into_iter()
            .map(|session| {
                let marker = if session.active { "*" } else { " " };
                let title = session
                    .metadata
                    .filter(|title| title != &session.name)
                    .map(|title| format!("  {}", title))
                    .unwrap_or_default();
                let display = format!(
                    "{} {:>2}  {:<18} #{} {:<7}{}",
                    marker, session.position, session.name, session.id, session.state, title
                );
                let mut item = FinderItem::new(display, std::path::PathBuf::new())
                    .with_terminal_session_position(session.position)
                    .with_icon("TR");
                item.score = session.position as u32;
                item
            })
            .collect();

        self.finder.open_terminals(terminal_items);
        self.mode = Mode::Finder;
    }

    /// Open the fuzzy finder in keymaps cheatsheet mode (read-only).
    pub fn open_keymaps_picker(&mut self) {
        self.open_keymaps_picker_with_query("");
    }

    /// Open the fuzzy finder in keymaps mode with a pre-filled filter query.
    pub fn open_keymaps_picker_with_query(&mut self, query: &str) {
        let items = crate::finder::keymap_finder_items(&self.settings.keymap);
        self.finder.open_keymaps_with_query(items, query);
        self.mode = Mode::Finder;
        // A pre-filled query renders highlights on the very first frame.
        self.ensure_finder_visible_match_indices();
    }

    /// Top up match highlight indices for the finder rows about to render.
    /// Must run after anything that changes the finder query, filter, or
    /// scroll position; rendering itself only has immutable editor access.
    pub fn ensure_finder_visible_match_indices(&mut self) {
        let win = crate::finder::FloatingWindow::centered_with_preview(
            self.term_width,
            self.term_height,
            self.finder.preview_enabled,
        );
        let list_height = win.height.saturating_sub(4) as usize;
        self.finder.ensure_visible_match_indices(list_height);
    }

    /// Open the fuzzy finder in marks mode
    pub fn open_finder_marks(&mut self) {
        use crate::finder::MarkInfo;

        let mut marks_info: Vec<MarkInfo> = Vec::new();
        let current_file_name = self.buffer().display_name().to_string();
        let current_file_path = self.buffer().path.clone();

        // Get buffer key for local marks
        let buffer_key = self
            .buffer()
            .path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| format!("buffer_{}", self.current_buffer_index()));

        // Collect local marks (a-z) from current buffer
        for (name, mark) in self.marks.get_local_marks(&buffer_key) {
            marks_info.push(MarkInfo {
                name,
                line: mark.line,
                col: mark.col,
                file_path: current_file_path.clone(),
                file_name: current_file_name.clone(),
            });
        }

        // Collect global marks (A-Z)
        for (name, mark) in self.marks.get_global_marks() {
            let file_name = mark
                .path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "unknown".to_string());
            marks_info.push(MarkInfo {
                name,
                line: mark.line,
                col: mark.col,
                file_path: mark.path.clone(),
                file_name,
            });
        }

        // Sort marks alphabetically
        marks_info.sort_by_key(|m| m.name);

        if marks_info.is_empty() {
            self.set_status("No marks set");
            return;
        }

        self.finder.open_marks(marks_info);
        self.mode = Mode::Finder;
    }

    /// Open the fuzzy finder in grep mode with word under cursor pre-filled
    pub fn open_finder_grep_word(&mut self) {
        if let Some(word) = self.get_word_under_cursor() {
            let root = self.working_directory();
            self.finder.open_grep_with_query(&root, &word);
            self.mode = Mode::Finder;
        } else {
            self.set_status("No word under cursor".to_string());
        }
    }

    /// Open the fuzzy finder in diagnostics mode
    pub fn open_finder_diagnostics(&mut self) {
        use crate::finder::FinderItem;
        use crate::lsp::types::DiagnosticSeverity;

        let mut diagnostic_items: Vec<FinderItem> = Vec::new();
        let cwd = self.working_directory();

        // Collect diagnostics from all files, sorted by severity (errors first)
        let mut all_diags: Vec<(&String, &crate::lsp::types::Diagnostic)> = self
            .diagnostics
            .iter()
            .flat_map(|(uri, diags)| diags.iter().map(move |d| (uri, d)))
            .collect();

        // Sort: errors first, then warnings, then info/hints
        all_diags.sort_by(|(_, a), (_, b)| {
            let a_severity = match a.severity {
                DiagnosticSeverity::Error => 0,
                DiagnosticSeverity::Warning => 1,
                DiagnosticSeverity::Information => 2,
                DiagnosticSeverity::Hint => 3,
            };
            let b_severity = match b.severity {
                DiagnosticSeverity::Error => 0,
                DiagnosticSeverity::Warning => 1,
                DiagnosticSeverity::Information => 2,
                DiagnosticSeverity::Hint => 3,
            };
            a_severity
                .cmp(&b_severity)
                .then_with(|| a.line.cmp(&b.line))
        });

        for (uri, diag) in all_diags {
            // Get relative path from URI
            let path = if uri.starts_with("file://") {
                std::path::PathBuf::from(&uri[7..])
            } else {
                std::path::PathBuf::from(uri)
            };

            let rel_path = path.strip_prefix(&cwd).unwrap_or(&path).to_string_lossy();

            // Format: [E/W] line:col message | filepath
            let severity_indicator = match diag.severity {
                DiagnosticSeverity::Error => "[E]",
                DiagnosticSeverity::Warning => "[W]",
                DiagnosticSeverity::Information => "[I]",
                DiagnosticSeverity::Hint => "[H]",
            };

            // Truncate message if too long
            let msg = if diag.message.len() > 60 {
                format!("{}...", &diag.message.chars().take(57).collect::<String>())
            } else {
                diag.message.clone()
            };

            let display = format!(
                "{} {}:{} {} | {}",
                severity_indicator,
                diag.line + 1, // Convert 0-indexed to 1-indexed
                diag.col_start + 1,
                msg,
                rel_path
            );

            let item = FinderItem::new(display, path.clone()).with_line(diag.line + 1); // 1-indexed for jumping

            diagnostic_items.push(item);
        }

        self.finder.open_diagnostics(diagnostic_items);
        self.mode = Mode::Finder;
    }

    /// Close the finder and return to normal mode
    pub fn close_finder(&mut self) {
        self.mode = Mode::Normal;
        self.clear_status();
        self.finder.cancel_background_work();
        self.finder.clear_preview_cache();
    }

    /// Update the preview syntax highlighting for the currently selected finder item
    pub fn update_finder_preview(&mut self) {
        if !self.finder.preview_enabled || !self.finder.mode_supports_preview() {
            return;
        }

        if self.finder.mode == crate::finder::FinderMode::GitChanges {
            self.update_git_changes_preview();
            return;
        }

        // Get the selected item's path
        let (selected_path, selected_line) = match self.finder.selected_item() {
            Some(item) => (item.path.clone(), item.line),
            None => return,
        };

        // Check if we need to update (path changed)
        if self.finder.preview_path.as_ref() == Some(&selected_path)
            && (self.finder.mode != crate::finder::FinderMode::Grep
                || self.finder.preview_line == selected_line)
        {
            return;
        }

        // Update the preview content (this sets preview_path)
        self.finder.update_preview_content();

        // Skip syntax parsing for error messages / non-file content
        // These start with '(' like "(Binary file...)", "(Directory)", "(Unable to read...)"
        if self.finder.preview_content.len() <= 1 {
            if let Some(first) = self.finder.preview_content.first() {
                if first.starts_with('(') {
                    return;
                }
            }
        }

        // Set up syntax highlighting for the preview file
        let first_line = self.finder.preview_content.first().map(|s| s.as_str());
        self.preview_syntax
            .set_language_from_path_and_first_line(&selected_path, first_line);

        // Sync theme
        self.preview_syntax.sync_theme(self.theme_manager.theme());

        // Parse the content
        let content = self.finder.preview_content.join("\n");
        self.preview_syntax.parse_string(&content);
    }

    fn update_git_changes_preview(&mut self) {
        let Some(item) = self.finder.selected_item().cloned() else {
            self.finder.clear_preview_cache();
            self.reset_preview_syntax();
            return;
        };
        let Some(status) = item.git_status else {
            self.finder.clear_preview_cache();
            self.reset_preview_syntax();
            return;
        };

        if self.finder.preview_path.as_ref() == Some(&item.path) {
            return;
        }

        self.reset_preview_syntax();

        const GIT_CHANGES_PREVIEW_LINES: usize = 150;
        let content = self
            .git_repo
            .as_ref()
            .map(|repo| repo.diff_preview(&item.path, status, GIT_CHANGES_PREVIEW_LINES))
            .unwrap_or_else(|| vec!["Not in a Git repository".to_string()]);

        self.finder.set_preview_content(item.path, content);
    }

    fn reset_preview_syntax(&mut self) {
        self.preview_syntax = SyntaxManager::new();
        self.preview_syntax.sync_theme(self.theme_manager.theme());
    }

    // === File Explorer Methods ===

    /// Toggle the file explorer sidebar
    pub fn toggle_explorer(&mut self) {
        self.explorer.toggle();
        self.update_pane_rects();
        if self.explorer.visible {
            self.refresh_explorer_git_statuses();
            self.mode = Mode::Explorer;
        } else {
            self.mode = Mode::Normal;
        }
    }

    /// Open the file explorer sidebar
    pub fn open_explorer(&mut self) {
        self.explorer.show();
        self.refresh_explorer_git_statuses();
        self.update_pane_rects();
        self.mode = Mode::Explorer;
    }

    /// Increase the file explorer sidebar width.
    pub fn widen_explorer(&mut self) {
        self.explorer.widen();
        self.update_pane_rects();
        self.set_status(format!("Explorer width: {}", self.explorer.width));
    }

    /// Decrease the file explorer sidebar width.
    pub fn narrow_explorer(&mut self) {
        self.explorer.narrow();
        self.update_pane_rects();
        self.set_status(format!("Explorer width: {}", self.explorer.width));
    }

    /// Reset the file explorer sidebar width to the configured default.
    pub fn reset_explorer_width(&mut self) {
        self.explorer.set_width(self.settings.explorer.width);
        self.update_pane_rects();
        self.set_status(format!("Explorer width: {}", self.explorer.width));
    }

    /// Close the file explorer sidebar
    pub fn close_explorer(&mut self) {
        self.explorer.hide();
        self.update_pane_rects();
        if self.mode == Mode::Explorer {
            self.mode = Mode::Normal;
        }
    }

    /// Focus the file explorer (without hiding it)
    pub fn focus_explorer(&mut self) {
        if self.explorer.visible {
            self.mode = Mode::Explorer;
        } else {
            self.open_explorer();
        }
    }

    /// Return focus to the editor from explorer
    pub fn unfocus_explorer(&mut self) {
        if self.mode == Mode::Explorer {
            self.mode = Mode::Normal;
        }
    }

    /// Get the selected file path in the explorer
    pub fn explorer_selected_path(&self) -> Option<std::path::PathBuf> {
        self.explorer.selected_path().cloned()
    }

    /// Reveal the current file in the explorer
    pub fn reveal_in_explorer(&mut self) {
        if let Some(path) = self.buffer().path.clone() {
            if !self.explorer.visible {
                self.explorer.show();
            }
            self.explorer.reveal_file(&path);
        }
    }

    /// Select the current item in the finder and open it
    /// Returns (path, optional_line_number) for grep results
    pub fn finder_select(&mut self) -> Option<crate::finder::FinderItem> {
        let item = self.finder.selected_item().cloned();
        self.close_finder();
        item
    }

    /// Switch to an existing buffer by index
    pub fn switch_to_buffer(&mut self, idx: usize) -> bool {
        if idx >= self.buffers.len() {
            return false;
        }
        if idx == self.current_buffer_idx {
            return true;
        }

        self.remember_current_file_as_alternate();
        self.save_pane_state();
        self.current_buffer_idx = idx;
        self.load_current_undo_stack();
        if self.active_pane < self.panes.len() {
            self.panes[self.active_pane].buffer_idx = idx;
            self.panes[self.active_pane].cursor = Cursor::default();
            self.panes[self.active_pane].viewport_offset = 0;
            self.panes[self.active_pane].h_offset = 0;
        }
        self.mark_bufferline_damage();
        self.cursor = Cursor::default();
        self.viewport_offset = 0;
        self.h_offset = 0;
        self.sync_syntax_to_current_buffer();
        true
    }

    fn motion_is_inclusive(motion: Motion) -> bool {
        matches!(
            motion,
            Motion::WordEnd
                | Motion::BigWordEnd
                | Motion::LineEnd
                | Motion::LastNonBlank
                | Motion::FindChar(_)
                | Motion::FindCharBack(_)
                | Motion::TillChar(_)
                | Motion::RepeatTillChar(_)
                | Motion::MatchingBracket
        )
    }

    /// Motions that cover whole lines under an operator (:h linewise):
    /// `dj` deletes two lines, `yG` yanks to the end linewise.
    fn motion_is_linewise(motion: Motion) -> bool {
        matches!(
            motion,
            Motion::Up
                | Motion::Down
                | Motion::LinewiseFirstNonBlank
                | Motion::NextLineFirstNonBlank
                | Motion::PrevLineFirstNonBlank
                | Motion::FileStart
                | Motion::FileEnd
                | Motion::GotoLine(_)
                | Motion::ScreenTop
                | Motion::ScreenMiddle
                | Motion::ScreenBottom
        )
    }

    /// Resolve `]m`-family targets against the background parse tree.
    ///
    /// Never parses on the keypress: no tree (unsupported language,
    /// large-file degradation mode) fails the motion in place, and a stale
    /// tree lags the buffer by at most one highlight debounce. The target is
    /// clamped to the live buffer because the tree's source is a snapshot.
    fn method_motion_target(
        &self,
        boundary: crate::method_motion::MethodBoundary,
        count: usize,
    ) -> Option<(usize, usize)> {
        let cursor_byte = self
            .syntax
            .position_to_byte(self.cursor.line, self.cursor.col)?;
        let (line, col) = self
            .syntax
            .method_motion_target(cursor_byte, boundary, count)?;
        let buffer = &self.buffers[self.current_buffer_idx];
        let line = line.min(last_addressable_line(buffer));
        let col = col.min(buffer.line_len(line).saturating_sub(1));
        Some((line, col))
    }

    fn motion_range(&self, motion: Motion, count: usize) -> Option<(usize, usize, usize, usize)> {
        let (target_line, target_col) = if let Motion::Method(boundary) = motion {
            // Tree-sitter motions can't be computed by the pure
            // apply_motion; this keeps d]m / y[m / c]M working.
            self.method_motion_target(boundary, count)?
        } else if matches!(
            motion,
            Motion::ScreenTop | Motion::ScreenMiddle | Motion::ScreenBottom
        ) {
            // The pure apply_motion has no viewport; resolve H, M and L
            // here so dH, yM and cL cover the lines on screen.
            (
                self.screen_motion_target_line(motion, count, false),
                self.cursor.col,
            )
        } else {
            apply_motion(
                &self.buffers[self.current_buffer_idx],
                motion,
                self.cursor.line,
                self.cursor.col,
                count,
                self.text_rows(),
            )?
        };

        if Self::motion_is_linewise(motion) {
            // j, k, + and - fail when they cannot move, which cancels the
            // operator (dj on the last line does nothing). G, gg, H, M and
            // L still act on the line they land on (dG on the last line
            // deletes it).
            let fails_in_place = matches!(
                motion,
                Motion::Up
                    | Motion::Down
                    | Motion::NextLineFirstNonBlank
                    | Motion::PrevLineFirstNonBlank
            );
            if fails_in_place && target_line == self.cursor.line {
                return None;
            }

            let start_line = self.cursor.line.min(target_line);
            let end_line = self.cursor.line.max(target_line);
            let end_col = self.buffers[self.current_buffer_idx]
                .line_len_including_newline(end_line)
                .saturating_sub(1);
            return Some((start_line, 0, end_line, end_col));
        }

        let forward = (target_line, target_col) >= (self.cursor.line, self.cursor.col);
        // Backward F and T leave the character under the cursor alone, but %
        // is inclusive whichever way it jumps (:h %).
        let mut inclusive =
            Self::motion_is_inclusive(motion) && (forward || motion == Motion::MatchingBracket);

        // :h w special case: an operator with `w` on the last word of the
        // buffer operates through the end of that word. The motion itself
        // clamps to the buffer's last character; treat that as inclusive,
        // but only when no whitespace separates cursor and target (a real
        // landing on a short final word stays exclusive).
        if matches!(motion, Motion::WordForward | Motion::BigWordForward)
            && target_line == self.cursor.line
        {
            let buffer = &self.buffers[self.current_buffer_idx];
            let last_line = last_addressable_line(buffer);
            let last_col = buffer.line_len(last_line).saturating_sub(1);
            let crossed_whitespace = (self.cursor.col..=target_col).any(|c| {
                buffer
                    .char_at(target_line, c)
                    .is_some_and(char::is_whitespace)
            });
            if (target_line, target_col) == (last_line, last_col) && !crossed_whitespace {
                inclusive = true;
            }
        }

        let (start_line, start_col, mut end_line, mut end_col) =
            if (target_line, target_col) < (self.cursor.line, self.cursor.col) {
                (target_line, target_col, self.cursor.line, self.cursor.col)
            } else {
                (self.cursor.line, self.cursor.col, target_line, target_col)
            };

        if !inclusive {
            if end_line == start_line {
                end_col = end_col.saturating_sub(1).max(start_col);
            } else if end_col == 0 {
                // Vim :h exclusive: an exclusive motion ending in column 1
                // moves its end to the last character of the previous line
                // and becomes inclusive — the line break survives, so d[{
                // and d} never join lines.
                let prev_line = end_line.saturating_sub(1);
                let prev_len = self.buffers[self.current_buffer_idx].line_len(prev_line);
                end_line = prev_line;
                end_col = prev_len.saturating_sub(1);
            } else {
                end_col = end_col.saturating_sub(1);
            }
        }

        Some((start_line, start_col, end_line, end_col))
    }

    /// Parse the current buffer now, unless its last parse ran out of time.
    /// Such a buffer waits for a pause in editing instead, so a held key or
    /// a range re-indent pays for one slow parse rather than one per change.
    fn parse_current_buffer(&mut self) {
        if self
            .syntax
            .parse_timed_out(self.buffers[self.current_buffer_idx].id())
        {
            self.last_edit_at = Some(Instant::now());
            return;
        }
        self.parse_current_buffer_now();
    }

    fn parse_current_buffer_now(&mut self) {
        let buffer_idx = self.current_buffer_idx;
        let started = Instant::now();
        self.syntax.parse(&mut self.buffers[buffer_idx]);
        self.flight_recorder
            .record("syntax_parse", started.elapsed());
        self.last_syntax_version = self.buffers[buffer_idx].version();
        self.last_edit_at = None;
    }

    pub fn maybe_update_syntax(&mut self) {
        if self.mode == Mode::Insert {
            return;
        }

        let version = self.buffers[self.current_buffer_idx].version();
        if version != self.last_syntax_version {
            self.parse_current_buffer();
        }
    }

    pub fn note_buffer_change(&mut self) {
        self.last_edit_at = Some(Instant::now());
    }

    pub fn maybe_update_syntax_debounced(&mut self, debounce: Duration) -> bool {
        let Some(last) = self.last_edit_at else {
            return false;
        };
        if last.elapsed() < debounce {
            return false;
        }

        // A buffer whose parse ran out of time is retried here even when a
        // language change or switch, not an edit, asked for the parse.
        let buffer = &self.buffers[self.current_buffer_idx];
        if buffer.version() != self.last_syntax_version || self.syntax.parse_timed_out(buffer.id())
        {
            self.parse_current_buffer_now();
            return true;
        }

        self.last_edit_at = None;
        false
    }

    // ============================================
    // References and Code Actions Pickers
    // ============================================

    /// Show the references picker with the given locations
    pub fn show_references_picker(&mut self, locations: Vec<Location>) {
        let rows = self.reference_rows(&locations);
        self.references_picker = Some(ReferencesPicker::new(locations, rows));
    }

    /// Hide the references picker
    pub fn hide_references_picker(&mut self) {
        self.references_picker = None;
    }

    /// Show the code actions picker with the given actions
    pub fn show_code_actions_picker(&mut self, actions: Vec<CodeActionItem>) {
        self.code_actions_picker = Some(CodeActionsPicker::new(actions));
    }

    /// Hide the code actions picker
    pub fn hide_code_actions_picker(&mut self) {
        self.code_actions_picker = None;
    }

    /// Apply the selected code action: its edits, then its command
    pub fn apply_selected_code_action(&mut self) -> Option<String> {
        let picker = self.code_actions_picker.take()?;
        let action = picker.items.get(picker.selected)?;

        let title = action.title.clone();
        // A late jump can have opened another file under the picker, and a
        // command may edit only the text it was picked on.
        let current_uri = self.buffer().path.as_ref().map(crate::lsp::path_to_uri);
        let in_its_file =
            |command: &ServerCommand| current_uri.as_deref() == Some(command.uri.as_str());
        if action.edits.iter().all(|(_, edits)| edits.is_empty()) {
            return match action.command.clone() {
                Some(command) if in_its_file(&command) => {
                    self.pending_lsp_action = Some(LspAction::ExecuteCommand(command));
                    Some(format!("Action '{}' sent to the language server", title))
                }
                Some(_) => Some(format!(
                    "Action '{}' not run: it is for another file",
                    title
                )),
                None => Some(format!("Applied '{}'", title)),
            };
        }

        let outcome = self.apply_workspace_edit_inner(&action.edits, true);
        let mut message = outcome.titled_summary(&title);
        if let Some(command) = action.command.clone() {
            // The command builds on the text its edit leaves.
            if outcome.is_complete() && in_its_file(&command) {
                self.pending_lsp_action = Some(LspAction::ExecuteCommand(command));
            } else {
                message.push_str(", command not run");
            }
        }
        Some(message)
    }
}

impl Default for Editor {
    fn default() -> Self {
        Self::new(Settings::default())
    }
}

fn project_replace_display_path(root: &std::path::Path, path: &std::path::Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .to_string()
}

#[cfg(test)]
mod tests {
    mod editing_operators;
    mod file_lifecycle;
    mod insert_entry;
    mod large_file_edit;
    mod linewise_operators;
    mod lsp_rename;
    mod macro_lens;
    mod named_keys;
    mod open_line;
    mod parse_time_limit;
    mod paste_text;
    mod reindent_range;
    mod replace;
    mod screen_position;
    mod shada;
    mod special_marks;
    mod viewport_scroll;

    use super::{Editor, JumpList, JumpLocation, LspAction, Mode, SearchDirection, SplitLayout};
    use crate::input::Motion;
    use crate::lsp::types::{
        CodeActionItem, CompletionItem, CompletionKind, Diagnostic, DiagnosticSeverity,
        ServerCommand, TextEdit,
    };
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        std::env::temp_dir().join(format!("{}_{}_{}", prefix, std::process::id(), nanos))
    }

    fn code_action(title: &str, edits: Vec<(String, Vec<TextEdit>)>) -> CodeActionItem {
        CodeActionItem {
            title: title.to_string(),
            kind: None,
            is_preferred: false,
            edits,
            command: None,
        }
    }

    fn organize_imports(path: &Path) -> ServerCommand {
        ServerCommand {
            title: "Organize imports".to_string(),
            name: "organize.imports".to_string(),
            arguments: None,
            uri: crate::lsp::path_to_uri(&path.to_path_buf()),
            after_edit: false,
        }
    }

    #[test]
    fn bashrc_uses_shell_languages_toml_settings() {
        use crate::config::{FormatterConfig, LanguageConfig, LanguagesConfig};
        use std::collections::HashMap;

        let mut editor = Editor::default();
        editor.set_buffer_path(PathBuf::from("/home/me/.bashrc"));
        editor.languages_config = LanguagesConfig {
            languages: HashMap::from([(
                "shell".to_string(),
                LanguageConfig {
                    formatter: Some(FormatterConfig {
                        command: "shfmt".to_string(),
                        args: vec!["-".to_string()],
                        timeout: 5,
                    }),
                    tab_width: Some(2),
                },
            )]),
        };

        assert_eq!(
            editor.get_current_formatter().map(|f| f.command.as_str()),
            Some("shfmt")
        );
        assert_eq!(editor.get_effective_tab_width(), 2);
    }

    #[test]
    fn ruby_files_use_ruby_languages_toml_settings() {
        use crate::config::{FormatterConfig, LanguageConfig, LanguagesConfig};
        use std::collections::HashMap;

        // Every Ruby filetype the LSP layer recognizes must resolve to the
        // `[ruby]` config key, not fall through to its raw extension.
        for ext in ["rb", "rake", "gemspec", "ru", "podspec"] {
            assert_eq!(Editor::extension_to_language(ext), "ruby", "ext: {ext}");
        }

        let mut editor = Editor::default();
        editor.set_buffer_path(PathBuf::from("/home/me/app/models/user.rb"));
        editor.languages_config = LanguagesConfig {
            languages: HashMap::from([(
                "ruby".to_string(),
                LanguageConfig {
                    formatter: Some(FormatterConfig {
                        command: "rubocop".to_string(),
                        args: vec!["--stdin".to_string(), "{file}".to_string()],
                        timeout: 5,
                    }),
                    tab_width: Some(2),
                },
            )]),
        };

        assert_eq!(
            editor.get_current_formatter().map(|f| f.command.as_str()),
            Some("rubocop")
        );
        assert_eq!(editor.get_effective_tab_width(), 2);
    }

    fn commit_file(repo: &git2::Repository, relative_path: &Path, message: &str) {
        let signature =
            git2::Signature::now("Nevi Test", "nevi-test@example.com").expect("signature");
        let mut index = repo.index().expect("index");
        index.add_path(relative_path).expect("add file");
        index.write().expect("write index");
        let tree_id = index.write_tree().expect("write tree");
        let tree = repo.find_tree(tree_id).expect("find tree");

        if let Some(parent_id) = repo.head().ok().and_then(|head| head.target()) {
            let parent = repo.find_commit(parent_id).expect("find parent");
            repo.commit(
                Some("HEAD"),
                &signature,
                &signature,
                message,
                &tree,
                &[&parent],
            )
            .expect("commit");
        } else {
            repo.commit(Some("HEAD"), &signature, &signature, message, &tree, &[])
                .expect("initial commit");
        }
    }

    fn write_until_external_change_is_detected(editor: &Editor, path: &Path, content: &str) {
        for _ in 0..20 {
            std::fs::write(path, content).expect("write external change");
            if editor.buffer().has_external_changes() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        panic!("external change was not detected for {}", path.display());
    }

    #[test]
    fn incremental_search_highlights_only_visible_matches() {
        let mut editor = Editor::default();
        editor.set_size(80, 8);
        let content = (0..40)
            .map(|idx| format!("old line {idx}\n"))
            .collect::<String>();
        editor.replace_buffer_content(&content);
        editor.enter_search_forward();
        editor.search.input = "old".to_string();
        editor.search.cursor = 3;

        editor.update_incremental_search();

        let visible_rows = editor.text_rows();
        assert!(
            editor.search_matches.len() <= visible_rows,
            "search highlights should be bounded to visible rows, got {} matches for {} visible rows",
            editor.search_matches.len(),
            visible_rows
        );
        assert!(
            editor
                .search_matches
                .iter()
                .all(|(line, _, _)| *line >= editor.viewport_offset
                    && *line < editor.viewport_offset + visible_rows),
            "search highlights should only include visible lines"
        );
    }

    #[test]
    fn search_match_counter_tracks_jumps_and_clears_on_movement() {
        let mut editor = Editor::default();
        editor.set_size(80, 10);
        editor.replace_buffer_content("alpha beta\nbeta gamma\nbeta beta end\n");
        editor.enter_search_forward();
        editor.search.input = "beta".to_string();
        editor.search.cursor = 4;

        editor.execute_search();
        assert_eq!(editor.search.match_stats, Some((1, 4)));

        editor.search_next(1);
        assert_eq!(editor.search.match_stats, Some((2, 4)));

        editor.search_prev(1);
        assert_eq!(editor.search.match_stats, Some((1, 4)));

        // Counter shares the highlight lifecycle: any non-search movement clears it.
        editor.clear_search_highlights();
        assert_eq!(editor.search.match_stats, None);
    }

    // The oracle can't see h_offset (its lines never scroll horizontally), so
    // the horizontal half of the origin restore needs a native regression.
    #[test]
    fn increment_keeps_grown_number_cursor_on_screen() {
        let mut editor = Editor::default();
        editor.set_size(40, 10);
        editor.settings.editor.wrap = false;
        editor.replace_buffer_content(&format!("{}0x0\n", "x".repeat(30)));
        editor.cursor.col = 30;
        editor.scroll_to_cursor();
        assert_eq!(editor.h_offset, 0, "setup starts unscrolled");

        // 0x0 minus one is 18 chars wide, pushing the cursor past the edge.
        editor.add_to_number_at_cursor(-1);

        assert_eq!(editor.cursor.col, 47);
        assert!(
            editor.cursor.col < editor.h_offset + editor.text_area_width(),
            "cursor col {} not visible with h_offset {} and width {}",
            editor.cursor.col,
            editor.h_offset,
            editor.text_area_width()
        );
    }

    #[test]
    fn cancelled_search_restores_cursor_viewport_and_h_offset() {
        let mut editor = Editor::default();
        editor.set_size(40, 10);
        editor.settings.editor.wrap = false;
        let mut content = format!("{}tail\n", "x".repeat(120));
        for _ in 0..20 {
            content.push_str("filler\n");
        }
        content.push_str("beta\n");
        editor.replace_buffer_content(&content);
        editor.cursor.col = 120;
        editor.scroll_to_cursor();
        assert!(
            editor.h_offset > 0,
            "setup needs a horizontally scrolled view"
        );
        let origin = (
            editor.cursor.line,
            editor.cursor.col,
            editor.viewport_offset,
            editor.h_offset,
        );

        editor.enter_search_forward();
        for ch in "beta".chars() {
            editor.search.insert_char(ch);
            editor.update_incremental_search();
        }
        // The preview scrolled to the match near the bottom of the file.
        assert_ne!(editor.cursor.line, origin.0);
        assert_eq!(editor.h_offset, 0);

        editor.exit_search_mode();

        assert_eq!(
            (
                editor.cursor.line,
                editor.cursor.col,
                editor.viewport_offset,
                editor.h_offset,
            ),
            origin
        );
    }

    #[test]
    fn search_next_jumps_outside_viewport_without_materializing_all_matches() {
        let mut editor = Editor::default();
        editor.set_size(80, 8);
        let mut lines = Vec::new();
        lines.push("start\n".to_string());
        for idx in 1..40 {
            lines.push(format!("old hidden {idx}\n"));
        }
        editor.replace_buffer_content(&lines.concat());
        editor.search.last_pattern = Some("old".to_string());
        editor.search.last_direction = SearchDirection::Forward;
        editor.cursor.line = 0;
        editor.cursor.col = 0;

        editor.search_next(1);

        assert_eq!(editor.cursor.line, 1);
        let visible_rows = editor.text_rows();
        assert!(
            editor.search_matches.len() <= visible_rows,
            "search_next should not retain every file match for rendering"
        );
        assert!(
            editor
                .search_matches
                .iter()
                .all(|(line, _, _)| *line >= editor.viewport_offset
                    && *line < editor.viewport_offset + visible_rows),
            "search_next highlights should be limited to visible lines"
        );
    }

    #[test]
    fn executing_incremental_search_accepts_match_under_cursor() {
        let mut editor = Editor::default();
        editor.set_size(80, 8);
        let prefix = "x".repeat(50_000);
        let pattern = "old_render_target_24000";
        editor.replace_buffer_content(&format!("{prefix}{pattern}\n"));
        editor.enter_search_forward();
        editor.search.input = pattern.to_string();
        editor.search.cursor = pattern.chars().count();

        editor.update_incremental_search();

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, prefix.len()));

        editor.execute_search();

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, prefix.len()));
        assert_eq!(editor.search.last_pattern.as_deref(), Some(pattern));
        assert_ne!(
            editor.status_message.as_deref(),
            Some("Pattern not found: old_render_target_24000")
        );
    }

    #[test]
    fn typing_incremental_search_then_enter_accepts_exact_long_line_match() {
        let mut editor = Editor::default();
        editor.set_size(80, 8);
        let content = (1..=25_000)
            .map(|idx| format!("{{id:{idx},name:\"old_render_target_{idx}\"}},"))
            .collect::<String>();
        let pattern = "old_render_target_24000";
        editor.replace_buffer_content(&content);
        editor.enter_search_forward();

        for ch in pattern.chars() {
            editor.search.insert_char(ch);
            editor.update_incremental_search();
        }

        editor.execute_search();

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.search.last_pattern.as_deref(), Some(pattern));
        assert_ne!(
            editor.status_message.as_deref(),
            Some("Pattern not found: old_render_target_24000")
        );
    }

    #[test]
    fn ctrl_o_after_search_returns_to_search_start() {
        // #489: `/`, `?` and `*` are jump motions, so Ctrl+o goes back to
        // the position the search started from.
        let mut editor = Editor::default();
        editor.set_size(80, 8);
        editor.replace_buffer_content("x yz\nfoo\nbar foo\n");

        editor.cursor.col = 1;
        editor.enter_search_forward();
        editor.search.input = "foo".to_string();
        editor.execute_search();
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
        assert!(editor.jump_back(1));
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 1));

        editor.cursor.line = 2;
        editor.cursor.col = 0;
        editor.enter_search_backward();
        editor.search.input = "foo".to_string();
        editor.execute_search();
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
        assert!(editor.jump_back(1));
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));

        editor.cursor.line = 1;
        editor.cursor.col = 0;
        editor.search_word_forward();
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 4));
        assert!(editor.jump_back(1));
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
    }

    #[test]
    fn failed_repeat_search_records_no_jump() {
        // #507: `n` and `N` are jumps only when they move the cursor.
        let mut editor = Editor::default();
        editor.set_size(80, 8);
        editor.replace_buffer_content("a\nfoo\nc\nfoo\ne\n");
        editor.record_jump();
        editor.cursor.line = 3;
        editor.search.last_pattern = Some("zzz".to_string());

        editor.search_next(1);
        editor.search_prev(1);
        assert!(editor.jump_back(1));
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));

        // A count that wraps back to the start does not move either.
        editor.cursor.line = 1;
        editor.search.last_pattern = Some("foo".to_string());
        editor.previous_jump_position = None;
        editor.search_next(2);
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
        assert!(editor.previous_jump_position.is_none());

        // A counted `n` that moves records one jump, from before the move.
        editor.search_next(3);
        assert_eq!((editor.cursor.line, editor.cursor.col), (3, 0));
        assert!(editor.jump_back(1));
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
    }

    #[test]
    fn failed_search_records_no_jump() {
        // #489 review: a search that finds nothing does not move, so the next
        // Ctrl+o must go to the jump before it, not to where the cursor is.
        let mut editor = Editor::default();
        editor.set_size(80, 8);
        editor.replace_buffer_content(
            "one
two
foo
four
five
six
",
        );

        editor.enter_search_forward();
        editor.search.input = "foo".to_string();
        editor.execute_search();
        assert_eq!(editor.cursor.line, 2);
        editor.enter_search_forward();
        editor.search.input = "zzz".to_string();
        editor.execute_search();
        assert_eq!(editor.cursor.line, 2);
        assert!(editor.jump_back(1));
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
    }

    #[test]
    fn star_highlights_and_counter_skip_embedded_words() {
        let mut editor = Editor::default();
        editor.set_size(80, 8);
        editor.replace_buffer_content("abc abcdef\nabc\n");

        editor.search_word_forward();

        // The oracle pins the cursor; this pins what it cannot see: the
        // highlight set, the [current/total] counter, and the recorded
        // pattern, none of which may include the `abc` inside `abcdef`.
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
        assert_eq!(editor.search_matches, vec![(0, 0, 3), (1, 0, 3)]);
        assert_eq!(editor.search.match_stats, Some((2, 2)));
        assert_eq!(editor.search.last_pattern.as_deref(), Some("\\<abc\\>"));
        assert_eq!(
            editor.search.history.last().map(String::as_str),
            Some("\\<abc\\>")
        );
    }

    #[test]
    fn g_star_highlights_and_counter_include_embedded_words() {
        let mut editor = Editor::default();
        editor.set_size(80, 8);
        editor.replace_buffer_content("abc abcdef\nabc\n");

        editor.search_word_forward_anywhere();

        // Mirror of the `*` test: with g* the embedded `abc` inside `abcdef`
        // is a match for the highlights and the counter, and the recorded
        // pattern is the bare word.
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 4));
        assert_eq!(editor.search_matches, vec![(0, 0, 3), (0, 4, 7), (1, 0, 3)]);
        assert_eq!(editor.search.match_stats, Some((2, 3)));
        assert_eq!(editor.search.last_pattern.as_deref(), Some("abc"));
        assert_eq!(
            editor.search.history.last().map(String::as_str),
            Some("abc")
        );
    }

    #[test]
    fn search_next_wraps_to_only_match_on_current_line() {
        let mut editor = Editor::default();
        editor.set_size(80, 8);
        editor.replace_buffer_content("before old_render_target_24000 after\n");
        let pattern = "old_render_target_24000";
        editor.enter_search_forward();
        editor.search.input = pattern.to_string();
        editor.search.cursor = pattern.chars().count();
        editor.execute_search();

        let first_match = (editor.cursor.line, editor.cursor.col);
        editor.search_next(1);

        assert_eq!((editor.cursor.line, editor.cursor.col), first_match);
        assert_ne!(
            editor.status_message.as_deref(),
            Some("Pattern not found: old_render_target_24000")
        );
    }

    #[test]
    fn search_prev_wraps_to_only_match_on_current_line() {
        let mut editor = Editor::default();
        editor.set_size(80, 8);
        editor.replace_buffer_content("before old_render_target_24000 after\n");
        let pattern = "old_render_target_24000";
        editor.enter_search_forward();
        editor.search.input = pattern.to_string();
        editor.search.cursor = pattern.chars().count();
        editor.execute_search();

        let first_match = (editor.cursor.line, editor.cursor.col);
        editor.search_prev(1);

        assert_eq!((editor.cursor.line, editor.cursor.col), first_match);
        assert_ne!(
            editor.status_message.as_deref(),
            Some("Pattern not found: old_render_target_24000")
        );
    }

    #[test]
    fn open_url_under_cursor_uses_url_token_without_trailing_punctuation() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("see (https://example.test/docs?q=nevi).\n");
        editor.cursor.line = 0;
        editor.cursor.col = "see (https://example".chars().count();

        let mut opened = Vec::new();
        let opened_url = editor
            .open_url_under_cursor_with(|url| {
                opened.push(url.to_string());
                Ok(())
            })
            .expect("open url");

        assert_eq!(opened_url, "https://example.test/docs?q=nevi");
        assert_eq!(opened, vec!["https://example.test/docs?q=nevi"]);
    }

    #[test]
    fn equalize_windows_restores_even_vertical_pane_rects() {
        let mut editor = Editor::default();
        editor.set_size(100, 20);
        editor.vsplit(None).expect("first split");
        editor.vsplit(None).expect("second split");

        editor.panes[0].rect = super::Rect::new(0, 0, 10, 5);
        editor.panes[1].rect = super::Rect::new(10, 0, 70, 5);
        editor.panes[2].rect = super::Rect::new(80, 0, 20, 5);

        editor.equalize_windows();

        let widths: Vec<u16> = editor.panes.iter().map(|pane| pane.rect.width).collect();
        assert_eq!(widths, vec![33, 33, 34]);
        assert_eq!(editor.status_message.as_deref(), Some("Windows equalized"));
    }

    #[test]
    fn rotate_windows_moves_panes_down_right_and_up_left() {
        let tmp = unique_temp_dir("nevi_rotate_windows");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        let third = tmp.join("third.txt");
        std::fs::write(&first, "first\n").expect("write first");
        std::fs::write(&second, "second\n").expect("write second");
        std::fs::write(&third, "third\n").expect("write third");

        let mut editor = Editor::default();
        editor.open_file(first).expect("open first");
        editor.vsplit(Some(second)).expect("split second");
        editor.vsplit(Some(third)).expect("split third");
        editor.prev_pane();
        let active_buffer = editor.panes[editor.active_pane].buffer_idx;

        assert_eq!(
            editor
                .panes
                .iter()
                .map(|pane| pane.buffer_idx)
                .collect::<Vec<_>>(),
            vec![0, 1, 2]
        );

        editor.rotate_windows_down_right();

        assert_eq!(
            editor
                .panes
                .iter()
                .map(|pane| pane.buffer_idx)
                .collect::<Vec<_>>(),
            vec![2, 0, 1]
        );
        assert_eq!(editor.panes[editor.active_pane].buffer_idx, active_buffer);
        assert_eq!(editor.status_message.as_deref(), Some("Windows rotated"));

        editor.rotate_windows_up_left();

        assert_eq!(
            editor
                .panes
                .iter()
                .map(|pane| pane.buffer_idx)
                .collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert_eq!(editor.panes[editor.active_pane].buffer_idx, active_buffer);
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Windows rotated reverse")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sign_column_width_follows_setting_and_buffer_signs() {
        use crate::config::SignColumn;
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("123\n");
        let path = PathBuf::from("/nevi-tests/sign-column.rs");
        editor.buffer_mut().path = Some(path.clone());

        // yes: reserved even with nothing to show (today's behavior, the default)
        assert_eq!(editor.sign_column_width(0), 2);
        assert_eq!(editor.gutter_width(0), 2 + 3 + 1);

        editor.settings.editor.sign_column = SignColumn::Auto;
        assert_eq!(editor.sign_column_width(0), 0, "auto with no signs");
        editor.settings.editor.line_numbers = false;
        assert_eq!(editor.gutter_width(0), 0, "issue #330: text flush left");
        assert_eq!(editor.pane_text_area_width(0), 80);

        editor.set_git_diff(
            path.to_string_lossy().to_string(),
            crate::git::GitDiff {
                hunks: vec![crate::git::GitHunk {
                    line: 0,
                    status: crate::git::GitLineStatus::Modified,
                }],
            },
        );
        assert_eq!(editor.sign_column_width(0), 2, "auto with a git hunk");
        assert_eq!(editor.pane_text_area_width(0), 78);

        editor.set_git_diff(path.to_string_lossy().to_string(), Default::default());
        assert_eq!(editor.sign_column_width(0), 0, "auto after hunks clear");
        editor.set_diagnostics(
            crate::lsp::path_to_uri(&path),
            vec![crate::lsp::Diagnostic {
                line: 0,
                end_line: 0,
                col_start: 0,
                col_end: 1,
                severity: crate::lsp::DiagnosticSeverity::Warning,
                message: "w".to_string(),
                source: None,
                code: None,
                tags: Default::default(),
            }],
        );
        assert_eq!(editor.sign_column_width(0), 2, "auto with a diagnostic");

        editor.settings.editor.sign_column = SignColumn::No;
        assert_eq!(
            editor.sign_column_width(0),
            0,
            "no hides it even with signs"
        );
    }

    /// Diagnostics normally dirty only their own rows. Under `auto` the first
    /// or last sign changes the gutter width, which moves every row, so that
    /// update has to repaint the whole frame (otherwise a partial render
    /// would shift the touched rows and leave the rest behind).
    #[test]
    fn auto_sign_column_width_change_forces_full_repaint() {
        use crate::config::SignColumn;
        use crate::git::{GitDiff, GitHunk, GitLineStatus};
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("123\n456\n");
        let path = PathBuf::from("/nevi-tests/sign-column-repaint.rs");
        editor.buffer_mut().path = Some(path.clone());
        let uri = crate::lsp::path_to_uri(&path);
        let diag = |line: usize| crate::lsp::Diagnostic {
            line,
            end_line: line,
            col_start: 0,
            col_end: 1,
            severity: crate::lsp::DiagnosticSeverity::Warning,
            message: "w".to_string(),
            source: None,
            code: None,
            tags: Default::default(),
        };

        // Default `yes`: width is fixed, so only the diagnostic's row is dirty.
        editor.render_damage.clear_after_full_render();
        editor.set_diagnostics(uri.clone(), vec![diag(0)]);
        assert!(!editor.render_damage.requires_full_render());
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![0]);
        editor.set_diagnostics(uri.clone(), vec![]);

        editor.settings.editor.sign_column = SignColumn::Auto;

        editor.render_damage.clear_after_full_render();
        editor.set_diagnostics(uri.clone(), vec![diag(0)]);
        assert!(editor.render_damage.requires_full_render(), "0 -> 2 cells");

        editor.render_damage.clear_after_full_render();
        editor.set_diagnostics(uri.clone(), vec![diag(0), diag(1)]);
        assert!(
            !editor.render_damage.requires_full_render(),
            "width unchanged"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![0, 1]);

        editor.render_damage.clear_after_full_render();
        editor.set_diagnostics(uri, vec![]);
        assert!(editor.render_damage.requires_full_render(), "2 -> 0 cells");

        let key = path.to_string_lossy().to_string();
        editor.render_damage.clear_after_full_render();
        editor.set_git_diff(
            key.clone(),
            GitDiff {
                hunks: vec![GitHunk {
                    line: 1,
                    status: GitLineStatus::Added,
                }],
            },
        );
        assert!(editor.render_damage.requires_full_render(), "git 0 -> 2");
        editor.render_damage.clear_after_full_render();
        editor.set_git_diff(key, GitDiff::default());
        assert!(editor.render_damage.requires_full_render(), "git 2 -> 0");
    }

    /// Same as the `:set` case, but the width flips because a diagnostic
    /// arrived, with no keypress to trigger a rescroll.
    #[test]
    fn auto_sign_column_change_keeps_cursor_in_view() {
        use crate::config::SignColumn;
        let mut editor = Editor::default();
        editor.set_size(30, 6);
        editor.update_pane_rects();
        editor.settings.editor.line_numbers = false;
        editor.settings.editor.scroll_off = 0;
        editor.settings.editor.sign_column = SignColumn::Auto;
        editor.replace_buffer_content(&format!("{}\n", "x".repeat(60)));
        let path = PathBuf::from("/nevi-tests/sign-column-scroll.rs");
        editor.buffer_mut().path = Some(path.clone());
        editor.cursor.col = 40;
        editor.scroll_to_cursor();
        assert_eq!(editor.h_offset, 11);

        editor.set_diagnostics(
            crate::lsp::path_to_uri(&path),
            vec![crate::lsp::Diagnostic {
                line: 0,
                end_line: 0,
                col_start: 0,
                col_end: 1,
                severity: crate::lsp::DiagnosticSeverity::Error,
                message: "e".to_string(),
                source: None,
                code: None,
                tags: Default::default(),
            }],
        );

        assert_eq!(
            editor.h_offset, 13,
            "gutter appeared: text area is 28 wide now"
        );
        assert_eq!(
            editor.panes[editor.active_pane].h_offset, 13,
            "pane mirror synced"
        );
    }

    #[test]
    fn display_line_motions_move_within_wrapped_lines() {
        let mut editor = Editor::default();
        editor.set_size(40, 12);
        editor.settings.editor.wrap = true;
        editor.settings.editor.wrap_width = 5;
        editor.settings.editor.line_numbers = false;
        editor.replace_buffer_content("abcdefghij\nklmno\n");
        editor.cursor.line = 0;
        editor.cursor.col = 1;

        editor.apply_motion(Motion::DisplayLineDown, 1);

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 6));

        editor.apply_motion(Motion::DisplayLineDown, 1);

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 1));

        editor.apply_motion(Motion::DisplayLineUp, 2);

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 1));
    }

    #[test]
    fn wrapped_scroll_keeps_short_file_top_visible_when_cursor_moves_down() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.settings.editor.wrap = true;
        editor.settings.editor.wrap_width = 80;
        editor.replace_buffer_content(
            "class Greeter\n  def hello(name)\n    puts \"hello\n#{name}\"\n  end\nend\n",
        );

        editor.cursor.line = 1;
        editor.scroll_to_cursor();

        assert_eq!(
            editor.viewport_offset, 0,
            "moving down in a short wrapped buffer should keep earlier lines visible"
        );
        assert_eq!(editor.panes[editor.active_pane].viewport_offset, 0);
    }

    #[test]
    fn display_line_horizontal_motions_target_current_wrapped_row() {
        let mut editor = Editor::default();
        editor.set_size(40, 12);
        editor.settings.editor.wrap = true;
        editor.settings.editor.wrap_width = 5;
        editor.settings.editor.line_numbers = false;
        editor.replace_buffer_content("  abcdefghij\n");
        editor.cursor.line = 0;

        editor.cursor.col = 6;
        editor.apply_motion(Motion::DisplayLineStart, 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 5));

        editor.cursor.col = 6;
        editor.apply_motion(Motion::DisplayLineEnd, 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 7));

        editor.cursor.col = 6;
        editor.apply_motion(Motion::DisplayLineFirstNonBlank, 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 5));

        editor.cursor.col = 3;
        editor.apply_motion(Motion::DisplayLineFirstNonBlank, 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 2));
    }

    #[test]
    fn search_scrolls_to_far_match_inside_single_wrapped_line() {
        let mut editor = Editor::default();
        editor.set_size(40, 12);
        editor.settings.editor.wrap = true;
        editor.settings.editor.wrap_width = 10;
        editor.settings.editor.line_numbers = false;
        let content = (1..=250)
            .map(|idx| format!("old_render_target_{idx},"))
            .collect::<String>();
        let pattern = "old_render_target_240";
        editor.replace_buffer_content(&content);
        editor.enter_search_forward();
        editor.search.input = pattern.to_string();
        editor.search.cursor = pattern.chars().count();

        editor.execute_search();

        let line = editor.buffer().line(0).unwrap().to_string();
        let segments = Editor::display_line_segments(
            &line,
            editor.effective_wrap_width(),
            editor.get_effective_tab_width(),
        );
        let (cursor_segment, _) = Editor::display_segment_for_col(
            &line,
            &segments,
            editor.cursor.col,
            editor.get_effective_tab_width(),
        );
        let pane_offset = editor.panes[editor.active_pane].h_offset;

        assert!(
            pane_offset > 0,
            "wrapped row offset should move down to reveal a far same-line match"
        );
        assert!(
            cursor_segment >= pane_offset
                && cursor_segment < pane_offset.saturating_add(editor.text_rows()),
            "cursor segment {cursor_segment} should be visible in wrapped row window {pane_offset}..{}",
            pane_offset.saturating_add(editor.text_rows())
        );
    }

    #[test]
    fn exchange_window_swaps_current_with_next_or_previous_at_end() {
        let tmp = unique_temp_dir("nevi_exchange_window");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        let third = tmp.join("third.txt");
        std::fs::write(&first, "first\n").expect("write first");
        std::fs::write(&second, "second\n").expect("write second");
        std::fs::write(&third, "third\n").expect("write third");

        let mut editor = Editor::default();
        editor.open_file(first).expect("open first");
        editor.vsplit(Some(second)).expect("split second");
        editor.vsplit(Some(third)).expect("split third");
        editor.prev_pane();
        let active_buffer = editor.panes[editor.active_pane].buffer_idx;

        assert_eq!(
            editor
                .panes
                .iter()
                .map(|pane| pane.buffer_idx)
                .collect::<Vec<_>>(),
            vec![0, 1, 2]
        );

        editor.exchange_window_with_next();

        assert_eq!(
            editor
                .panes
                .iter()
                .map(|pane| pane.buffer_idx)
                .collect::<Vec<_>>(),
            vec![0, 2, 1]
        );
        assert_eq!(editor.active_pane, 2);
        assert_eq!(editor.panes[editor.active_pane].buffer_idx, active_buffer);
        assert_eq!(editor.status_message.as_deref(), Some("Windows exchanged"));

        editor.exchange_window_with_next();

        assert_eq!(
            editor
                .panes
                .iter()
                .map(|pane| pane.buffer_idx)
                .collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert_eq!(editor.active_pane, 1);
        assert_eq!(editor.panes[editor.active_pane].buffer_idx, active_buffer);
        assert_eq!(editor.status_message.as_deref(), Some("Windows exchanged"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn move_window_to_edges_reorders_active_pane_and_switches_axis() {
        let tmp = unique_temp_dir("nevi_move_window_edges");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        let third = tmp.join("third.txt");
        std::fs::write(&first, "first\n").expect("write first");
        std::fs::write(&second, "second\n").expect("write second");
        std::fs::write(&third, "third\n").expect("write third");

        let mut editor = Editor::default();
        editor.open_file(first).expect("open first");
        editor.vsplit(Some(second)).expect("split second");
        editor.vsplit(Some(third)).expect("split third");
        editor.prev_pane();
        let active_buffer = editor.panes[editor.active_pane].buffer_idx;

        editor.move_window_far_left();

        assert_eq!(editor.split_layout(), SplitLayout::Vertical);
        assert_eq!(editor.active_pane, 0);
        assert_eq!(editor.panes[editor.active_pane].buffer_idx, active_buffer);
        assert_eq!(
            editor
                .panes
                .iter()
                .map(|pane| pane.buffer_idx)
                .collect::<Vec<_>>(),
            vec![1, 0, 2]
        );
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Window moved far left")
        );

        editor.move_window_far_right();

        assert_eq!(editor.split_layout(), SplitLayout::Vertical);
        assert_eq!(editor.active_pane, 2);
        assert_eq!(editor.panes[editor.active_pane].buffer_idx, active_buffer);
        assert_eq!(
            editor
                .panes
                .iter()
                .map(|pane| pane.buffer_idx)
                .collect::<Vec<_>>(),
            vec![0, 2, 1]
        );
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Window moved far right")
        );

        editor.move_window_top();

        assert_eq!(editor.split_layout(), SplitLayout::Horizontal);
        assert_eq!(editor.active_pane, 0);
        assert_eq!(editor.panes[editor.active_pane].buffer_idx, active_buffer);
        assert_eq!(
            editor
                .panes
                .iter()
                .map(|pane| pane.buffer_idx)
                .collect::<Vec<_>>(),
            vec![1, 0, 2]
        );
        assert_eq!(editor.status_message.as_deref(), Some("Window moved top"));

        editor.move_window_bottom();

        assert_eq!(editor.split_layout(), SplitLayout::Horizontal);
        assert_eq!(editor.active_pane, 2);
        assert_eq!(editor.panes[editor.active_pane].buffer_idx, active_buffer);
        assert_eq!(
            editor
                .panes
                .iter()
                .map(|pane| pane.buffer_idx)
                .collect::<Vec<_>>(),
            vec![0, 2, 1]
        );
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Window moved bottom")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn undo_history_follows_the_active_buffer() {
        let tmp = unique_temp_dir("nevi_undo_per_buffer");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        std::fs::write(&first, "abc\n").expect("write first");
        std::fs::write(&second, "xyz\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first).expect("open first");
        editor.enter_insert_mode_end();
        editor.insert_char('!');
        editor.enter_normal_mode();
        assert_eq!(editor.buffer().content(), "abc!\n");

        editor.open_file(second).expect("open second");
        editor.undo();
        assert_eq!(editor.buffer().content(), "xyz\n");

        assert!(editor.switch_to_buffer(0));
        editor.undo();
        assert_eq!(editor.buffer().content(), "abc\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn markdown_preview_opens_for_markdown_buffers_and_snapshots_content() {
        let tmp = unique_temp_dir("nevi_markdown_preview_snapshot");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let markdown = tmp.join("notes.md");
        std::fs::write(&markdown, "# Seed\n").expect("write markdown");

        let mut editor = Editor::default();
        editor.open_file(markdown).expect("open markdown buffer");
        editor.replace_buffer_content("# Before\n");

        editor.open_markdown_preview().expect("open preview");
        assert_eq!(
            editor.markdown_preview.as_ref().expect("preview").lines[0].plain_text(),
            "Before"
        );

        editor.replace_buffer_content("# After\n");
        assert_eq!(
            editor.markdown_preview.as_ref().expect("preview").lines[0].plain_text(),
            "Before"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn markdown_preview_rejects_non_markdown_buffers() {
        let tmp = unique_temp_dir("nevi_markdown_preview_non_markdown");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let rust = tmp.join("main.rs");
        std::fs::write(&rust, "fn main() {}\n").expect("write rust");

        let mut editor = Editor::default();
        editor.open_file(rust).expect("open rust buffer");

        let result = editor.open_markdown_preview();

        assert!(result.is_err());
        assert!(editor.markdown_preview.is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn health_report_opens_as_read_only_virtual_buffer() {
        let mut editor = Editor::default();

        editor.open_health_report();

        assert!(editor.markdown_preview.is_none());
        assert_eq!(editor.buffer().display_name(), "[health]");
        assert!(editor.buffer().is_read_only());
        assert!(editor.buffer().path.is_none());
        assert!(!editor.buffer().dirty);
        let content = editor.buffer().content();
        assert!(content.contains("# Nevi Health"));
        assert!(content.contains("## Configuration"));
        assert!(content.contains("## Keymaps"));
        assert!(content.contains("## Performance"));
        assert!(content.contains("Current buffer large-file mode: inactive"));
        assert!(content.contains("## LSP"));
    }

    #[test]
    fn health_report_shows_current_large_file_mode() {
        let mut editor = Editor::default();
        let content = "x".repeat(crate::syntax::MAX_HIGHLIGHT_CHARS + 1);
        editor.buffer_mut().set_content(&content);

        editor.open_health_report();

        let report = editor.buffer().content();
        assert!(report.contains("Current buffer large-file mode: active"));
        assert!(report.contains("Syntax highlighting: degraded"));
    }

    #[test]
    fn editor_marks_render_damage_for_status_lsp_and_resize_changes() {
        let mut editor = Editor::default();
        editor.render_damage.clear_after_full_render();

        editor.set_status("saved");
        assert!(editor.render_damage.command_line());
        assert!(!editor.render_damage.requires_full_render());

        editor.render_damage.clear_after_full_render();
        editor.set_lsp_status("LSP: ready");
        assert!(editor.render_damage.statusline());
        assert!(!editor.render_damage.requires_full_render());

        editor.render_damage.clear_after_full_render();
        editor.set_size(120, 40);
        assert!(editor.render_damage.requires_full_render());
    }

    #[test]
    fn exiting_command_mode_marks_full_render_damage() {
        let mut editor = Editor::default();
        editor.enter_command_mode();
        editor.render_damage.clear_after_full_render();

        editor.exit_command_mode();

        assert!(editor.render_damage.requires_full_render());
    }

    #[test]
    fn tool_install_report_opens_as_read_only_virtual_buffer() {
        let mut editor = Editor::default();

        editor.open_tool_install_report();

        assert!(editor.markdown_preview.is_none());
        assert_eq!(editor.buffer().display_name(), "[tool-installer]");
        assert!(editor.buffer().is_read_only());
        assert!(editor.buffer().path.is_none());
        assert!(!editor.buffer().dirty);
        let content = editor.buffer().content();
        assert!(content.contains("# Nevi Tool Installer"));
        assert!(content.contains(":checkhealth"));
    }

    #[test]
    fn flight_recorder_report_opens_as_read_only_virtual_buffer() {
        let mut editor = Editor::default();
        editor
            .flight_recorder
            .record("render", Duration::from_micros(18_000));

        editor.open_flight_recorder_report();

        assert!(editor.markdown_preview.is_none());
        assert_eq!(editor.buffer().display_name(), "[flight-recorder]");
        assert!(editor.buffer().is_read_only());
        assert!(editor.buffer().path.is_none());
        assert!(!editor.buffer().dirty);
        let content = editor.buffer().content();
        assert!(content.contains("# Nevi Flight Recorder"));
        assert!(content.contains("render"));
        assert!(content.contains("slow"));
    }

    #[test]
    fn read_only_virtual_buffer_rejects_insert_input() {
        let mut editor = Editor::default();
        editor.open_virtual_read_only_buffer("[scratch]", "alpha\n", Some("scratch.md"));

        editor.enter_insert_mode();
        assert_eq!(editor.mode, Mode::Normal);
        editor.insert_char('x');

        assert_eq!(editor.buffer().content(), "alpha\n");
        assert!(!editor.buffer().dirty);
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Buffer is read-only")
        );
    }

    #[test]
    fn read_only_virtual_buffer_rejects_save() {
        let mut editor = Editor::default();
        editor.open_virtual_read_only_buffer("[scratch]", "alpha\n", Some("scratch.md"));

        let err = editor.save().expect_err("virtual buffer save should fail");

        assert!(err.to_string().contains("Buffer is read-only"));
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Buffer is read-only")
        );
        assert!(!editor.buffer().dirty);
    }

    #[test]
    fn read_only_file_buffer_rejects_insert_and_save() {
        let tmp = unique_temp_dir("nevi_read_only_file_buffer");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("main.rs");
        std::fs::write(&path, "fn main() {}\n").expect("write file");

        let mut editor = Editor::default();
        editor.open_file_read_only(path.clone()).expect("open file");

        assert_eq!(editor.buffer().path.as_ref(), Some(&path));
        assert!(editor.buffer().is_read_only());
        assert!(!editor.buffer().dirty);

        editor.insert_char('x');
        assert_eq!(editor.buffer().content(), "fn main() {}\n");
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Buffer is read-only")
        );

        let err = editor
            .save()
            .expect_err("read-only file should reject save");
        assert!(err.to_string().contains("Buffer is read-only"));
        assert!(!editor.buffer().dirty);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "shows native path separators where '/' is expected; see WINDOWS.md"
    )]
    fn project_replace_preview_opens_read_only_buffer_without_mutating_files() {
        let tmp = unique_temp_dir("nevi_project_replace_editor_preview");
        std::fs::create_dir_all(tmp.join("src")).expect("create temp tree");
        let first = tmp.join("src/first.txt");
        let second = tmp.join("second.txt");
        std::fs::write(&first, "old one\nold old\n").expect("write first");
        std::fs::write(&second, "keep old\n").expect("write second");

        let mut editor = Editor::default();
        editor.set_project_root(tmp.clone());

        let count = editor
            .preview_project_replace("old", "new", true)
            .expect("preview project replace");

        assert_eq!(count, 4);
        assert_eq!(editor.buffer().display_name(), "[project-replace]");
        assert!(editor.buffer().is_read_only());
        let content = editor.buffer().content();
        assert!(content.contains("# Project Replace Preview"));
        assert!(content.contains("src/first.txt"));
        assert!(content.contains("second.txt"));
        assert!(content.contains("Apply with `:ProjectReplaceApply`"));
        assert_eq!(
            std::fs::read_to_string(&first).expect("read first"),
            "old one\nold old\n"
        );
        assert_eq!(
            std::fs::read_to_string(&second).expect("read second"),
            "keep old\n"
        );
    }

    #[test]
    fn project_replace_apply_writes_last_preview() {
        let tmp = unique_temp_dir("nevi_project_replace_editor_apply");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "old one\nold old\n").expect("write file");

        let mut editor = Editor::default();
        editor.set_project_root(tmp.clone());

        editor
            .preview_project_replace("old", "new", true)
            .expect("preview project replace");
        let message = editor
            .apply_project_replace_preview()
            .expect("apply project replace");

        assert_eq!(message, "Applied 3 project replacement(s) in 1 file(s)");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read file"),
            "new one\nnew new\n"
        );
    }

    #[test]
    fn project_replace_apply_blocks_dirty_open_matching_buffer() {
        let tmp = unique_temp_dir("nevi_project_replace_editor_dirty");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "old one\n").expect("write file");

        let mut editor = Editor::default();
        editor.set_project_root(tmp.clone());
        editor.open_file(path.clone()).expect("open file");
        editor.replace_buffer_content("old local edit\n");

        editor
            .preview_project_replace("old", "new", true)
            .expect("preview project replace");
        let err = editor
            .apply_project_replace_preview()
            .expect_err("dirty matching buffer should block apply");

        assert!(err.contains("unsaved changes"));
        assert_eq!(
            std::fs::read_to_string(&path).expect("read file"),
            "old one\n"
        );
    }

    #[test]
    fn project_replace_apply_blocks_file_changed_since_preview() {
        let tmp = unique_temp_dir("nevi_project_replace_editor_stale");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "old one\n").expect("write file");

        let mut editor = Editor::default();
        editor.set_project_root(tmp.clone());
        editor
            .preview_project_replace("old", "new", true)
            .expect("preview project replace");
        std::fs::write(&path, "external old edit\n").expect("write external edit");

        let err = editor
            .apply_project_replace_preview()
            .expect_err("stale preview should block apply");

        assert!(err.contains("changed since preview"));
        assert_eq!(
            std::fs::read_to_string(&path).expect("read file"),
            "external old edit\n"
        );
    }

    #[test]
    fn save_rejects_modified_buffer_when_file_changed_externally() {
        let tmp = unique_temp_dir("nevi_save_external_change_guard");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "original\n").expect("write original");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open file");
        editor.replace_buffer_content("local edit\n");
        write_until_external_change_is_detected(&editor, &path, "external edit\n");

        let err = editor.save().expect_err("save should reject stale buffer");

        assert!(err.to_string().contains("changed on disk"));
        assert_eq!(
            std::fs::read_to_string(&path).expect("read file"),
            "external edit\n"
        );
        assert!(editor.buffer().dirty);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn save_all_rejects_modified_buffer_when_file_changed_externally() {
        let tmp = unique_temp_dir("nevi_save_all_external_change_guard");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "original\n").expect("write original");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open file");
        editor.replace_buffer_content("local edit\n");
        write_until_external_change_is_detected(&editor, &path, "external edit\n");

        let err = editor
            .save_all()
            .expect_err("save_all should reject stale buffer");

        assert!(err.to_string().contains("changed on disk"));
        assert_eq!(
            std::fs::read_to_string(&path).expect("read file"),
            "external edit\n"
        );
        assert!(editor.buffer().dirty);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn virtual_buffer_preserves_syntax_hint_after_buffer_switch() {
        let tmp = unique_temp_dir("nevi_virtual_buffer_syntax_switch");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let rust = tmp.join("main.rs");
        std::fs::write(&rust, "fn main() {}\n").expect("write rust");

        let mut editor = Editor::default();
        editor.open_virtual_read_only_buffer("[scratch]", "# Scratch\n", Some("scratch.md"));
        assert_eq!(editor.syntax.language_name(), Some("markdown"));

        editor.open_file(rust).expect("open rust file");
        assert_eq!(editor.syntax.language_name(), Some("rust"));

        assert!(editor.switch_to_buffer(0));
        assert_eq!(editor.buffer().display_name(), "[scratch]");
        assert_eq!(editor.syntax.language_name(), Some("markdown"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn config_defaults_buffer_uses_toml_syntax_hint_after_buffer_switch() {
        let tmp = unique_temp_dir("nevi_config_defaults_syntax_switch");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let rust = tmp.join("main.rs");
        std::fs::write(&rust, "fn main() {}\n").expect("write rust");

        let mut editor = Editor::default();
        editor.open_config_defaults_preview();
        assert_eq!(editor.buffer().display_name(), "[config-defaults]");
        assert!(editor.buffer().is_read_only());
        assert_eq!(editor.syntax.language_name(), Some("toml"));

        editor.open_file(rust).expect("open rust file");
        assert_eq!(editor.syntax.language_name(), Some("rust"));

        assert!(editor.switch_to_buffer(0));
        assert_eq!(editor.buffer().display_name(), "[config-defaults]");
        assert_eq!(editor.syntax.language_name(), Some("toml"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn markdown_preview_scroll_is_clamped_to_visible_content() {
        let tmp = unique_temp_dir("nevi_markdown_preview_scroll");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let markdown = tmp.join("notes.md");
        std::fs::write(&markdown, "# Seed\n").expect("write markdown");

        let mut editor = Editor::default();
        editor.open_file(markdown).expect("open markdown buffer");
        editor.replace_buffer_content(&(0..20).map(|i| format!("line {i}\n")).collect::<String>());
        editor.open_markdown_preview().expect("open preview");

        editor.scroll_markdown_preview(100, 5);
        assert_eq!(editor.markdown_preview.as_ref().unwrap().scroll, 15);

        editor.scroll_markdown_preview(-100, 5);
        assert_eq!(editor.markdown_preview.as_ref().unwrap().scroll, 0);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn undo_normal_x_restores_original_cursor_position() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abc\n");
        editor.cursor.col = 2;

        editor.delete_char_before_normal();
        assert_eq!(editor.buffer().content(), "ac\n");
        assert_eq!(editor.cursor.col, 1);

        editor.undo();
        assert_eq!(editor.buffer().content(), "abc\n");
        assert_eq!(editor.cursor.line, 0);
        assert_eq!(editor.cursor.col, 2);
    }

    #[test]
    fn autopair_backspace_keeps_insert_undo_group_open() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("");
        editor.enter_insert_mode();
        editor.insert_char('(');
        editor.insert_char(')');
        editor.cursor.col = 1;

        editor.delete_char_before();
        editor.delete_char_at_in_current_group();
        editor.insert_char('a');
        editor.enter_normal_mode();
        // Text typed into an empty buffer ends with a newline (#294).
        assert_eq!(editor.buffer().content(), "a\n");

        editor.undo();
        assert_eq!(editor.buffer().content(), "");
    }

    #[test]
    fn external_buffer_replacement_is_undoable() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abc\n");

        editor.replace_buffer_content_with_undo("ABC\n");
        assert_eq!(editor.buffer().content(), "ABC\n");

        editor.undo();
        assert_eq!(editor.buffer().content(), "abc\n");
    }

    // Guard for the Pane/Editor mirroring invariant: every per-pane field
    // the Editor mirrors must survive save_pane_state/load_pane_state. The
    // exhaustive destructure (no `..`) makes this test stop compiling when
    // Pane grows a field — decide then whether the Editor mirrors it, update
    // both sync functions, and extend the assertions here.
    #[test]
    fn every_pane_field_survives_save_and_load() {
        let mut editor = Editor::default();
        editor.set_size(120, 40);
        editor.replace_buffer_content("12\n\n1234\n\n123\n");
        editor.vsplit(None).expect("vsplit");

        // Distinctive state in the active pane, including a sticky column.
        editor.cursor.set(2, 2);
        editor.apply_motion(Motion::Up, 1);
        let saved_cursor = editor.cursor;
        let saved_desired = editor.desired_col;
        assert!(saved_desired.is_some(), "Up should record a sticky column");

        // Move around in the other pane so its state differs, then return.
        editor.next_pane();
        editor.cursor.set(0, 0);
        editor.apply_motion(Motion::Down, 1);
        editor.next_pane();

        assert_eq!(editor.cursor, saved_cursor);
        assert_eq!(editor.desired_col, saved_desired);

        let pane = &editor.panes[editor.active_pane];
        let super::Pane {
            buffer_idx,
            cursor,
            desired_col,
            viewport_offset,
            h_offset,
            half_page_scroll_rows,
            rect: _,
            size_weight: _,
            id: _,
        } = pane;

        // Editor-mirrored fields must match the Editor's copies after load.
        assert_eq!(*buffer_idx, editor.current_buffer_idx);
        assert_eq!(*cursor, editor.cursor);
        assert_eq!(*desired_col, editor.desired_col);
        assert_eq!(*viewport_offset, editor.viewport_offset);
        assert_eq!(*h_offset, editor.h_offset);
        // Pane-local by design (counted Ctrl-d/Ctrl-u distance, layout).
        let _ = half_page_scroll_rows;
    }

    // gm targets half the pane's text-area width; the oracle only covers
    // clamped short-line cases because nvim's text width differs, so the
    // exact midpoint is pinned here with a known editor size.
    #[test]
    fn gm_moves_to_middle_of_screen_line() {
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.replace_buffer_content(&"x".repeat(200));

        editor.apply_motion(Motion::DisplayLineMiddle, 1);
        // 80 wide - sign column (2) - line numbers (3) - gap (1) = 74 → 37
        assert_eq!(editor.text_area_width(), 74);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 37));
    }

    #[test]
    fn gm_targets_current_display_segment_when_wrapped() {
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.settings.editor.wrap = true;
        editor.settings.editor.wrap_width = 9_999;
        editor.replace_buffer_content(&"x".repeat(200));
        editor.cursor.set(0, 100);

        // Cursor sits in the second 74-wide segment (cols 74..148); gm goes
        // to that segment's start + half a screenwidth.
        editor.apply_motion(Motion::DisplayLineMiddle, 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 74 + 37));
    }

    // Method motions resolve against the background parse tree; these pin
    // the Editor wiring (cursor path, operator path, no-tree fallback,
    // stale-tree clamp). Boundary selection itself is tested in
    // src/method_motion.rs.
    const METHOD_RS: &str = "fn alpha() {\n    one();\n}\nfn beta() {\n    two();\n}\n";

    fn editor_with_parsed_rust(content: &str) -> Editor {
        let mut editor = Editor::default();
        editor.replace_buffer_content(content);
        editor
            .syntax
            .set_language_from_path(std::path::Path::new("test.rs"));
        editor.syntax.parse(&mut editor.buffers[0]);
        editor
    }

    #[test]
    fn method_motion_jumps_between_function_starts() {
        use crate::method_motion::MethodBoundary;
        let mut editor = editor_with_parsed_rust(METHOD_RS);
        editor.cursor.set(1, 4);

        editor.apply_motion(Motion::Method(MethodBoundary::NextStart), 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (3, 0));

        editor.apply_motion(Motion::Method(MethodBoundary::PrevStart), 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
    }

    #[test]
    fn method_motion_ends_land_on_closing_brace() {
        use crate::method_motion::MethodBoundary;
        let mut editor = editor_with_parsed_rust(METHOD_RS);

        editor.apply_motion(Motion::Method(MethodBoundary::NextEnd), 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));

        editor.cursor.set(4, 0);
        editor.apply_motion(Motion::Method(MethodBoundary::PrevEnd), 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));
    }

    #[test]
    fn method_motion_supports_counts() {
        use crate::method_motion::MethodBoundary;
        let mut editor = editor_with_parsed_rust(METHOD_RS);
        editor.cursor.set(0, 3);

        editor.apply_motion(Motion::Method(MethodBoundary::NextEnd), 2);
        assert_eq!((editor.cursor.line, editor.cursor.col), (5, 0));

        // Not enough targets: the whole motion fails, as in Vim.
        editor.apply_motion(Motion::Method(MethodBoundary::NextStart), 5);
        assert_eq!((editor.cursor.line, editor.cursor.col), (5, 0));
    }

    #[test]
    fn delete_to_next_method_start_is_exclusive() {
        use crate::method_motion::MethodBoundary;
        let mut editor = editor_with_parsed_rust(METHOD_RS);

        // d]m from the top deletes alpha but leaves beta's line intact
        // (exclusive motion ending in column 0 stops at the previous line's
        // last character, per :h exclusive).
        editor.delete_motion(Motion::Method(MethodBoundary::NextStart), 1, None);
        assert_eq!(
            editor.buffers[0].content(),
            "\nfn beta() {\n    two();\n}\n"
        );
    }

    #[test]
    fn method_motion_without_tree_is_a_no_op() {
        use crate::method_motion::MethodBoundary;
        // No language / no parse: unsupported filetypes and large-file
        // degradation mode both look like this.
        let mut editor = Editor::default();
        editor.replace_buffer_content(METHOD_RS);
        editor.cursor.set(1, 4);

        editor.apply_motion(Motion::Method(MethodBoundary::NextStart), 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));
        assert_eq!(
            editor.motion_range(Motion::Method(MethodBoundary::NextStart), 1),
            None
        );
    }

    #[test]
    fn method_motion_clamps_stale_tree_targets_to_live_buffer() {
        use crate::method_motion::MethodBoundary;
        // The tree still describes the six-line file, but the buffer shrank
        // without a reparse (same staleness window highlighting has). The
        // target must be clamped, never leave the buffer.
        let mut editor = editor_with_parsed_rust(METHOD_RS);
        editor.buffers[0].set_content("fn alpha() {\n");
        editor.cursor.set(0, 0);

        editor.apply_motion(Motion::Method(MethodBoundary::NextStart), 1);
        assert_eq!(editor.cursor.line, 0);
        assert!(editor.cursor.col < editor.buffers[0].line_len(0));
    }

    #[test]
    fn method_motion_cache_refreshes_after_reparse() {
        use crate::method_motion::MethodBoundary;
        // First motion populates the per-parse boundary cache...
        let mut editor = editor_with_parsed_rust(METHOD_RS);
        editor.apply_motion(Motion::Method(MethodBoundary::NextStart), 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (3, 0));

        // ...then a reparse of a different layout must invalidate it —
        // stale cached boundaries would jump to line 3 instead of line 1.
        editor.replace_buffer_content("fn one() {}\nfn two() {}\n");
        editor.syntax.parse(&mut editor.buffers[0]);
        editor.cursor.set(0, 0);
        editor.apply_motion(Motion::Method(MethodBoundary::NextStart), 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
    }

    #[test]
    fn method_motion_no_ops_when_cursor_is_beyond_snapshot() {
        use crate::method_motion::MethodBoundary;
        // Buffer grew after the last parse; the cursor line doesn't exist in
        // the snapshot, so position_to_byte fails and the motion does
        // nothing rather than resolving against the wrong text.
        let mut editor = editor_with_parsed_rust("fn a() {}\n");
        editor.buffers[0].set_content("fn a() {}\nx\nx\nfn b() {}\n");
        editor.cursor.set(2, 0);

        editor.apply_motion(Motion::Method(MethodBoundary::NextStart), 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));
    }

    #[test]
    fn method_motion_extends_visual_selection() {
        use crate::method_motion::MethodBoundary;
        let mut editor = editor_with_parsed_rust(METHOD_RS);
        editor.cursor.set(0, 3);
        editor.enter_visual_mode();

        editor.apply_motion(Motion::Method(MethodBoundary::NextStart), 1);
        // Cursor moved, anchor stayed: v]m selects up to the next function.
        assert_eq!((editor.cursor.line, editor.cursor.col), (3, 0));
        assert_eq!(editor.mode, Mode::Visual);
        assert_eq!(
            (editor.visual.anchor_line, editor.visual.anchor_col),
            (0, 3)
        );
    }

    // Issue #227: j/k must keep the preferred column (Vim curswant) when
    // moving through blank/short lines.
    #[test]
    fn sticky_column_survives_short_and_blank_lines() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("12\n\n1234\n\n123\n");
        editor.cursor.set(2, 2);

        editor.apply_motion(Motion::Up, 1);
        editor.apply_motion(Motion::Up, 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 1));

        editor.apply_motion(Motion::Down, 1);
        editor.apply_motion(Motion::Down, 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 2));

        editor.apply_motion(Motion::Down, 1);
        editor.apply_motion(Motion::Down, 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (4, 2));
    }

    #[test]
    fn sticky_column_expires_when_buffer_is_edited() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("12\n\n1234\n\n123\n");
        editor.cursor.set(2, 2);

        editor.apply_motion(Motion::Up, 1);
        editor.apply_motion(Motion::Up, 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 1));

        // x deletes under the cursor without moving it; the version bump must
        // expire the sticky column so j starts from the clamped position.
        editor.delete_char_at();
        editor.apply_motion(Motion::Down, 1);
        editor.apply_motion(Motion::Down, 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));
    }

    #[test]
    fn sticky_column_survives_pane_switch() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("12\n\n1234\n\n123\n");
        editor.cursor.set(2, 2);

        editor.apply_motion(Motion::Up, 1);
        editor.apply_motion(Motion::Up, 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 1));

        editor.vsplit(None).expect("vsplit");
        editor.apply_motion(Motion::Right, 1);
        editor.next_pane();

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 1));
        editor.apply_motion(Motion::Down, 1);
        editor.apply_motion(Motion::Down, 1);
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 2));
    }

    #[test]
    fn jump_list_back_skips_current_snapshot_on_first_press() {
        let path = Some(PathBuf::from("/tmp/file.rs"));
        let mut jumps = JumpList::default();

        jumps.record(path.clone(), 10, 0);
        jumps.record(path.clone(), 20, 0);

        // Simulate cursor currently at a new location not yet in jump list.
        let first = jumps.go_back(path.clone(), 30, 0).expect("first back");
        assert_eq!(first.line, 20, "first Ctrl+o should go to previous jump");

        // Ctrl+i should return to the current snapshot we saved (line 30).
        let forward = jumps.go_forward().expect("forward after back");
        assert_eq!(forward.line, 30, "Ctrl+i should return to current position");
    }

    #[test]
    fn jump_list_back_then_back_reaches_older_entries() {
        let path = Some(PathBuf::from("/tmp/file.rs"));
        let mut jumps = JumpList::default();

        jumps.record(path.clone(), 10, 0);
        jumps.record(path.clone(), 20, 0);
        jumps.record(path.clone(), 40, 0);

        let first = jumps.go_back(path.clone(), 50, 0).expect("first back");
        assert_eq!(first.line, 40);

        let second = jumps.go_back(path.clone(), 40, 0).expect("second back");
        assert_eq!(second.line, 20);
    }

    #[test]
    fn counted_jump_back_across_files_opens_only_final_buffer() {
        let tmp = unique_temp_dir("nevi_counted_jump_files");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let a = tmp.join("a.txt");
        let b = tmp.join("b.txt");
        let c = tmp.join("c.txt");
        let d = tmp.join("d.txt");
        std::fs::write(&a, "aaa\n").expect("write a");
        std::fs::write(&b, "bbb\n").expect("write b");
        std::fs::write(&c, "ccc\n").expect("write c");
        std::fs::write(&d, "ddd\n").expect("write d");

        let mut editor = Editor::default();
        editor.open_file(a.clone()).expect("open a");
        editor.open_file(b.clone()).expect("open b");
        editor.open_file(c.clone()).expect("open c");
        editor.jump_list.restore(vec![
            JumpLocation {
                path: Some(a.clone()),
                line: 0,
                col: 0,
            },
            JumpLocation {
                path: Some(b.clone()),
                line: 0,
                col: 0,
            },
            JumpLocation {
                path: Some(c.clone()),
                line: 0,
                col: 0,
            },
        ]);
        editor.open_file(d.clone()).expect("open d");
        assert_eq!(editor.buffer().path.as_ref(), Some(&d));

        assert!(
            editor.jump_back(2),
            "counted Ctrl+o should reach the second-oldest jump"
        );
        assert_eq!(editor.buffer().path.as_ref(), Some(&b));

        editor.switch_to_alternate_buffer();
        assert_eq!(
            editor.buffer().path.as_ref(),
            Some(&d),
            "Ctrl+^ should return to the file before the jump, not an intermediate hop"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn visual_delete_to_file_end_matches_vim_charwise_selection() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("const a = 1;\nconst b = 2;\n");

        editor.enter_visual_mode();
        editor.apply_motion(Motion::FileEnd, 1);
        editor.visual_delete();

        assert_eq!(editor.buffer().content(), "onst b = 2;\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
    }

    #[test]
    fn visual_delete_to_true_eof_removes_all_text_without_trailing_newline() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("const a = 1;\nconst b = 2;");

        editor.enter_visual_mode();
        editor.apply_motion(Motion::FileEnd, 1);
        editor.apply_motion(Motion::LineEnd, 1);
        editor.visual_delete();

        // Normalized on load (fixendofline): deleting all text leaves the
        // single empty line, like Vim's always-at-least-one-line buffer.
        assert_eq!(editor.buffer().content(), "\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
    }

    #[test]
    fn visual_line_delete_to_file_end_still_removes_all_text() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("const a = 1;\nconst b = 2;\n");

        editor.enter_visual_line_mode();
        editor.apply_motion(Motion::FileEnd, 1);
        editor.visual_delete();

        assert_eq!(editor.buffer().content(), "");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
    }

    #[test]
    fn buffer_navigation_keeps_active_pane_on_selected_buffer() {
        let tmp = unique_temp_dir("nevi_buffer_nav");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.rs");
        let second = tmp.join("second.rs");
        std::fs::write(&first, "fn first() {}\n").expect("write first");
        std::fs::write(&second, "fn second() {}\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first).expect("open first");
        editor.open_file(second).expect("open second");

        editor.prev_buffer();

        let active_pane = &editor.panes()[editor.active_pane_idx()];
        assert_eq!(active_pane.buffer_idx, editor.current_buffer_index());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn switching_buffer_marks_bufferline_damage() {
        let tmp = unique_temp_dir("nevi_buffer_nav");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.rs");
        let second = tmp.join("second.rs");
        std::fs::write(&first, "fn first() {}\n").expect("write first");
        std::fs::write(&second, "fn second() {}\n").expect("write second");

        let mut editor = Editor::default();
        editor.settings.editor.bufferline = true;
        editor.open_file(first).expect("Open first");
        editor.open_file(second).expect("Open second");

        editor.render_damage.clear_after_full_render();

        editor.switch_to_buffer(0);

        assert!(editor.render_damage.bufferline());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn opening_buffer_marks_bufferline_damage() {
        let tmp = unique_temp_dir("nevi_buffer_nav");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.rs");
        let second = tmp.join("second.rs");
        let third = tmp.join("third.rs");
        std::fs::write(&first, "fn first() {}\n").expect("write first");
        std::fs::write(&second, "fn second() {}\n").expect("write second");

        let mut editor = Editor::default();
        editor.settings.editor.bufferline = true;
        editor.open_file(first).expect("Open first");
        editor.open_file(second).expect("Open second");

        editor.render_damage.clear_after_full_render();

        editor.open_file(third).expect("Open third");

        assert!(editor.render_damage.bufferline());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn closing_buffer_marks_bufferline_damage() {
        let tmp = unique_temp_dir("nevi_buffer_nav");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.rs");
        let second = tmp.join("second.rs");
        std::fs::write(&first, "fn first() {}\n").expect("write first");
        std::fs::write(&second, "fn second() {}\n").expect("write second");

        let mut editor = Editor::default();
        editor.settings.editor.bufferline = true;
        editor.open_file(first).expect("Open first");
        editor.open_file(second).expect("Open second");

        editor.render_damage.clear_after_full_render();
        editor.close_current_buffer();

        assert!(editor.render_damage.bufferline());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn saving_dirty_buffer_marks_bufferline_damage() {
        let tmp = unique_temp_dir("nevi_save_buffer");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("buffer.rs");
        std::fs::write(&path, "fn buffer() {}\n").expect("write buffer");

        let mut editor = Editor::default();
        editor.settings.editor.bufferline = true;
        editor.open_file(path).expect("open buffer");
        editor.replace_buffer_content("fn changed() {}\n");
        editor.render_damage.clear_after_full_render();

        editor.save().expect("save buffer");

        assert!(editor.render_damage.bufferline());
        assert!(!editor.buffer().dirty);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn closing_buffer_remaps_all_panes_to_valid_buffer_indices() {
        let tmp = unique_temp_dir("nevi_close_buffer");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.rs");
        let second = tmp.join("second.rs");
        let third = tmp.join("third.rs");
        std::fs::write(&first, "fn first() {}\n").expect("write first");
        std::fs::write(&second, "fn second() {}\n").expect("write second");
        std::fs::write(&third, "fn third() {}\n").expect("write third");

        let mut editor = Editor::default();
        editor.settings.editor.bufferline = true;
        editor.open_file(first).expect("open first");
        editor.open_file(second).expect("open second");
        editor.open_file(third).expect("open third");

        editor.vsplit(None).expect("split");
        editor.switch_to_buffer(1);
        editor.close_current_buffer();

        assert!(
            editor
                .panes()
                .iter()
                .all(|pane| pane.buffer_idx < editor.buffer_count())
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn closing_a_buffer_reparses_syntax_for_the_newly_current_buffer() {
        let tmp = unique_temp_dir("nevi_close_buffer_syntax");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.rs");
        let second = tmp.join("second.rs");
        std::fs::write(&first, "fn first() {}\n").expect("write first");
        std::fs::write(&second, "fn second() {\n    let x = 1;\n}\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first).expect("open first");
        editor.open_file(second).expect("open second");
        // Both buffers sit at the same version, so a version-only staleness
        // check cannot tell the closed buffer's tree from the current one.
        editor.close_current_buffer();

        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn incremental_parse_survives_grouped_undo_and_redo() {
        let mut editor = editor_with_parsed_rust("fn main() {\n    let x = 1;\n}\n");
        // One insert-mode session is one undo group: several buffer edits
        // that undo and redo replay together before a single reparse.
        editor.cursor.set(1, 0);
        editor.enter_insert_mode_end();
        for ch in "\n    let y = \"h\u{e9}\";\n    if x > 0 {".chars() {
            if ch == '\n' {
                editor.insert_newline_with_indent();
            } else {
                editor.insert_char(ch);
            }
        }
        editor.enter_normal_mode();
        editor.maybe_update_syntax();
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());

        editor.undo();
        editor.maybe_update_syntax();
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());

        editor.redo();
        editor.maybe_update_syntax();
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());
    }

    #[test]
    fn incremental_parse_preserves_reindent_and_undo_after_bulk_edits() {
        let original = "fn main() {\nlet x = 1;\nif x > 0 {\nprintln!(\"hello\");\n}\n}\n";
        let mut editor = editor_with_parsed_rust(original);
        editor.settings.editor.tab_width = 4;
        editor.apply_text_edits(&[
            TextEdit {
                start_line: 1,
                start_col: 8,
                end_line: 1,
                end_col: 9,
                new_text: "2".into(),
            },
            TextEdit {
                start_line: 3,
                start_col: 10,
                end_line: 3,
                end_col: 15,
                new_text: "hé🙂".into(),
            },
        ]);
        let edited = "fn main() {\nlet x = 2;\nif x > 0 {\nprintln!(\"hé🙂\");\n}\n}\n";
        assert_eq!(editor.buffer().content(), edited);
        // Reindent before the usual debounce has parsed the bulk edits.
        editor.auto_indent_lines(0, 5);
        let indented =
            "fn main() {\n    let x = 2;\n    if x > 0 {\n        println!(\"hé🙂\");\n    }\n}\n";
        assert_eq!(editor.buffer().content(), indented);
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());

        editor.undo();
        editor.maybe_update_syntax();
        assert_eq!(editor.buffer().content(), edited);
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());
        editor.undo();
        editor.maybe_update_syntax();
        assert_eq!(editor.buffer().content(), original);
        for _ in 0..2 {
            editor.redo();
            editor.maybe_update_syntax();
            crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());
        }
        assert_eq!(editor.buffer().content(), indented);
    }

    #[test]
    fn shell_heredoc_bulk_edits_survive_undo_redo_and_pane_switches() {
        let tmp = unique_temp_dir("nevi_shell_heredoc_edits");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("heredoc.sh");
        let rust_path = tmp.join("other.rs");
        let original = "first() {\n cat <<EOF\nhello\nEOF\n}\nsecond() { echo 2; }\n";
        // The edit past the last line still leaves a final newline, as in Neovim.
        let edited = "first() {\n cat <<EOF\nhell\"o\nEOF\n}\nsecond() { echo 2; }\n\"\n";
        std::fs::write(&path, original).expect("write shell fixture");
        std::fs::write(&rust_path, "fn other() {}\n").expect("write Rust fixture");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open shell fixture");
        editor.apply_text_edits(&[
            TextEdit {
                start_line: 2,
                start_col: 4,
                end_line: 2,
                end_col: 4,
                new_text: "\"".into(),
            },
            TextEdit {
                start_line: 6,
                start_col: 0,
                end_line: 6,
                end_col: 0,
                new_text: "\"".into(),
            },
        ]);
        editor.maybe_update_syntax();
        assert_eq!(editor.buffer().content(), edited);
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());

        editor.undo();
        editor.maybe_update_syntax();
        assert_eq!(editor.buffer().content(), original);
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());
        editor.redo();
        editor.maybe_update_syntax();
        assert_eq!(editor.buffer().content(), edited);
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());

        editor.vsplit(None).expect("split the same buffer");
        editor.focus_pane(0);
        assert_eq!(editor.buffer().content(), edited);
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());
        editor.vsplit(Some(rust_path)).expect("split Rust buffer");
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());
        editor.close_current_buffer();
        assert_eq!(editor.buffer().content(), edited);
        assert_eq!(editor.syntax.language_name(), Some("shell"));
        crate::syntax::assert_tree_matches_fresh_parse(&editor.syntax, editor.buffer());

        // Complete the unfinished string before saving and reopening it.
        editor.buffer_mut().insert_str(6, 1, "\"");
        editor.note_buffer_change();
        editor.maybe_update_syntax();
        let saved = "first() {\n cat <<EOF\nhell\"o\nEOF\n}\nsecond() { echo 2; }\n\"\"\n";
        assert_eq!(editor.buffer().content(), saved);
        editor.save().expect("save shell fixture");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read saved file"),
            saved
        );
        let mut reopened = Editor::default();
        reopened.open_file(path).expect("reopen shell fixture");
        assert_eq!(reopened.buffer().content(), saved);
        crate::syntax::assert_tree_matches_fresh_parse(&reopened.syntax, reopened.buffer());

        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn update_all_git_diffs_recomputes_against_new_head() {
        let tmp = unique_temp_dir("nevi_git_refresh_head");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let root = crate::paths::canonicalize(&tmp).expect("canonical temp dir");
        let path = root.join("tracked.rs");
        std::fs::write(&path, "old\n").expect("write tracked file");
        let repo = git2::Repository::init(&root).expect("init repo");
        commit_file(&repo, Path::new("tracked.rs"), "initial");

        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        editor.init_git();
        editor.open_file(path.clone()).expect("open tracked file");

        editor.replace_buffer_content("new\n");
        editor.save().expect("save modified file");
        assert_eq!(
            editor.git_status_for_line(0),
            Some(crate::git::GitLineStatus::Modified)
        );

        commit_file(&repo, Path::new("tracked.rs"), "external commit");
        editor.update_all_git_diffs();

        assert_eq!(editor.git_status_for_line(0), None);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn git_changes_picker_reports_missing_repository() {
        let tmp = unique_temp_dir("nevi_git_changes_no_repo");
        std::fs::create_dir_all(&tmp).expect("create temp dir");

        let mut editor = Editor::default();
        editor.set_project_root(tmp.clone());
        editor.init_git();
        editor.open_finder_git_changes();

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Not in a Git repository")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn git_changes_picker_reports_clean_repository() {
        let tmp = unique_temp_dir("nevi_git_changes_clean");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let root = tmp.canonicalize().expect("canonical temp dir");
        let path = root.join("tracked.rs");
        std::fs::write(&path, "clean\n").expect("write tracked");
        let repo = git2::Repository::init(&root).expect("init repo");
        commit_file(&repo, Path::new("tracked.rs"), "initial");

        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        editor.init_git();
        editor.open_finder_git_changes();

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.status_message.as_deref(), Some("No Git changes"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn git_changes_picker_lists_modified_files_and_loads_diff_preview() {
        let tmp = unique_temp_dir("nevi_git_changes_modified");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let root = tmp.canonicalize().expect("canonical temp dir");
        let path = root.join("tracked.rs");
        std::fs::write(&path, "old\n").expect("write original");
        let repo = git2::Repository::init(&root).expect("init repo");
        commit_file(&repo, Path::new("tracked.rs"), "initial");
        std::fs::write(&path, "new\n").expect("write modified");

        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        editor.init_git();
        editor.open_finder_git_changes();

        assert_eq!(editor.mode, Mode::Finder);
        assert_eq!(editor.finder.mode, crate::finder::FinderMode::GitChanges);
        assert!(editor.finder.preview_enabled);
        assert_eq!(editor.finder.items.len(), 1);
        assert!(editor.finder.items[0].display.contains("M tracked.rs"));

        editor.update_finder_preview();
        let preview = editor.finder.preview_content.join("\n");
        assert!(preview.contains("diff --git"));
        assert!(preview.contains("-old"));
        assert!(preview.contains("+new"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn git_changes_picker_clears_diff_preview_when_filter_has_no_selection() {
        let tmp = unique_temp_dir("nevi_git_changes_filter_empty");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let root = crate::paths::canonicalize(&tmp).expect("canonical temp dir");
        let path = root.join("tracked.rs");
        std::fs::write(&path, "old\n").expect("write original");
        let repo = git2::Repository::init(&root).expect("init repo");
        commit_file(&repo, Path::new("tracked.rs"), "initial");
        std::fs::write(&path, "new\n").expect("write modified");

        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        editor.init_git();
        editor.open_finder_git_changes();

        assert!(!editor.finder.preview_content.is_empty());
        assert_eq!(editor.finder.preview_path.as_deref(), Some(path.as_path()));

        for ch in "ZZZZZZZZ".chars() {
            editor.finder.insert_char(ch);
        }
        assert!(editor.finder.selected_item().is_none());

        editor.update_finder_preview();

        assert!(editor.finder.preview_content.is_empty());
        assert_eq!(editor.finder.preview_path, None);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn git_changes_picker_resets_stale_preview_syntax_for_diff_preview() {
        let tmp = unique_temp_dir("nevi_git_changes_preview_syntax");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let root = tmp.canonicalize().expect("canonical temp dir");
        let path = root.join("tracked.rs");
        std::fs::write(&path, "old\n").expect("write original");
        let repo = git2::Repository::init(&root).expect("init repo");
        commit_file(&repo, Path::new("tracked.rs"), "initial");
        std::fs::write(&path, "new\n").expect("write modified");

        let mut editor = Editor::default();
        editor.preview_syntax.set_language_from_path(&path);
        editor.preview_syntax.parse_string("fn main() {}\n");
        assert!(editor.preview_syntax.has_highlighting());

        editor.set_project_root(root.clone());
        editor.init_git();
        editor.open_finder_git_changes();

        assert!(!editor.preview_syntax.has_highlighting());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn focus_gained_refreshes_visible_explorer_tree() {
        let tmp = unique_temp_dir("nevi_explorer_focus_refresh");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let root = tmp.canonicalize().expect("canonical temp dir");
        std::fs::create_dir(root.join("existing")).expect("create existing dir");

        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        editor.open_explorer();
        assert!(
            editor
                .explorer
                .flat_view
                .iter()
                .any(|node| node.name == "existing")
        );
        assert!(
            !editor
                .explorer
                .flat_view
                .iter()
                .any(|node| node.name == "created-outside")
        );

        std::fs::create_dir(root.join("created-outside")).expect("create external dir");

        let _ = editor.handle_focus_gained();

        assert!(
            editor
                .explorer
                .flat_view
                .iter()
                .any(|node| node.name == "created-outside")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn external_process_return_removes_deleted_files_from_visible_explorer_tree() {
        let tmp = unique_temp_dir("nevi_explorer_external_refresh");
        let examples = tmp.join("examples");
        std::fs::create_dir_all(&examples).expect("create examples dir");
        let removed_file = examples.join("dump_toml_nodes.rs");
        std::fs::write(&removed_file, "fn main() {}\n").expect("write file");
        let root = tmp.clone();

        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        editor.open_explorer();
        editor.explorer.selected = editor
            .explorer
            .flat_view
            .iter()
            .position(|node| node.path == root.join("examples"))
            .expect("examples dir should be visible");
        editor.explorer.expand();
        assert!(
            editor
                .explorer
                .flat_view
                .iter()
                .any(|node| node.path == removed_file)
        );

        std::fs::remove_file(&removed_file).expect("remove external file");

        let _ = editor.handle_external_process_finished();

        assert!(
            !editor
                .explorer
                .flat_view
                .iter()
                .any(|node| node.path == removed_file)
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn lsp_text_edits_treat_columns_as_utf16_offsets() {
        let mut editor = Editor::default();
        editor.buffer_mut().insert_str(0, 0, "a😀b\n");

        // LSP columns are UTF-16 code units: a=1, 😀=2, b starts at 3.
        editor.apply_text_edits(&[TextEdit {
            start_line: 0,
            start_col: 3,
            end_line: 0,
            end_col: 4,
            new_text: "X".to_string(),
        }]);

        assert_eq!(editor.buffer().content(), "a😀X\n");
    }

    #[test]
    fn lsp_same_position_insert_edits_preserve_server_order() {
        let mut editor = Editor::default();
        editor.buffer_mut().insert_str(0, 0, "ab\n");

        editor.apply_text_edits(&[
            TextEdit {
                start_line: 0,
                start_col: 1,
                end_line: 0,
                end_col: 1,
                new_text: "X".to_string(),
            },
            TextEdit {
                start_line: 0,
                start_col: 1,
                end_line: 0,
                end_col: 1,
                new_text: "Y".to_string(),
            },
        ]);

        assert_eq!(editor.buffer().content(), "aXYb\n");
    }

    #[test]
    fn lsp_adjacent_insert_and_delete_use_original_positions() {
        let mut editor = Editor::default();
        editor.buffer_mut().insert_str(0, 0, "ab\n");

        editor.apply_text_edits(&[
            TextEdit {
                start_line: 0,
                start_col: 1,
                end_line: 0,
                end_col: 1,
                new_text: "X".to_string(),
            },
            TextEdit {
                start_line: 0,
                start_col: 0,
                end_line: 0,
                end_col: 1,
                new_text: String::new(),
            },
        ]);

        assert_eq!(editor.buffer().content(), "Xb\n");
    }

    // Formatters often send the whole document back as one edit. It replaces
    // the final newline too, so the buffer is empty for a moment (#294).
    #[test]
    fn lsp_whole_document_edit_keeps_one_final_newline() {
        for (new_text, expected) in [
            ("A\nB\n", "A\nB\n"),
            ("a\nb\n", "a\nb\n"),
            ("A\nB", "A\nB\n"),
        ] {
            let mut editor = Editor::default();
            editor.replace_buffer_content("a\nb\n");
            editor.apply_text_edits(&[TextEdit {
                start_line: 0,
                start_col: 0,
                end_line: 2,
                end_col: 0,
                new_text: new_text.to_string(),
            }]);
            assert_eq!(editor.buffer().content(), expected, "{new_text:?}");

            editor.undo();
            assert_eq!(editor.buffer().content(), "a\nb\n", "undo {new_text:?}");
        }
    }

    fn completion_item(label: &str, sort_text: &str) -> CompletionItem {
        CompletionItem {
            item_id: 0,
            label: label.to_string(),
            kind: CompletionKind::Function,
            detail: None,
            documentation: None,
            insert_text: None,
            filter_text: None,
            sort_text: Some(sort_text.to_string()),
            text_edit: None,
            additional_text_edits: Vec::new(),
            raw_data: None,
        }
    }

    #[test]
    fn completion_filter_preserves_lsp_sort_order_for_prefix_matches() {
        let mut completion = super::CompletionState::default();
        completion.show(
            vec![
                completion_item("useElementSize", "02"),
                completion_item("useEffect", "01"),
                completion_item("useEmotionCache", "03"),
                completion_item("useLayoutEffect", "04"),
            ],
            0,
            0,
            false,
        );

        completion.update_filter("useE");

        assert_eq!(
            completion.selected_item().map(|item| item.label.as_str()),
            Some("useEffect")
        );
    }

    #[test]
    fn completion_edits_apply_auto_import_and_main_text_edit() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("const App = () => {\n  useE\n};\n");
        editor.mode = Mode::Insert;
        editor.cursor.line = 1;
        editor.cursor.col = 6;

        let item = CompletionItem {
            item_id: 1,
            label: "useEffect".to_string(),
            kind: CompletionKind::Function,
            detail: None,
            documentation: None,
            insert_text: None,
            filter_text: None,
            sort_text: Some("01".to_string()),
            text_edit: Some(TextEdit {
                start_line: 1,
                start_col: 2,
                end_line: 1,
                end_col: 6,
                new_text: "useEffect".to_string(),
            }),
            additional_text_edits: vec![TextEdit {
                start_line: 0,
                start_col: 0,
                end_line: 0,
                end_col: 0,
                new_text: "import { useEffect } from 'react';\n".to_string(),
            }],
            raw_data: None,
        };

        let inserted = editor
            .apply_completion_item_edits(&item)
            .expect("completion edit applied");

        assert_eq!(inserted, "useEffect");
        assert_eq!(
            editor.buffer().content(),
            "import { useEffect } from 'react';\nconst App = () => {\n  useEffect\n};\n"
        );
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 11));
    }

    #[test]
    fn code_action_keeps_the_cursor_on_the_name_it_imports() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let tmp = unique_temp_dir("nevi_code_action_cursor");
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("add.go");
        let original = concat!(
            "package imports\n\nimport (\n\t\"fmt\"\n)\n\n",
            "func _() {\n\tfmt.Println(\"\")\n\tbytes.NewBuffer(nil)\n}\n",
        );
        std::fs::write(&path, original).unwrap();

        let mut editor = Editor::default();
        editor.open_file(path.clone()).unwrap();
        editor.set_size(80, 11);
        (editor.cursor.line, editor.cursor.col) = (8, 1);
        let import = TextEdit {
            start_line: 2,
            start_col: 8,
            end_line: 2,
            end_col: 8,
            new_text: "\n\t\"bytes\"".to_string(),
        };
        let action = code_action(
            "Add import",
            vec![(crate::lsp::path_to_uri(&path), vec![import])],
        );
        let x = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);
        editor.show_code_actions_picker(vec![action.clone()]);
        editor.apply_selected_code_action().expect("status");

        assert_eq!((editor.cursor.line, editor.cursor.col), (9, 1));
        assert!(editor.cursor.line < editor.viewport_offset + editor.text_rows());
        let edited = editor.buffer().content();
        crate::terminal::handle_key(&mut editor, x);
        assert_eq!(editor.buffer().content(), edited.replace("bytes.", "ytes."));
        editor.undo();
        assert_eq!(editor.buffer().content(), edited);
        editor.undo();
        assert_eq!(editor.buffer().content(), original);

        editor.enter_visual_mode();
        editor.cursor.col = 5;
        editor.show_code_actions_picker(vec![action]);
        editor.apply_selected_code_action().expect("status");
        crate::terminal::handle_key(&mut editor, x);
        assert_eq!(editor.buffer().content(), edited.replace("bytes.", "."));
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn code_action_applies_current_and_unopened_file_edits() {
        let tmp = unique_temp_dir("nevi_code_action_unopened");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let current = tmp.join("current.rs");
        let other = tmp.join("other.rs");
        std::fs::write(&current, "abc\n").expect("write current");
        std::fs::write(&other, "xyz\n").expect("write other");

        let mut editor = Editor::default();
        editor.open_file(current.clone()).expect("open current");

        editor.show_code_actions_picker(vec![code_action(
            "Move symbol",
            vec![
                (
                    crate::lsp::path_to_uri(&current),
                    vec![TextEdit {
                        start_line: 0,
                        start_col: 0,
                        end_line: 0,
                        end_col: 1,
                        new_text: "A".to_string(),
                    }],
                ),
                (
                    crate::lsp::path_to_uri(&other),
                    vec![TextEdit {
                        start_line: 0,
                        start_col: 0,
                        end_line: 0,
                        end_col: 1,
                        new_text: "Q".to_string(),
                    }],
                ),
            ],
        )]);

        let status = editor.apply_selected_code_action().expect("status");

        assert_eq!(status, "Applied 'Move symbol' (2 edits in 2 file(s))");
        assert_eq!(editor.buffer().content(), "Abc\n");
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "Qyz\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn code_action_applies_current_and_open_buffer_edits() {
        let tmp = unique_temp_dir("nevi_code_action_open");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let current = tmp.join("current.rs");
        let other = tmp.join("other.rs");
        std::fs::write(&current, "abc\n").expect("write current");
        std::fs::write(&other, "xyz\n").expect("write other");

        let mut editor = Editor::default();
        editor.open_file(other.clone()).expect("open other");
        let other_idx = editor.buffer_index_for_path(&other).expect("other is open");
        editor.open_file(current.clone()).expect("open current");
        editor.cursor.col = 1;
        editor.show_code_actions_picker(vec![code_action(
            "Move symbol",
            vec![
                (
                    crate::lsp::path_to_uri(&current),
                    vec![TextEdit {
                        start_line: 0,
                        start_col: 0,
                        end_line: 0,
                        end_col: 1,
                        new_text: "A".to_string(),
                    }],
                ),
                (
                    crate::lsp::path_to_uri(&other),
                    vec![TextEdit {
                        start_line: 0,
                        start_col: 0,
                        end_line: 0,
                        end_col: 1,
                        new_text: "Q\n".to_string(),
                    }],
                ),
            ],
        )]);

        let status = editor.apply_selected_code_action().expect("status");

        assert_eq!(
            status,
            "Applied 'Move symbol' (2 edits in 2 file(s)), 1 other buffer(s) unsaved (:wa)"
        );
        assert_eq!(editor.buffer().content(), "Abc\n");
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 1));
        assert!(editor.switch_to_buffer(other_idx));
        assert_eq!(editor.buffer().content(), "Q\nyz\n");
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "xyz\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn code_action_applies_edits_only_in_another_file() {
        let tmp = unique_temp_dir("nevi_code_action_other");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let current = tmp.join("current.rs");
        let other = tmp.join("other.rs");
        std::fs::write(&current, "abc\n").expect("write current");
        std::fs::write(&other, "xyz\n").expect("write other");

        let mut editor = Editor::default();
        editor.open_file(current).expect("open current");
        editor.show_code_actions_picker(vec![code_action(
            "Edit other file",
            vec![(
                crate::lsp::path_to_uri(&other),
                vec![TextEdit {
                    start_line: 0,
                    start_col: 0,
                    end_line: 0,
                    end_col: 1,
                    new_text: "Q".to_string(),
                }],
            )],
        )]);

        let status = editor.apply_selected_code_action().expect("status");

        assert_eq!(status, "Applied 'Edit other file' (1 edits in 1 file(s))");
        assert_eq!(editor.buffer().content(), "abc\n");
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "Qyz\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn code_action_reports_a_file_that_failed_to_apply() {
        let tmp = unique_temp_dir("nevi_code_action_failure");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let current = tmp.join("current.rs");
        let missing = tmp.join("missing.rs");
        std::fs::write(&current, "abc\n").expect("write current");

        let mut editor = Editor::default();
        editor.open_file(current.clone()).expect("open current");
        editor.show_code_actions_picker(vec![code_action(
            "Fix both files",
            vec![
                (
                    crate::lsp::path_to_uri(&current),
                    vec![TextEdit {
                        start_line: 0,
                        start_col: 0,
                        end_line: 0,
                        end_col: 1,
                        new_text: "A".to_string(),
                    }],
                ),
                (
                    crate::lsp::path_to_uri(&missing),
                    vec![TextEdit {
                        start_line: 0,
                        start_col: 0,
                        end_line: 0,
                        end_col: 1,
                        new_text: "Q".to_string(),
                    }],
                ),
            ],
        )]);

        let status = editor.apply_selected_code_action().expect("status");

        assert!(status.contains("Applied 'Fix both files' (1 edits in 1 file(s))"));
        assert!(status.contains("failed to edit 1 file(s)"));
        assert!(status.contains(&missing.display().to_string()));
        assert_eq!(editor.buffer().content(), "Abc\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn code_action_reports_invalid_uri_alongside_valid_edit() {
        let tmp = unique_temp_dir("nevi_code_action_invalid_uri");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let current = tmp.join("current.rs");
        std::fs::write(&current, "abc\n").expect("write current");

        let mut editor = Editor::default();
        editor.open_file(current.clone()).expect("open current");
        editor.show_code_actions_picker(vec![code_action(
            "Fix with bad URI",
            vec![
                (
                    crate::lsp::path_to_uri(&current),
                    vec![TextEdit {
                        start_line: 0,
                        start_col: 0,
                        end_line: 0,
                        end_col: 1,
                        new_text: "A".to_string(),
                    }],
                ),
                (
                    "untitled:scratch.rs".to_string(),
                    vec![TextEdit {
                        start_line: 0,
                        start_col: 0,
                        end_line: 0,
                        end_col: 1,
                        new_text: "Q".to_string(),
                    }],
                ),
            ],
        )]);

        let status = editor.apply_selected_code_action().expect("status");

        assert!(status.contains("Applied 'Fix with bad URI' (1 edits in 1 file(s))"));
        assert!(status.contains("failed to edit 1 file(s)"));
        assert!(status.contains("untitled:scratch.rs"));
        assert_eq!(editor.buffer().content(), "Abc\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn code_action_reports_invalid_uri_only_action() {
        let tmp = unique_temp_dir("nevi_code_action_invalid_uri_only");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let current = tmp.join("current.rs");
        std::fs::write(&current, "abc\n").expect("write current");

        let mut editor = Editor::default();
        editor.open_file(current).expect("open current");
        editor.show_code_actions_picker(vec![code_action(
            "Bad URI only",
            vec![(
                "https://example.com/file.rs".to_string(),
                vec![TextEdit {
                    start_line: 0,
                    start_col: 0,
                    end_line: 0,
                    end_col: 1,
                    new_text: "Q".to_string(),
                }],
            )],
        )]);

        let status = editor.apply_selected_code_action().expect("status");

        assert!(status.contains("Action 'Bad URI only' applied no edits"));
        assert!(status.contains("failed to edit 1 file(s)"));
        assert!(status.contains("https://example.com/file.rs"));
        assert_eq!(editor.buffer().content(), "abc\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn code_action_with_empty_edit_groups_runs_its_command() {
        let path = std::env::temp_dir().join("a.rs");
        let mut editor = Editor::default();
        editor.buffer_mut().path = Some(path.clone());
        let mut action = code_action(
            "Organize imports",
            vec![("file:///tmp/a.rs".to_string(), vec![])],
        );
        action.command = Some(organize_imports(&path));
        editor.show_code_actions_picker(vec![action]);

        let status = editor.apply_selected_code_action().expect("status");
        assert_eq!(
            status,
            "Action 'Organize imports' sent to the language server"
        );
        assert_eq!(
            editor.pending_lsp_action,
            Some(LspAction::ExecuteCommand(organize_imports(&path)))
        );
    }

    #[test]
    fn code_action_command_is_not_run_when_a_late_jump_opened_another_file() {
        let path = |name: &str| std::env::temp_dir().join(name);
        let mut editor = Editor::default();
        editor.buffer_mut().path = Some(path("a.rs"));
        let mut action = code_action("Organize imports", Vec::new());
        action.command = Some(organize_imports(&path("a.rs")));
        editor.show_code_actions_picker(vec![action]);
        editor.buffer_mut().path = Some(path("b.rs"));

        assert_eq!(
            editor.apply_selected_code_action().as_deref(),
            Some("Action 'Organize imports' not run: it is for another file")
        );
        assert_eq!(editor.pending_lsp_action, None);
    }

    #[test]
    fn code_action_with_empty_edit_groups_without_command_keeps_applied_status() {
        let mut editor = Editor::default();
        editor.show_code_actions_picker(vec![code_action(
            "No-op action",
            vec![("file:///tmp/a.rs".to_string(), vec![])],
        )]);

        let status = editor.apply_selected_code_action().expect("status");
        assert_eq!(status, "Applied 'No-op action'");
    }

    // The command builds on the edit it comes with.
    #[test]
    fn code_action_runs_its_command_only_when_all_its_edits_applied() {
        let tmp = unique_temp_dir("nevi_code_action_command");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("main.rs");
        std::fs::write(&path, "old\n").expect("write file");
        let edit = |line| TextEdit {
            start_line: line,
            start_col: 0,
            end_line: line,
            end_col: 3,
            new_text: "new".to_string(),
        };

        let gone = crate::lsp::path_to_uri(&tmp.join("gone.rs"));
        let uri = crate::lsp::path_to_uri(&path);
        let other = tmp.join("other.rs");
        for (edits, file, runs) in [
            (vec![(uri.clone(), vec![edit(0)])], &path, true),
            (vec![(uri.clone(), vec![edit(0)])], &other, false),
            (vec![(uri.clone(), vec![edit(0), edit(9)])], &path, false),
            (
                vec![(uri, vec![edit(0)]), (gone, vec![edit(0)])],
                &path,
                false,
            ),
        ] {
            let mut editor = Editor::default();
            editor.open_file(path.clone()).expect("open file");
            let mut action = code_action("Organize imports", edits);
            action.command = Some(organize_imports(file));
            editor.show_code_actions_picker(vec![action]);

            let status = editor.apply_selected_code_action().expect("status");
            assert!(status.starts_with("Applied 'Organize imports' (1 edits in 1 file(s))"));
            assert_eq!(status.ends_with(", command not run"), !runs, "{status}");
            assert_eq!(editor.buffer().content(), "new\n");
            let command = LspAction::ExecuteCommand(organize_imports(file));
            assert_eq!(editor.pending_lsp_action, runs.then_some(command));
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn diagnostic_rollup_aggregates_counts_into_ancestor_dirs() {
        let tmp = unique_temp_dir("nevi_diag_rollup");
        let sub = tmp.join("src");
        std::fs::create_dir_all(&sub).expect("create dirs");
        let path = sub.join("lib.rs");
        std::fs::write(&path, "one\ntwo\n").expect("write file");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open file");
        let uri = crate::lsp::path_to_uri(&path);
        editor.set_diagnostics(
            uri.clone(),
            vec![
                Diagnostic {
                    line: 0,
                    end_line: 0,
                    col_start: 0,
                    col_end: 1,
                    severity: DiagnosticSeverity::Error,
                    message: "e".to_string(),
                    source: None,
                    code: None,
                    tags: Default::default(),
                },
                Diagnostic {
                    line: 1,
                    end_line: 1,
                    col_start: 0,
                    col_end: 1,
                    severity: DiagnosticSeverity::Warning,
                    message: "w".to_string(),
                    source: None,
                    code: None,
                    tags: Default::default(),
                },
            ],
        );

        assert_eq!(editor.diag_counts_for_path(&path), Some((1, 1)));
        assert_eq!(editor.diag_counts_for_path(&sub), Some((1, 1)));
        assert_eq!(editor.diag_counts_for_path(&tmp), Some((1, 1)));

        editor.set_diagnostics(uri, vec![]);
        assert_eq!(editor.diag_counts_for_path(&path), None);
        assert_eq!(editor.diag_counts_for_path(&sub), None);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn lsp_state_drives_busy_flag_and_spinner_frame() {
        use crate::lsp::LspStatus;
        let mut editor = Editor::default();
        editor.set_lsp_state((LspStatus::Starting, "LSP: indexing 40%".into()));
        assert!(editor.lsp_busy());
        let f1 = editor.lsp_spinner_frame();
        editor.set_lsp_state((LspStatus::Starting, "LSP: indexing 60%".into()));
        let f2 = editor.lsp_spinner_frame();
        assert_ne!(
            f1, f2,
            "spinner advances per notification (event-driven, no timer)"
        );
        editor.set_lsp_state((LspStatus::Ready, "LSP: rust-analyzer ready".into()));
        assert!(!editor.lsp_busy());
    }

    #[test]
    fn lsp_status_text_never_changes_the_lifecycle_state() {
        use crate::lsp::LspStatus;
        let mut editor = Editor::default();
        // Startup text for "no server" must not light the statusline glyph.
        editor.set_lsp_status("LSP: (no server)");
        assert_eq!(editor.lsp_state, LspStatus::Stopped);
        // Words that used to trip the old string heuristic stay text only.
        editor.set_lsp_status("LSP: indexing 40%");
        assert_eq!(editor.lsp_state, LspStatus::Stopped);
        assert!(!editor.lsp_busy());

        editor.set_lsp_state((LspStatus::Error, "LSP: failed to initialize".into()));
        // A later diagnostics count does not paper over the failure.
        editor.set_lsp_status("LSP: 2E 1W");
        assert_eq!(editor.lsp_state, LspStatus::Error);
    }

    #[test]
    fn current_diagnostic_counts_split_by_severity() {
        let tmp = unique_temp_dir("nevi_diag_counts");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("counts.rs");
        std::fs::write(&path, "one\ntwo\n").expect("write file");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open file");
        let uri = crate::lsp::path_to_uri(&path);
        editor.set_diagnostics(
            uri,
            vec![
                Diagnostic {
                    line: 0,
                    end_line: 0,
                    col_start: 0,
                    col_end: 1,
                    severity: DiagnosticSeverity::Error,
                    message: "e".to_string(),
                    source: None,
                    code: None,
                    tags: Default::default(),
                },
                Diagnostic {
                    line: 1,
                    end_line: 1,
                    col_start: 0,
                    col_end: 1,
                    severity: DiagnosticSeverity::Warning,
                    message: "w".to_string(),
                    source: None,
                    code: None,
                    tags: Default::default(),
                },
            ],
        );

        assert_eq!(editor.current_diagnostic_counts(), (1, 1));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn diagnostics_mark_visible_editor_rows_for_current_buffer() {
        let tmp = unique_temp_dir("nevi_diagnostic_render_damage");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("diagnostics.rs");
        std::fs::write(&path, "line one\nline two\nline three\nline four\n").expect("write file");

        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.open_file(path.clone()).expect("open file");
        let uri = crate::lsp::path_to_uri(&path);

        editor.render_damage.clear_after_full_render();
        editor.set_diagnostics(
            uri,
            vec![Diagnostic {
                line: 1,
                end_line: 2,
                col_start: 0,
                col_end: 4,
                severity: DiagnosticSeverity::Error,
                message: "problem".to_string(),
                source: None,
                code: None,
                tags: Default::default(),
            }],
        );

        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1, 2]);
        assert!(!editor.render_damage.requires_full_render());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn diagnostics_treat_columns_as_utf16_offsets() {
        let tmp = unique_temp_dir("nevi_diagnostic_utf16");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("unicode.rs");
        std::fs::write(&path, "a😀b\n").expect("write file");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open file");
        let uri = crate::lsp::path_to_uri(&path);

        editor.set_diagnostics(
            uri,
            vec![Diagnostic {
                line: 0,
                end_line: 0,
                col_start: 3,
                col_end: 4,
                severity: DiagnosticSeverity::Error,
                message: "problem".to_string(),
                source: None,
                code: None,
                tags: Default::default(),
            }],
        );
        editor.cursor.line = 0;
        editor.cursor.col = 2;

        assert_eq!(editor.current_diagnostics()[0].col_start, 2);
        assert_eq!(editor.current_diagnostics()[0].col_end, 3);
        assert_eq!(editor.all_diagnostics_at_cursor().len(), 1);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Poll until the background git status scan lands, like the main loop does.
    fn wait_for_git_state(editor: &mut Editor) {
        for _ in 0..200 {
            if editor.poll_git_state() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("background git status scan did not finish");
    }

    #[test]
    fn perf_metrics_record_syntax_parse_and_git_file_statuses() {
        let tmp = unique_temp_dir("nevi_perf_metrics");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let root = tmp.canonicalize().expect("canonical temp dir");
        let path = root.join("main.rs");
        std::fs::write(&path, "fn main() {}\n").expect("write file");
        let repo = git2::Repository::init(&root).expect("init repo");
        commit_file(&repo, Path::new("main.rs"), "initial");

        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        editor.init_git();
        editor.open_file(path).expect("open file");
        wait_for_git_state(&mut editor);

        let names: Vec<&str> = editor.flight_recorder.events().map(|e| e.name).collect();
        assert!(
            names.contains(&"git_file_statuses"),
            "the status scan must record its metric when applied: {names:?}"
        );
        assert!(
            names.contains(&"syntax_parse"),
            "opening a .rs file must record the parse: {names:?}"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn background_git_status_scan_populates_explorer_markers() {
        let tmp = unique_temp_dir("nevi_async_git_status");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let root = crate::paths::canonicalize(&tmp).expect("canonical temp dir");
        std::fs::write(root.join("tracked.rs"), "old\n").expect("write");
        let repo = git2::Repository::init(&root).expect("init repo");
        commit_file(&repo, Path::new("tracked.rs"), "initial");
        std::fs::write(root.join("tracked.rs"), "new\n").expect("modify");
        std::fs::write(root.join("untracked.rs"), "x\n").expect("untracked");

        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        editor.init_git();

        // init_git returns before the scan lands; markers arrive on poll.
        wait_for_git_state(&mut editor);

        assert_eq!(
            editor
                .explorer
                .git_status_for_path(&root.join("tracked.rs")),
            Some(crate::git::GitFileStatus::Modified)
        );
        assert_eq!(
            editor
                .explorer
                .git_status_for_path(&root.join("untracked.rs")),
            Some(crate::git::GitFileStatus::Untracked)
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn stale_git_status_scan_is_discarded() {
        let tmp = unique_temp_dir("nevi_stale_git_status");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let root = tmp.canonicalize().expect("canonical temp dir");
        std::fs::write(root.join("a.rs"), "x\n").expect("write");
        let repo = git2::Repository::init(&root).expect("init repo");
        commit_file(&repo, Path::new("a.rs"), "initial");

        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        editor.init_git();
        // A second refresh supersedes the first; the first scan's result,
        // whenever it lands, must not clobber the newer generation.
        editor.refresh_explorer_git_statuses();
        wait_for_git_state(&mut editor);

        // Only the newest generation applies; polling again finds nothing.
        assert!(!editor.poll_git_state());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Poll until a background git diff lands, like the main loop does.
    fn wait_for_git_diff(editor: &mut Editor) {
        for _ in 0..200 {
            if editor.poll_git_diffs() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("background git diff did not finish");
    }

    /// Block until the worker sends its next result and apply it, the way
    /// poll_git_diffs would. Returns whether it asked for a redraw.
    fn apply_next_git_diff(editor: &mut Editor) -> bool {
        let result = editor
            .git_diff_worker
            .as_ref()
            .expect("a diff was queued")
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("background git diff did not finish");
        editor.apply_git_diff_result(result)
    }

    fn git_diff_jobs_submitted(editor: &Editor) -> usize {
        editor.git_diff_worker.as_ref().map_or(0, |w| w.submitted())
    }

    fn open_committed_file(prefix: &str, content: &str) -> (PathBuf, PathBuf, Editor) {
        let tmp = unique_temp_dir(prefix);
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        // crate::paths::canonicalize, not std's: on Windows std returns the
        // verbatim \\?\C:\... form, which never matches git2's workdir, so
        // head_content would treat the committed file as untracked.
        let root = crate::paths::canonicalize(&tmp).expect("canonical temp dir");
        let path = root.join("a.rs");
        std::fs::write(&path, content).expect("write");
        let repo = git2::Repository::init(&root).expect("init repo");
        commit_file(&repo, Path::new("a.rs"), "initial");

        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        editor.init_git();
        editor.open_file(path.clone()).expect("open file");
        (tmp, path, editor)
    }

    fn modified_git_buffers() -> (super::save_test_support::Fixture, Editor, [PathBuf; 3]) {
        let fixture = super::save_test_support::Fixture::new();
        let root = crate::paths::canonicalize(&fixture.0).unwrap();
        let repo = git2::Repository::init(&root).unwrap();
        let paths = ["a.md", "b.md", "c.md"].map(|name| {
            fixture.file(name, "old\n");
            commit_file(&repo, Path::new(name), "initial");
            root.join(name)
        });
        let mut editor = Editor::default();
        editor.set_project_root(root);
        editor.init_git();
        for path in &paths {
            editor.open_file(path.clone()).unwrap();
            editor.replace_buffer_content("new\n");
        }
        (fixture, editor, paths)
    }

    #[test]
    fn write_all_refreshes_git_once_for_three_buffers() {
        let (_fixture, mut editor, paths) = modified_git_buffers();
        let before = editor.git_status_generation;
        editor
            .begin_save_all(super::WriteOptions {
                force: false,
                format: None,
            })
            .unwrap();
        assert_eq!(editor.git_status_generation, before + 1);
        for path in paths {
            assert_eq!(
                editor.git_status_for_line_in_file(&path, 0),
                Some(crate::git::GitLineStatus::Modified)
            );
        }
    }

    #[test]
    fn write_all_refreshes_git_for_completed_writes_on_error() {
        let (_fixture, mut editor, paths) = modified_git_buffers();
        let before = editor.git_status_generation;
        editor
            .begin_save_all(super::WriteOptions {
                force: false,
                format: Some(super::FormatPolicy::ExternalThenLsp),
            })
            .unwrap();
        let first = editor.take_format_request().unwrap();
        editor.skip_format_request(first.token).unwrap();
        assert_eq!(editor.take_written_paths(), [paths[0].clone()]);
        assert_eq!(editor.git_status_generation, before);

        let second = editor.take_format_request().unwrap();
        editor.buffers[1].set_read_only(true);
        assert!(editor.skip_format_request(second.token).is_err());
        assert_eq!(editor.git_status_generation, before + 1);
        assert_eq!(
            editor.git_status_for_line_in_file(&paths[0], 0),
            Some(crate::git::GitLineStatus::Modified)
        );
        assert_eq!(editor.git_status_for_line_in_file(&paths[1], 0), None);
    }

    #[test]
    fn write_current_refreshes_git_for_only_the_current_buffer() {
        let (_fixture, mut editor, paths) = modified_git_buffers();
        let before = editor.git_status_generation;
        editor
            .begin_save_current(super::WriteOptions {
                force: false,
                format: None,
            })
            .unwrap();
        assert_eq!(editor.git_status_generation, before + 1);
        assert_eq!(
            editor.git_status_for_line(0),
            Some(crate::git::GitLineStatus::Modified)
        );
        assert_eq!(editor.git_status_for_line_in_file(&paths[0], 0), None);
    }

    #[test]
    fn edit_updates_git_signs_in_the_background() {
        let (tmp, path, mut editor) = open_committed_file("nevi_live_git_diff", "one\ntwo\n");
        assert_eq!(editor.git_status_for_line(2), None);

        // Opening diffed this version synchronously: nothing to queue.
        editor.request_git_diff();
        assert!(editor.git_diff_worker.is_none());

        editor.buffer_mut().insert_str(2, 0, "three\n");
        editor.request_git_diff();
        wait_for_git_diff(&mut editor);
        assert_eq!(
            editor.git_status_for_line_in_file(&path, 2),
            Some(crate::git::GitLineStatus::Added)
        );

        // Same version again: no second request. The only job sent has
        // been applied, so nothing else can arrive.
        assert_eq!(git_diff_jobs_submitted(&editor), 1);
        editor.request_git_diff();
        assert_eq!(git_diff_jobs_submitted(&editor), 1);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn stale_background_git_diff_is_discarded() {
        let (tmp, path, mut editor) = open_committed_file("nevi_stale_git_diff", "one\ntwo\n");

        // v1 adds a line; v2 instead changes the first one. Results arrive
        // in order, so if v1 were applied, the first successful poll would
        // show its Added sign. (v2 must differ from the clean diff shown
        // after opening, or applying it would not report a redraw.)
        editor.buffer_mut().insert_str(2, 0, "three\n");
        editor.request_git_diff();
        editor.buffer_mut().set_content("ONE\ntwo\n");
        editor.request_git_diff();
        wait_for_git_diff(&mut editor);

        assert_eq!(editor.git_status_for_line_in_file(&path, 2), None);
        assert_eq!(
            editor.git_status_for_line_in_file(&path, 0),
            Some(crate::git::GitLineStatus::Modified)
        );
        assert_eq!(editor.current_git_diff_totals(), Some((0, 1)));

        // A HEAD change (epoch bump) also invalidates in-flight diffs. The
        // commit makes the in-flight result (against the old HEAD) differ
        // from the refreshed one, so only the epoch check can drop it.
        editor.buffer_mut().insert_str(0, 0, "zero\n");
        editor.request_git_diff();
        let root = path.parent().expect("root").to_path_buf();
        commit_buffer_without_focus_change(&editor, &root, "a.rs");
        editor.update_all_git_diffs();
        assert_eq!(editor.current_git_diff_totals(), Some((0, 0)));
        assert!(!apply_next_git_diff(&mut editor));
        assert_eq!(editor.current_git_diff_totals(), Some((0, 0)));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn background_git_diff_with_unchanged_signs_does_not_redraw() {
        let (tmp, path, mut editor) = open_committed_file("nevi_same_git_diff", "one\ntwo\n");

        editor.buffer_mut().insert_str(2, 0, "three\n");
        editor.request_git_diff();
        wait_for_git_diff(&mut editor);
        assert_eq!(
            editor.git_status_for_line_in_file(&path, 2),
            Some(crate::git::GitLineStatus::Added)
        );

        // Typing on the added line: a new version is diffed, but its hunks
        // are the same, so applying it must not ask for a redraw.
        editor.buffer_mut().insert_str(2, 5, "!");
        editor.request_git_diff();
        assert!(!apply_next_git_diff(&mut editor));
        assert_eq!(
            editor.git_status_for_line_in_file(&path, 2),
            Some(crate::git::GitLineStatus::Added)
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn undo_back_to_the_committed_text_clears_the_sign() {
        let (tmp, path, mut editor) = open_committed_file("nevi_undo_git_diff", "one\ntwo\n");

        // An undoable edit moves the buffer away from HEAD: a line is added.
        editor.replace_buffer_content_with_undo("one\ntwo\nthree\n");
        editor.request_git_diff();
        wait_for_git_diff(&mut editor);
        assert_eq!(
            editor.git_status_for_line_in_file(&path, 2),
            Some(crate::git::GitLineStatus::Added)
        );

        // Undo restores the committed text, so the next background diff is
        // empty and the sign must disappear.
        editor.undo();
        editor.request_git_diff();
        wait_for_git_diff(&mut editor);
        assert_eq!(editor.git_status_for_line_in_file(&path, 2), None);
        assert_eq!(editor.current_git_diff_totals(), Some((0, 0)));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Write the buffer to disk and commit it, as if from a shell that never
    /// takes focus away from the editor (so no FocusGained refresh).
    fn commit_buffer_without_focus_change(editor: &Editor, root: &Path, name: &str) {
        let path = root.join(name);
        std::fs::write(&path, editor.buffer().content()).expect("write");
        let repo = git2::Repository::open(root).expect("open repo");
        commit_file(&repo, Path::new(name), "commit from another pane");
    }

    #[test]
    fn commit_without_focus_change_does_not_bring_back_stale_signs() {
        // :w after the commit: only the current buffer is re-diffed.
        assert_commit_does_not_bring_back_stale_signs(
            "nevi_commit_no_focus",
            Editor::update_git_diff,
        );
    }

    #[test]
    fn commit_then_focus_gain_does_not_bring_back_stale_signs() {
        // FocusGained: every buffer is re-diffed and the HEAD cache cleared.
        assert_commit_does_not_bring_back_stale_signs(
            "nevi_commit_focus",
            Editor::update_all_git_diffs,
        );
    }

    fn assert_commit_does_not_bring_back_stale_signs(prefix: &str, refresh: fn(&mut Editor)) {
        let (tmp, path, mut editor) = open_committed_file(prefix, "one\ntwo\n");
        let root = path.parent().expect("root").to_path_buf();

        // The edit caches HEAD ("one\ntwo\n") and marks line 2 as added.
        editor.buffer_mut().insert_str(2, 0, "three\n");
        editor.request_git_diff();
        wait_for_git_diff(&mut editor);
        assert_eq!(
            editor.git_status_for_line_in_file(&path, 2),
            Some(crate::git::GitLineStatus::Added)
        );

        // Commit, then refresh: the synchronous diff sees the new HEAD.
        commit_buffer_without_focus_change(&editor, &root, "a.rs");
        refresh(&mut editor);
        assert_eq!(editor.git_status_for_line_in_file(&path, 2), None);

        // Editing another line must diff against the new HEAD, not the
        // cached old one, so the committed line stays clean.
        editor.buffer_mut().insert_str(0, 0, "x");
        editor.request_git_diff();
        wait_for_git_diff(&mut editor);
        assert_eq!(
            editor.git_status_for_line_in_file(&path, 0),
            Some(crate::git::GitLineStatus::Modified)
        );
        assert_eq!(editor.git_status_for_line_in_file(&path, 2), None);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn file_committed_without_focus_change_after_first_edit_gets_signs() {
        let (tmp, path, mut editor) = open_committed_file("nevi_commit_untracked", "x\n");
        let root = path.parent().expect("root").to_path_buf();
        let new_path = root.join("b.rs");
        std::fs::write(&new_path, "one\n").expect("write untracked");
        editor.open_file(new_path.clone()).expect("open untracked");

        // Untracked: the edit caches "not in HEAD" and shows no signs.
        editor.buffer_mut().insert_str(1, 0, "two\n");
        editor.request_git_diff();
        assert_eq!(editor.git_status_for_line_in_file(&new_path, 1), None);

        commit_buffer_without_focus_change(&editor, &root, "b.rs");
        editor.update_git_diff();
        assert_eq!(editor.current_git_diff_totals(), Some((0, 0)));

        // Now tracked: a further edit must be diffed and get its sign.
        editor.buffer_mut().insert_str(2, 0, "three\n");
        editor.request_git_diff();
        wait_for_git_diff(&mut editor);
        assert_eq!(
            editor.git_status_for_line_in_file(&new_path, 2),
            Some(crate::git::GitLineStatus::Added)
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // Issue #445: a rename that rewrote a file on disk left the explorer
    // showing it as clean until something else refreshed git state.
    #[test]
    fn rename_into_a_file_that_is_not_open_marks_it_modified_in_the_explorer() {
        let tmp = unique_temp_dir("nevi_rename_git_status");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let root = crate::paths::canonicalize(&tmp).expect("canonical temp dir");
        let lib = root.join("lib.rs");
        std::fs::write(&lib, "fn old() {}\n").expect("write");
        let repo = git2::Repository::init(&root).expect("init repo");
        commit_file(&repo, Path::new("lib.rs"), "initial");

        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        editor.init_git();
        wait_for_git_state(&mut editor);
        assert_eq!(editor.explorer.git_status_for_path(&lib), None);

        // An edit that changes nothing must not start a scan.
        let missing = crate::lsp::path_to_uri(&root.join("missing.rs"));
        let rename = |start_col, end_col| TextEdit {
            start_line: 0,
            start_col,
            end_line: 0,
            end_col,
            new_text: "new".to_string(),
        };
        let outcome = editor.apply_workspace_edit(&[(missing, vec![rename(0, 0)])]);
        assert_eq!(outcome.files_changed, 0);
        assert!(editor.git_status_receiver.is_none());

        let outcome =
            editor.apply_workspace_edit(&[(crate::lsp::path_to_uri(&lib), vec![rename(3, 6)])]);
        assert_eq!(outcome.files_changed, 1);
        assert_eq!(std::fs::read_to_string(&lib).unwrap(), "fn new() {}\n");
        wait_for_git_state(&mut editor);

        assert_eq!(
            editor.explorer.git_status_for_path(&lib),
            Some(crate::git::GitFileStatus::Modified)
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // LSP `Location.col` is in UTF-16 code units; the cursor column is a
    // character index. These go through the same helper the jump sites use.
    #[test]
    fn jump_to_lsp_location_into_unreadable_file_keeps_buffer_cursor_and_jump_list() {
        let path = std::env::temp_dir().join(format!("nevi-jump-bad-{}.rs", std::process::id()));
        std::fs::write(&path, [0xff, 0xfe, 0x00]).expect("write fixture");
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.buffer_mut().set_content("one\ntwo\n");
        editor.goto_line(2);

        assert!(!editor.jump_to_lsp_location(path.clone(), 0, 0));
        std::fs::remove_file(&path).expect("remove fixture");

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
        assert_eq!(editor.buffer().path, None);
        assert!(!editor.jump_back(1));
    }

    #[test]
    fn jump_to_lsp_location_in_current_file_only_moves_the_cursor() {
        let path = std::env::temp_dir().join(format!("nevi-jump-same-{}.rs", std::process::id()));
        std::fs::write(&path, "one\ntwo\n").expect("write fixture");
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.open_file(path.clone()).expect("open");
        editor.buffer_mut().set_content(&"line\n".repeat(100));
        editor.goto_line(60);
        let from = editor.cursor.line;
        let scroll = editor.viewport_offset;
        assert!(scroll > 0);

        assert!(editor.jump_to_lsp_location(path.clone(), from - 2, 0));
        std::fs::remove_file(&path).expect("remove fixture");

        assert_eq!(editor.cursor.line, from - 2);
        // opening the file again would reset the scroll position
        assert_eq!(editor.viewport_offset, scroll);
        assert!(editor.jump_back(1));
        assert_eq!(editor.cursor.line, from);
    }

    #[test]
    fn goto_lsp_location_converts_utf16_column_past_emoji() {
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor
            .buffer_mut()
            .set_content("let s = \"😀\"; let target = 1;\n");
        let line = editor.buffer().line(0).expect("line").to_string();
        let byte_col = line.find("target").expect("target in line");
        let char_col = line[..byte_col].chars().count();
        let utf16_col = line[..byte_col].chars().map(char::len_utf16).sum::<usize>();
        // One emoji (2 UTF-16 units, 1 char) before the target.
        assert_eq!(utf16_col, char_col + 1, "fixture: {line:?}");

        editor.goto_lsp_location(0, utf16_col);

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, char_col));
        let from_cursor: String = line.chars().skip(editor.cursor.col).collect();
        assert!(from_cursor.starts_with("target"));
    }

    #[test]
    fn goto_lsp_location_clamps_column_past_end_of_line() {
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.buffer_mut().set_content("short line\nsecond\n");

        // `short line` has 10 characters, so normal mode stops on index 9.
        editor.goto_lsp_location(0, 99);

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 9));
        assert_eq!(editor.buffer().line(0).expect("line").char(9), 'e');
    }

    #[test]
    fn goto_lsp_location_keeps_ascii_column() {
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor
            .buffer_mut()
            .set_content("fn alpha() { let beta = 1; }\n");
        let line = editor.buffer().line(0).expect("line").to_string();
        let char_col = line.find("beta").expect("beta in line");

        editor.goto_lsp_location(0, char_col);

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, char_col));
        assert_eq!(editor.buffer().line(0).expect("line").char(char_col), 'b');
    }
}
