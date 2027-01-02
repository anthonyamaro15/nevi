use chrome_writer::ChromeWriter;
use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent},
    execute, queue,
    style::{Attribute, Color, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor},
    terminal::{self, ClearType},
};
use std::io::{self, Write};
use std::sync::OnceLock;
use std::time::Instant;
use unicode_width::UnicodeWidthChar;

mod chrome_writer;
mod explorer_keys;
mod explorer_prompt;
mod hover;
mod lsp_pickers;
mod save_commands;
mod session;
pub use hover::scroll_hover;
use session::{HangupProbe, ScreenTarget};
pub use session::{
    ShutdownSignal, SuspendOutcome, install_panic_hook, install_shutdown_signals,
    take_shutdown_signal,
};

macro_rules! terminal_print {
    ($terminal:expr, $($arg:tt)*) => {{
        write!($terminal.stdout, $($arg)*)?;
    }};
}

const THEME_PICKER_TITLE: &str = " Themes ";

/// Finder timings under `NEVI_PROFILE=1`. Opened once, so the path is never
/// looked up again mid-session; unset otherwise, which keeps logging to one
/// atomic load.
static FINDER_PROFILE_LOG: OnceLock<std::fs::File> = OnceLock::new();

pub fn finder_profile_log_path() -> std::path::PathBuf {
    crate::shada::state_dir().join("finder_profile.log")
}

/// Start this session's finder log empty. If it can't be opened, finder
/// profiling is skipped.
pub fn enable_finder_profile() {
    if let Ok(file) = crate::shada::open_private(&finder_profile_log_path()) {
        let _ = FINDER_PROFILE_LOG.set(file);
    }
}

fn log_finder_profile(msg: &str) {
    if let Some(file) = FINDER_PROFILE_LOG.get() {
        write_finder_profile(file, msg);
    }
}

fn write_finder_profile(mut file: &std::fs::File, msg: &str) {
    let _ = writeln!(file, "{msg}");
}

/// Grep matches to highlight in a preview line whose first `visible_chars`
/// chars are on screen. Only that part is searched, plus enough past the edge
/// to catch a match the edge cuts, so a minified line megabytes long costs
/// the same as a short one.
fn finder_preview_match_ranges(
    line: &str,
    query: &str,
    visible_chars: usize,
) -> Vec<(usize, usize)> {
    let reach = visible_chars + query.chars().count().saturating_sub(1);
    let end = line
        .char_indices()
        .nth(reach)
        .map_or(line.len(), |(byte_idx, _)| byte_idx);
    crate::finder::case_insensitive_match_ranges(&line[..end], query)
}

/// The color of a diagnostics row's "[E]"-style severity prefix.
fn finder_severity_color(display: &str) -> Option<Color> {
    let rgb = |r, g, b| Some(Color::Rgb { r, g, b });
    match display.get(..3)? {
        "[E]" => rgb(255, 80, 80),   // errors
        "[W]" => rgb(255, 200, 50),  // warnings
        "[I]" => rgb(100, 180, 255), // info
        "[H]" => rgb(150, 150, 150), // hints
        _ => None,
    }
}

use crate::commands::{Command, CommandPopupMode, CommandResult, PendingDigraph, parse_command};
use crate::config::{CommandModeAction, LeaderAction};
use crate::editor::{
    CompletionState, Editor, ExpressionRegisterTarget, LspAction, MessageLevel, Mode, Pane,
    PaneDirection, SearchDirection, SplitLayout,
};
use crate::input::{
    InsertPosition, KeyAction, Operator, TextObject, TextObjectModifier, TextObjectType,
    argument_char, control_literal_char, printable_char,
};
use crate::lsp::types::{CompletionKind, Diagnostic, DiagnosticSeverity, DiagnosticTags};
use crate::replay::{play_macro, repeat_last_change};
use crate::syntax::{HighlightSpan, SyntaxStyle};

/// Events from the terminal that the editor cares about
pub enum EditorEvent {
    /// A key press
    Key(KeyEvent),
    /// A bracketed paste payload
    Paste(String),
    /// A mouse event
    Mouse(MouseEvent),
    /// Terminal gained focus (for autoread)
    FocusGained,
    /// Terminal was resized
    Resize(u16, u16),
}

fn completion_kind_color(kind: CompletionKind, theme: &crate::theme::Theme) -> Color {
    match kind {
        CompletionKind::Text => theme.ui.foreground,
        CompletionKind::Method => theme.syntax.method.fg,
        CompletionKind::Function => theme.syntax.function.fg,
        CompletionKind::Constructor => theme.syntax.constructor.fg,
        CompletionKind::Field | CompletionKind::Property => theme.syntax.property.fg,
        CompletionKind::Variable | CompletionKind::Reference => theme.syntax.variable.fg,
        CompletionKind::Class
        | CompletionKind::Interface
        | CompletionKind::Unit
        | CompletionKind::Enum
        | CompletionKind::Struct
        | CompletionKind::TypeParameter => theme.syntax.type_.fg,
        CompletionKind::Module => theme.syntax.namespace.fg,
        CompletionKind::Value
        | CompletionKind::Color
        | CompletionKind::EnumMember
        | CompletionKind::Constant => theme.syntax.constant.fg,
        CompletionKind::Keyword => theme.syntax.keyword.fg,
        CompletionKind::Snippet => theme.syntax.embedded.fg,
        CompletionKind::File | CompletionKind::Folder => theme.syntax.string.fg,
        CompletionKind::Event => theme.syntax.label.fg,
        CompletionKind::Operator => theme.syntax.operator.fg,
    }
}

/// A wrapped segment of a line
#[derive(Debug, Clone)]
struct WrapSegment {
    /// Start column in the original line
    start_col: usize,
    /// Number of display characters inserted before source text on this segment.
    virtual_prefix_chars: usize,
    /// The text content of this segment
    text: String,
    /// Whether this is the first segment (shows line number)
    is_first: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TerminalRenderStyle {
    fg: Color,
    bg: Color,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    double_underline: bool,
    undercurl: bool,
    underdotted: bool,
    underdashed: bool,
    strikeout: bool,
}

impl TerminalRenderStyle {
    fn from_terminal_cell(
        cell: &crate::floating_terminal::TerminalCell,
        default_fg: Color,
        default_bg: Color,
    ) -> Self {
        let mut fg = cell.fg.unwrap_or(default_fg);
        let mut bg = cell.bg.unwrap_or(default_bg);
        if cell.inverse {
            std::mem::swap(&mut fg, &mut bg);
        }

        Self {
            fg,
            bg,
            bold: cell.bold,
            dim: cell.dim,
            italic: cell.italic,
            underline: cell.underline,
            double_underline: cell.double_underline,
            undercurl: cell.undercurl,
            underdotted: cell.underdotted,
            underdashed: cell.underdashed,
            strikeout: cell.strikeout,
        }
    }
}

#[derive(Clone, Copy)]
struct RenderLineColors {
    editor_bg: Color,
    editor_fg: Color,
    cursor_line_bg: Color,
    selection_bg: Color,
    search_match_bg: Color,
    search_match_fg: Color,
    search_current_bg: Color,
    search_current_fg: Color,
    jump_label_bg: Color,
    jump_label_fg: Color,
    diagnostic_error_color: Color,
    diagnostic_warning_color: Color,
    diagnostic_hint_color: Color,
}

impl RenderLineColors {
    fn from_editor(editor: &Editor) -> Self {
        let theme = editor.theme();
        Self {
            editor_bg: theme.ui.background,
            editor_fg: theme.ui.foreground,
            cursor_line_bg: theme.ui.cursor_line,
            selection_bg: theme.ui.selection,
            search_match_bg: theme.ui.search_match_bg,
            search_match_fg: theme.ui.search_match_fg,
            search_current_bg: theme.ui.search_current_bg,
            search_current_fg: theme.ui.search_current_fg,
            jump_label_bg: theme.ui.finder_match,
            jump_label_fg: Color::Black,
            diagnostic_error_color: theme.diagnostic.error,
            diagnostic_warning_color: theme.diagnostic.warning,
            diagnostic_hint_color: theme.ui.line_number,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RenderLineCellStyle {
    fg: Color,
    bg: Color,
    bold: bool,
    italic: bool,
    strikeout: bool,
    underline_color: Option<Color>,
    /// A plain underline instead of the error undercurl.
    underline_straight: bool,
    jump_label: Option<char>,
}

struct RenderLineContext<'a> {
    line_idx: usize,
    col_offset: usize,
    virtual_prefix_chars: usize,
    highlights: &'a [HighlightSpan],
    visual_range: Option<(usize, usize, usize, usize)>,
    mode: &'a Mode,
    is_cursor_line: bool,
    search_matches: &'a [(usize, usize, usize)],
    /// The search match under the cursor, drawn in the current-match colors.
    current_search_match: Option<(usize, usize, usize)>,
    jump_labels: &'a [(usize, char)],
    diagnostics: &'a [&'a Diagnostic],
    colors: RenderLineColors,
    tab_width: usize,
}

struct RenderLineContextFactory<'a> {
    visual_range: Option<(usize, usize, usize, usize)>,
    mode: &'a Mode,
    search_matches: &'a [(usize, usize, usize)],
    current_search_match: Option<(usize, usize, usize)>,
    colors: RenderLineColors,
    tab_width: usize,
}

impl<'a> RenderLineContextFactory<'a> {
    fn new(
        editor: &'a Editor,
        visual_range: Option<(usize, usize, usize, usize)>,
        tab_width: usize,
    ) -> Self {
        Self {
            visual_range,
            mode: &editor.mode,
            search_matches: &editor.search_matches,
            // Found once per frame; matches are already limited to the view.
            current_search_match: editor.search_matches.iter().copied().find(
                |&(line, start, end)| {
                    line == editor.cursor.line && (start..end).contains(&editor.cursor.col)
                },
            ),
            colors: RenderLineColors::from_editor(editor),
            tab_width,
        }
    }

    fn context<'b>(
        &'b self,
        line_idx: usize,
        col_offset: usize,
        virtual_prefix_chars: usize,
        highlights: &'b [HighlightSpan],
        is_cursor_line: bool,
        jump_labels: &'b [(usize, char)],
        diagnostics: &'b [&'b Diagnostic],
    ) -> RenderLineContext<'b> {
        RenderLineContext {
            line_idx,
            col_offset,
            virtual_prefix_chars,
            highlights,
            visual_range: self.visual_range,
            mode: self.mode,
            is_cursor_line,
            search_matches: self.search_matches,
            current_search_match: self.current_search_match,
            jump_labels,
            diagnostics,
            colors: self.colors,
            tab_width: self.tab_width,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderLineTextScope {
    WrappedSegment,
    LogicalLine,
}

impl RenderLineTextScope {
    fn extend_visual_selection_past_line_end(self) -> bool {
        matches!(self, Self::LogicalLine)
    }
}

#[derive(Clone, Copy)]
struct RenderTextOptions {
    extend_visual_selection_past_line_end: bool,
}

impl RenderLineContext<'_> {
    fn base_bg(&self) -> Color {
        if self.is_cursor_line {
            self.colors.cursor_line_bg
        } else {
            self.colors.editor_bg
        }
    }

    fn source_col_for_position(&self, visual_idx: usize) -> Option<usize> {
        source_col_for_wrap_segment_position(self.col_offset, self.virtual_prefix_chars, visual_idx)
    }

    #[cfg(test)]
    fn style_for_source_col(&self, source_col: usize) -> RenderLineCellStyle {
        self.style_for_source_col_with_syntax(source_col, self.syntax_style_at(source_col))
    }

    fn style_for_source_col_with_syntax(
        &self,
        source_col: usize,
        syntax_style: Option<SyntaxStyle>,
    ) -> RenderLineCellStyle {
        let base_bg = self.base_bg();
        let syntax_color = syntax_style.map(|style| style.fg);
        let in_visual = self.is_visual_col(source_col);
        let is_search = self.is_search_match(source_col);
        let is_current_search = is_search
            && self.current_search_match.is_some_and(|(line, start, end)| {
                line == self.line_idx && (start..end).contains(&source_col)
            });
        let jump_label = self.jump_label_at(source_col);
        let (diag_at_col, tags) = diagnostic_at_col(self.diagnostics, self.line_idx, source_col);
        // Tagged text keeps its syntax color; the fade or strike marks it.
        let is_hint_diagnostic = !(tags.unnecessary || tags.deprecated)
            && diag_at_col.map_or(false, |d| d.severity == DiagnosticSeverity::Hint);

        let (bg, fg) = if jump_label.is_some() {
            (self.colors.jump_label_bg, self.colors.jump_label_fg)
        } else if in_visual {
            (
                self.colors.selection_bg,
                syntax_color.unwrap_or(self.colors.editor_fg),
            )
        } else if is_current_search {
            (self.colors.search_current_bg, self.colors.search_current_fg)
        } else if is_search {
            (self.colors.search_match_bg, self.colors.search_match_fg)
        } else if is_hint_diagnostic {
            (base_bg, self.colors.diagnostic_hint_color)
        } else if tags.unnecessary {
            let fg = syntax_color.unwrap_or(self.colors.editor_fg);
            (base_bg, fade_toward(fg, base_bg, UNNECESSARY_TEXT_KEEP))
        } else {
            (base_bg, syntax_color.unwrap_or(self.colors.editor_fg))
        };
        let desired_style =
            if jump_label.is_none() && (in_visual || (!is_search && !is_hint_diagnostic)) {
                syntax_style
            } else {
                None
            };
        let decorated = jump_label.is_none() && !in_visual && !is_search;
        let error_underline = if decorated {
            diag_at_col.and_then(|diag| {
                diagnostic_underline_color(diag, self.colors.diagnostic_error_color)
            })
        } else {
            None
        };
        let strikeout = decorated && tags.deprecated;
        // The terminal draws the strike in the text color at its own
        // thickness, which is easy to miss, so deprecated text also gets a
        // plain underline in the warning color. An error's undercurl wins.
        let underline_straight = strikeout && error_underline.is_none();
        let underline_color =
            error_underline.or(underline_straight.then_some(self.colors.diagnostic_warning_color));

        RenderLineCellStyle {
            fg,
            bg,
            bold: jump_label.is_some()
                || (is_current_search && !in_visual)
                || desired_style.map_or(false, |style| style.bold),
            italic: desired_style.map_or(false, |style| style.italic),
            strikeout,
            underline_color,
            underline_straight,
            jump_label,
        }
    }

    #[cfg(test)]
    fn syntax_style_at(&self, source_col: usize) -> Option<SyntaxStyle> {
        self.highlights
            .iter()
            .find(|h| source_col >= h.start_col && source_col < h.end_col)
            .map(|h| h.style)
    }

    fn selection_end_for_line(&self, line_len: usize) -> Option<usize> {
        let Some((start_line, start_col, end_line, end_col)) = self.visual_range else {
            return None;
        };
        if self.line_idx < start_line || self.line_idx > end_line {
            return None;
        }

        match self.mode {
            Mode::VisualLine => Some(line_len),
            Mode::VisualBlock if end_col == usize::MAX => Some(line_len),
            Mode::VisualBlock => Some(end_col + 1),
            Mode::Visual => {
                let end = if self.line_idx == end_line {
                    end_col + 1
                } else {
                    line_len
                };
                let start = if self.line_idx == start_line {
                    start_col
                } else {
                    0
                };
                (end > start).then_some(end)
            }
            _ => None,
        }
    }

    fn is_search_match(&self, source_col: usize) -> bool {
        self.search_matches.iter().any(|(line, start, end)| {
            *line == self.line_idx && source_col >= *start && source_col < *end
        })
    }

    fn jump_label_at(&self, source_col: usize) -> Option<char> {
        self.jump_labels
            .iter()
            .find_map(|(col, label)| (*col == source_col).then_some(*label))
    }

    fn is_visual_col(&self, source_col: usize) -> bool {
        let Some((start_line, start_col, end_line, end_col)) = self.visual_range else {
            return false;
        };

        match self.mode {
            Mode::Visual => {
                if self.line_idx > start_line && self.line_idx < end_line {
                    true
                } else if self.line_idx == start_line && self.line_idx == end_line {
                    source_col >= start_col && source_col <= end_col
                } else if self.line_idx == start_line {
                    source_col >= start_col
                } else if self.line_idx == end_line {
                    source_col <= end_col
                } else {
                    false
                }
            }
            Mode::VisualLine => self.line_idx >= start_line && self.line_idx <= end_line,
            Mode::VisualBlock => {
                self.line_idx >= start_line
                    && self.line_idx <= end_line
                    && source_col >= start_col
                    && source_col <= end_col
            }
            _ => false,
        }
    }
}

fn terminal_cursor_style(
    cursor_info: crate::floating_terminal::TerminalCursorInfo,
) -> cursor::SetCursorStyle {
    use crate::floating_terminal::TerminalCursorShape;

    match (cursor_info.shape, cursor_info.blinking) {
        (TerminalCursorShape::Block | TerminalCursorShape::HollowBlock, true) => {
            cursor::SetCursorStyle::BlinkingBlock
        }
        (TerminalCursorShape::Block | TerminalCursorShape::HollowBlock, false) => {
            cursor::SetCursorStyle::SteadyBlock
        }
        (TerminalCursorShape::Underline, true) => cursor::SetCursorStyle::BlinkingUnderScore,
        (TerminalCursorShape::Underline, false) => cursor::SetCursorStyle::SteadyUnderScore,
        (TerminalCursorShape::Beam, true) => cursor::SetCursorStyle::BlinkingBar,
        (TerminalCursorShape::Beam, false) => cursor::SetCursorStyle::SteadyBar,
        (TerminalCursorShape::Hidden, _) => cursor::SetCursorStyle::DefaultUserShape,
    }
}

fn should_show_floating_terminal_cursor(
    has_selection: bool,
    is_searching: bool,
    shape: crate::floating_terminal::TerminalCursorShape,
) -> bool {
    !has_selection
        && !is_searching
        && shape != crate::floating_terminal::TerminalCursorShape::Hidden
}

/// Ghost text only makes sense with nothing after the cursor to collide with.
fn ghost_text_cursor_at_end(cursor_col: usize, full_line_len: usize) -> bool {
    cursor_col >= full_line_len
}

/// Top border row for full-width bottom popups (leader/which-key, command
/// suggestions/history): corners from the glyph table, a left-aligned title,
/// and a right-aligned key hint. `width` is the full popup width in columns.
/// Assumes single-column glyphs (same as the finder's title math).
fn draw_popup_top_border<W: Write>(
    w: &mut W,
    glyphs: &crate::ui_glyphs::UiGlyphs,
    width: usize,
    title: &str,
    hint: &str,
    border_color: Color,
    title_color: Color,
    hint_color: Color,
    bg: Color,
) -> anyhow::Result<()> {
    let inner = width.saturating_sub(2);
    let title: String = title.chars().take(inner.saturating_sub(2)).collect();
    let title_cols = title.chars().count();
    // Drop the hint entirely when it would collide with the title.
    let hint = if title_cols + hint.chars().count() + 2 <= inner {
        hint
    } else {
        ""
    };
    let hint_cols = hint.chars().count();

    queue!(w, SetForegroundColor(border_color), SetBackgroundColor(bg))?;
    write!(w, "{}\u{2500}", glyphs.corner_tl)?;
    queue!(w, SetForegroundColor(title_color))?;
    write!(w, "{title}")?;
    queue!(w, SetForegroundColor(border_color))?;
    for _ in 0..inner.saturating_sub(title_cols + hint_cols + 2) {
        write!(w, "\u{2500}")?;
    }
    queue!(w, SetForegroundColor(hint_color))?;
    write!(w, "{hint}")?;
    queue!(w, SetForegroundColor(border_color))?;
    write!(w, "\u{2500}{}", glyphs.corner_tr)?;
    Ok(())
}

fn draw_popup_bottom_border<W: Write>(
    w: &mut W,
    glyphs: &crate::ui_glyphs::UiGlyphs,
    width: usize,
    border_color: Color,
    bg: Color,
) -> anyhow::Result<()> {
    queue!(w, SetForegroundColor(border_color), SetBackgroundColor(bg))?;
    write!(w, "{}", glyphs.corner_bl)?;
    for _ in 0..width.saturating_sub(2) {
        write!(w, "\u{2500}")?;
    }
    write!(w, "{}", glyphs.corner_br)?;
    Ok(())
}

fn diagnostic_severity_priority(severity: DiagnosticSeverity) -> u8 {
    match severity {
        DiagnosticSeverity::Error => 0,
        DiagnosticSeverity::Warning => 1,
        DiagnosticSeverity::Information => 2,
        DiagnosticSeverity::Hint => 3,
    }
}

/// The most severe diagnostic covering `col`, plus the tags of every
/// diagnostic covering it: an error and an "unused" hint can overlap, and the
/// fade must survive the error winning. One pass, no allocation (per cell).
fn diagnostic_at_col<'a>(
    diagnostics: &[&'a Diagnostic],
    line_num: usize,
    col: usize,
) -> (Option<&'a Diagnostic>, DiagnosticTags) {
    let mut most_severe: Option<&'a Diagnostic> = None;
    let mut tags = DiagnosticTags::default();
    for &d in diagnostics {
        let covers = if line_num < d.line || line_num > d.end_line {
            false
        } else if d.line == d.end_line {
            col >= d.col_start && col < d.col_end
        } else if line_num == d.line {
            col >= d.col_start
        } else if line_num == d.end_line {
            col < d.col_end
        } else {
            true
        };
        if !covers {
            continue;
        }
        tags.unnecessary |= d.tags.unnecessary;
        tags.deprecated |= d.tags.deprecated;
        // Strict `<` keeps the first of equally severe ones.
        if most_severe.is_none_or(|m| {
            diagnostic_severity_priority(d.severity) < diagnostic_severity_priority(m.severity)
        }) {
            most_severe = Some(d);
        }
    }
    (most_severe, tags)
}

fn diagnostic_underline_color(
    diagnostic: &Diagnostic,
    diagnostic_error_color: Color,
) -> Option<Color> {
    match diagnostic.severity {
        DiagnosticSeverity::Error => Some(diagnostic_error_color),
        DiagnosticSeverity::Warning
        | DiagnosticSeverity::Information
        | DiagnosticSeverity::Hint => None,
    }
}

fn ansi_underline_color_code(color: Color) -> String {
    match color {
        Color::Reset => "59".to_string(),
        Color::Black => "58:5:0".to_string(),
        Color::DarkRed => "58:5:1".to_string(),
        Color::DarkGreen => "58:5:2".to_string(),
        Color::DarkYellow => "58:5:3".to_string(),
        Color::DarkBlue => "58:5:4".to_string(),
        Color::DarkMagenta => "58:5:5".to_string(),
        Color::DarkCyan => "58:5:6".to_string(),
        Color::Grey => "58:5:7".to_string(),
        Color::DarkGrey => "58:5:8".to_string(),
        Color::Red => "58:5:9".to_string(),
        Color::Green => "58:5:10".to_string(),
        Color::Yellow => "58:5:11".to_string(),
        Color::Blue => "58:5:12".to_string(),
        Color::Magenta => "58:5:13".to_string(),
        Color::Cyan => "58:5:14".to_string(),
        Color::White => "58:5:15".to_string(),
        Color::Rgb { r, g, b } => format!("58:2:{r}:{g}:{b}"),
        Color::AnsiValue(value) => format!("58:5:{value}"),
    }
}

fn write_ansi_underline_color<W: Write>(writer: &mut W, color: Color) -> io::Result<()> {
    let code = ansi_underline_color_code(color);
    // Bytes, not `write!`: formatted output is filtered for control characters.
    writer.write_all(format!("\x1b[{code}m").as_bytes())
}

fn apply_diagnostic_underline<W: Write>(
    writer: &mut W,
    underline_color: Option<Color>,
    straight: bool,
    token_fg: Color,
) -> io::Result<()> {
    if let Some(color) = underline_color {
        execute!(
            writer,
            SetAttribute(if straight {
                Attribute::Underlined
            } else {
                Attribute::Undercurled
            }),
            SetForegroundColor(token_fg)
        )?;
        write_ansi_underline_color(writer, color)
    } else {
        execute!(writer, SetAttribute(Attribute::NoUnderline))?;
        write_ansi_underline_color(writer, Color::Reset)?;
        execute!(writer, SetForegroundColor(token_fg))
    }
}

fn apply_labeled_jump_style<W: Write>(writer: &mut W, bg: Color, fg: Color) -> io::Result<()> {
    execute!(
        writer,
        SetAttribute(Attribute::Reset),
        SetBackgroundColor(bg),
        SetForegroundColor(fg),
        SetAttribute(Attribute::Bold)
    )
}

fn restore_after_labeled_jump<W: Write>(writer: &mut W, bg: Color, fg: Color) -> io::Result<()> {
    execute!(
        writer,
        SetAttribute(Attribute::Reset),
        SetAttribute(Attribute::NoUnderline)
    )?;
    write_ansi_underline_color(writer, Color::Reset)?;
    execute!(writer, SetBackgroundColor(bg), SetForegroundColor(fg))
}

fn editor_char_display_width(ch: char, tab_width: usize) -> usize {
    if ch == '\t' {
        tab_width.max(1)
    } else if ch.is_control() {
        1
    } else {
        UnicodeWidthChar::width(ch).unwrap_or(0)
    }
}

fn text_display_width(text: &str, tab_width: usize) -> usize {
    text.chars()
        .filter(|ch| *ch != '\n')
        .map(|ch| editor_char_display_width(ch, tab_width))
        .sum()
}

fn display_width_between_char_cols(
    text: &str,
    start_col: usize,
    end_col: usize,
    tab_width: usize,
) -> usize {
    if end_col <= start_col {
        return 0;
    }

    text.chars()
        .enumerate()
        .skip(start_col)
        .take(end_col - start_col)
        .take_while(|(_, ch)| *ch != '\n')
        .map(|(_, ch)| editor_char_display_width(ch, tab_width))
        .sum()
}

fn display_width_between_rope_char_cols(
    line: ropey::RopeSlice<'_>,
    start_col: usize,
    end_col: usize,
    tab_width: usize,
) -> usize {
    if end_col <= start_col {
        return 0;
    }

    let line_len = line.len_chars();
    let start_col = start_col.min(line_len);
    let end_col = end_col.min(line_len);
    if end_col <= start_col {
        return 0;
    }

    line.slice(start_col..end_col)
        .chars()
        .take_while(|ch| *ch != '\n')
        .map(|ch| editor_char_display_width(ch, tab_width))
        .sum()
}

fn take_display_width(text: &str, start_col: usize, max_width: usize, tab_width: usize) -> String {
    let mut width = 0;
    let mut out = String::new();

    for ch in text.chars().skip(start_col) {
        if ch == '\n' {
            break;
        }

        let ch_width = editor_char_display_width(ch, tab_width);
        if width + ch_width > max_width {
            break;
        }

        out.push(ch);
        width += ch_width;
    }

    out
}

fn take_rope_display_width(
    line: ropey::RopeSlice<'_>,
    start_col: usize,
    max_width: usize,
    tab_width: usize,
) -> String {
    let line_len = line.len_chars();
    let start_col = start_col.min(line_len);
    let mut width = 0;
    let mut out = String::new();

    for ch in line.slice(start_col..line_len).chars() {
        if ch == '\n' {
            break;
        }

        let ch_width = editor_char_display_width(ch, tab_width);
        if width + ch_width > max_width {
            break;
        }

        out.push(ch);
        width += ch_width;
    }

    out
}

/// The slice of the explorer's add / rename input that fits in
/// `field_width` cells, and the cursor's cell within it. `cursor` counts
/// characters; columns count cells, so wide names like `日本語` line up.
fn explorer_action_input_view(input: &str, cursor: usize, field_width: usize) -> (String, usize) {
    use crate::finder::row::{cell_width, text_width};

    if field_width == 0 {
        return (String::new(), 0);
    }

    let chars: Vec<char> = input.chars().collect();
    let cursor = cursor.min(chars.len());
    let cursor_col: usize = chars[..cursor].iter().map(|&ch| cell_width(ch)).sum();
    let max_cursor_col = field_width - 1;

    if text_width(input) <= field_width {
        return (input.to_string(), cursor_col.min(max_cursor_col));
    }

    // Scrolled: "…" stands in for what is cut off on the left, and as much
    // as fits before the cursor follows it, leaving room for a wide char
    // under the cursor so it is not cut at the right edge.
    let cursor_cells = chars.get(cursor).map_or(1, |&ch| cell_width(ch).max(1));
    let last_cursor_col = field_width.saturating_sub(cursor_cells);
    let (start, cursor_x) = if cursor_col <= last_cursor_col {
        (0, cursor_col)
    } else {
        let (mut start, mut used) = (cursor, 1);
        while start > 0 && used + cell_width(chars[start - 1]) <= last_cursor_col {
            start -= 1;
            used += cell_width(chars[start]);
        }
        (start, used.min(max_cursor_col))
    };

    let mut visible = String::with_capacity(field_width);
    let mut used = 0;
    if start > 0 {
        visible.push('…');
        used = 1;
    }
    for &ch in &chars[start..] {
        if used + cell_width(ch) > field_width {
            break;
        }
        visible.push(ch);
        used += cell_width(ch);
    }
    (visible, cursor_x)
}

fn write_editor_char<W: Write>(writer: &mut W, ch: char, tab_width: usize) -> io::Result<usize> {
    let width = editor_char_display_width(ch, tab_width);
    if ch == '\t' {
        for _ in 0..width {
            write!(writer, " ")?;
        }
    } else if ch.is_control() {
        write!(writer, " ")?;
    } else {
        write!(writer, "{}", ch)?;
    }

    Ok(width)
}

/// Dim a color by reducing its brightness (for hidden files, etc.)
fn dim_color(color: Color) -> Color {
    match color {
        Color::Rgb { r, g, b } => Color::Rgb {
            r: (r as f32 * 0.6) as u8,
            g: (g as f32 * 0.6) as u8,
            b: (b as f32 * 0.6) as u8,
        },
        // For non-RGB colors, return a generic dim gray
        _ => Color::DarkGrey,
    }
}

/// How much of the text color an unfocused split keeps; the rest is the
/// theme background, so the fade reads the same on dark and light themes.
const INACTIVE_PANE_TEXT_KEEP: f32 = 0.55;

/// How much of its color text keeps under an LSP "unnecessary" tag (unused
/// code, inactive `#[cfg]` blocks).
const UNNECESSARY_TEXT_KEEP: f32 = 0.55;

/// Mix `color` toward `bg`, keeping `keep` of the original (1.0 = unchanged).
/// Unlike `dim_color`, which darkens toward black, this lowers contrast on
/// light themes too.
fn fade_toward(color: Color, bg: Color, keep: f32) -> Color {
    match (color, bg) {
        (
            Color::Rgb { r, g, b },
            Color::Rgb {
                r: bg_r,
                g: bg_g,
                b: bg_b,
            },
        ) => {
            let mix =
                |c: u8, base: u8| (base as f32 + (c as f32 - base as f32) * keep).round() as u8;
            Color::Rgb {
                r: mix(r, bg_r),
                g: mix(g, bg_g),
                b: mix(b, bg_b),
            }
        }
        _ => Color::DarkGrey,
    }
}

/// Text color for a pane: the theme foreground when focused, faded otherwise.
fn pane_text_color(theme: &crate::theme::Theme, is_active: bool) -> Color {
    if is_active {
        theme.ui.foreground
    } else {
        fade_toward(
            theme.ui.foreground,
            theme.ui.background,
            INACTIVE_PANE_TEXT_KEEP,
        )
    }
}

/// Vim's own error shape: `E:` or `E123:` at the start.
fn has_vim_error_prefix(msg: &str) -> bool {
    msg.strip_prefix('E').is_some_and(|rest| {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        rest[digits..].starts_with(':')
    })
}

/// Fit a message on one row of `max` columns. Messages that fit are left
/// alone; a long one gets the home directory as `~`, then the middle of its
/// longest path dropped (`~/Desktop/…/rvim`), then its end cut with `…`.
fn fit_message(msg: &str, max: usize, home: Option<&str>) -> String {
    use crate::finder::row::{cell_width, text_width};
    if text_width(msg) <= max {
        return msg.to_string();
    }
    let mut text = match home.filter(|h| h.len() > 1) {
        Some(home) => msg.replace(home, "~"),
        None => msg.to_string(),
    };
    if text_width(&text) > max {
        let longest_path = text
            .split_whitespace()
            .filter(|word| word.matches('/').count() >= 3)
            .max_by_key(|word| word.len())
            .map(str::to_string);
        if let Some(path) = longest_path {
            let parts: Vec<&str> = path.split('/').collect();
            let short = format!("{}/{}/…/{}", parts[0], parts[1], parts[parts.len() - 1]);
            text = text.replacen(&path, &short, 1);
        }
    }
    if text_width(&text) > max {
        let mut cut = String::new();
        let mut used = 0;
        for ch in text.chars() {
            let w = cell_width(ch);
            if used + w + 1 > max {
                break;
            }
            cut.push(ch);
            used += w;
        }
        cut.push('…');
        text = cut;
    }
    text
}

/// Calculate wrapped segments for a line
/// Returns a vector of segments, each representing one visual row
fn calculate_wrap_segments(
    line: &str,
    max_width: usize,
    preserve_indent: bool,
    tab_width: usize,
) -> Vec<WrapSegment> {
    if max_width == 0 {
        return vec![WrapSegment {
            start_col: 0,
            virtual_prefix_chars: 0,
            text: line.to_string(),
            is_first: true,
        }];
    }

    let line = line.trim_end_matches('\n');
    let chars: Vec<char> = line.chars().collect();

    if text_display_width(line, tab_width) <= max_width {
        return vec![WrapSegment {
            start_col: 0,
            virtual_prefix_chars: 0,
            text: line.to_string(),
            is_first: true,
        }];
    }

    // Calculate the indentation of the original line
    let indent: String = if preserve_indent {
        let mut width = 0;
        let mut indent = String::new();
        for ch in chars.iter().take_while(|c| c.is_whitespace()) {
            let ch_width = editor_char_display_width(*ch, tab_width);
            if width + ch_width >= max_width {
                break;
            }
            indent.push(*ch);
            width += ch_width;
        }
        indent
    } else {
        String::new()
    };
    let indent_width = text_display_width(&indent, tab_width);

    let mut segments = Vec::new();
    let mut current_col = 0;
    let mut is_first = true;

    while current_col < chars.len() {
        let segment_indent = if is_first { "" } else { &indent };
        let available_width = if is_first {
            max_width
        } else {
            max_width.saturating_sub(indent_width)
        };

        if available_width == 0 {
            // Can't fit anything, just take one char to avoid infinite loop
            let text: String = std::iter::once(chars[current_col]).collect();
            segments.push(WrapSegment {
                start_col: current_col,
                virtual_prefix_chars: segment_indent.chars().count(),
                text: format!("{}{}", segment_indent, text),
                is_first,
            });
            current_col += 1;
        } else {
            let mut take_count = 0;
            let mut segment_width = 0;

            while current_col + take_count < chars.len() {
                let ch = chars[current_col + take_count];
                let ch_width = editor_char_display_width(ch, tab_width);
                if segment_width + ch_width > available_width {
                    if take_count == 0 {
                        take_count = 1;
                    }
                    break;
                }

                segment_width += ch_width;
                take_count += 1;
            }

            let text: String = chars[current_col..current_col + take_count]
                .iter()
                .collect();

            segments.push(WrapSegment {
                start_col: current_col,
                virtual_prefix_chars: segment_indent.chars().count(),
                text: format!("{}{}", segment_indent, text),
                is_first,
            });
            current_col += take_count;
        }
        is_first = false;
    }

    if segments.is_empty() {
        segments.push(WrapSegment {
            start_col: 0,
            virtual_prefix_chars: 0,
            text: String::new(),
            is_first: true,
        });
    }

    segments
}

fn source_col_for_wrap_segment_position(
    start_col: usize,
    virtual_prefix_chars: usize,
    visual_idx: usize,
) -> Option<usize> {
    if visual_idx < virtual_prefix_chars {
        None
    } else {
        Some(start_col + visual_idx - virtual_prefix_chars)
    }
}

fn render_line_text_with_context<W: Write>(
    writer: &mut W,
    text: &str,
    context: &RenderLineContext<'_>,
    options: RenderTextOptions,
) -> anyhow::Result<usize> {
    let chars: Vec<char> = text.chars().collect();
    let line_len = chars.len();
    let base_bg = context.base_bg();
    let selection_end = options
        .extend_visual_selection_past_line_end
        .then(|| context.selection_end_for_line(line_len))
        .flatten();

    let mut highlight_idx = 0;
    let mut current_fg: Option<Color> = None;
    let mut current_bg: Option<Color> = None;
    let mut current_bold = false;
    let mut current_italic = false;
    let mut current_strikeout = false;
    let mut current_underline: (Option<Color>, bool) = (None, false);
    let mut rendered_cols = 0;

    for (visual_idx, ch) in chars.iter().enumerate() {
        let cell_style = if let Some(source_col) = context.source_col_for_position(visual_idx) {
            let syntax_style =
                Terminal::get_syntax_style_at(context.highlights, source_col, &mut highlight_idx);
            context.style_for_source_col_with_syntax(source_col, syntax_style)
        } else {
            RenderLineCellStyle {
                fg: context.colors.editor_fg,
                bg: base_bg,
                bold: false,
                italic: false,
                strikeout: false,
                underline_color: None,
                underline_straight: false,
                jump_label: None,
            }
        };

        if let Some(label) = cell_style.jump_label {
            apply_labeled_jump_style(
                writer,
                context.colors.jump_label_bg,
                context.colors.jump_label_fg,
            )?;
            rendered_cols += write_editor_char(writer, label, context.tab_width)?;
            restore_after_labeled_jump(writer, base_bg, context.colors.editor_fg)?;
            current_fg = Some(context.colors.editor_fg);
            current_bg = Some(base_bg);
            current_bold = false;
            current_italic = false;
            current_strikeout = false;
            current_underline = (None, false);
            continue;
        }

        if Some(cell_style.bg) != current_bg {
            execute!(writer, SetBackgroundColor(cell_style.bg))?;
            current_bg = Some(cell_style.bg);
        }
        if Some(cell_style.fg) != current_fg {
            execute!(writer, SetForegroundColor(cell_style.fg))?;
            current_fg = Some(cell_style.fg);
        }
        if cell_style.bold != current_bold {
            execute!(
                writer,
                SetAttribute(if cell_style.bold {
                    Attribute::Bold
                } else {
                    // SGR 22, not NoBold's SGR 21: most terminals read 21 as
                    // double underline, which then sticks to the text after.
                    Attribute::NormalIntensity
                })
            )?;
            current_bold = cell_style.bold;
        }
        if cell_style.italic != current_italic {
            execute!(
                writer,
                SetAttribute(if cell_style.italic {
                    Attribute::Italic
                } else {
                    Attribute::NoItalic
                })
            )?;
            current_italic = cell_style.italic;
        }
        if cell_style.strikeout != current_strikeout {
            execute!(
                writer,
                SetAttribute(if cell_style.strikeout {
                    Attribute::CrossedOut
                } else {
                    Attribute::NotCrossedOut
                })
            )?;
            current_strikeout = cell_style.strikeout;
        }
        let underline = (cell_style.underline_color, cell_style.underline_straight);
        if underline != current_underline {
            apply_diagnostic_underline(writer, underline.0, underline.1, cell_style.fg)?;
            current_underline = underline;
        }

        rendered_cols += write_editor_char(writer, *ch, context.tab_width)?;
    }

    if selection_end.is_some_and(|end| end > line_len) {
        execute!(writer, SetBackgroundColor(context.colors.selection_bg))?;
        write!(writer, " ")?;
        rendered_cols += 1;
    }

    execute!(
        writer,
        SetAttribute(Attribute::Reset),
        SetBackgroundColor(base_bg),
        SetForegroundColor(context.colors.editor_fg)
    )?;

    Ok(rendered_cols)
}

#[cfg(test)]
fn source_col_for_wrap_segment_char(segment: &WrapSegment, visual_idx: usize) -> Option<usize> {
    source_col_for_wrap_segment_position(
        segment.start_col,
        segment.virtual_prefix_chars,
        visual_idx,
    )
}

/// Terminal handler responsible for rendering and input
pub struct Terminal {
    stdout: ChromeWriter<Box<dyn Write>>,
    mouse_capture_enabled: bool,
    /// Whether the keyboard enhancement push was accepted, so leave only pops what was pushed.
    keyboard_enhancement_pushed: bool,
    leader_popup_rect: Option<(u16, u16)>,
    /// Dimensions of the editor behind the open finder / Markdown preview as
    /// last painted. Those overlays skip the background, so the first frame
    /// and the first frame after a resize must still draw it once (see
    /// `render`).
    overlay_background_size: Option<(u16, u16)>,
    /// False for test terminals: they write to a buffer, so they must never
    /// switch the real tty's raw mode or restore it on drop.
    owns_tty: bool,
    screen: ScreenTarget,
    /// Watches the tty for a hangup, which crossterm cannot survive.
    hangup_probe: Option<HangupProbe>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PartialRenderKind {
    StatusLine,
    EditorRows(Vec<usize>),
    EditorRowsAndStatusLine(Vec<usize>),
}

impl Terminal {
    pub fn new() -> anyhow::Result<Self> {
        Self::new_with_writer(Box::new(io::stdout()), ScreenTarget::Stdout)
    }

    pub fn new_tty() -> anyhow::Result<Self> {
        let tty = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")?;
        Self::new_with_writer(Box::new(tty), ScreenTarget::Tty)
    }

    fn new_with_writer(stdout: Box<dyn Write>, screen: ScreenTarget) -> anyhow::Result<Self> {
        let mut terminal = Self {
            stdout: ChromeWriter(stdout),
            mouse_capture_enabled: false,
            keyboard_enhancement_pushed: false,
            leader_popup_rect: None,
            overlay_background_size: None,
            owns_tty: true,
            screen,
            hangup_probe: HangupProbe::for_controlling_tty(),
        };
        terminal.enter_editor_screen()?;
        Ok(terminal)
    }

    #[cfg(test)]
    fn new_for_test(stdout: Box<dyn Write>) -> Self {
        Self {
            stdout: ChromeWriter(stdout),
            mouse_capture_enabled: false,
            keyboard_enhancement_pushed: cfg!(not(windows)),
            leader_popup_rect: None,
            overlay_background_size: None,
            owns_tty: false,
            screen: ScreenTarget::Stdout,
            hangup_probe: None,
        }
    }

    fn set_mouse_capture(&mut self, enabled: bool) -> anyhow::Result<()> {
        if self.mouse_capture_enabled == enabled {
            return Ok(());
        }

        if enabled {
            execute!(self.stdout, event::EnableMouseCapture)?;
        } else {
            execute!(self.stdout, event::DisableMouseCapture)?;
        }
        self.mouse_capture_enabled = enabled;
        Ok(())
    }

    /// Get terminal size
    pub fn size() -> anyhow::Result<(u16, u16)> {
        Ok(terminal::size()?)
    }

    /// Clear the screen
    #[allow(dead_code)]
    pub fn clear(&mut self) -> anyhow::Result<()> {
        execute!(self.stdout, terminal::Clear(ClearType::All))?;
        Ok(())
    }

    /// Run an external process (like lazygit) suspending the editor
    /// The terminal is restored before running and re-initialized after
    pub fn run_external_process(&mut self, command: &str) -> anyhow::Result<()> {
        self.leave_editor_screen()?;

        // Run the command
        let status = crate::shell::command_for(command).status();

        // Mouse capture comes back with the next render.
        self.enter_editor_screen()?;

        // Check if command succeeded
        match status {
            Ok(exit_status) => {
                if !exit_status.success() {
                    // Command failed but we don't treat this as an error for the editor
                }
                Ok(())
            }
            Err(e) => {
                // If we can't run the command, return an error
                Err(anyhow::anyhow!(
                    "Failed to run command '{}': {}",
                    command,
                    e
                ))
            }
        }
    }

    /// Render the editor state to the terminal
    pub fn render(&mut self, editor: &Editor) -> anyhow::Result<()> {
        self.set_mouse_capture(Self::should_capture_mouse(editor))?;
        // Highlight queries are limited per frame; partial renders count too.
        editor.syntax.begin_highlight_frame();
        editor.preview_syntax.begin_highlight_frame();

        // Large overlays cover most of the screen, so repainting the editor
        // behind them on every keystroke only wastes work and can flash
        // between redraw phases. Their first frame still paints it once: the
        // key that opened the overlay can leave `<leader>f` on the command
        // line or the leader popup on screen, and skipping would freeze both.
        // A resize leaves old overlay cells exposed outside the new frame, so
        // remember the dimensions the background was painted at and draw it
        // again when they change. Partial renders never run while an overlay
        // is up (see `has_partial_render_blocking_ui`), so updating this first
        // is safe.
        let overlay_open = Self::should_skip_background(editor);
        let editor_size = (editor.term_width, editor.term_height);
        let skip_background = overlay_open && self.overlay_background_size == Some(editor_size);
        self.overlay_background_size = overlay_open.then_some(editor_size);

        if self.leader_popup_rect.is_none() {
            if let Some(kind) = Self::partial_render_kind(editor) {
                return self.render_partial(editor, kind);
            }
        }

        execute!(self.stdout, cursor::Hide, cursor::MoveTo(0, 0))?;

        if !skip_background {
            let num_panes = editor.panes().len();

            // Render file explorer sidebar if visible
            if editor.explorer.visible {
                self.render_explorer(editor)?;
            }

            // Render bufferline
            if editor.settings.editor.bufferline {
                self.render_bufferline(editor)?;
            }

            // While the start screen owns the single pane, draw it INSTEAD of
            // the buffer: painting tildes/line numbers first and covering
            // them afterwards flashes on every full render, and dashboard
            // keypresses force full renders.
            if editor.dashboard_active() {
                self.render_dashboard(editor)?;
            } else {
                for (pane_idx, pane) in editor.panes().iter().enumerate() {
                    let is_active = pane_idx == editor.active_pane_idx();
                    self.render_pane(editor, pane, is_active)?;
                }
            }

            // Draw separators between panes if we have multiple panes
            if num_panes > 1 {
                self.render_pane_separators(editor)?;
            }

            // Render status line
            let line_num_width = editor
                .buffer()
                .addressable_line_count()
                .to_string()
                .len()
                .max(3);
            self.render_status_line(editor, line_num_width)?;

            // Render command/message line
            self.render_command_line(editor)?;
        }

        if self.leader_popup_rect.is_some() && editor.leader_popup_items().is_empty() {
            if skip_background {
                self.clear_leader_popup_area(editor)?;
            } else {
                self.leader_popup_rect = None;
            }
        }

        // Render finder if in finder mode
        if editor.mode == Mode::Finder {
            self.render_finder(editor)?;
        }

        // Render completion popup if active
        if editor.completion.active {
            self.render_completion(editor)?;
        }

        // Render hover popup if active
        if editor.hover.is_some() {
            self.render_hover(editor)?;
        }

        // Render signature help popup if active
        if editor.signature_help.is_some() {
            self.render_signature_help(editor)?;
        }

        // Render diagnostic floating popup if active
        if editor.show_diagnostic_float {
            self.render_diagnostic_float(editor)?;
        }

        // Render marks picker if active

        // Render references picker if active
        if editor.references_picker.is_some() {
            self.render_references_picker(editor)?;
        }

        // Render code actions picker if active
        if editor.code_actions_picker.is_some() {
            self.render_code_actions_picker(editor)?;
        }

        if editor.explorer.show_keys && editor.mode == Mode::Explorer {
            self.render_explorer_keys(editor)?;
        }

        // Render Markdown preview if active
        if editor.markdown_preview.is_some() {
            self.render_markdown_preview(editor)?;
        }

        // Render theme picker if active
        if editor.theme_picker.is_some() {
            self.render_theme_picker(editor)?;
        }

        if !editor.leader_popup_items().is_empty() {
            self.render_leader_popup(editor)?;
        }

        // Position cursor
        if editor.floating_terminal.is_visible() {
            self.render_floating_terminal(editor)?;
        } else if editor.markdown_preview.is_some() {
            execute!(self.stdout, cursor::Hide)?;
        } else {
            self.position_cursor(editor)?;
        }

        self.stdout.flush()?;
        Ok(())
    }

    fn render_bufferline(&mut self, editor: &Editor) -> anyhow::Result<()> {
        execute!(self.stdout, cursor::Hide, cursor::MoveTo(0, 0))?;

        let active_buff_idx = editor.panes()[editor.active_pane_idx()].buffer_idx;

        let entries = crate::bufferline::build(editor.buffers(), active_buff_idx);

        let theme = editor.theme();
        let glyphs = editor.ui_glyphs();

        // The terminal never erases on its own: paint the whole row first so
        // leftovers from a previous, longer bufferline die here instead of
        // outliving the buffers they described. The bar shares the statusline
        // background so top and bottom chrome read as one system.
        execute!(self.stdout, SetBackgroundColor(theme.ui.statusline_bg))?;
        terminal_print!(self, "{:width$}", "", width = editor.term_width as usize);
        execute!(self.stdout, cursor::MoveTo(0, 0))?;

        use crate::finder::row::{cell_width, text_width};
        let available = editor.term_width as usize;

        let widths: Vec<usize> = entries
            .iter()
            .map(|entry| {
                let marker = if entry.dirty { glyphs.modified } else { "" };
                2 + text_width(&entry.label) + text_width(marker)
            })
            .collect();

        // When the tabs do not fit, drop entries off the front (never the
        // active one) so the active buffer stays on screen.
        let start = match entries.iter().position(|entry| entry.active) {
            Some(active) => {
                let mut used = 0;
                let mut idx = active;
                for i in (0..=active).rev() {
                    if used > 0 && used + widths[i] > available {
                        break;
                    }
                    used += widths[i];
                    idx = i;
                }
                idx
            }
            None => 0,
        };

        let mut used = 0;
        for entry in entries.iter().skip(start) {
            let remaining = available.saturating_sub(used);
            if remaining == 0 {
                break;
            }
            let marker = if entry.dirty { glyphs.modified } else { "" };
            let marker_width = text_width(marker);
            let max_label_width = remaining.saturating_sub(2 + marker_width);
            if max_label_width == 0 {
                break;
            }
            let label = if text_width(&entry.label) <= max_label_width {
                entry.label.clone()
            } else {
                let mut label = String::new();
                let mut width = 0;
                let target = max_label_width - 1;
                for ch in entry.label.chars() {
                    let ch_width = cell_width(ch);
                    if width + ch_width > target {
                        break;
                    }
                    label.push(ch);
                    width += ch_width;
                }
                label.push('…');
                label
            };
            let label_width = text_width(&label);
            let (bg, fg) = if entry.active {
                (theme.ui.statusline_section_bg, theme.ui.statusline_fg)
            } else {
                (theme.ui.statusline_bg, theme.ui.line_number)
            };
            execute!(self.stdout, SetBackgroundColor(bg), SetForegroundColor(fg))?;
            if entry.active {
                execute!(self.stdout, SetAttribute(Attribute::Bold))?;
            }
            terminal_print!(self, " {} {}", label, marker);
            if entry.active {
                execute!(self.stdout, SetAttribute(Attribute::NormalIntensity))?;
            }
            used += 1 + label_width + 1 + marker_width;
        }

        execute!(self.stdout, ResetColor)?;

        Ok(())
    }

    fn partial_render_kind(editor: &Editor) -> Option<PartialRenderKind> {
        let damage = &editor.render_damage;
        if damage.is_clean()
            || damage.requires_full_render()
            || (editor.settings.editor.bufferline && damage.bufferline())
        {
            return None;
        }

        if Self::has_partial_render_blocking_ui(editor) {
            return None;
        }

        let editor_rows = damage.dirty_editor_rows();
        match (
            damage.statusline(),
            damage.command_line(),
            editor_rows.is_empty(),
        ) {
            (true, false, true) => Some(PartialRenderKind::StatusLine),
            (false, false, false) if Self::can_partial_render_editor_rows(editor, &editor_rows) => {
                Some(PartialRenderKind::EditorRows(editor_rows))
            }
            (true, false, false) if Self::can_partial_render_editor_rows(editor, &editor_rows) => {
                Some(PartialRenderKind::EditorRowsAndStatusLine(editor_rows))
            }
            _ => None,
        }
    }

    fn has_partial_render_blocking_ui(editor: &Editor) -> bool {
        Self::should_skip_background(editor)
            || editor.mode == Mode::Finder
            || editor.floating_terminal.is_visible()
            || editor.completion.active
            || editor.hover.is_some()
            || editor.signature_help.is_some()
            || editor.show_diagnostic_float
            || editor.references_picker.is_some()
            || editor.code_actions_picker.is_some()
            || editor.markdown_preview.is_some()
            || editor.theme_picker.is_some()
            || editor.labeled_jump.is_some()
            || !editor.leader_popup_items().is_empty()
            || editor.command_line.popup_mode != CommandPopupMode::None
            || !editor.search_matches.is_empty()
            || editor.mode.is_visual()
            || editor.dashboard_active()
    }

    fn can_partial_render_editor_rows(editor: &Editor, rows: &[usize]) -> bool {
        if rows.is_empty()
            || editor.settings.editor.wrap
            || editor.explorer.visible
            || editor.panes().len() != 1
        {
            return false;
        }

        let pane = &editor.panes()[editor.active_pane_idx()];
        let top = pane.rect.y as usize;
        let bottom = top + pane.rect.height as usize;
        rows.iter().all(|row| (top..bottom).contains(row))
    }

    fn render_partial(&mut self, editor: &Editor, kind: PartialRenderKind) -> anyhow::Result<()> {
        execute!(self.stdout, cursor::Hide)?;

        match kind {
            PartialRenderKind::StatusLine => {
                let line_num_width = editor
                    .buffer()
                    .addressable_line_count()
                    .to_string()
                    .len()
                    .max(3);
                self.render_status_line(editor, line_num_width)?;
            }
            PartialRenderKind::EditorRows(rows) => {
                self.render_editor_rows_partial(editor, &rows)?;
            }
            PartialRenderKind::EditorRowsAndStatusLine(rows) => {
                self.render_editor_rows_partial(editor, &rows)?;
                let line_num_width = editor
                    .buffer()
                    .addressable_line_count()
                    .to_string()
                    .len()
                    .max(3);
                self.render_status_line(editor, line_num_width)?;
            }
        }

        if editor.markdown_preview.is_some() {
            execute!(self.stdout, cursor::Hide)?;
        } else {
            self.position_cursor(editor)?;
        }

        self.stdout.flush()?;
        Ok(())
    }

    fn render_editor_rows_partial(
        &mut self,
        editor: &Editor,
        rows: &[usize],
    ) -> anyhow::Result<()> {
        let pane = &editor.panes()[editor.active_pane_idx()];
        let Some(buffer) = editor.buffer_at(pane.buffer_idx) else {
            return Ok(());
        };
        let buffer_path = buffer.path.clone();
        let line_count = buffer.addressable_line_count();
        let line_num_width = line_count.to_string().len().max(3);

        let show_line_numbers = editor.settings.editor.line_numbers;
        let show_relative = editor.settings.editor.relative_numbers;
        let highlight_cursor_line = editor.settings.editor.cursor_line;
        let pane_width = pane.rect.width as usize;

        let text_area_width = pane_width.saturating_sub(editor.gutter_width(pane.buffer_idx));

        for screen_row in rows {
            let pane_row = screen_row.saturating_sub(pane.rect.y as usize);
            let mut row_pane = pane.clone();
            row_pane.rect.y = *screen_row as u16;
            row_pane.rect.height = 1;
            row_pane.viewport_offset = pane.viewport_offset + pane_row;

            self.render_pane_nowrap(
                editor,
                &row_pane,
                buffer,
                &row_pane.rect,
                true,
                line_num_width,
                None,
                show_line_numbers,
                show_relative,
                highlight_cursor_line,
                1,
                pane_width,
                text_area_width,
                buffer_path.as_ref(),
            )?;
        }

        Ok(())
    }

    /// Render available leader-key continuations above the status line.
    fn render_leader_popup(&mut self, editor: &Editor) -> anyhow::Result<()> {
        let Some(prefix) = editor.leader_sequence.as_deref() else {
            self.clear_leader_popup_area(editor)?;
            return Ok(());
        };

        let items = editor.leader_popup_items();
        if items.is_empty() {
            self.clear_leader_popup_area(editor)?;
            return Ok(());
        }

        let status_row = editor.term_height.saturating_sub(2);
        if status_row == 0 {
            return Ok(());
        }

        let term_width = editor.term_width as usize;
        if term_width < 12 {
            return Ok(());
        }

        let minimal = editor.settings.resolved_ui_style().is_minimal();
        let glyphs = editor.ui_glyphs();
        // Rich wraps the list in a bordered box (top border with title +
        // bottom border); minimal keeps the flat one-row header.
        let chrome_rows = if minimal { 1 } else { 2 };
        let available_rows = status_row as usize;
        if available_rows < chrome_rows + 1 {
            return Ok(());
        }

        let item_rows = items.len().min(8).min(available_rows - chrome_rows);
        if item_rows == 0 {
            self.clear_leader_popup_area(editor)?;
            return Ok(());
        }

        let total_rows = (item_rows + chrome_rows) as u16;
        let popup_top_row = status_row.saturating_sub(total_rows);
        self.leader_popup_rect = Some((popup_top_row, total_rows));

        let prefix_label = if prefix.is_empty() {
            "<leader>".to_string()
        } else {
            format!("<leader>{prefix}")
        };

        // Side borders in rich mode shrink the usable row width by two.
        let content_width = if minimal { term_width } else { term_width - 2 };
        let key_col_width = content_width.saturating_sub(4).min(16).max(8);
        let desc_col_width = content_width.saturating_sub(key_col_width + 3);

        let theme = editor.theme();
        let popup_fg = theme.ui.foreground;
        let popup_bg = theme.ui.popup_bg;
        let border_color = theme.ui.popup_border;

        execute!(
            self.stdout,
            cursor::MoveTo(0, popup_top_row),
            terminal::Clear(ClearType::CurrentLine)
        )?;
        if minimal {
            let header_text = format!("[LEADER {prefix_label}] Esc:cancel");
            execute!(
                self.stdout,
                SetForegroundColor(theme.ui.statusline_mode_normal),
                SetBackgroundColor(theme.ui.statusline_bg)
            )?;
            let mut header_line = Self::truncate_inline(&header_text, term_width);
            let header_len = header_line.chars().count();
            if header_len < term_width {
                header_line.push_str(&" ".repeat(term_width - header_len));
            }
            terminal_print!(self, "{}", header_line);
        } else {
            let title = format!(" {}{} ", glyphs.leader_title_icon, prefix_label);
            draw_popup_top_border(
                &mut self.stdout,
                glyphs,
                term_width,
                &title,
                " Esc:cancel ",
                border_color,
                theme.ui.finder_prompt,
                theme.ui.line_number,
                popup_bg,
            )?;
        }
        execute!(self.stdout, ResetColor)?;

        for (row_offset, item) in items.iter().take(item_rows).enumerate() {
            let row = popup_top_row + row_offset as u16 + 1;
            execute!(
                self.stdout,
                cursor::MoveTo(0, row),
                terminal::Clear(ClearType::CurrentLine)
            )?;
            if !minimal {
                queue!(
                    self.stdout,
                    SetForegroundColor(border_color),
                    SetBackgroundColor(popup_bg)
                )?;
                write!(self.stdout, "\u{2502}")?;
            }
            execute!(
                self.stdout,
                SetForegroundColor(popup_fg),
                SetBackgroundColor(popup_bg)
            )?;

            let key_raw = if item.has_children {
                format!("{} +", item.key)
            } else {
                item.key.clone()
            };
            let mut desc_raw = if item.description == "prefix" {
                "more...".to_string()
            } else {
                item.description.clone()
            };
            if item.is_exact && item.has_children && !desc_raw.is_empty() {
                desc_raw.push_str(" (more)");
            }

            let key_text = Self::truncate_inline(&key_raw, key_col_width);
            let desc_text = Self::truncate_inline(&desc_raw, desc_col_width);
            let mut line = format!(
                "  {:key_width$} {}",
                key_text,
                desc_text,
                key_width = key_col_width
            );

            let printed = line.chars().count();
            if printed < content_width {
                line.push_str(&" ".repeat(content_width - printed));
            } else if printed > content_width {
                line = line.chars().take(content_width).collect();
            }
            terminal_print!(self, "{}", line);
            if !minimal {
                queue!(self.stdout, SetForegroundColor(border_color))?;
                write!(self.stdout, "\u{2502}")?;
            }
            execute!(self.stdout, ResetColor)?;
        }

        if !minimal {
            let row = popup_top_row + item_rows as u16 + 1;
            execute!(
                self.stdout,
                cursor::MoveTo(0, row),
                terminal::Clear(ClearType::CurrentLine)
            )?;
            draw_popup_bottom_border(&mut self.stdout, glyphs, term_width, border_color, popup_bg)?;
            execute!(self.stdout, ResetColor)?;
        }

        Ok(())
    }

    fn clear_leader_popup_area(&mut self, editor: &Editor) -> anyhow::Result<()> {
        let Some((top_row, rows)) = self.leader_popup_rect.take() else {
            return Ok(());
        };

        let max_row = editor.term_height.saturating_sub(1);
        let end_row = top_row.saturating_add(rows).min(max_row);
        for row in top_row..end_row {
            execute!(
                self.stdout,
                cursor::MoveTo(0, row),
                terminal::Clear(ClearType::CurrentLine)
            )?;
        }
        execute!(self.stdout, ResetColor)?;
        Ok(())
    }

    /// Render the start screen in place of the (empty) active pane.
    ///
    /// The frame is assembled off-screen and written once — same reason as
    /// the floating terminal: intermediate flushes let terminal emulators
    /// present half-drawn frames, which reads as flicker on every keypress
    /// (dashboard keypresses always force full renders).
    fn render_dashboard(&mut self, editor: &Editor) -> anyhow::Result<()> {
        let pane = &editor.panes()[editor.active_pane_idx()];
        let rect = pane.rect;
        if rect.width < 20 || rect.height < 4 {
            return Ok(());
        }
        let theme = editor.theme();
        let lines = crate::dashboard::dashboard_lines(editor);

        let rows = rect.height as usize;
        let cols = rect.width as usize;
        let mut frame = ChromeWriter(Vec::with_capacity(rows * cols + 1024));
        // Blank the pane so line numbers and tildes don't show through.
        queue!(&mut frame, SetBackgroundColor(theme.ui.background))?;
        for row in 0..rows {
            queue!(&mut frame, cursor::MoveTo(rect.x, rect.y + row as u16))?;
            write!(&mut frame, "{:cols$}", "")?;
        }

        let visible = lines.len().min(rows);
        let top = rect.y as usize + (rows - visible) / 2;
        for (i, line) in lines.iter().take(visible).enumerate() {
            if line.spans.is_empty() {
                continue;
            }
            // Each line centers itself; entry rows are pre-padded to equal
            // widths so their columns stay aligned.
            let width = line.width().min(cols);
            let left = rect.x as usize + (cols - width) / 2;
            queue!(&mut frame, cursor::MoveTo(left as u16, (top + i) as u16))?;
            let mut remaining = cols;
            for s in &line.spans {
                use crate::dashboard::SpanStyle as S;
                let (color, bold) = match s.style {
                    S::Title => (theme.ui.finder_prompt, true),
                    S::Accent => (theme.ui.finder_prompt, false),
                    S::Key => (theme.ui.finder_match, true),
                    S::TextBold => (theme.ui.foreground, true),
                    S::Dim => (theme.ui.line_number, false),
                };
                queue!(
                    &mut frame,
                    SetForegroundColor(color),
                    SetAttribute(if bold {
                        Attribute::Bold
                    } else {
                        Attribute::NormalIntensity
                    })
                )?;
                let text: String = s.text.chars().take(remaining).collect();
                remaining -= text.chars().count();
                write!(&mut frame, "{}", text)?;
                if remaining == 0 {
                    break;
                }
            }
            queue!(&mut frame, SetAttribute(Attribute::NormalIntensity))?;
        }
        queue!(&mut frame, SetAttribute(Attribute::Reset), ResetColor)?;
        self.stdout.write_all(&frame.0)?;
        Ok(())
    }

    /// Render a single pane's content
    fn render_pane(&mut self, editor: &Editor, pane: &Pane, is_active: bool) -> anyhow::Result<()> {
        let buffer = editor.buffer_at(pane.buffer_idx).unwrap();
        let buffer_path = buffer.path.clone();
        let rect = &pane.rect;

        // Calculate line number width for this buffer
        let line_count = buffer.addressable_line_count();
        let line_num_width = line_count.to_string().len().max(3);

        // Get visual selection range if in visual mode and this is active pane
        let visual_range = if is_active && editor.mode.is_visual() {
            Some(editor.get_visual_range())
        } else {
            None
        };

        // Settings
        let show_line_numbers = editor.settings.editor.line_numbers;
        let show_relative = editor.settings.editor.relative_numbers;
        let highlight_cursor_line = is_active && editor.settings.editor.cursor_line;
        let wrap_enabled = editor.settings.editor.wrap;
        let wrap_width = editor.settings.editor.wrap_width;

        let pane_height = rect.height as usize;
        let pane_width = rect.width as usize;

        // Text width after the gutter (sign column + line numbers)
        let text_area_width = pane_width.saturating_sub(editor.gutter_width(pane.buffer_idx));

        // Calculate wrap width: use configured wrap_width or text_area_width, whichever is smaller
        let effective_wrap_width = if wrap_enabled {
            wrap_width.min(text_area_width)
        } else {
            text_area_width
        };

        if wrap_enabled {
            // Wrap-aware rendering
            self.render_pane_wrapped(
                editor,
                pane,
                buffer,
                rect,
                is_active,
                line_num_width,
                visual_range,
                show_line_numbers,
                show_relative,
                highlight_cursor_line,
                pane_height,
                pane_width,
                effective_wrap_width,
                buffer_path.as_ref(),
            )?;
        } else {
            // Original non-wrapped rendering
            self.render_pane_nowrap(
                editor,
                pane,
                buffer,
                rect,
                is_active,
                line_num_width,
                visual_range,
                show_line_numbers,
                show_relative,
                highlight_cursor_line,
                pane_height,
                pane_width,
                text_area_width,
                buffer_path.as_ref(),
            )?;
        }

        Ok(())
    }

    /// Paint one row's two sign cells: the git marker, then the highest
    /// severity diagnostic glyph (error > warning > info > hint). Callers
    /// skip this entirely when `Editor::sign_column_width` is 0.
    fn render_sign_cells(
        &mut self,
        editor: &Editor,
        theme: &crate::theme::Theme,
        git_status: Option<crate::git::GitLineStatus>,
        (has_error, has_warning, has_info, has_hint): (bool, bool, bool, bool),
        editor_fg: Color,
        row_bg: Color,
    ) -> anyhow::Result<()> {
        use crate::git::GitLineStatus;
        let git_cell = match git_status {
            Some(GitLineStatus::Added) => Some((theme.git.added, "▎")),
            Some(GitLineStatus::Modified) => Some((theme.git.modified, "▎")),
            Some(GitLineStatus::Deleted) => Some((theme.git.deleted, "▁")),
            None => None,
        };
        let glyphs = editor.ui_glyphs();
        let diag_cell = if has_error {
            Some((theme.diagnostic.error, glyphs.gutter_error))
        } else if has_warning {
            Some((theme.diagnostic.warning, glyphs.gutter_warn))
        } else if has_info {
            Some((theme.diagnostic.info, glyphs.gutter_info))
        } else if has_hint {
            Some((theme.diagnostic.hint, glyphs.gutter_hint))
        } else {
            None
        };
        for cell in [git_cell, diag_cell] {
            match cell {
                Some((color, glyph)) => {
                    execute!(self.stdout, SetForegroundColor(color))?;
                    terminal_print!(self, "{}", glyph);
                    execute!(
                        self.stdout,
                        SetForegroundColor(editor_fg),
                        SetBackgroundColor(row_bg)
                    )?;
                }
                None => {
                    terminal_print!(self, " ");
                }
            }
        }
        Ok(())
    }

    fn render_end_of_buffer_row(
        &mut self,
        editor: &Editor,
        pane: &Pane,
        editor_fg: Color,
    ) -> anyhow::Result<()> {
        let pane_width = usize::from(pane.rect.width);
        if pane_width == 0 {
            return Ok(());
        }

        // The split separator is painted over the first cell of each pane
        // to the right of another pane. Start at its first visible cell.
        // A partial redraw may use a clone of the pane.
        let first_rect = &editor.panes()[0].rect;
        let has_leading_separator = editor.split_layout() == SplitLayout::Vertical
            && pane.rect.x >= first_rect.x + first_rect.width;
        let marker_col = usize::from(has_leading_separator);
        if has_leading_separator {
            terminal_print!(self, " ");
        }
        if marker_col < pane_width {
            execute!(self.stdout, SetForegroundColor(Color::Blue))?;
            terminal_print!(self, "{}", editor.eob_fill());
            execute!(self.stdout, SetForegroundColor(editor_fg))?;
            for _ in marker_col + 1..pane_width {
                terminal_print!(self, " ");
            }
        }
        Ok(())
    }

    /// Render pane with soft wrap enabled
    #[allow(clippy::too_many_arguments)]
    fn render_pane_wrapped(
        &mut self,
        editor: &Editor,
        pane: &Pane,
        buffer: &crate::editor::Buffer,
        rect: &crate::editor::Rect,
        is_active: bool,
        line_num_width: usize,
        visual_range: Option<(usize, usize, usize, usize)>,
        show_line_numbers: bool,
        show_relative: bool,
        highlight_cursor_line: bool,
        pane_height: usize,
        pane_width: usize,
        wrap_width: usize,
        buffer_path: Option<&std::path::PathBuf>,
    ) -> anyhow::Result<()> {
        // Get theme colors once at the start
        let theme = editor.theme();
        let gutter_width = editor.gutter_width(pane.buffer_idx);
        let sign_column_width = editor.sign_column_width(pane.buffer_idx);
        let cursor_line_bg = theme.ui.cursor_line;
        let editor_bg = theme.ui.background;
        let editor_fg = pane_text_color(theme, is_active);
        let tab_width = editor.tab_width_for_buffer(pane.buffer_idx);
        let line_count = buffer.addressable_line_count();
        let mut line_context_factory =
            RenderLineContextFactory::new(editor, visual_range, tab_width);
        line_context_factory.colors.editor_fg = editor_fg;
        if !is_active {
            // The cursor that picks the current match belongs to the focused pane.
            line_context_factory.current_search_match = None;
        }

        // Pre-compute URI for diagnostic lookups (avoids repeated string allocations)
        let cached_uri = if is_active {
            editor.current_buffer_uri()
        } else {
            None
        };

        let mut current_row = 0;
        let mut file_line = pane.viewport_offset;

        while current_row < pane_height && file_line < line_count {
            let is_cursor_line = is_active && file_line == pane.cursor.line;

            // Get line content
            let line_content = buffer
                .line(file_line)
                .map(|l| l.to_string())
                .unwrap_or_default();

            // Calculate wrapped segments
            let segments = calculate_wrap_segments(&line_content, wrap_width, true, tab_width);

            // Get syntax highlights for this line
            let highlights = if is_active {
                editor.syntax.get_line_highlights(file_line)
            } else {
                Vec::new()
            };

            // Get diagnostics for line number coloring
            let line_diagnostics = match &cached_uri {
                Some(uri) => editor.diagnostics_for_line_cached(file_line, uri),
                None => Vec::new(),
            };
            // Compute severity flags in single pass for performance
            let (has_error, has_warning, has_info, has_hint) = {
                let mut e = false;
                let mut w = false;
                let mut i = false;
                let mut h = false;
                for d in &line_diagnostics {
                    match d.severity {
                        DiagnosticSeverity::Error => e = true,
                        DiagnosticSeverity::Warning => w = true,
                        DiagnosticSeverity::Information => i = true,
                        DiagnosticSeverity::Hint => h |= !d.drawn_by_tags_alone(),
                    }
                }
                (e, w, i, h)
            };

            let first_visible_segment = if file_line == pane.viewport_offset {
                pane.h_offset.min(segments.len().saturating_sub(1))
            } else {
                0
            };

            // Render each segment
            for segment in segments.iter().skip(first_visible_segment) {
                if current_row >= pane_height {
                    break;
                }

                let screen_y = rect.y + current_row as u16;
                execute!(self.stdout, cursor::MoveTo(rect.x, screen_y))?;

                // Calculate row background (cursor line or normal editor background)
                let row_bg = if highlight_cursor_line && is_cursor_line {
                    cursor_line_bg
                } else {
                    editor_bg
                };

                // Set background and foreground for this row
                execute!(
                    self.stdout,
                    SetAttribute(Attribute::Reset),
                    SetBackgroundColor(row_bg),
                    SetForegroundColor(editor_fg)
                )?;

                // Sign column (git marker + diagnostic glyph), first segment only
                if sign_column_width > 0 {
                    if segment.is_first {
                        let git_status = if is_active {
                            buffer_path
                                .and_then(|p| editor.git_status_for_line_in_file(p, file_line))
                        } else {
                            None
                        };
                        self.render_sign_cells(
                            editor,
                            theme,
                            git_status,
                            (has_error, has_warning, has_info, has_hint),
                            editor_fg,
                            row_bg,
                        )?;
                    } else {
                        terminal_print!(self, "  "); // continuation rows keep the gutter blank
                    }
                }

                // Line number (only on first segment)
                if show_line_numbers {
                    if segment.is_first {
                        let line_num = if show_relative {
                            let distance =
                                (file_line as isize - pane.cursor.line as isize).abs() as usize;
                            if distance == 0 {
                                format!("{:>width$} ", file_line + 1, width = line_num_width)
                            } else {
                                format!("{:>width$} ", distance, width = line_num_width)
                            }
                        } else {
                            format!("{:>width$} ", file_line + 1, width = line_num_width)
                        };

                        // Use theme colors for line numbers - priority: error > warning > info > hint
                        let line_num_color = if has_error {
                            theme.diagnostic.error
                        } else if has_warning {
                            theme.diagnostic.warning
                        } else if has_info {
                            theme.diagnostic.info
                        } else if has_hint {
                            theme.diagnostic.hint
                        } else if is_cursor_line {
                            theme.ui.line_number_active
                        } else {
                            theme.ui.line_number
                        };

                        execute!(self.stdout, SetForegroundColor(line_num_color))?;
                        terminal_print!(self, "{}", line_num);
                        execute!(
                            self.stdout,
                            SetForegroundColor(editor_fg),
                            SetBackgroundColor(row_bg)
                        )?;
                    } else {
                        // Continuation line - empty line number gutter
                        terminal_print!(self, "{:>width$} ", "", width = line_num_width);
                    }
                }

                // Render segment content with syntax highlighting
                let segment_text = segment.text.trim_end_matches('\n');
                let jump_labels = if is_active {
                    editor.labeled_jump_labels_for_line(file_line)
                } else {
                    Vec::new()
                };
                let context = line_context_factory.context(
                    file_line,
                    segment.start_col,
                    segment.virtual_prefix_chars,
                    &highlights,
                    highlight_cursor_line && is_cursor_line,
                    &jump_labels,
                    &line_diagnostics,
                );

                let rendered_cols = self.render_line_text(
                    segment_text,
                    &context,
                    RenderLineTextScope::WrappedSegment,
                )?;

                let mut chars_printed = gutter_width + rendered_cols;

                // Render inline diagnostic on first segment only
                if segment.is_first && is_active {
                    if let Some(diag) = line_diagnostics.iter().find(|d| !d.drawn_by_tags_alone()) {
                        let remaining = pane_width.saturating_sub(chars_printed + 3);
                        if remaining > 5 {
                            let (color, icon) = match diag.severity {
                                DiagnosticSeverity::Error => (Color::Red, "●"),
                                DiagnosticSeverity::Warning => (Color::Yellow, "●"),
                                DiagnosticSeverity::Information => (Color::Blue, "●"),
                                DiagnosticSeverity::Hint => (Color::Cyan, "○"),
                            };

                            let msg: String = diag
                                .message
                                .lines()
                                .next()
                                .unwrap_or(&diag.message)
                                .chars()
                                .take(remaining)
                                .collect();

                            // Row background already set at start of row
                            execute!(self.stdout, SetForegroundColor(Color::DarkGrey))?;
                            terminal_print!(self, " ");
                            execute!(self.stdout, SetForegroundColor(color))?;
                            terminal_print!(self, "{}", icon);
                            execute!(self.stdout, SetForegroundColor(Color::DarkGrey))?;
                            terminal_print!(self, " {}", msg);
                            execute!(
                                self.stdout,
                                SetForegroundColor(editor_fg),
                                SetBackgroundColor(row_bg)
                            )?;

                            chars_printed += 3 + msg.chars().count();
                        }
                    }
                }

                for _ in chars_printed..pane_width {
                    terminal_print!(self, " ");
                }

                current_row += 1;
            }

            file_line += 1;
        }

        // Fill remaining rows with ~ indicators
        while current_row < pane_height {
            let screen_y = rect.y + current_row as u16;
            execute!(self.stdout, cursor::MoveTo(rect.x, screen_y))?;

            // Set editor background for empty rows
            execute!(
                self.stdout,
                SetAttribute(Attribute::Reset),
                SetBackgroundColor(editor_bg),
                SetForegroundColor(editor_fg)
            )?;

            self.render_end_of_buffer_row(editor, pane, editor_fg)?;

            current_row += 1;
        }

        Ok(())
    }

    /// Render pane without wrapping (original behavior)
    #[allow(clippy::too_many_arguments)]
    fn render_pane_nowrap(
        &mut self,
        editor: &Editor,
        pane: &Pane,
        buffer: &crate::editor::Buffer,
        rect: &crate::editor::Rect,
        is_active: bool,
        line_num_width: usize,
        visual_range: Option<(usize, usize, usize, usize)>,
        show_line_numbers: bool,
        show_relative: bool,
        highlight_cursor_line: bool,
        pane_height: usize,
        pane_width: usize,
        effective_width: usize,
        buffer_path: Option<&std::path::PathBuf>,
    ) -> anyhow::Result<()> {
        // Get theme colors once
        let theme = editor.theme();
        let gutter_width = editor.gutter_width(pane.buffer_idx);
        let sign_column_width = editor.sign_column_width(pane.buffer_idx);
        let cursor_line_bg = theme.ui.cursor_line;
        let editor_bg = theme.ui.background;
        let editor_fg = pane_text_color(theme, is_active);
        let tab_width = editor.tab_width_for_buffer(pane.buffer_idx);
        let line_count = buffer.addressable_line_count();
        let mut line_context_factory =
            RenderLineContextFactory::new(editor, visual_range, tab_width);
        line_context_factory.colors.editor_fg = editor_fg;
        if !is_active {
            // The cursor that picks the current match belongs to the focused pane.
            line_context_factory.current_search_match = None;
        }

        // Pre-compute URI for diagnostic lookups (avoids repeated string allocations)
        let cached_uri = if is_active {
            editor.current_buffer_uri()
        } else {
            None
        };

        // Render each row in this pane
        for row in 0..pane_height {
            let screen_y = rect.y + row as u16;
            let file_line = pane.viewport_offset + row;
            let is_cursor_line = is_active && file_line == pane.cursor.line;

            // Move to start of this row in the pane
            execute!(self.stdout, cursor::MoveTo(rect.x, screen_y))?;

            // Set background color for this row (cursor line or normal)
            let row_bg = if highlight_cursor_line && is_cursor_line && file_line < line_count {
                cursor_line_bg
            } else {
                editor_bg
            };
            execute!(
                self.stdout,
                SetAttribute(Attribute::Reset),
                SetBackgroundColor(row_bg),
                SetForegroundColor(editor_fg)
            )?;

            if file_line < line_count {
                // Check for diagnostics on this line (only for active pane)
                let line_diagnostics = match &cached_uri {
                    Some(uri) => editor.diagnostics_for_line_cached(file_line, uri),
                    None => Vec::new(),
                };
                // Compute severity flags in single pass for performance
                let (has_error, has_warning, has_info, has_hint) = {
                    let mut e = false;
                    let mut w = false;
                    let mut i = false;
                    let mut h = false;
                    for d in &line_diagnostics {
                        match d.severity {
                            DiagnosticSeverity::Error => e = true,
                            DiagnosticSeverity::Warning => w = true,
                            DiagnosticSeverity::Information => i = true,
                            DiagnosticSeverity::Hint => h |= !d.drawn_by_tags_alone(),
                        }
                    }
                    (e, w, i, h)
                };

                // Sign column (git marker + diagnostic glyph)
                if sign_column_width > 0 {
                    let git_status = if is_active {
                        buffer_path.and_then(|p| editor.git_status_for_line_in_file(p, file_line))
                    } else {
                        None
                    };
                    self.render_sign_cells(
                        editor,
                        theme,
                        git_status,
                        (has_error, has_warning, has_info, has_hint),
                        editor_fg,
                        row_bg,
                    )?;
                }

                // Line number (if enabled)
                if show_line_numbers {
                    let line_num = if show_relative {
                        // Relative to this pane's own cursor, so unfocused splits keep them too
                        let distance =
                            (file_line as isize - pane.cursor.line as isize).abs() as usize;
                        if distance == 0 {
                            format!("{:>width$} ", file_line + 1, width = line_num_width)
                        } else {
                            format!("{:>width$} ", distance, width = line_num_width)
                        }
                    } else {
                        format!("{:>width$} ", file_line + 1, width = line_num_width)
                    };

                    // Use theme colors for line numbers - priority: error > warning > info > hint
                    let line_num_color = if has_error {
                        theme.diagnostic.error
                    } else if has_warning {
                        theme.diagnostic.warning
                    } else if has_info {
                        theme.diagnostic.info
                    } else if has_hint {
                        theme.diagnostic.hint
                    } else if is_cursor_line {
                        theme.ui.line_number_active
                    } else {
                        theme.ui.line_number
                    };

                    execute!(self.stdout, SetForegroundColor(line_num_color))?;
                    terminal_print!(self, "{}", line_num);
                    execute!(
                        self.stdout,
                        SetForegroundColor(editor_fg),
                        SetBackgroundColor(row_bg)
                    )?;
                }

                // Line content with syntax highlighting and visual selection
                if let Some(line) = buffer.line(file_line) {
                    let h_offset = pane.h_offset;
                    let full_line_len = buffer.line_len(file_line);
                    let line_str =
                        take_rope_display_width(line, h_offset, effective_width, tab_width);

                    // Get syntax highlights for this line (only for active pane)
                    let highlights = if is_active {
                        editor.syntax.get_line_highlights(file_line)
                    } else {
                        Vec::new()
                    };

                    let jump_labels = if is_active {
                        editor.labeled_jump_labels_for_line(file_line)
                    } else {
                        Vec::new()
                    };
                    let context = line_context_factory.context(
                        file_line,
                        h_offset,
                        0,
                        &highlights,
                        highlight_cursor_line && is_cursor_line,
                        &jump_labels,
                        &line_diagnostics,
                    );

                    let rendered_cols = self.render_line_text(
                        &line_str,
                        &context,
                        RenderLineTextScope::LogicalLine,
                    )?;

                    let mut chars_printed = gutter_width + rendered_cols;

                    // Render ghost text on cursor line when completion is active
                    if is_cursor_line
                        && is_active
                        && editor.mode == Mode::Insert
                        && editor.completion.active
                    {
                        // Only show ghost text if cursor is at the true end of line
                        let cursor_at_end =
                            ghost_text_cursor_at_end(pane.cursor.col, full_line_len);
                        if cursor_at_end {
                            if let Some(ghost) = editor.completion.ghost_text() {
                                // Limit ghost text to remaining space
                                let remaining = pane_width.saturating_sub(chars_printed);
                                let ghost_chars: String = ghost.chars().take(remaining).collect();

                                // Render ghost text in dim gray
                                execute!(
                                    self.stdout,
                                    SetForegroundColor(Color::DarkGrey),
                                    SetBackgroundColor(row_bg)
                                )?;
                                terminal_print!(self, "{}", ghost_chars);
                                execute!(
                                    self.stdout,
                                    SetForegroundColor(editor_fg),
                                    SetBackgroundColor(row_bg)
                                )?;

                                chars_printed += ghost_chars.chars().count();
                            }
                        }
                    }

                    // Render Copilot ghost text on cursor line
                    // Note: Copilot ghost text can coexist with LSP completion popup
                    // (the popup shows as a dropdown, ghost text shows inline after cursor)
                    if is_cursor_line
                        && is_active
                        && editor.mode == Mode::Insert
                        && editor.copilot_ghost.is_some()
                    {
                        if let Some(ref ghost) = editor.copilot_ghost {
                            // Only show if trigger position matches cursor
                            if ghost.trigger_line == file_line
                                && ghost.trigger_col <= pane.cursor.col
                            {
                                let remaining = pane_width.saturating_sub(chars_printed);
                                let ghost_chars: String =
                                    ghost.inline_text.chars().take(remaining).collect();
                                let ghost_len = ghost_chars.chars().count();

                                // Render Copilot ghost text in a slightly different gray
                                execute!(
                                    self.stdout,
                                    SetForegroundColor(Color::Rgb {
                                        r: 100,
                                        g: 100,
                                        b: 110
                                    }),
                                    SetBackgroundColor(row_bg)
                                )?;
                                terminal_print!(self, "{}", ghost_chars);

                                // Show count if multiple completions
                                if !ghost.count_display.is_empty() {
                                    let count_remaining = remaining.saturating_sub(ghost_len + 1);
                                    if count_remaining >= ghost.count_display.len() {
                                        execute!(
                                            self.stdout,
                                            SetForegroundColor(Color::Rgb {
                                                r: 80,
                                                g: 80,
                                                b: 90
                                            })
                                        )?;
                                        terminal_print!(self, " {}", ghost.count_display);
                                        chars_printed += 1 + ghost.count_display.len();
                                    }
                                }

                                execute!(
                                    self.stdout,
                                    SetForegroundColor(editor_fg),
                                    SetBackgroundColor(row_bg)
                                )?;

                                chars_printed += ghost_len;
                            }
                        }
                    }

                    // Render inline diagnostic (virtual text) for this line
                    // Reuse line_diagnostics from earlier instead of calling diagnostics_for_line again
                    if is_active {
                        if let Some(diag) =
                            line_diagnostics.iter().find(|d| !d.drawn_by_tags_alone())
                        {
                            // Calculate remaining space for diagnostic
                            let remaining = pane_width.saturating_sub(chars_printed + 3); // 3 for " ● "
                            if remaining > 5 {
                                // Determine color based on severity
                                let (color, icon) = match diag.severity {
                                    DiagnosticSeverity::Error => (Color::Red, "●"),
                                    DiagnosticSeverity::Warning => (Color::Yellow, "●"),
                                    DiagnosticSeverity::Information => (Color::Blue, "●"),
                                    DiagnosticSeverity::Hint => (Color::Cyan, "○"),
                                };

                                // Truncate message to fit
                                let msg: String = diag
                                    .message
                                    .lines()
                                    .next()
                                    .unwrap_or(&diag.message)
                                    .chars()
                                    .take(remaining)
                                    .collect();

                                // Render: space, icon, space, message
                                execute!(
                                    self.stdout,
                                    SetForegroundColor(Color::DarkGrey),
                                    SetBackgroundColor(row_bg)
                                )?;
                                terminal_print!(self, " ");
                                execute!(self.stdout, SetForegroundColor(color))?;
                                terminal_print!(self, "{}", icon);
                                execute!(self.stdout, SetForegroundColor(Color::DarkGrey))?;
                                terminal_print!(self, " {}", msg);
                                execute!(
                                    self.stdout,
                                    SetForegroundColor(editor_fg),
                                    SetBackgroundColor(row_bg)
                                )?;

                                chars_printed += 3 + msg.chars().count();
                            }
                        }
                    }

                    // Fill remaining space in pane with theme background
                    execute!(
                        self.stdout,
                        SetAttribute(Attribute::Reset),
                        SetBackgroundColor(row_bg),
                        SetForegroundColor(editor_fg)
                    )?;
                    for _ in chars_printed..pane_width {
                        terminal_print!(self, " ");
                    }
                }
            } else {
                self.render_end_of_buffer_row(editor, pane, editor_fg)?;
            }
            // Keep background color set (don't reset to terminal default)
        }

        Ok(())
    }

    fn render_line_text(
        &mut self,
        text: &str,
        context: &RenderLineContext<'_>,
        scope: RenderLineTextScope,
    ) -> anyhow::Result<usize> {
        render_line_text_with_context(
            &mut self.stdout,
            text,
            context,
            RenderTextOptions {
                extend_visual_selection_past_line_end: scope
                    .extend_visual_selection_past_line_end(),
            },
        )
    }

    /// Draw separator lines between panes
    /// Render the file explorer sidebar
    fn render_explorer(&mut self, editor: &Editor) -> anyhow::Result<()> {
        use unicode_width::UnicodeWidthStr;
        let bufferline_offset: u16 = editor.settings.editor.bufferline as u16;
        let width = editor.explorer.width as usize;
        let height = editor.text_rows();

        // Use theme colors for explorer
        let theme = editor.theme();
        let glyphs = editor.ui_glyphs();
        let minimal = editor.settings.resolved_ui_style().is_minimal();
        let explorer_bg = theme.ui.explorer_bg;
        let explorer_fg = theme.ui.foreground;
        let selected_bg = theme.ui.explorer_selected;
        let dir_color = theme.ui.explorer_directory;
        let file_color = theme.ui.foreground;
        // Dimmer colors for hidden (dot) files - derive from theme colors
        let hidden_dir_color = dim_color(dir_color);
        let hidden_file_color = dim_color(file_color);
        let separator_color = theme.ui.explorer_border;
        let line_num_color = theme.ui.line_number;
        let current_line_num_color = theme.ui.line_number_active;
        let tree_line_color = dim_color(theme.ui.line_number);
        let match_color = theme.ui.finder_match; // Use finder match color for search matches

        // Line number column width (3 chars + 1 space)
        let line_num_width = 4;

        // The header is the root (entry 0), so the project shows once, with
        // its branch. It takes the selection like any other row.
        let root_selected = editor.explorer.selected == 0 && !editor.explorer.flat_view.is_empty();
        let project_name = editor
            .explorer
            .flat_view
            .first()
            .map(|node| node.name.clone())
            .unwrap_or_else(|| "Explorer".to_string());
        let name = explorer_prompt::fit(
            &format!("{}{}", glyphs.explorer_header_icon, project_name),
            width.saturating_sub(2),
        );
        let room = width.saturating_sub(1 + name.width());
        let branch = match editor.git_branch.as_deref() {
            Some(branch) if room >= 4 => {
                explorer_prompt::fit(&format!("  {}{}", glyphs.branch, branch), room)
            }
            _ => String::new(),
        };
        let lead = if root_selected && !minimal {
            "▌"
        } else {
            " "
        };
        execute!(
            self.stdout,
            cursor::MoveTo(0, bufferline_offset),
            SetBackgroundColor(if root_selected {
                selected_bg
            } else {
                explorer_bg
            }),
            SetForegroundColor(dir_color)
        )?;
        terminal_print!(self, "{lead}");
        execute!(
            self.stdout,
            SetForegroundColor(explorer_fg),
            SetAttribute(Attribute::Bold)
        )?;
        terminal_print!(self, "{name}");
        execute!(
            self.stdout,
            SetAttribute(Attribute::NormalIntensity),
            SetForegroundColor(line_num_color)
        )?;
        let pad = width.saturating_sub(1 + name.width() + branch.width());
        terminal_print!(self, "{branch}{:pad$}", "");
        execute!(
            self.stdout,
            SetAttribute(Attribute::Reset),
            SetBackgroundColor(explorer_bg)
        )?;

        // Calculate scrolling
        let flat_view = &editor.explorer.flat_view;
        let selected = editor.explorer.selected;
        let list_height = height.saturating_sub(1); // -1 for header

        // Shared with mouse hit testing so clicks land on the row they show on.
        let scroll_offset = editor.explorer.scroll_offset(list_height);

        // Available width for file entries (subtract line number column)
        let content_width = width.saturating_sub(line_num_width);

        // Render file tree
        for row in 0..list_height {
            let y = (row + 1) as u16 + bufferline_offset; // +1 for header, + 1 or 0 bufferline
            execute!(
                self.stdout,
                cursor::MoveTo(0, y),
                SetBackgroundColor(explorer_bg)
            )?;

            let idx = scroll_offset + row;
            if idx < flat_view.len() {
                let node = &flat_view[idx];
                let is_selected = idx == selected;

                // Set background for selected item or normal explorer background
                if is_selected {
                    execute!(self.stdout, SetBackgroundColor(selected_bg))?;
                }

                // Render relative line number
                let rel_line = if is_selected {
                    0
                } else if idx > selected {
                    idx - selected
                } else {
                    selected - idx
                };

                // Rich mode turns the selected row's leading column into an
                // accent bar; rel_line is 0 there, so the number still fits.
                if is_selected && !minimal {
                    execute!(self.stdout, SetForegroundColor(dir_color))?;
                    terminal_print!(self, "▌");
                    execute!(self.stdout, SetForegroundColor(current_line_num_color))?;
                    terminal_print!(self, "{:>2} ", rel_line);
                } else {
                    if is_selected {
                        execute!(self.stdout, SetForegroundColor(current_line_num_color))?;
                    } else {
                        execute!(self.stdout, SetForegroundColor(line_num_color))?;
                    }
                    terminal_print!(self, "{:>3} ", rel_line);
                }

                // Icon set follows the resolved UI style (the legacy
                // use_nerd_font_icons flag still feeds the resolution)
                let use_nerd_fonts = !minimal;
                let icon = editor.explorer.get_icon(node, use_nerd_fonts);

                // Get icon color
                let icon_color_rgb = crate::explorer::get_icon_color(&node.name, node.is_dir);
                let icon_color = Color::Rgb {
                    r: icon_color_rgb.r,
                    g: icon_color_rgb.g,
                    b: icon_color_rgb.b,
                };

                // Draw tree connector lines for each depth level
                if node.depth > 1 {
                    execute!(self.stdout, SetForegroundColor(tree_line_color))?;
                    for _ in 0..(node.depth - 1) {
                        terminal_print!(self, "│ ");
                    }
                }

                // Determine file name color based on file type and hidden status
                let is_hidden = node.name.starts_with('.');
                let is_match = editor.explorer.is_search_match(idx);

                let name_color = if is_match {
                    match_color
                } else if node.is_dir {
                    if is_hidden {
                        hidden_dir_color
                    } else {
                        dir_color
                    }
                } else if is_hidden {
                    hidden_file_color
                } else {
                    file_color
                };

                // Calculate remaining width for the content
                let tree_indent_width = if node.depth > 1 {
                    (node.depth - 1) * 2
                } else {
                    0
                };
                let remaining_width = content_width.saturating_sub(tree_indent_width);

                // Build the full line content first, then pad to exact width
                // Icon (assume 1 char) + space + name
                let dimmed_icon_color = if is_hidden {
                    dim_color(icon_color)
                } else {
                    icon_color
                };

                let git_status = editor.explorer.git_status_for_path(&node.path);

                // Rich mode tints the file name itself with its git status
                // (search-match highlight still wins)
                let name_color = if minimal || is_match {
                    name_color
                } else {
                    match git_status {
                        Some(crate::git::GitFileStatus::Added)
                        | Some(crate::git::GitFileStatus::Untracked) => theme.git.added,
                        Some(crate::git::GitFileStatus::Modified) => theme.git.modified,
                        Some(crate::git::GitFileStatus::Deleted) => theme.git.deleted,
                        Some(crate::git::GitFileStatus::Conflicted) => theme.diagnostic.error,
                        None => name_color,
                    }
                };

                // Right-aligned diagnostic rollup badge (folders aggregate
                // their children); dropped when the row is too narrow
                let mut badge = editor.diag_counts_for_path(&node.path).map(|(e, w)| {
                    if e > 0 {
                        (
                            format!("{}{}", glyphs.diag_error, e),
                            theme.diagnostic.error,
                        )
                    } else {
                        (
                            format!("{}{}", glyphs.diag_warn, w),
                            theme.diagnostic.warning,
                        )
                    }
                });
                let mut badge_cols = badge
                    .as_ref()
                    .map(|(text, _)| text.chars().count() + 1)
                    .unwrap_or(0);
                if remaining_width < badge_cols + 8 {
                    badge = None;
                    badge_cols = 0;
                }

                // Calculate available width for name.
                // Layout: icon + space + git marker column + space + name [+ badge]
                let prefix_width = 4;
                let name_max_width = remaining_width.saturating_sub(prefix_width + badge_cols);

                // Truncate name if needed
                let name_chars: Vec<char> = node.name.chars().collect();
                let name_display = if name_chars.len() > name_max_width {
                    let truncated: String = name_chars
                        .iter()
                        .take(name_max_width.saturating_sub(1))
                        .collect();
                    format!("{}…", truncated)
                } else {
                    node.name.clone()
                };

                // Print icon with color
                execute!(self.stdout, SetForegroundColor(dimmed_icon_color))?;
                terminal_print!(self, "{} ", icon);

                // Print git marker with git-sign colors. Keep the marker column
                // stable so file names do not shift when status appears.
                // Rich uses a uniform dot (the color carries the status, and
                // the name is tinted too); minimal keeps the legacy letters.
                match git_status {
                    Some(status) => {
                        let (marker_color, marker) = match status {
                            crate::git::GitFileStatus::Added => {
                                (theme.git.added, if minimal { "+" } else { "●" })
                            }
                            crate::git::GitFileStatus::Modified => {
                                (theme.git.modified, if minimal { "x" } else { "●" })
                            }
                            crate::git::GitFileStatus::Deleted => {
                                (theme.git.deleted, if minimal { "-" } else { "●" })
                            }
                            crate::git::GitFileStatus::Untracked => {
                                (theme.git.added, if minimal { "?" } else { "●" })
                            }
                            crate::git::GitFileStatus::Conflicted => (theme.diagnostic.error, "!"),
                        };
                        execute!(self.stdout, SetForegroundColor(marker_color))?;
                        terminal_print!(self, "{} ", marker);
                    }
                    None => {
                        execute!(self.stdout, SetForegroundColor(name_color))?;
                        terminal_print!(self, "  ");
                    }
                }

                // Print name with color, padded to fill remaining width
                execute!(self.stdout, SetForegroundColor(name_color))?;
                let name_display_len = name_display.chars().count();
                terminal_print!(self, "{}", name_display);

                // Fill remaining space, then the right-aligned rollup badge
                let used_width = prefix_width + name_display_len + badge_cols;
                if used_width < remaining_width {
                    terminal_print!(self, "{:width$}", "", width = remaining_width - used_width);
                }
                if let Some((text, badge_color)) = badge {
                    execute!(self.stdout, SetForegroundColor(badge_color))?;
                    terminal_print!(self, "{} ", text);
                }
            } else {
                // Empty line - use explorer background
                execute!(
                    self.stdout,
                    SetForegroundColor(explorer_fg),
                    SetBackgroundColor(explorer_bg)
                )?;
                terminal_print!(self, "{:width$}", "", width = width);
            }
        }

        // Add / rename / delete ask in a box under the selected row.
        self.render_explorer_prompt(editor)?;

        // Render search input if in search mode
        if editor.explorer.is_searching {
            let prompt_bg = explorer_bg;
            let prompt_y = height.saturating_sub(1) as u16 + bufferline_offset;

            execute!(self.stdout, cursor::MoveTo(0, prompt_y))?;
            execute!(self.stdout, SetBackgroundColor(prompt_bg))?;

            // Search icon
            execute!(
                self.stdout,
                SetForegroundColor(theme.ui.statusline_mode_insert)
            )?;
            terminal_print!(self, "/");

            // Search buffer
            execute!(self.stdout, SetForegroundColor(explorer_fg))?;
            let search = &editor.explorer.search_buffer;

            let available = width.saturating_sub(1);
            let search_width = crate::finder::row::text_width(search);
            if search_width <= available {
                terminal_print!(self, "{}", search);
                let match_info = editor.explorer.search_match_info();
                let padding = available
                    .saturating_sub(search_width)
                    .saturating_sub(match_info.len());
                terminal_print!(self, "{:padding$}", "", padding = padding);
                execute!(self.stdout, SetForegroundColor(line_num_color))?;
                terminal_print!(self, "{}", match_info);
            } else {
                let room = available.saturating_sub(1);
                let visible = take_display_width(search, 0, room, 1);
                // A wide char that does not fit leaves one column to blank.
                let pad = room.saturating_sub(crate::finder::row::text_width(&visible));
                terminal_print!(self, "{}…{:pad$}", visible, "");
            }
        }

        // Draw vertical separator
        execute!(self.stdout, SetBackgroundColor(explorer_bg))?;
        execute!(self.stdout, SetForegroundColor(separator_color))?;
        for y in 0..height {
            execute!(
                self.stdout,
                cursor::MoveTo(width as u16, y as u16 + bufferline_offset)
            )?;
            terminal_print!(self, "\u{2502}"); // │
        }
        execute!(
            self.stdout,
            SetForegroundColor(explorer_fg),
            SetBackgroundColor(explorer_bg)
        )?;

        Ok(())
    }

    fn render_pane_separators(&mut self, editor: &Editor) -> anyhow::Result<()> {
        let separator_color = Color::DarkGrey;
        let panes = editor.panes();

        match editor.split_layout() {
            SplitLayout::Vertical => {
                // Draw vertical separators between side-by-side panes
                for i in 0..panes.len().saturating_sub(1) {
                    let pane = &panes[i];
                    let separator_x = pane.rect.x + pane.rect.width;

                    // Don't draw if separator is at edge of screen
                    if separator_x >= editor.term_width {
                        continue;
                    }

                    execute!(self.stdout, SetForegroundColor(separator_color))?;
                    for y in 0..pane.rect.height {
                        execute!(self.stdout, cursor::MoveTo(separator_x, pane.rect.y + y))?;
                        terminal_print!(self, "\u{2502}"); // │
                    }
                    execute!(self.stdout, ResetColor)?;
                }
            }
            SplitLayout::Horizontal => {
                // Draw horizontal separators between stacked panes
                for i in 0..panes.len().saturating_sub(1) {
                    let pane = &panes[i];
                    let separator_y = pane.rect.y + pane.rect.height;

                    // Don't draw if separator is at edge of text area
                    if separator_y
                        >= editor.text_rows() as u16 + editor.settings.editor.bufferline as u16
                    {
                        continue;
                    }

                    execute!(self.stdout, SetForegroundColor(separator_color))?;
                    execute!(self.stdout, cursor::MoveTo(0, separator_y))?;
                    for _ in 0..editor.term_width {
                        terminal_print!(self, "\u{2500}"); // ─
                    }
                    execute!(self.stdout, ResetColor)?;
                }
            }
        }

        Ok(())
    }

    /// Screen cell (x, y) of buffer position (`line`, `col`) in the active
    /// pane, computed the way the terminal cursor is placed: pane origin,
    /// gutter, horizontal offset, and with wrap on, every wrapped row above
    /// plus the offset inside the wrapped row (continuation indent included).
    /// Anything anchored to the cursor, the cursor itself and every popup,
    /// must come through here; `line - viewport_offset` is wrong under wrap.
    fn screen_cell_for(editor: &Editor, line: usize, col: usize) -> (u16, u16) {
        let active_pane = &editor.panes()[editor.active_pane_idx()];
        let gutter_width = editor.gutter_width(active_pane.buffer_idx);
        let wrap_enabled = editor.settings.editor.wrap;
        let wrap_width = editor.settings.editor.wrap_width;
        let tab_width = editor.get_effective_tab_width();

        let (cursor_row, cursor_col) = if wrap_enabled {
            // Calculate visual position with wrapping
            let buffer = editor.buffer();
            let text_area_width = (active_pane.rect.width as usize).saturating_sub(gutter_width);
            let effective_wrap_width = wrap_width.min(text_area_width);

            // Count visual rows from viewport_offset to cursor line
            let mut visual_row = 0;
            for line_idx in active_pane.viewport_offset..line {
                if line_idx < buffer.len_lines() {
                    let line_content = buffer
                        .line(line_idx)
                        .map(|l| l.to_string())
                        .unwrap_or_default();
                    let segments = calculate_wrap_segments(
                        &line_content,
                        effective_wrap_width,
                        true,
                        tab_width,
                    );
                    if line_idx == active_pane.viewport_offset {
                        visual_row += segments.len().saturating_sub(active_pane.h_offset);
                    } else {
                        visual_row += segments.len();
                    }
                }
            }

            // Now find which segment of the cursor line contains the cursor column
            let cursor_line_content = buffer.line(line).map(|l| l.to_string()).unwrap_or_default();
            let segments = calculate_wrap_segments(
                &cursor_line_content,
                effective_wrap_width,
                true,
                tab_width,
            );

            let mut cursor_visual_row = visual_row;
            let mut cursor_visual_col = col;

            for (seg_idx, segment) in segments.iter().enumerate() {
                let segment_end = if seg_idx + 1 < segments.len() {
                    segments[seg_idx + 1].start_col
                } else {
                    cursor_line_content.chars().count()
                };

                if col >= segment.start_col && col < segment_end {
                    // Cursor is in this segment
                    cursor_visual_col = display_width_between_char_cols(
                        &cursor_line_content,
                        segment.start_col,
                        col,
                        tab_width,
                    );
                    // Add indentation offset for wrapped lines
                    if !segment.is_first {
                        let indent_len = cursor_line_content
                            .chars()
                            .take_while(|c| c.is_whitespace())
                            .map(|c| editor_char_display_width(c, tab_width))
                            .sum::<usize>();
                        cursor_visual_col += indent_len;
                    }
                    break;
                }
                cursor_visual_row += 1;
            }

            if line == active_pane.viewport_offset {
                cursor_visual_row = cursor_visual_row.saturating_sub(active_pane.h_offset);
            }

            // Handle cursor at end of line
            if col >= cursor_line_content.trim_end_matches('\n').chars().count() {
                cursor_visual_row = visual_row + segments.len().saturating_sub(1);
                let last_segment = segments.last().unwrap();
                cursor_visual_col =
                    text_display_width(last_segment.text.trim_end_matches('\n'), tab_width);
                if line == active_pane.viewport_offset {
                    cursor_visual_row = cursor_visual_row.saturating_sub(active_pane.h_offset);
                }
            }

            let col = gutter_width + cursor_visual_col;

            (cursor_visual_row, col)
        } else {
            // No wrap: one buffer line per row, column adjusted for horizontal scroll
            let cursor_row = line.saturating_sub(active_pane.viewport_offset);
            let display_col = editor
                .buffer()
                .line(line)
                .map(|line| {
                    display_width_between_rope_char_cols(line, active_pane.h_offset, col, tab_width)
                })
                .unwrap_or(0);
            let cursor_col = gutter_width + display_col;
            (cursor_row, cursor_col)
        };

        // Account for pane position
        (
            (active_pane.rect.x as usize + cursor_col) as u16,
            (active_pane.rect.y as usize + cursor_row) as u16,
        )
    }

    fn cursor_screen_cell(editor: &Editor) -> (u16, u16) {
        Self::screen_cell_for(editor, editor.cursor.line, editor.cursor.col)
    }

    /// Position the cursor based on editor mode
    fn position_cursor(&mut self, editor: &Editor) -> anyhow::Result<()> {
        match editor.mode {
            Mode::Command => {
                // Cursor in command line
                let cmd_cursor_col = editor.command_line.display_cursor_col();
                execute!(
                    self.stdout,
                    cursor::MoveTo(cmd_cursor_col as u16, editor.term_height - 1),
                    cursor::Show,
                    cursor::SetCursorStyle::BlinkingBar
                )?;
            }
            Mode::Search => {
                // Cursor in search line
                let search_cursor_col = 1 + editor.search.cursor; // +1 for '/' or '?'
                execute!(
                    self.stdout,
                    cursor::MoveTo(search_cursor_col as u16, editor.term_height - 1),
                    cursor::Show,
                    cursor::SetCursorStyle::BlinkingBar
                )?;
            }
            Mode::Finder => {
                if editor.finder.is_normal_mode() {
                    // Hide cursor in normal mode - selection is shown visually
                    execute!(self.stdout, cursor::Hide)?;
                } else {
                    // Cursor in finder input line (at bottom of finder window)
                    // Must use same window calculation as render_finder
                    let preview_enabled =
                        editor.finder.preview_enabled && editor.finder.mode_supports_preview();
                    let win = crate::finder::FloatingWindow::centered_with_preview(
                        editor.term_width,
                        editor.term_height,
                        preview_enabled,
                    );
                    // Input line is 2 rows above the bottom border:
                    // bottom border at win.y + win.height - 1
                    // input line at win.y + win.height - 2
                    let input_y = win.y + win.height - 2;
                    // Cursor x: border(1) + mode indicator "[I] "(4) + "> "(2) + cursor position
                    let cursor_x = win.x + 1 + 6 + editor.finder.cursor as u16;
                    execute!(
                        self.stdout,
                        cursor::MoveTo(cursor_x, input_y),
                        cursor::Show,
                        cursor::SetCursorStyle::BlinkingBar
                    )?;
                }
            }
            Mode::Explorer => {
                // Show cursor in input/search modes, hide otherwise
                if editor.explorer.has_pending_action() {
                    // Delete takes a single key, so it has no text cursor.
                    match explorer_prompt::prompt_cursor(editor) {
                        Some((x, y)) => execute!(
                            self.stdout,
                            cursor::MoveTo(x, y),
                            cursor::Show,
                            cursor::SetCursorStyle::BlinkingBar
                        )?,
                        None => execute!(self.stdout, cursor::Hide)?,
                    }
                } else if editor.explorer.is_searching {
                    let cursor_x = 1 + editor.explorer.search_cursor; // +1 for '/'
                    let cursor_y = editor.text_rows().saturating_sub(1) as u16
                        + editor.settings.editor.bufferline as u16;
                    execute!(
                        self.stdout,
                        cursor::MoveTo(cursor_x as u16, cursor_y),
                        cursor::Show,
                        cursor::SetCursorStyle::BlinkingBar
                    )?;
                } else {
                    execute!(self.stdout, cursor::Hide)?;
                }
            }
            _ => {
                let (screen_x, screen_y) = Self::cursor_screen_cell(editor);
                execute!(
                    self.stdout,
                    cursor::MoveTo(screen_x, screen_y),
                    cursor::Show
                )?;

                // Set cursor shape based on mode
                match editor.mode {
                    Mode::Insert => execute!(self.stdout, cursor::SetCursorStyle::BlinkingBar)?,
                    Mode::Replace => {
                        execute!(self.stdout, cursor::SetCursorStyle::BlinkingUnderScore)?
                    }
                    Mode::Normal
                    | Mode::Visual
                    | Mode::VisualLine
                    | Mode::VisualBlock
                    | Mode::Explorer => {
                        execute!(self.stdout, cursor::SetCursorStyle::BlinkingBlock)?
                    }
                    Mode::Command | Mode::Search | Mode::Finder | Mode::RenamePrompt => {} // Handled above/separately
                }
            }
        }

        Ok(())
    }

    fn render_status_line(
        &mut self,
        editor: &Editor,
        _line_num_width: usize,
    ) -> anyhow::Result<()> {
        // Position at the status line row (second to last row)
        let status_row = editor.term_height.saturating_sub(2);
        execute!(self.stdout, cursor::MoveTo(0, status_row))?;

        let width = editor.term_width as usize;
        let theme = editor.theme();
        let glyphs = editor.ui_glyphs();
        let minimal = editor.settings.resolved_ui_style().is_minimal();

        // Pending operator/count, preformatted ("3d") — vim-parity state.
        let mut pending = String::new();
        if let Some(count) = editor.input_state.count {
            pending.push_str(&count.to_string());
        }
        if let Some(op) = editor.input_state.pending_operator {
            pending.push(match op {
                Operator::Delete => 'd',
                Operator::Change => 'c',
                Operator::Yank => 'y',
                Operator::Indent => '>',
                Operator::Dedent => '<',
                Operator::AutoIndent => '=',
            });
        }

        let filename = editor.buffer().display_name();
        let project_name = editor
            .project_root
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str());
        let total_lines = editor.buffer().len_lines().max(1);

        // Render-reads-cache-only rule: everything below is cached editor
        // state — no git2, LSP, or filesystem calls on this path.
        let ctx = crate::statusline::StatusContext {
            mode: editor.mode,
            live_grep: editor.finder.mode == crate::finder::FinderMode::Grep,
            pending: &pending,
            recording: editor.macros.recording_register(),
            project: project_name,
            filename: &filename,
            modified: editor.buffer().dirty,
            readonly: editor.buffer().is_read_only(),
            large_file: editor.current_buffer_large_file_mode_active(),
            branch: editor.git_branch.as_deref(),
            diff: editor.current_git_diff_totals(),
            diag: editor.current_diagnostic_counts(),
            lang: editor.syntax.language_name().unwrap_or("plain"),
            lsp: editor.lsp_state,
            lsp_spinner: editor.lsp_spinner_frame(),
            search_count: editor.search.match_stats,
            line: editor.cursor.line + 1,
            col: editor.cursor.col + 1,
            position: crate::statusline::ScrollPosition::from_viewport(
                editor.viewport_offset,
                editor.text_rows(),
                total_lines,
            ),
        };
        let content = crate::statusline::build_status_segments(&ctx, glyphs, theme, minimal);

        // No truncation on overflow — matches the pre-segment behavior (the
        // terminal clips); padding saturates to zero. Width math must stay
        // unicode-width based: icons and CJK filenames are not 1 byte = 1 col.
        let used = crate::statusline::display_width(&content.left)
            + crate::statusline::display_width(&content.right);
        let padding = width.saturating_sub(used);

        for seg in &content.left {
            self.emit_status_segment(seg)?;
        }
        execute!(
            self.stdout,
            SetBackgroundColor(theme.ui.statusline_bg),
            SetForegroundColor(theme.ui.statusline_fg)
        )?;
        terminal_print!(self, "{:padding$}", "", padding = padding);
        for seg in &content.right {
            self.emit_status_segment(seg)?;
        }
        execute!(self.stdout, ResetColor)?;

        Ok(())
    }

    fn emit_status_segment(
        &mut self,
        seg: &crate::statusline::StatusSegment,
    ) -> anyhow::Result<()> {
        execute!(
            self.stdout,
            SetBackgroundColor(seg.bg),
            SetForegroundColor(seg.fg)
        )?;
        if seg.bold {
            execute!(self.stdout, SetAttribute(Attribute::Bold))?;
        }
        terminal_print!(self, "{}", seg.text);
        if seg.bold {
            // NormalIntensity clears bold without resetting colors (SGR 22).
            execute!(self.stdout, SetAttribute(Attribute::NormalIntensity))?;
        }
        Ok(())
    }

    fn truncate_inline(text: &str, max_chars: usize) -> String {
        if max_chars == 0 {
            return String::new();
        }

        let total_chars = text.chars().count();
        if total_chars <= max_chars {
            return text.to_string();
        }

        if max_chars <= 3 {
            return text.chars().take(max_chars).collect();
        }

        let mut out: String = text.chars().take(max_chars - 3).collect();
        out.push_str("...");
        out
    }

    /// Render command suggestions/history window above the status line.
    fn render_command_popup(&mut self, editor: &Editor) -> anyhow::Result<()> {
        if editor.mode != Mode::Command {
            return Ok(());
        }

        let command_line = &editor.command_line;
        // After `:set` the list holds option names instead of commands.
        let completing_options = command_line
            .suggestions
            .first()
            .is_some_and(|suggestion| suggestion.option.is_some());
        let (total_items, selected) = match command_line.popup_mode {
            CommandPopupMode::Completion => (
                command_line.suggestions.len(),
                command_line.suggestion_index,
            ),
            CommandPopupMode::History => (
                command_line.history_popup_items.len(),
                command_line.history_popup_index,
            ),
            CommandPopupMode::None => (0, 0),
        };

        if total_items == 0 {
            return Ok(());
        }

        let status_row = editor.term_height.saturating_sub(2);
        if status_row == 0 {
            return Ok(());
        }

        let term_width = editor.term_width as usize;
        if term_width < 8 {
            return Ok(());
        }

        let minimal = editor.settings.resolved_ui_style().is_minimal();
        let glyphs = editor.ui_glyphs();
        // Rich wraps the list in a bordered box (top border with title +
        // bottom border); minimal keeps the flat one-row header.
        let chrome_rows = if minimal { 1 } else { 2 };
        let available_rows = status_row as usize;
        if available_rows < chrome_rows + 1 {
            return Ok(());
        }
        let item_rows = total_items.min(8).min(available_rows - chrome_rows);
        if item_rows == 0 {
            return Ok(());
        }

        let mut first_visible = selected.saturating_sub(item_rows.saturating_sub(1));
        if first_visible + item_rows > total_items {
            first_visible = total_items.saturating_sub(item_rows);
        }
        let popup_top_row = status_row.saturating_sub((item_rows + chrome_rows) as u16);

        // Side borders in rich mode shrink the usable row width by two.
        let content_width = if minimal { term_width } else { term_width - 2 };
        let left_col_width = ((content_width * 2) / 5)
            .max(12)
            .min(30)
            .min(content_width.saturating_sub(4));
        let right_col_width = content_width.saturating_sub(left_col_width + 3);

        let theme = editor.theme();
        let popup_fg = theme.ui.foreground;
        let popup_bg = theme.ui.popup_bg;
        let border_color = theme.ui.popup_border;
        let selected_fg = theme.ui.foreground;
        let selected_bg = theme.ui.popup_selection;

        execute!(
            self.stdout,
            cursor::MoveTo(0, popup_top_row),
            terminal::Clear(ClearType::CurrentLine)
        )?;
        if minimal {
            let header_text = match command_line.popup_mode {
                CommandPopupMode::Completion if completing_options => {
                    "[OPTIONS] Tab:accept  Shift+Tab:prev  Alt+r:history"
                }
                CommandPopupMode::Completion => {
                    "[COMMANDS] Tab:accept  Shift+Tab:prev  Alt+r:history"
                }
                CommandPopupMode::History => "[HISTORY] Enter/Tab:use  Ctrl+n/p:move  Alt+r:close",
                CommandPopupMode::None => "",
            };
            execute!(
                self.stdout,
                SetForegroundColor(theme.ui.statusline_mode_command),
                SetBackgroundColor(theme.ui.statusline_bg)
            )?;
            let mut header_line = Self::truncate_inline(header_text, term_width);
            let header_len = header_line.chars().count();
            if header_len < term_width {
                header_line.push_str(&" ".repeat(term_width - header_len));
            }
            terminal_print!(self, "{}", header_line);
        } else {
            let (title_text, hint) = match command_line.popup_mode {
                CommandPopupMode::Completion if completing_options => {
                    ("Options", " Tab:accept  Shift+Tab:prev  Alt+r:history ")
                }
                CommandPopupMode::Completion => {
                    ("Commands", " Tab:accept  Shift+Tab:prev  Alt+r:history ")
                }
                CommandPopupMode::History => {
                    ("History", " Enter/Tab:use  Ctrl+n/p:move  Alt+r:close ")
                }
                CommandPopupMode::None => ("", ""),
            };
            let title = format!(" {}{} ", glyphs.command_title_icon, title_text);
            draw_popup_top_border(
                &mut self.stdout,
                glyphs,
                term_width,
                &title,
                hint,
                border_color,
                theme.ui.finder_prompt,
                theme.ui.line_number,
                popup_bg,
            )?;
        }
        execute!(self.stdout, ResetColor)?;

        for row_offset in 0..item_rows {
            let item_idx = first_visible + row_offset;
            let row = popup_top_row + row_offset as u16 + 1;
            let is_selected = item_idx == selected;

            execute!(
                self.stdout,
                cursor::MoveTo(0, row),
                terminal::Clear(ClearType::CurrentLine)
            )?;
            if !minimal {
                queue!(
                    self.stdout,
                    SetForegroundColor(border_color),
                    SetBackgroundColor(popup_bg)
                )?;
                write!(self.stdout, "\u{2502}")?;
            }

            if is_selected {
                execute!(
                    self.stdout,
                    SetForegroundColor(selected_fg),
                    SetBackgroundColor(selected_bg)
                )?;
            } else {
                execute!(
                    self.stdout,
                    SetForegroundColor(popup_fg),
                    SetBackgroundColor(popup_bg)
                )?;
            }

            let (left_raw, right_raw) = match command_line.popup_mode {
                CommandPopupMode::Completion => {
                    let suggestion = &command_line.suggestions[item_idx];
                    // An option is an argument, so it gets no colon, and its
                    // current value stands where a command has a description.
                    let sigil = if suggestion.option.is_some() { "" } else { ":" };
                    let left = if suggestion
                        .matched_alias
                        .eq_ignore_ascii_case(suggestion.command)
                    {
                        format!("{sigil}{}", suggestion.command)
                    } else {
                        format!(
                            "{sigil}{} [{}]",
                            suggestion.command, suggestion.matched_alias
                        )
                    };
                    let right = match suggestion.option {
                        Some(option) => option.value(editor),
                        None => suggestion.description.to_string(),
                    };
                    (left, right)
                }
                CommandPopupMode::History => {
                    let history_item = &command_line.history_popup_items[item_idx];
                    (format!(":{}", history_item), "history".to_string())
                }
                CommandPopupMode::None => (String::new(), String::new()),
            };

            // Rich replaces the ">" marker with the finder's accent bar.
            if minimal {
                let marker = if is_selected { ">" } else { " " };
                terminal_print!(self, "{}", marker);
            } else if is_selected {
                queue!(self.stdout, SetForegroundColor(theme.ui.finder_prompt))?;
                write!(self.stdout, "{}", glyphs.finder_selection_bar)?;
                queue!(self.stdout, SetForegroundColor(selected_fg))?;
            } else {
                terminal_print!(self, " ");
            }

            let left_text = Self::truncate_inline(&left_raw, left_col_width);
            let right_text = Self::truncate_inline(&right_raw, right_col_width);
            let mut line = format!(
                " {:left_width$} {}",
                left_text,
                right_text,
                left_width = left_col_width
            );

            let body_width = content_width.saturating_sub(1);
            let printed = line.chars().count();
            if printed < body_width {
                line.push_str(&" ".repeat(body_width - printed));
            } else if printed > body_width {
                line = line.chars().take(body_width).collect();
            }
            terminal_print!(self, "{}", line);
            if !minimal {
                queue!(
                    self.stdout,
                    SetForegroundColor(border_color),
                    SetBackgroundColor(popup_bg)
                )?;
                write!(self.stdout, "\u{2502}")?;
            }
            execute!(self.stdout, ResetColor)?;
        }

        if !minimal {
            let row = popup_top_row + item_rows as u16 + 1;
            execute!(
                self.stdout,
                cursor::MoveTo(0, row),
                terminal::Clear(ClearType::CurrentLine)
            )?;
            draw_popup_bottom_border(&mut self.stdout, glyphs, term_width, border_color, popup_bg)?;
            execute!(self.stdout, ResetColor)?;
        }

        Ok(())
    }

    /// One line, never wrapped: warnings and errors take the diagnostic
    /// colors, and errors lead with the error glyph unless Vim's `E:` prefix
    /// already says it.
    fn render_status_message(&mut self, editor: &Editor, msg: &str) -> anyhow::Result<()> {
        let theme = editor.theme();
        let (color, glyph) = match editor.status_level {
            MessageLevel::Info => (None, None),
            MessageLevel::Warning => (Some(theme.diagnostic.warning), None),
            MessageLevel::Error => (
                Some(theme.diagnostic.error),
                (!has_vim_error_prefix(msg)).then(|| editor.ui_glyphs().lsp_err),
            ),
        };
        let lead = glyph.map(|g| format!("{g} ")).unwrap_or_default();
        let width = (editor.term_width as usize)
            .saturating_sub(unicode_width::UnicodeWidthStr::width(lead.as_str()));
        let home = std::env::var("HOME").ok();
        let text = fit_message(msg, width, home.as_deref());
        if let Some(color) = color {
            execute!(self.stdout, SetForegroundColor(color))?;
        }
        terminal_print!(self, "{}{}", lead, text);
        if color.is_some() {
            execute!(self.stdout, ResetColor)?;
        }
        Ok(())
    }

    fn render_command_line(&mut self, editor: &Editor) -> anyhow::Result<()> {
        if editor.mode == Mode::Command {
            self.render_command_popup(editor)?;
        }

        // Position at the command line row (last row)
        let cmd_row = editor.term_height.saturating_sub(1);
        execute!(self.stdout, cursor::MoveTo(0, cmd_row))?;
        execute!(self.stdout, terminal::Clear(ClearType::CurrentLine))?;

        if editor.mode == Mode::Command {
            // Show command line input
            terminal_print!(self, "{}", editor.command_line.display());
        } else if editor.mode == Mode::Search {
            // Show search prompt
            terminal_print!(self, "{}", editor.search.display());
        } else if editor.mode == Mode::RenamePrompt {
            // Show rename prompt
            execute!(self.stdout, SetForegroundColor(Color::Yellow))?;
            terminal_print!(self, "Rename");
            execute!(self.stdout, ResetColor)?;
            terminal_print!(self, " '{}' → ", editor.rename_original);
            execute!(self.stdout, SetForegroundColor(Color::Green))?;
            terminal_print!(self, "{}", editor.rename_input);
            execute!(self.stdout, ResetColor)?;
            terminal_print!(self, "_"); // Cursor indicator
        } else if let Some(ref msg) = editor.status_message {
            self.render_status_message(editor, msg)?;
        } else if let Some(diag) = editor
            .diagnostic_at_cursor()
            .filter(|_| !matches!(editor.mode, Mode::Insert | Mode::Replace))
        {
            // Show diagnostic message when cursor is on a line with diagnostics.
            // Not while typing: the line is mid-edit, so the message is stale.
            let (color, prefix) = match diag.severity {
                DiagnosticSeverity::Error => (Color::Red, "Error"),
                DiagnosticSeverity::Warning => (Color::Yellow, "Warning"),
                DiagnosticSeverity::Information => (Color::Blue, "Info"),
                DiagnosticSeverity::Hint => (Color::Cyan, "Hint"),
            };
            execute!(self.stdout, SetForegroundColor(color))?;
            // Take only the first line of the message (LSP messages can be multi-line)
            let first_line = diag.message.lines().next().unwrap_or(&diag.message);
            // By display width: the old cut sliced bytes and panicked when a
            // multi-byte char sat at the cut.
            let max_len = (editor.term_width as usize).saturating_sub(prefix.len() + 2);
            let msg = fit_message(first_line, max_len, None);
            terminal_print!(self, "{}: {}", prefix, msg);
            execute!(self.stdout, ResetColor)?;
        }

        Ok(())
    }

    /// Render the completion popup with documentation
    fn render_completion(&mut self, editor: &Editor) -> anyhow::Result<()> {
        let completion = &editor.completion;
        let theme = editor.theme();
        // Use filtered list instead of raw items
        if completion.filtered.is_empty() {
            return Ok(());
        }

        // Calculate popup position (below cursor, or above if near bottom)
        // Position at trigger_col (start of word), not current cursor position
        // Account for active pane's position on screen
        let (popup_screen_col, _) =
            Self::screen_cell_for(editor, editor.cursor.line, completion.trigger_col);
        let (_, cursor_screen_row) = Self::cursor_screen_cell(editor);

        // Calculate widths for label and detail columns (only from filtered items)
        let max_label_len = completion
            .filtered
            .iter()
            .filter_map(|&idx| completion.items.get(idx))
            .map(|item| item.label.len())
            .max()
            .unwrap_or(10)
            .min(30);
        let max_detail_len = completion
            .filtered
            .iter()
            .filter_map(|&idx| completion.items.get(idx))
            .filter_map(|item| item.detail.as_ref())
            .map(|d| d.len())
            .max()
            .unwrap_or(0)
            .min(35);

        // Popup dimensions (use filtered count)
        let max_items = CompletionState::VISIBLE_ROWS.min(completion.filtered.len());
        let popup_height = max_items as u16 + 2; // +2 for border
        let label_col_width = max_label_len + 5; // +5 for kind and padding
        let detail_col_width = if max_detail_len > 0 {
            max_detail_len + 2
        } else {
            0
        };
        let popup_width = (label_col_width + detail_col_width + 3) as u16; // +3 for borders
        let popup_width = popup_width.min(editor.term_width - 4);

        // Position popup below cursor with 1 row gap, or above if no room
        let available_below = editor.term_height.saturating_sub(cursor_screen_row + 4);
        let popup_y = if available_below >= popup_height {
            cursor_screen_row + 2 // 1 row gap below cursor line
        } else {
            cursor_screen_row.saturating_sub(popup_height + 1) // 1 row gap above
        };
        let popup_x = popup_screen_col.min(editor.term_width.saturating_sub(popup_width + 2));

        let border_color = theme.ui.completion_border;
        let bg_color = theme.ui.completion_bg;
        let selected_bg = theme.ui.completion_selected;
        let detail_color = theme.ui.completion_detail;
        let text_color = theme.ui.foreground;
        let match_color = theme.ui.finder_match;
        let minimal = editor.settings.resolved_ui_style().is_minimal();
        let doc_bg = theme.ui.completion_bg;
        let signature_color = theme.syntax.function.fg;

        // Draw top border (rounded corners for Zed-style)
        execute!(self.stdout, cursor::MoveTo(popup_x, popup_y))?;
        execute!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        terminal_print!(self, "╭");
        for _ in 0..(popup_width - 2) {
            terminal_print!(self, "─");
        }
        terminal_print!(self, "╮");

        // Draw items - iterate over filtered indices
        let scroll_offset = completion.scroll_offset();

        for (display_idx, &item_idx) in completion
            .filtered
            .iter()
            .enumerate()
            .skip(scroll_offset)
            .take(max_items)
        {
            let item = match completion.items.get(item_idx) {
                Some(item) => item,
                None => continue,
            };
            let row = popup_y + 1 + (display_idx - scroll_offset) as u16;
            execute!(self.stdout, cursor::MoveTo(popup_x, row))?;

            let is_selected = display_idx == completion.selected;
            let item_bg = if is_selected { selected_bg } else { bg_color };

            execute!(
                self.stdout,
                SetForegroundColor(border_color),
                SetBackgroundColor(bg_color)
            )?;
            terminal_print!(self, "│");

            execute!(self.stdout, SetBackgroundColor(item_bg))?;

            // Kind indicator (colored per-kind)
            let kind_color = completion_kind_color(item.kind, theme);
            execute!(self.stdout, SetForegroundColor(kind_color))?;
            let kind = if minimal {
                item.kind.short_name()
            } else {
                item.kind.icon()
            };
            terminal_print!(self, " {} ", kind);

            // Label in runs: typed letters in the finder's match color.
            let available_label_width = (popup_width as usize).saturating_sub(detail_col_width + 7);
            let label_chars = item.label.chars().count();
            let truncated = label_chars > available_label_width;
            let shown = if truncated {
                available_label_width.saturating_sub(1)
            } else {
                label_chars
            };
            let matched = completion.match_indices_for(item_idx);
            let mut run = String::new();
            let mut run_is_match = false;
            for (i, ch) in item.label.chars().take(shown).enumerate() {
                let is_match = matched.binary_search(&i).is_ok();
                if is_match != run_is_match && !run.is_empty() {
                    let fg = if run_is_match {
                        match_color
                    } else {
                        text_color
                    };
                    execute!(self.stdout, SetForegroundColor(fg))?;
                    terminal_print!(self, "{}", run);
                    run.clear();
                }
                run_is_match = is_match;
                run.push(ch);
            }
            let fg = if run_is_match {
                match_color
            } else {
                text_color
            };
            execute!(self.stdout, SetForegroundColor(fg))?;
            terminal_print!(self, "{}", run);
            execute!(self.stdout, SetForegroundColor(text_color))?;
            if truncated {
                terminal_print!(self, "…");
            } else {
                terminal_print!(self, "{:width$}", "", width = available_label_width - shown);
            }

            // Detail/type signature (dimmed, right-aligned)
            if let Some(detail) = &item.detail {
                execute!(self.stdout, SetForegroundColor(detail_color))?;
                let detail_width = detail_col_width;
                let detail_str = if detail.chars().count() > detail_width {
                    let kept: String = detail
                        .chars()
                        .take(detail_width.saturating_sub(1))
                        .collect();
                    format!("{kept}…")
                } else {
                    format!("{:>width$}", detail, width = detail_width)
                };
                terminal_print!(self, " {}", detail_str);
            } else if detail_col_width > 0 {
                terminal_print!(self, "{:width$}", "", width = detail_col_width + 1);
            }

            execute!(
                self.stdout,
                SetForegroundColor(border_color),
                SetBackgroundColor(bg_color)
            )?;
            terminal_print!(self, "│");
        }

        // Draw bottom border (rounded corners for Zed-style)
        let bottom_row = popup_y + 1 + max_items as u16;
        execute!(self.stdout, cursor::MoveTo(popup_x, bottom_row))?;
        execute!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        terminal_print!(self, "╰");
        for _ in 0..(popup_width - 2) {
            terminal_print!(self, "─");
        }
        terminal_print!(self, "╯");

        // Draw documentation panel to the RIGHT of the completion popup
        if let Some(item) = completion.selected_item() {
            if item.detail.is_some() || item.documentation.is_some() {
                // Calculate doc panel dimensions
                let doc_width: u16 = 45; // Fixed width for doc panel
                let doc_panel_x = popup_x + popup_width + 1; // 1 char gap

                // Check if there's room on the right
                let has_room_right = doc_panel_x + doc_width < editor.term_width;

                if has_room_right {
                    // Collect content lines for the doc panel
                    let mut doc_lines: Vec<(String, Color)> = Vec::new();
                    let content_width = doc_width as usize - 4;

                    // Add type signature
                    if let Some(detail) = &item.detail {
                        // Wrap long signatures
                        let words: Vec<&str> = detail.split_whitespace().collect();
                        let mut current_line = String::new();
                        for word in words {
                            if current_line.is_empty() {
                                current_line = word.to_string();
                            } else if current_line.len() + 1 + word.len() <= content_width {
                                current_line.push(' ');
                                current_line.push_str(word);
                            } else {
                                doc_lines.push((current_line, signature_color));
                                current_line = word.to_string();
                            }
                        }
                        if !current_line.is_empty() {
                            doc_lines.push((current_line, signature_color));
                        }
                    }

                    // Add separator if we have both signature and docs
                    let has_separator = !doc_lines.is_empty() && item.documentation.is_some();

                    // Add documentation
                    if let Some(docs) = &item.documentation {
                        // Clean up markdown: remove code block markers
                        let clean_docs = docs
                            .lines()
                            .filter(|line| !line.starts_with("```"))
                            .collect::<Vec<_>>()
                            .join("\n");

                        for line in clean_docs.lines().take(10) {
                            // Skip empty lines at the start
                            if doc_lines.is_empty() && line.trim().is_empty() {
                                continue;
                            }
                            // Wrap long lines
                            if line.len() <= content_width {
                                doc_lines.push((line.to_string(), text_color));
                            } else {
                                // Simple word wrap
                                let words: Vec<&str> = line.split_whitespace().collect();
                                let mut current_line = String::new();
                                for word in words {
                                    if current_line.is_empty() {
                                        current_line = word.to_string();
                                    } else if current_line.len() + 1 + word.len() <= content_width {
                                        current_line.push(' ');
                                        current_line.push_str(word);
                                    } else {
                                        doc_lines.push((current_line, text_color));
                                        current_line = word.to_string();
                                    }
                                }
                                if !current_line.is_empty() {
                                    doc_lines.push((current_line, text_color));
                                }
                            }
                        }
                    }

                    if !doc_lines.is_empty() {
                        // Calculate separator position (after signature lines, before doc lines)
                        let sig_line_count = if item.detail.is_some() {
                            doc_lines
                                .iter()
                                .take_while(|(_, color)| *color == signature_color)
                                .count()
                        } else {
                            0
                        };

                        // Doc panel height: content + 2 for borders + 1 for separator if needed
                        let separator_height = if has_separator { 1 } else { 0 };
                        let doc_height =
                            (doc_lines.len() as u16 + 2 + separator_height).min(popup_height + 4);
                        let available_height = editor.term_height.saturating_sub(popup_y + 2);
                        let doc_height = doc_height.min(available_height);

                        // Draw doc panel with rounded corners
                        // Top border
                        execute!(self.stdout, cursor::MoveTo(doc_panel_x, popup_y))?;
                        execute!(
                            self.stdout,
                            SetForegroundColor(border_color),
                            SetBackgroundColor(doc_bg)
                        )?;
                        terminal_print!(self, "╭");
                        for _ in 0..(doc_width - 2) {
                            terminal_print!(self, "─");
                        }
                        terminal_print!(self, "╮");

                        // Content lines
                        let mut row_offset = 1u16;
                        let max_content_lines = doc_height.saturating_sub(2) as usize;
                        let mut lines_drawn = 0;

                        for (idx, (line, color)) in
                            doc_lines.iter().enumerate().take(max_content_lines)
                        {
                            // Insert separator after signature lines
                            if has_separator
                                && idx == sig_line_count
                                && lines_drawn < max_content_lines
                            {
                                execute!(
                                    self.stdout,
                                    cursor::MoveTo(doc_panel_x, popup_y + row_offset)
                                )?;
                                execute!(
                                    self.stdout,
                                    SetForegroundColor(border_color),
                                    SetBackgroundColor(doc_bg)
                                )?;
                                terminal_print!(self, "├");
                                for _ in 0..(doc_width - 2) {
                                    terminal_print!(self, "─");
                                }
                                terminal_print!(self, "┤");
                                row_offset += 1;
                                lines_drawn += 1;
                                if lines_drawn >= max_content_lines {
                                    break;
                                }
                            }

                            execute!(
                                self.stdout,
                                cursor::MoveTo(doc_panel_x, popup_y + row_offset)
                            )?;
                            execute!(
                                self.stdout,
                                SetForegroundColor(border_color),
                                SetBackgroundColor(doc_bg)
                            )?;
                            terminal_print!(self, "│");
                            execute!(self.stdout, SetForegroundColor(*color))?;
                            // A word too long to wrap (CJK has no spaces) is
                            // cut at the edge. Tabs count as one column, as
                            // the chrome writer draws them as a blank.
                            let text = take_display_width(line, 0, content_width, 1);
                            let pad =
                                content_width.saturating_sub(crate::finder::row::text_width(&text));
                            terminal_print!(self, " {}{:pad$}", text, "");
                            execute!(self.stdout, SetForegroundColor(border_color))?;
                            terminal_print!(self, " │");
                            row_offset += 1;
                            lines_drawn += 1;
                        }

                        // Bottom border
                        execute!(
                            self.stdout,
                            cursor::MoveTo(doc_panel_x, popup_y + row_offset)
                        )?;
                        execute!(
                            self.stdout,
                            SetForegroundColor(border_color),
                            SetBackgroundColor(doc_bg)
                        )?;
                        terminal_print!(self, "╰");
                        for _ in 0..(doc_width - 2) {
                            terminal_print!(self, "─");
                        }
                        terminal_print!(self, "╯");
                    }
                }
            }
        }

        execute!(self.stdout, ResetColor)?;
        Ok(())
    }

    /// Render the signature help popup above the cursor
    fn render_signature_help(&mut self, editor: &Editor) -> anyhow::Result<()> {
        let help = match &editor.signature_help {
            Some(h) => h,
            None => return Ok(()),
        };

        if help.signatures.is_empty() {
            return Ok(());
        }

        // Get the active signature
        let active_idx = help.active_signature.min(help.signatures.len() - 1);
        let signature = &help.signatures[active_idx];

        // Anchor to the cursor's screen cell (pane offset + gutter + column)
        let (cursor_screen_col, cursor_screen_row) = Self::cursor_screen_cell(editor);

        // Calculate dimensions based on signature
        let popup_width = (signature.label.chars().count() + 4).min(80).max(30) as u16;
        let popup_height = 3u16; // Single line signature + borders

        // Position popup above cursor if possible
        let popup_y = if cursor_screen_row >= popup_height {
            cursor_screen_row - popup_height
        } else {
            cursor_screen_row + 1
        };
        let popup_x = cursor_screen_col
            .saturating_sub(2)
            .min(editor.term_width.saturating_sub(popup_width + 1));

        // Same frame and colors as the completion menu; the argument being
        // typed is underlined in the match color.
        let theme = editor.theme();
        let border_color = theme.ui.completion_border;
        let bg_color = theme.ui.completion_bg;
        let text_color = theme.ui.foreground;
        let highlight_color = theme.ui.finder_match;

        // Draw top border
        execute!(self.stdout, cursor::MoveTo(popup_x, popup_y))?;
        execute!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        terminal_print!(self, "╭");
        for _ in 1..(popup_width - 1) {
            terminal_print!(self, "─");
        }
        terminal_print!(self, "╮");

        // Draw signature with highlighted parameter
        let content_width = (popup_width - 4) as usize;
        execute!(self.stdout, cursor::MoveTo(popup_x, popup_y + 1))?;
        execute!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        terminal_print!(self, "│ ");

        // Render the signature with active parameter highlighted
        let label = &signature.label;
        let active_param = help.active_parameter;

        // Find the active parameter offsets
        let highlight_range = active_param
            .and_then(|idx| signature.parameters.get(idx).and_then(|p| p.label_offsets));

        let mut chars_printed = 0;
        let mut was_highlight = None;
        for (i, ch) in label.chars().take(content_width).enumerate() {
            let in_highlight = highlight_range.is_some_and(|(start, end)| i >= start && i < end);
            if was_highlight != Some(in_highlight) {
                if in_highlight {
                    execute!(
                        self.stdout,
                        SetForegroundColor(highlight_color),
                        SetAttribute(Attribute::Underlined)
                    )?;
                } else {
                    execute!(
                        self.stdout,
                        SetForegroundColor(text_color),
                        SetAttribute(Attribute::NoUnderline)
                    )?;
                }
                was_highlight = Some(in_highlight);
            }
            terminal_print!(self, "{}", ch);
            chars_printed += 1;
        }
        execute!(self.stdout, SetAttribute(Attribute::NoUnderline))?;

        // Pad remaining space
        if chars_printed < content_width {
            execute!(
                self.stdout,
                SetForegroundColor(text_color),
                SetBackgroundColor(bg_color)
            )?;
            terminal_print!(self, "{:width$}", "", width = content_width - chars_printed);
        }

        execute!(self.stdout, SetForegroundColor(border_color))?;
        terminal_print!(self, " │");

        // Draw bottom border
        execute!(self.stdout, cursor::MoveTo(popup_x, popup_y + 2))?;
        execute!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        terminal_print!(self, "╰");
        for _ in 1..(popup_width - 1) {
            terminal_print!(self, "─");
        }
        terminal_print!(self, "╯");

        execute!(self.stdout, ResetColor)?;
        Ok(())
    }

    /// Screen column where the active pane's text starts (pane x + gutter).
    /// Popups anchored to the cursor must build on this, not on their own
    /// gutter math, so they stay aligned when the sign column or line
    /// numbers are toggled.
    fn text_area_x(editor: &Editor) -> u16 {
        let active_pane = &editor.panes()[editor.active_pane_idx()];
        active_pane
            .rect
            .x
            .saturating_add(editor.gutter_width(active_pane.buffer_idx) as u16)
    }

    fn diagnostic_float_width(editor: &Editor, max_line_width: usize) -> u16 {
        let active_pane = &editor.panes()[editor.active_pane_idx()];
        let text_area_x = Self::text_area_x(editor);
        let pane_right = active_pane.rect.x.saturating_add(active_pane.rect.width);
        let max_width = pane_right
            .saturating_sub(text_area_x)
            .min(editor.term_width.saturating_sub(text_area_x))
            .max(4);

        (max_line_width + 4).min(max_width as usize).max(4) as u16
    }

    /// Calculate where the diagnostic floating popup should start on screen.
    fn diagnostic_float_position(
        editor: &Editor,
        popup_width: u16,
        popup_height: u16,
    ) -> (u16, u16) {
        let active_pane = &editor.panes()[editor.active_pane_idx()];
        let (cursor_screen_col, cursor_screen_row) = Self::cursor_screen_cell(editor);

        let popup_y = if cursor_screen_row
            .saturating_add(1)
            .saturating_add(popup_height)
            < editor.term_height.saturating_sub(2)
        {
            cursor_screen_row + 1
        } else if cursor_screen_row > popup_height {
            cursor_screen_row - popup_height
        } else {
            active_pane.rect.y.min(
                editor
                    .term_height
                    .saturating_sub(popup_height.saturating_add(1)),
            )
        };

        let text_area_x = Self::text_area_x(editor);
        let pane_right = active_pane.rect.x.saturating_add(active_pane.rect.width);
        let max_popup_x = pane_right.saturating_sub(popup_width).max(text_area_x);
        let popup_x = cursor_screen_col.min(max_popup_x).max(text_area_x);

        (popup_x, popup_y)
    }

    fn markdown_preview_rect(editor: &Editor) -> crate::editor::Rect {
        let width = crate::markdown_preview::preview_popup_width(editor.term_width);
        let max_height = editor.term_height.saturating_sub(4);
        let height = max_height.max(editor.term_height.min(5));

        crate::editor::Rect::new(
            (editor.term_width.saturating_sub(width)) / 2,
            (editor.term_height.saturating_sub(height)) / 2,
            width,
            height,
        )
    }

    pub(crate) fn markdown_preview_visible_rows(editor: &Editor) -> usize {
        Self::markdown_preview_rect(editor).height.saturating_sub(3) as usize
    }

    fn markdown_preview_footer(scroll: usize, total_rows: usize, visible_rows: usize) -> String {
        let position = if total_rows == 0 {
            "0/0".to_string()
        } else {
            let start = scroll.saturating_add(1).min(total_rows);
            let end = scroll
                .saturating_add(visible_rows)
                .min(total_rows)
                .max(start);
            if start == end {
                format!("{start}/{total_rows}")
            } else {
                format!("{start}-{end}/{total_rows}")
            }
        };

        format!(" j/k scroll • Ctrl-d/u page • g/G top/bottom • {position} • q close ")
    }

    fn should_capture_mouse(editor: &Editor) -> bool {
        editor.settings.editor.mouse || editor.floating_terminal.is_visible()
    }

    fn should_skip_background(editor: &Editor) -> bool {
        editor.mode == Mode::Finder || editor.markdown_preview.is_some()
    }

    /// Render the diagnostic floating popup (like vim.diagnostic.open_float())
    fn render_diagnostic_float(&mut self, editor: &Editor) -> anyhow::Result<()> {
        let diagnostics = editor.diagnostics_for_line(editor.cursor.line);
        if diagnostics.is_empty() {
            return Ok(());
        }
        let theme = editor.theme();

        // Prepare diagnostic lines with numbers
        let mut lines: Vec<(Color, String)> = Vec::new();
        lines.push((theme.ui.foreground, "Diagnostics:".to_string()));

        for (idx, diag) in diagnostics.iter().enumerate() {
            let (color, prefix) = match diag.severity {
                DiagnosticSeverity::Error => (theme.diagnostic.error, ""),
                DiagnosticSeverity::Warning => (theme.diagnostic.warning, ""),
                DiagnosticSeverity::Information => (theme.diagnostic.info, ""),
                DiagnosticSeverity::Hint => (theme.diagnostic.hint, ""),
            };

            // Split message into lines and indent continuation lines
            for (line_idx, msg_line) in diag.message.lines().enumerate() {
                if line_idx == 0 {
                    lines.push((color, format!("{}. {} {}", idx + 1, prefix, msg_line)));
                } else {
                    // Indent continuation lines
                    lines.push((color, format!("   {}", msg_line)));
                }
            }
        }

        // Calculate popup dimensions
        let max_line_width = lines
            .iter()
            .map(|(_, l)| l.chars().count())
            .max()
            .unwrap_or(20);
        let popup_width = Self::diagnostic_float_width(editor, max_line_width);
        let popup_height = (lines.len() + 2).min(editor.term_height as usize - 4) as u16;
        let content_width = (popup_width - 4) as usize;

        // Position at the active pane's text area, below the cursor line.
        let (popup_x, popup_y) = Self::diagnostic_float_position(editor, popup_width, popup_height);

        let border_color = theme.ui.popup_border;
        let bg_color = theme.ui.popup_bg;
        let title_color = theme.ui.foreground;

        // Draw top border with title
        execute!(self.stdout, cursor::MoveTo(popup_x, popup_y))?;
        execute!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        terminal_print!(self, "╭");
        for _ in 1..(popup_width - 1) {
            terminal_print!(self, "─");
        }
        terminal_print!(self, "╮");

        // Draw content lines
        let visible_lines = (popup_height - 2) as usize;
        for (i, (color, line)) in lines.iter().take(visible_lines).enumerate() {
            execute!(self.stdout, cursor::MoveTo(popup_x, popup_y + 1 + i as u16))?;
            execute!(
                self.stdout,
                SetForegroundColor(border_color),
                SetBackgroundColor(bg_color)
            )?;
            terminal_print!(self, "│ ");

            // Determine text color based on line type
            let text_color = if i == 0 { title_color } else { *color };
            execute!(self.stdout, SetForegroundColor(text_color))?;

            // Truncate line to fit
            let display_line: String = line.chars().take(content_width).collect();
            terminal_print!(self, "{}", display_line);

            // Pad remaining space
            let line_len = display_line.chars().count();
            if line_len < content_width {
                terminal_print!(self, "{:width$}", "", width = content_width - line_len);
            }

            execute!(self.stdout, SetForegroundColor(border_color))?;
            terminal_print!(self, " │");
        }

        // Fill remaining rows if content is shorter than popup
        for i in lines.len()..visible_lines {
            execute!(self.stdout, cursor::MoveTo(popup_x, popup_y + 1 + i as u16))?;
            execute!(
                self.stdout,
                SetForegroundColor(border_color),
                SetBackgroundColor(bg_color)
            )?;
            terminal_print!(self, "│ {:width$} │", "", width = content_width);
        }

        // Draw bottom border
        execute!(
            self.stdout,
            cursor::MoveTo(popup_x, popup_y + popup_height - 1)
        )?;
        execute!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        terminal_print!(self, "╰");
        for _ in 1..(popup_width - 1) {
            terminal_print!(self, "─");
        }
        terminal_print!(self, "╯");

        execute!(self.stdout, ResetColor)?;
        Ok(())
    }

    fn render_markdown_preview(&mut self, editor: &Editor) -> anyhow::Result<()> {
        let Some(preview) = &editor.markdown_preview else {
            return Ok(());
        };

        let rect = Self::markdown_preview_rect(editor);
        let visible_rows = rect.height.saturating_sub(3) as usize;
        let inner_width = rect.width.saturating_sub(2) as usize;
        let display_lines = preview.display_lines();
        let scroll = preview
            .scroll
            .min(display_lines.len().saturating_sub(visible_rows));
        let theme = editor.theme();

        execute!(
            self.stdout,
            SetForegroundColor(theme.ui.popup_border),
            SetBackgroundColor(theme.ui.popup_bg),
            cursor::MoveTo(rect.x, rect.y)
        )?;
        terminal_print!(self, "╭");
        let title = format!(" {} ", preview.title);
        let title_start = (rect.width as usize).saturating_sub(title.len()) / 2;
        for i in 1..rect.width.saturating_sub(1) {
            if i as usize == title_start {
                terminal_print!(self, "{}", title);
            } else if i as usize > title_start && (i as usize) < title_start + title.len() {
                continue;
            } else {
                terminal_print!(self, "─");
            }
        }
        terminal_print!(self, "╮");

        for row in 0..visible_rows {
            execute!(
                self.stdout,
                cursor::MoveTo(rect.x, rect.y + 1 + row as u16),
                SetForegroundColor(theme.ui.popup_border),
                SetBackgroundColor(theme.ui.popup_bg)
            )?;
            terminal_print!(self, "│");

            if let Some(line) = display_lines.get(scroll + row) {
                Self::render_markdown_preview_line(&mut self.stdout, line, inner_width, editor)?;
            } else {
                terminal_print!(self, "{:width$}", "", width = inner_width);
            }

            execute!(
                self.stdout,
                SetForegroundColor(theme.ui.popup_border),
                SetBackgroundColor(theme.ui.popup_bg)
            )?;
            terminal_print!(self, "│");
        }

        execute!(
            self.stdout,
            cursor::MoveTo(rect.x, rect.y + rect.height.saturating_sub(2)),
            SetForegroundColor(theme.ui.line_number),
            SetBackgroundColor(theme.ui.popup_bg)
        )?;
        terminal_print!(self, "│");
        let footer = Self::markdown_preview_footer(scroll, display_lines.len(), visible_rows);
        let footer = take_display_width(&footer, 0, inner_width, editor.settings.editor.tab_width);
        terminal_print!(self, "{:^width$}", footer, width = inner_width);
        execute!(self.stdout, SetForegroundColor(theme.ui.popup_border))?;
        terminal_print!(self, "│");

        execute!(
            self.stdout,
            cursor::MoveTo(rect.x, rect.y + rect.height.saturating_sub(1)),
            SetForegroundColor(theme.ui.popup_border),
            SetBackgroundColor(theme.ui.popup_bg)
        )?;
        terminal_print!(self, "╰");
        for _ in 1..rect.width.saturating_sub(1) {
            terminal_print!(self, "─");
        }
        terminal_print!(self, "╯");

        execute!(self.stdout, ResetColor)?;
        Ok(())
    }

    fn render_markdown_preview_line<W: Write>(
        output: &mut W,
        line: &crate::markdown_preview::PreviewLine,
        width: usize,
        editor: &Editor,
    ) -> anyhow::Result<()> {
        use crate::markdown_preview::{PreviewLineKind, PreviewSpanStyle};

        let theme = editor.theme();
        let mut written = 0usize;

        if line.kind == PreviewLineKind::Rule {
            execute!(output, SetForegroundColor(theme.ui.line_number))?;
            write!(output, "{}", "─".repeat(width))?;
            return Ok(());
        }

        for span in &line.spans {
            let remaining = width.saturating_sub(written);
            if remaining == 0 {
                break;
            }
            let mut display = String::new();
            let mut display_width = 0;
            for ch in span.text.chars() {
                let ch_width = crate::finder::row::cell_width(ch);
                if display_width + ch_width > remaining {
                    break;
                }
                display.push(ch);
                display_width += ch_width;
            }

            let (fg, attribute) = match span.style {
                PreviewSpanStyle::Plain => {
                    let fg = match line.kind {
                        PreviewLineKind::Heading(_) => theme.syntax.function.fg,
                        PreviewLineKind::Quote => theme.syntax.comment.fg,
                        PreviewLineKind::CodeBlock => theme.syntax.string.fg,
                        PreviewLineKind::Placeholder => theme.ui.line_number,
                        _ => theme.ui.foreground,
                    };
                    (fg, None)
                }
                PreviewSpanStyle::Emphasis => (theme.ui.foreground, Some(Attribute::Italic)),
                PreviewSpanStyle::Strong => (theme.ui.foreground, Some(Attribute::Bold)),
                PreviewSpanStyle::InlineCode => (theme.syntax.string.fg, None),
                PreviewSpanStyle::Link => (theme.syntax.function.fg, Some(Attribute::Underlined)),
            };
            // Reset is SGR 0, which also drops the popup background.
            queue!(
                output,
                SetAttribute(Attribute::Reset),
                SetBackgroundColor(theme.ui.popup_bg),
                SetForegroundColor(fg)
            )?;
            if let Some(attribute) = attribute {
                queue!(output, SetAttribute(attribute))?;
            }

            write!(output, "{display}")?;
            written += display_width;
        }

        queue!(
            output,
            SetAttribute(Attribute::Reset),
            SetBackgroundColor(theme.ui.popup_bg),
            SetForegroundColor(theme.ui.foreground)
        )?;
        write!(
            output,
            "{:width$}",
            "",
            width = width.saturating_sub(written)
        )?;
        Ok(())
    }

    /// Render the theme picker floating window
    fn render_theme_picker(&mut self, editor: &Editor) -> anyhow::Result<()> {
        let picker = match &editor.theme_picker {
            Some(p) => p,
            None => return Ok(()),
        };

        let theme = editor.theme();

        // Calculate popup dimensions
        let popup_width = 60u16.min(editor.term_width.saturating_sub(4));
        // The frame needs its two corners and the title between them. In a
        // window narrower than that, draw nothing rather than underflow the
        // layout math below.
        if (popup_width as usize) < THEME_PICKER_TITLE.len() + 2 {
            return Ok(());
        }
        let filtered_count = picker.filtered.len();
        let max_visible = 10usize; // Max visible items
        let visible_count = filtered_count.min(max_visible);
        // +5 for: top border, search input, separator, help, bottom border
        let popup_height = (visible_count as u16 + 5).max(7);

        // Center the popup
        let popup_x = (editor.term_width.saturating_sub(popup_width)) / 2;
        let popup_y = (editor.term_height.saturating_sub(popup_height)) / 2;

        // Colors from theme
        let border_color = theme.ui.finder_border;
        let bg_color = theme.ui.finder_bg;
        let selected_bg = theme.ui.finder_selected;
        let text_color = theme.ui.foreground;
        let user_color = theme.ui.line_number; // dimmer color for user themes indicator
        let prompt_color = theme.ui.finder_prompt;
        let match_color = theme.ui.finder_match;

        // Inner width = popup_width - 2 (for left and right borders)
        let inner_width = (popup_width - 2) as usize;
        let tab_width = editor.settings.editor.tab_width;

        // Draw top border with title
        execute!(self.stdout, cursor::MoveTo(popup_x, popup_y))?;
        execute!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        let title = THEME_PICKER_TITLE;
        let title_start = (popup_width as usize - title.len()) / 2;
        terminal_print!(self, "╭");
        for i in 1..(popup_width - 1) {
            if i as usize == title_start {
                terminal_print!(self, "{}", title);
            } else if i as usize > title_start && (i as usize) < title_start + title.len() {
                // Skip - title already printed
            } else {
                terminal_print!(self, "─");
            }
        }
        terminal_print!(self, "╮");

        // Draw search input line
        execute!(self.stdout, cursor::MoveTo(popup_x, popup_y + 1))?;
        execute!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        terminal_print!(self, "│");
        // Mode indicator, as in the finder: "[N] > " or "[I] > "
        let (mode_str, mode_color) = if picker.is_normal_mode() {
            ("[N]", theme.ui.statusline_mode_normal)
        } else {
            ("[I]", theme.ui.statusline_mode_insert)
        };
        execute!(self.stdout, SetForegroundColor(mode_color))?;
        terminal_print!(self, "{}", mode_str);
        execute!(self.stdout, SetForegroundColor(prompt_color))?;
        terminal_print!(self, " > ");
        execute!(self.stdout, SetForegroundColor(text_color))?;
        let prompt_width = mode_str.len() + 3; // "[N]" + " > "
        let query_max = inner_width.saturating_sub(prompt_width);
        let query_display = take_display_width(&picker.query, 0, query_max, tab_width);
        terminal_print!(self, "{}", query_display);
        // Padding to fill rest of line
        let query_padding = inner_width
            .saturating_sub(prompt_width + text_display_width(&query_display, tab_width));
        terminal_print!(self, "{:width$}", "", width = query_padding);
        execute!(self.stdout, SetForegroundColor(border_color))?;
        terminal_print!(self, "│");

        // Draw theme items
        let scroll_offset = if picker.selected >= visible_count {
            picker.selected - visible_count + 1
        } else {
            0
        };

        for row in 0..visible_count {
            let list_idx = scroll_offset + row;
            execute!(
                self.stdout,
                cursor::MoveTo(popup_x, popup_y + 2 + row as u16)
            )?;

            // Left border
            execute!(
                self.stdout,
                SetForegroundColor(border_color),
                SetBackgroundColor(bg_color)
            )?;
            terminal_print!(self, "│");

            if list_idx < filtered_count {
                let item_idx = picker.filtered[list_idx];
                let (name, is_bundled) = &picker.all_items[item_idx];
                let is_selected = list_idx == picker.selected;
                let current_bg = if is_selected { selected_bg } else { bg_color };

                execute!(self.stdout, SetBackgroundColor(current_bg))?;

                // Build the line content: " > name     " or "   name     "
                let prefix = if is_selected { " > " } else { "   " };
                let suffix = if !*is_bundled { " (user)" } else { "" };

                // Available space for name
                let name_max = inner_width.saturating_sub(prefix.len() + suffix.len() + 1); // +1 for trailing space
                let display_name: String = if text_display_width(name, tab_width) > name_max {
                    take_display_width(name, 0, name_max.saturating_sub(1), tab_width) + "…"
                } else {
                    name.clone()
                };

                // Selection indicator
                if is_selected {
                    execute!(self.stdout, SetForegroundColor(match_color))?;
                } else {
                    execute!(self.stdout, SetForegroundColor(text_color))?;
                }
                terminal_print!(self, "{}", prefix);

                // Theme name - highlight the first match of the query. The
                // match is in chars of `display_name`; one that does not fit
                // it (a lowercase expansion like 'İ' can stretch it) is shown
                // without a highlight.
                let byte_at = |char_idx: usize| {
                    display_name
                        .char_indices()
                        .map(|(byte_idx, _)| byte_idx)
                        .chain(std::iter::once(display_name.len()))
                        .nth(char_idx)
                };
                let highlight =
                    crate::finder::case_insensitive_match_ranges(&display_name, &picker.query)
                        .first()
                        .and_then(|&(start, end)| Some((byte_at(start)?, byte_at(end)?)));
                if let Some((match_start, match_end)) = highlight {
                    // Before match
                    execute!(self.stdout, SetForegroundColor(text_color))?;
                    terminal_print!(self, "{}", &display_name[..match_start]);
                    // Match
                    execute!(self.stdout, SetForegroundColor(match_color))?;
                    terminal_print!(self, "{}", &display_name[match_start..match_end]);
                    // After match
                    execute!(self.stdout, SetForegroundColor(text_color))?;
                    terminal_print!(self, "{}", &display_name[match_end..]);
                } else {
                    execute!(self.stdout, SetForegroundColor(text_color))?;
                    terminal_print!(self, "{}", display_name);
                }

                // User indicator or padding
                if !*is_bundled {
                    execute!(self.stdout, SetForegroundColor(user_color))?;
                    let padding = inner_width.saturating_sub(
                        prefix.len() + text_display_width(&display_name, tab_width) + suffix.len(),
                    );
                    terminal_print!(self, "{:width$}{}", "", suffix, width = padding);
                } else {
                    let padding = inner_width.saturating_sub(
                        prefix.len() + text_display_width(&display_name, tab_width),
                    );
                    terminal_print!(self, "{:width$}", "", width = padding);
                }
            } else {
                // Empty row
                execute!(self.stdout, SetBackgroundColor(bg_color))?;
                terminal_print!(self, "{:width$}", "", width = inner_width);
            }

            // Right border
            execute!(
                self.stdout,
                SetForegroundColor(border_color),
                SetBackgroundColor(bg_color)
            )?;
            terminal_print!(self, "│");
        }

        // Draw separator line (immediately after items)
        let separator_y = popup_y + 2 + visible_count as u16;
        execute!(self.stdout, cursor::MoveTo(popup_x, separator_y))?;
        execute!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        terminal_print!(self, "├");
        for _ in 1..(popup_width - 1) {
            terminal_print!(self, "─");
        }
        terminal_print!(self, "┤");

        // Draw help line with count
        execute!(self.stdout, cursor::MoveTo(popup_x, separator_y + 1))?;
        execute!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        terminal_print!(self, "│");
        execute!(
            self.stdout,
            SetForegroundColor(user_color),
            SetBackgroundColor(bg_color)
        )?;
        let count_str = format!("{}/{}", filtered_count, picker.all_items.len());
        let help = if picker.is_normal_mode() {
            "j/k move • i filter • Enter select • Esc close"
        } else {
            "Type to filter • Ctrl-j/k move • Enter • Esc normal"
        };
        // Keep the count and cut the help short with "…" when the popup is
        // narrow; `{:^width$}` would print it whole and push the border out.
        let help_max = inner_width.saturating_sub(text_display_width(&count_str, tab_width) + 1);
        let help_shown = if text_display_width(help, tab_width) > help_max {
            let cut = take_display_width(help, 0, help_max.saturating_sub(1), tab_width);
            let cut = cut.trim_end_matches([' ', '•']);
            if cut.is_empty() {
                String::new()
            } else {
                format!("{cut}…")
            }
        } else {
            help.to_string()
        };
        let combined = if help_shown.is_empty() {
            count_str
        } else {
            format!("{} {}", help_shown, count_str)
        };
        let combined = take_display_width(&combined, 0, inner_width, tab_width);
        let combined_width = text_display_width(&combined, tab_width);
        let left_pad = (inner_width - combined_width) / 2;
        let right_pad = inner_width - combined_width - left_pad;
        terminal_print!(
            self,
            "{:left$}{}{:right$}",
            "",
            combined,
            "",
            left = left_pad,
            right = right_pad
        );
        execute!(self.stdout, SetForegroundColor(border_color))?;
        terminal_print!(self, "│");

        // Draw bottom border
        execute!(self.stdout, cursor::MoveTo(popup_x, separator_y + 2))?;
        execute!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        terminal_print!(self, "╰");
        for _ in 1..(popup_width - 1) {
            terminal_print!(self, "─");
        }
        terminal_print!(self, "╯");

        execute!(
            self.stdout,
            SetForegroundColor(text_color),
            SetBackgroundColor(bg_color)
        )?;
        Ok(())
    }

    /// Render the floating terminal
    fn render_floating_terminal(&mut self, editor: &Editor) -> anyhow::Result<()> {
        // Calculate configured terminal dimensions, centered.
        let terminal = &editor.settings.terminal;
        let (term_width, term_height) = crate::floating_terminal::popup_size_for_screen(
            editor.term_width,
            editor.term_height,
            terminal.popup_width_ratio,
            terminal.popup_height_ratio,
        );

        // Center the terminal
        let term_x = (editor.term_width.saturating_sub(term_width)) / 2;
        let term_y = (editor.term_height.saturating_sub(term_height)) / 2;

        let theme = editor.theme();
        let glyphs = editor.ui_glyphs();
        let border_color = theme.ui.popup_border;
        let bg_color = theme.ui.popup_bg;
        let text_color = theme.ui.foreground;
        let title_color = theme.ui.finder_prompt;
        let hint_color = theme.ui.line_number;

        // Assemble the logical popup frame before exposing it to the host terminal.
        // Crossterm's execute! macro flushes after every command, which otherwise
        // lets terminal emulators present intermediate cursor-positioned states.
        let mut frame = ChromeWriter(Vec::new());
        queue!(&mut frame, cursor::Hide)?;

        // Draw top border with title
        queue!(&mut frame, cursor::MoveTo(term_x, term_y))?;
        queue!(
            &mut frame,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        let full_hint = " [C-\\ hide  C-S-t new  C-Tab next] ";
        let compact_hint = " [<C-\\>] ";
        let close_hint = if term_width as usize >= full_hint.len() + 24 {
            full_hint
        } else {
            compact_hint
        };
        let title_start = 2usize;
        let close_start = (term_width as usize).saturating_sub(close_hint.len() + 2);
        let max_title_width = close_start.saturating_sub(title_start).saturating_sub(1);
        let mut title = editor.floating_terminal.title();
        if !glyphs.terminal_title_icon.is_empty() {
            title = format!(" {}{}", glyphs.terminal_title_icon, title.trim_start());
        }
        if title.chars().count() > max_title_width {
            title = title.chars().take(max_title_width).collect();
        }
        let title_width = title.chars().count();

        write!(&mut frame, "{}", glyphs.corner_tl)?;
        for i in 1..(term_width - 1) {
            let i = i as usize;
            if i == title_start {
                queue!(&mut frame, SetForegroundColor(title_color))?;
                write!(&mut frame, "{}", title)?;
                queue!(&mut frame, SetForegroundColor(border_color))?;
            } else if i > title_start && i < title_start + title_width {
                // Skip - title already printed
            } else if i == close_start {
                queue!(&mut frame, SetForegroundColor(hint_color))?;
                write!(&mut frame, "{}", close_hint)?;
                queue!(&mut frame, SetForegroundColor(border_color))?;
            } else if i > close_start && i < close_start + close_hint.len() {
                // Skip - close hint already printed
            } else {
                write!(&mut frame, "─")?;
            }
        }
        write!(&mut frame, "{}", glyphs.corner_tr)?;

        // Get terminal content
        let content_height = (term_height - 2) as usize;
        let content_width = (term_width - 2) as usize;
        let cells = editor
            .floating_terminal
            .get_visible_cells(content_height, content_width);
        let cursor_info = editor.floating_terminal.get_cursor_info();

        // Draw terminal content
        for (row, line) in cells.iter().enumerate() {
            queue!(&mut frame, cursor::MoveTo(term_x, term_y + 1 + row as u16))?;
            queue!(
                &mut frame,
                SetForegroundColor(border_color),
                SetBackgroundColor(bg_color)
            )?;
            write!(&mut frame, "│")?;

            let mut active_style = None;
            for cell in line {
                let mut style = TerminalRenderStyle::from_terminal_cell(cell, text_color, bg_color);
                if cell.search_match {
                    style.fg = theme.ui.search_match_fg;
                    style.bg = theme.ui.search_match_bg;
                }
                if cell.active_search_match {
                    style.fg = text_color;
                    style.bg = theme.ui.popup_selection;
                }
                if cell.selected {
                    style.bg = theme.ui.selection;
                }
                if active_style != Some(style) {
                    Self::apply_terminal_cell_style(&mut frame, style)?;
                    active_style = Some(style);
                }
                if !cell.wide_char_spacer {
                    write!(&mut frame, "{}", if cell.hidden { ' ' } else { cell.ch })?;
                }
            }

            queue!(
                &mut frame,
                SetAttribute(Attribute::Reset),
                SetForegroundColor(border_color),
                SetBackgroundColor(bg_color)
            )?;
            write!(&mut frame, "│")?;
        }

        // Fill remaining rows if content is shorter
        for row in cells.len()..content_height {
            queue!(&mut frame, cursor::MoveTo(term_x, term_y + 1 + row as u16))?;
            queue!(
                &mut frame,
                SetForegroundColor(border_color),
                SetBackgroundColor(bg_color)
            )?;
            write!(&mut frame, "│")?;
            queue!(&mut frame, SetForegroundColor(text_color))?;
            write!(&mut frame, "{:<width$}", "", width = content_width)?;
            queue!(&mut frame, SetForegroundColor(border_color))?;
            write!(&mut frame, "│")?;
        }

        // Draw bottom border
        queue!(&mut frame, cursor::MoveTo(term_x, term_y + term_height - 1))?;
        queue!(
            &mut frame,
            SetForegroundColor(border_color),
            SetBackgroundColor(bg_color)
        )?;
        write!(&mut frame, "{}", glyphs.corner_bl)?;
        for _ in 1..(term_width - 1) {
            write!(&mut frame, "─")?;
        }
        write!(&mut frame, "{}", glyphs.corner_br)?;

        queue!(&mut frame, ResetColor)?;

        // Position cursor inside the terminal
        let show_cursor = should_show_floating_terminal_cursor(
            editor.floating_terminal.has_selection(),
            editor.floating_terminal.is_searching(),
            cursor_info.shape,
        );
        if !show_cursor {
            queue!(&mut frame, cursor::Hide)?;
        } else {
            let cursor_x = term_x + 1 + cursor_info.col.min(content_width.saturating_sub(1)) as u16;
            let cursor_y =
                term_y + 1 + cursor_info.row.min(content_height.saturating_sub(1)) as u16;
            queue!(
                &mut frame,
                cursor::MoveTo(cursor_x, cursor_y),
                terminal_cursor_style(cursor_info),
                cursor::Show
            )?;
        }

        self.stdout.write_all(&frame.0)?;
        Ok(())
    }

    fn apply_terminal_cell_style(
        writer: &mut impl Write,
        style: TerminalRenderStyle,
    ) -> anyhow::Result<()> {
        queue!(
            writer,
            SetAttribute(Attribute::Reset),
            SetForegroundColor(style.fg),
            SetBackgroundColor(style.bg)
        )?;

        if style.bold {
            queue!(writer, SetAttribute(Attribute::Bold))?;
        }
        if style.dim {
            queue!(writer, SetAttribute(Attribute::Dim))?;
        }
        if style.italic {
            queue!(writer, SetAttribute(Attribute::Italic))?;
        }
        if style.underline {
            queue!(writer, SetAttribute(Attribute::Underlined))?;
        }
        if style.double_underline {
            queue!(writer, SetAttribute(Attribute::DoubleUnderlined))?;
        }
        if style.undercurl {
            queue!(writer, SetAttribute(Attribute::Undercurled))?;
        }
        if style.underdotted {
            queue!(writer, SetAttribute(Attribute::Underdotted))?;
        }
        if style.underdashed {
            queue!(writer, SetAttribute(Attribute::Underdashed))?;
        }
        if style.strikeout {
            queue!(writer, SetAttribute(Attribute::CrossedOut))?;
        }

        Ok(())
    }

    /// Render only the floating terminal overlay (for efficient updates)
    pub fn render_terminal_only(&mut self, editor: &Editor) -> anyhow::Result<()> {
        if editor.floating_terminal.is_visible() {
            self.render_floating_terminal(editor)?;
            self.stdout.flush()?;
        }
        Ok(())
    }

    /// Render the fuzzy finder floating window
    fn render_finder(&mut self, editor: &Editor) -> anyhow::Result<()> {
        let t_start = Instant::now();
        use crate::finder::FuzzyFinder;

        let preview_enabled =
            editor.finder.preview_enabled && editor.finder.mode_supports_preview();
        let win = crate::finder::FloatingWindow::centered_with_preview(
            editor.term_width,
            editor.term_height,
            preview_enabled,
        );

        // Each row overwrites its content. On resize, render repaints the
        // editor behind the finder to clear any exposed edges.

        // Use theme colors for finder
        let theme = editor.theme();
        let glyphs = editor.ui_glyphs();
        let minimal = editor.settings.resolved_ui_style().is_minimal();
        // Rich mode reserves one column per result row for the selection bar.
        let bar_col = if glyphs.finder_selection_bar.is_empty() {
            0
        } else {
            1
        };
        let border_color = theme.ui.finder_border;
        let title_color = theme.ui.finder_prompt;
        let selected_bg = theme.ui.finder_selected;
        let input_bg = theme.ui.finder_bg;
        let finder_bg = theme.ui.finder_bg;
        let finder_fg = theme.ui.foreground;
        let match_color = theme.ui.finder_match;
        // Live grep's `path:line:` sits back so the code leads.
        let location_color = theme.ui.line_number;
        let mode_color = if editor.finder.is_normal_mode() {
            theme.ui.statusline_mode_normal // Use normal mode color
        } else {
            theme.ui.statusline_mode_insert // Use insert mode color
        };

        // Calculate panel widths
        // Toggling the preview changes only the internal layout.
        let (results_width, preview_width) = if preview_enabled {
            // 50/50 split for results and preview (minus borders)
            let total_inner = (win.width - 3) as usize; // -2 outer borders, -1 separator
            let results = total_inner / 2;
            let preview = total_inner.saturating_sub(results);
            (results, preview)
        } else {
            // Results takes full width when preview is off
            ((win.width - 2) as usize, 0)
        };

        // Draw top border with title
        queue!(
            self.stdout,
            cursor::MoveTo(win.x, win.y),
            SetForegroundColor(border_color),
            SetBackgroundColor(finder_bg)
        )?;
        write!(self.stdout, "{}", glyphs.corner_tl)?;
        let title = match editor.finder.mode {
            crate::finder::FinderMode::Files => " Find Files ",
            crate::finder::FinderMode::Grep => " Live Grep ",
            crate::finder::FinderMode::Buffers => " Buffers ",
            crate::finder::FinderMode::BufferLines => " Buffer Lines ",
            crate::finder::FinderMode::Diagnostics => " Diagnostics ",
            crate::finder::FinderMode::Harpoon => " Harpoon ",
            crate::finder::FinderMode::Marks => " Marks ",
            crate::finder::FinderMode::GitChanges => " Git Changes ",
            crate::finder::FinderMode::Terminals => " Terminals ",
            crate::finder::FinderMode::Keymaps => " Key Maps ",
        };
        // Rich mode prefixes an icon inside the border title; centering must
        // count chars (columns), not bytes — the icon glyph is multi-byte.
        let title = if glyphs.finder_title_icon.is_empty() {
            title.to_string()
        } else {
            format!(" {}{}", glyphs.finder_title_icon, &title[1..])
        };
        let title_cols = title.chars().count();

        if preview_enabled {
            // Title centered over results panel
            let title_start = (results_width.saturating_sub(title_cols)) / 2;
            for i in 1..=results_width {
                if i == title_start + 1 {
                    queue!(self.stdout, SetForegroundColor(title_color))?;
                    write!(self.stdout, "{}", title)?;
                    queue!(self.stdout, SetForegroundColor(border_color))?;
                } else if i > title_start && i <= title_start + title_cols {
                    // Skip - already printed title
                } else {
                    write!(self.stdout, "\u{2500}")?; // ─
                }
            }
            // Separator junction
            write!(self.stdout, "\u{252c}")?; // ┬

            // Preview header with filename (rich prefixes the file's devicon)
            let preview_title = if let Some(item) = editor.finder.selected_item() {
                // Control characters in the name draw as blanks, like the
                // editor does.
                let filename: String = item
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Preview")
                    .chars()
                    .map(|ch| if ch.is_control() { ' ' } else { ch })
                    .collect();
                if minimal {
                    format!(" {} ", filename)
                } else {
                    let chip = item
                        .icon
                        .unwrap_or_else(|| FuzzyFinder::get_file_icon(&item.path));
                    format!(
                        " {} {} ",
                        crate::ui_glyphs::devicon_for_chip(chip),
                        filename
                    )
                }
            } else {
                " Preview ".to_string()
            };
            // Center by width, so a wide name can't push the corner out.
            let preview_title_cols =
                text_display_width(&preview_title, editor.settings.editor.tab_width);
            let preview_title_start = (preview_width.saturating_sub(preview_title_cols)) / 2;
            for i in 0..preview_width {
                if i == preview_title_start {
                    queue!(self.stdout, SetForegroundColor(title_color))?;
                    write!(self.stdout, "{}", preview_title)?;
                    queue!(self.stdout, SetForegroundColor(border_color))?;
                } else if i > preview_title_start && i < preview_title_start + preview_title_cols {
                    // Skip - already printed title
                } else {
                    write!(self.stdout, "\u{2500}")?; // ─
                }
            }
        } else {
            let title_start = (win.width as usize - title_cols) / 2;
            for i in 1..(win.width - 1) {
                if i as usize == title_start {
                    queue!(self.stdout, SetForegroundColor(title_color))?;
                    write!(self.stdout, "{}", title)?;
                    queue!(self.stdout, SetForegroundColor(border_color))?;
                } else if i as usize >= title_start && (i as usize) < title_start + title_cols {
                    // Skip - already printed title
                } else {
                    write!(self.stdout, "\u{2500}")?; // ─
                }
            }
        }
        write!(self.stdout, "{}", glyphs.corner_tr)?;

        // Layout: top border, items list, separator, input line, bottom border
        // Height calculation: total height - 4 (top border, separator, input, bottom border)
        let list_height = (win.height - 4) as usize;
        let total_items = editor.finder.filtered.len();
        let scroll_offset = editor.finder.scroll_offset;

        // Calculate scroll indicator
        let show_scroll_indicator = total_items > list_height;
        let scroll_indicator_color = Color::DarkGrey;

        // Draw items with scrolling (starts at row 1, after top border)
        // Telescope-style: best matches at BOTTOM (closest to input)
        let visible_count = list_height.min(total_items.saturating_sub(scroll_offset));
        let first_item_row = list_height - visible_count; // Empty rows above items

        for row in 0..list_height {
            let y = win.y + 1 + row as u16;
            queue!(
                self.stdout,
                cursor::MoveTo(win.x, y),
                SetForegroundColor(border_color),
                SetBackgroundColor(finder_bg)
            )?;
            write!(self.stdout, "\u{2502}")?; // │

            // Reverse display: row 0 = least relevant, bottom row = best match
            let list_idx = if row >= first_item_row {
                // Map row to item index (reversed)
                scroll_offset + (list_height - 1 - row)
            } else {
                usize::MAX // Empty row marker
            };

            if list_idx < total_items {
                let item_idx = editor.finder.filtered[list_idx];
                let item = &editor.finder.items[item_idx];
                let is_selected = list_idx == editor.finder.selected;

                if is_selected {
                    queue!(self.stdout, SetBackgroundColor(selected_bg))?;
                }

                // Selection accent bar column (rich only; reserved on every
                // item row so columns stay aligned)
                if bar_col == 1 {
                    if is_selected {
                        queue!(self.stdout, SetForegroundColor(title_color))?;
                        write!(self.stdout, "{}", glyphs.finder_selection_bar)?;
                    } else {
                        write!(self.stdout, " ")?;
                    }
                }

                // File type indicator: two-char chip (minimal) or devicon (rich),
                // both 3 columns wide and tinted by the shared chip color table
                let icon = item
                    .icon
                    .unwrap_or_else(|| FuzzyFinder::get_file_icon(&item.path));
                let icon_color = crate::ui_glyphs::file_chip_color(icon);
                queue!(self.stdout, SetForegroundColor(icon_color))?;
                if minimal {
                    write!(self.stdout, "{} ", icon)?;
                } else {
                    write!(
                        self.stdout,
                        "{}  ",
                        crate::ui_glyphs::devicon_for_chip(icon)
                    )?;
                }

                // Leave space for the icon cell and scroll indicator if needed
                let icon_width = 3; // icon cell
                let base_width = if show_scroll_indicator {
                    results_width.saturating_sub(2) // -1 for scroll indicator, -1 for spacing
                } else {
                    results_width.saturating_sub(1) // -1 for spacing
                };
                let max_len = base_width.saturating_sub(icon_width + bar_col);

                // Reset foreground color for text
                if is_selected {
                    queue!(self.stdout, SetForegroundColor(finder_fg))?;
                } else {
                    queue!(
                        self.stdout,
                        SetForegroundColor(finder_fg),
                        SetBackgroundColor(finder_bg)
                    )?;
                }

                if editor.finder.mode == crate::finder::FinderMode::Grep {
                    // Laid out now that the width is known, so the path gives
                    // way before the match does.
                    let path = editor.finder.grep_row_path(item);
                    let cells = crate::finder::row::grep_row(
                        &path,
                        item.line.unwrap_or(0),
                        &item.display,
                        &item.match_indices,
                        max_len,
                    );
                    let colored = cells.into_iter().map(|(ch, kind)| {
                        let color = match kind {
                            crate::finder::row::GrepCell::Location => location_color,
                            crate::finder::row::GrepCell::Text => finder_fg,
                            crate::finder::row::GrepCell::Match => match_color,
                        };
                        (ch, color)
                    });
                    self.write_finder_row(colored, max_len)?;
                } else {
                    // Diagnostics color their "[E]"-style severity prefix.
                    let severity = if editor.finder.mode == crate::finder::FinderMode::Diagnostics {
                        finder_severity_color(&item.display)
                    } else {
                        None
                    };
                    let colored =
                        item.display
                            .chars()
                            .enumerate()
                            .map(|(idx, ch)| match severity {
                                Some(color) if idx < 3 => (ch, color),
                                _ if item.match_indices.contains(&idx) => (ch, match_color),
                                _ => (ch, finder_fg),
                            });
                    self.write_finder_row(colored, max_len)?;
                }

                // Print the spacing column that was reserved
                write!(self.stdout, " ")?;

                // Reset after selected item
                if is_selected {
                    queue!(
                        self.stdout,
                        SetForegroundColor(finder_fg),
                        SetBackgroundColor(finder_bg)
                    )?;
                }
            } else {
                // Empty row - set finder background (batched padding)
                queue!(self.stdout, SetBackgroundColor(finder_bg))?;
                let pad_len = if show_scroll_indicator {
                    results_width.saturating_sub(1) // -1 for scroll indicator
                } else {
                    results_width
                };
                if pad_len > 0 {
                    write!(self.stdout, "{}", " ".repeat(pad_len))?;
                }
            }

            // Draw scroll indicator for results panel
            if show_scroll_indicator {
                // Calculate which part of the scrollbar to highlight
                let scroll_bar_pos = if total_items > 0 {
                    (row * total_items) / list_height
                } else {
                    0
                };
                let selected_in_range = scroll_bar_pos <= editor.finder.selected
                    && editor.finder.selected < scroll_bar_pos + (total_items / list_height).max(1);

                if selected_in_range
                    || (row == 0 && scroll_offset == 0)
                    || (row == list_height - 1 && scroll_offset + list_height >= total_items)
                {
                    queue!(self.stdout, SetForegroundColor(title_color))?;
                    write!(self.stdout, "\u{2588}")?; // █ (full block for thumb)
                } else if scroll_offset > 0 || scroll_offset + list_height < total_items {
                    queue!(self.stdout, SetForegroundColor(scroll_indicator_color))?;
                    write!(self.stdout, "\u{2591}")?; // ░ (light shade for track)
                } else {
                    write!(self.stdout, " ")?;
                }
            }

            // Draw separator and preview panel if enabled
            if preview_enabled {
                queue!(
                    self.stdout,
                    SetForegroundColor(border_color),
                    SetBackgroundColor(finder_bg)
                )?;
                write!(self.stdout, "\u{2502}")?; // │ vertical separator

                // Render preview content for this row
                self.render_finder_preview_row(editor, row, list_height, preview_width)?;
            }

            queue!(
                self.stdout,
                SetForegroundColor(border_color),
                SetBackgroundColor(finder_bg)
            )?;
            write!(self.stdout, "\u{2502}")?; // │ right border
        }

        // Draw separator above input. Live grep rows can shorten their path,
        // so the selected row's full path goes on this line, above the query.
        let sep_y = win.y + 1 + list_height as u16;
        queue!(
            self.stdout,
            cursor::MoveTo(win.x, sep_y),
            SetForegroundColor(border_color)
        )?;
        write!(self.stdout, "\u{251c}")?; // ├
        let selected_path = match editor.finder.selected_item() {
            Some(item) if editor.finder.mode == crate::finder::FinderMode::Grep => {
                let label = format!(
                    "{}:{}",
                    editor.finder.grep_row_path(item),
                    item.line.unwrap_or(0)
                );
                // "─ " before it, then " " and at least one "─" after.
                crate::finder::row::cut_left(&label, results_width.saturating_sub(4))
            }
            _ => String::new(),
        };
        let mut dashes = results_width;
        if !selected_path.is_empty() {
            let label_width = crate::finder::row::text_width(&selected_path);
            write!(self.stdout, "\u{2500} ")?; // ─
            self.write_finder_row(
                selected_path.chars().map(|ch| (ch, title_color)),
                label_width,
            )?;
            queue!(self.stdout, SetForegroundColor(border_color))?;
            write!(self.stdout, " ")?;
            dashes = results_width.saturating_sub(label_width + 3);
        }
        write!(self.stdout, "{}", "\u{2500}".repeat(dashes))?; // ─
        if preview_enabled {
            write!(self.stdout, "\u{2534}")?; // ┴ (junction with preview separator)
            write!(self.stdout, "{}", "\u{2500}".repeat(preview_width))?;
        }
        write!(self.stdout, "\u{2524}")?; // ┤

        // Draw input line (above bottom border)
        let input_y = sep_y + 1;
        queue!(
            self.stdout,
            cursor::MoveTo(win.x, input_y),
            SetForegroundColor(border_color),
            SetBackgroundColor(finder_bg)
        )?;
        write!(self.stdout, "\u{2502}")?; // │
        queue!(self.stdout, SetBackgroundColor(input_bg))?;

        // Mode indicator
        let mode_str = if editor.finder.is_normal_mode() {
            "N"
        } else {
            "I"
        };
        queue!(self.stdout, SetForegroundColor(mode_color))?;
        write!(self.stdout, "[{}]", mode_str)?;
        queue!(self.stdout, SetForegroundColor(finder_fg))?;
        write!(self.stdout, "{}", glyphs.finder_prompt)?;

        // Query text; both prompt variants occupy 3 columns after "[N]"/"[I]"
        let prefix_len = 6; // "[N] > " or "[N] <icon> "
        let query_display: String = editor
            .finder
            .query
            .chars()
            .take((win.width - prefix_len as u16 - 3) as usize)
            .collect();
        write!(self.stdout, "{}", query_display)?;

        // Pad to fill line (terminal cursor will be positioned separately)
        let used = prefix_len + query_display.len();
        for _ in used..(win.width - 2) as usize {
            write!(self.stdout, " ")?;
        }
        queue!(
            self.stdout,
            SetForegroundColor(border_color),
            SetBackgroundColor(finder_bg)
        )?;
        write!(self.stdout, "\u{2502}")?; // │

        // Draw bottom border with count indicator
        let status = format!(" {} ", editor.finder.status_text());
        queue!(
            self.stdout,
            cursor::MoveTo(win.x, win.y + win.height - 1),
            SetForegroundColor(border_color)
        )?;
        write!(self.stdout, "{}", glyphs.corner_bl)?;

        if preview_enabled {
            // Status centered over results panel, preview indicator shown
            let status_start = (results_width.saturating_sub(status.len())) / 2;
            for i in 0..results_width {
                if i == status_start {
                    queue!(self.stdout, SetForegroundColor(theme.ui.line_number))?;
                    write!(self.stdout, "{}", status)?;
                    queue!(self.stdout, SetForegroundColor(border_color))?;
                } else if i > status_start && i < status_start + status.len() {
                    // Skip - already printed status
                } else {
                    write!(self.stdout, "\u{2500}")?; // ─
                }
            }
            // The column under the results/preview separator.
            write!(self.stdout, "\u{2500}")?; // ─
            // Preview toggle hint
            let hint = " Ctrl+t: toggle ";
            let hint_start = (preview_width.saturating_sub(hint.len())) / 2;
            for i in 0..preview_width {
                if i == hint_start {
                    queue!(self.stdout, SetForegroundColor(Color::DarkGrey))?;
                    write!(self.stdout, "{}", hint)?;
                    queue!(self.stdout, SetForegroundColor(border_color))?;
                } else if i > hint_start && i < hint_start + hint.len() {
                    // Skip - already printed hint
                } else {
                    write!(self.stdout, "\u{2500}")?; // ─
                }
            }
        } else {
            let status_start = (win.width as usize - status.len()) / 2;
            for i in 1..(win.width - 1) {
                if i as usize == status_start {
                    queue!(self.stdout, SetForegroundColor(theme.ui.line_number))?;
                    write!(self.stdout, "{}", status)?;
                    queue!(self.stdout, SetForegroundColor(border_color))?;
                } else if i as usize >= status_start && (i as usize) < status_start + status.len() {
                    // Skip - already printed status
                } else {
                    write!(self.stdout, "\u{2500}")?; // ─
                }
            }
        }
        write!(self.stdout, "{}", glyphs.corner_br)?;

        queue!(
            self.stdout,
            SetForegroundColor(finder_fg),
            SetBackgroundColor(finder_bg)
        )?;

        // Flush all queued commands at once to prevent flicker
        self.stdout.flush()?;

        log_finder_profile(&format!(
            "render_finder: {:?} items={} preview={}",
            t_start.elapsed(),
            editor.finder.filtered.len(),
            preview_enabled
        ));

        Ok(())
    }

    /// Draw `cells` in exactly `width` columns: cut at the right edge by
    /// display width, so a wide character that doesn't fit becomes padding,
    /// then padded with blanks. Control characters draw as blanks, like the
    /// editor does. Only the foreground changes; the caller sets the
    /// background.
    fn write_finder_row(
        &mut self,
        cells: impl IntoIterator<Item = (char, Color)>,
        width: usize,
    ) -> io::Result<()> {
        let mut used = 0;
        let mut span = String::new();
        let mut span_color = None;
        for (ch, color) in cells {
            let ch_width = crate::finder::row::cell_width(ch);
            if used + ch_width > width {
                break;
            }
            if span_color != Some(color) {
                if let Some(previous) = span_color {
                    queue!(self.stdout, SetForegroundColor(previous))?;
                    write!(self.stdout, "{span}")?;
                    span.clear();
                }
                span_color = Some(color);
            }
            span.push(if ch.is_control() { ' ' } else { ch });
            used += ch_width;
        }
        if let Some(color) = span_color {
            queue!(self.stdout, SetForegroundColor(color))?;
            write!(self.stdout, "{span}")?;
        }
        write!(self.stdout, "{}", " ".repeat(width - used))
    }

    /// Render a single row of the preview panel
    fn render_finder_preview_row(
        &mut self,
        editor: &Editor,
        row: usize,
        list_height: usize,
        preview_width: usize,
    ) -> anyhow::Result<()> {
        let theme = editor.theme();
        let finder_bg = theme.ui.finder_bg;
        let finder_fg = theme.ui.foreground;
        let line_num_color = theme.ui.line_number;
        let search_match_bg = theme.ui.search_match_bg;
        let search_match_fg = theme.ui.search_match_fg;

        queue!(
            self.stdout,
            SetBackgroundColor(finder_bg),
            SetForegroundColor(finder_fg)
        )?;

        // Get preview content
        let preview_content = &editor.finder.preview_content;
        let preview_scroll = editor.finder.preview_scroll;
        let preview_line_offset = editor.finder.preview_line_offset;

        if preview_content.is_empty() {
            // No preview available
            if row == list_height / 2 {
                let msg = "No preview";
                let padding = (preview_width.saturating_sub(msg.len())) / 2;
                queue!(self.stdout, SetForegroundColor(Color::DarkGrey))?;
                for _ in 0..padding {
                    write!(self.stdout, " ")?;
                }
                write!(self.stdout, "{}", msg)?;
                for _ in 0..(preview_width.saturating_sub(padding + msg.len())) {
                    write!(self.stdout, " ")?;
                }
            } else {
                for _ in 0..preview_width {
                    write!(self.stdout, " ")?;
                }
            }
            return Ok(());
        }

        let line_idx = preview_scroll + row;

        if line_idx < preview_content.len() {
            let line = &preview_content[line_idx];

            // Line number and separator. At least 4 columns, more when the
            // window is deep in a big file, so long numbers can't push the
            // border out.
            let line_num_width = (preview_line_offset + preview_content.len())
                .to_string()
                .len()
                .max(4);
            queue!(self.stdout, SetForegroundColor(line_num_color))?;
            write!(
                self.stdout,
                "{:>width$}\u{2502}",
                preview_line_offset + line_idx + 1,
                width = line_num_width
            )?;

            // Draw file text the way the editor does: tabs as spaces, control
            // characters as blanks, wide characters as two columns, so the
            // line stays inside the pane.
            let tab_width = editor.settings.editor.tab_width;
            let content_width = preview_width.saturating_sub(line_num_width + 1);
            let visible = take_display_width(line, 0, content_width, tab_width);

            // Get syntax highlights if available
            let highlights = self.get_preview_highlights(editor, line_idx);
            let grep_match_ranges = if editor.finder.mode == crate::finder::FinderMode::Grep
                && editor.finder.query.len() >= 2
            {
                finder_preview_match_ranges(line, &editor.finder.query, visible.chars().count())
            } else {
                Vec::new()
            };

            queue!(
                self.stdout,
                SetBackgroundColor(finder_bg),
                SetForegroundColor(finder_fg)
            )?;

            let mut used_width = 0;
            if highlights.is_empty() && grep_match_ranges.is_empty() {
                // No highlighting, just render the text
                for ch in visible.chars() {
                    used_width += write_editor_char(&mut self.stdout, ch, tab_width)?;
                }
            } else {
                // Render with syntax highlighting, with grep matches overlaid.
                let mut highlight_idx = 0;
                let mut current_fg: Option<Color> = Some(finder_fg);
                let mut current_bg: Option<Color> = Some(finder_bg);
                for (col, ch) in visible.chars().enumerate() {
                    let syntax_color =
                        Self::get_syntax_color_at(&highlights, col, &mut highlight_idx);
                    let is_grep_match = grep_match_ranges
                        .iter()
                        .any(|(start, end)| col >= *start && col < *end);

                    let (desired_bg, desired_fg) = if is_grep_match {
                        (search_match_bg, search_match_fg)
                    } else {
                        (finder_bg, syntax_color.unwrap_or(finder_fg))
                    };

                    if Some(desired_bg) != current_bg {
                        queue!(self.stdout, SetBackgroundColor(desired_bg))?;
                        current_bg = Some(desired_bg);
                    }
                    if Some(desired_fg) != current_fg {
                        queue!(self.stdout, SetForegroundColor(desired_fg))?;
                        current_fg = Some(desired_fg);
                    }
                    used_width += write_editor_char(&mut self.stdout, ch, tab_width)?;
                }
            }

            // Pad remaining space
            queue!(
                self.stdout,
                SetBackgroundColor(finder_bg),
                SetForegroundColor(finder_fg)
            )?;
            for _ in used_width..content_width {
                write!(self.stdout, " ")?;
            }
        } else {
            // Beyond content - empty row
            for _ in 0..preview_width {
                write!(self.stdout, " ")?;
            }
        }

        queue!(
            self.stdout,
            SetForegroundColor(finder_fg),
            SetBackgroundColor(finder_bg)
        )?;
        Ok(())
    }

    /// Get syntax highlights for a preview line
    fn get_preview_highlights(&self, editor: &Editor, line_idx: usize) -> Vec<HighlightSpan> {
        // Use the preview syntax manager from editor if available
        editor.preview_syntax.get_line_highlights(line_idx)
    }

    /// Get the syntax color at a given column position
    fn get_syntax_color_at(
        highlights: &[HighlightSpan],
        col: usize,
        hint_idx: &mut usize,
    ) -> Option<Color> {
        Self::get_syntax_style_at(highlights, col, hint_idx).map(|style| style.fg)
    }

    /// Get the syntax style at a given column position
    fn get_syntax_style_at(
        highlights: &[HighlightSpan],
        col: usize,
        hint_idx: &mut usize,
    ) -> Option<SyntaxStyle> {
        // Start searching from hint_idx for efficiency
        while *hint_idx < highlights.len() {
            let span = &highlights[*hint_idx];
            if col < span.start_col {
                // Not yet at this span
                return None;
            } else if col < span.end_col {
                // Inside this span
                return Some(span.style);
            } else {
                // Past this span, try next
                *hint_idx += 1;
            }
        }
        None
    }

    /// Read an event (blocking for the next event)
    /// Returns EditorEvent for key presses and focus changes
    pub fn read_event(&self) -> anyhow::Result<Option<EditorEvent>> {
        match event::read()? {
            // Unlike unix, windows reports a Release event for every keystroke;
            // without this every key press would run this twice
            Event::Key(key_event) if key_event.kind == KeyEventKind::Release => Ok(None),
            Event::Key(key_event) => Ok(Some(EditorEvent::Key(key_event))),
            Event::Paste(text) => Ok(Some(EditorEvent::Paste(text))),
            Event::Mouse(mouse_event) => Ok(Some(EditorEvent::Mouse(mouse_event))),
            Event::FocusGained => Ok(Some(EditorEvent::FocusGained)),
            Event::Resize(cols, rows) => Ok(Some(EditorEvent::Resize(cols, rows))),
            _ => Ok(None),
        }
    }

    /// Read a key event (blocking for the next event)
    /// Deprecated: prefer read_event() for autoread support
    pub fn read_key(&self) -> anyhow::Result<Option<KeyEvent>> {
        match event::read()? {
            // Filter release here as well, so we do not double-fire every keystroke
            Event::Key(key_event) if key_event.kind != KeyEventKind::Release => Ok(Some(key_event)),
            _ => Ok(None),
        }
    }

    /// Check if a key is available (non-blocking)
    #[allow(dead_code)]
    pub fn poll_key(&self, timeout: std::time::Duration) -> anyhow::Result<bool> {
        let Some(probe) = self.hangup_probe.as_ref() else {
            return Ok(event::poll(timeout)?);
        };
        // Once the tty hangs up, crossterm's read loop spins forever instead
        // of returning, so it is only asked once the tty is known to be alive.
        probe.check(std::time::Duration::ZERO)?;
        if !probe.usable() {
            return Ok(event::poll(timeout)?);
        }
        if event::poll(std::time::Duration::ZERO)? {
            return Ok(true);
        }
        if timeout.is_zero() {
            return Ok(false);
        }
        probe.check(timeout)?;
        Ok(event::poll(std::time::Duration::ZERO)?)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if !self.owns_tty {
            return;
        }
        let _ = self.leave_editor_screen();
    }
}

/// Handle key input for the references picker
fn handle_references_picker_key(editor: &mut Editor, key: KeyEvent) {
    match (key.modifiers, key.code) {
        // Close picker
        (KeyModifiers::NONE, KeyCode::Esc) | (KeyModifiers::CONTROL, KeyCode::Char('[')) => {
            editor.hide_references_picker();
        }

        // Navigate up
        (KeyModifiers::NONE, KeyCode::Up) | (KeyModifiers::NONE, KeyCode::Char('k')) => {
            if let Some(ref mut picker) = editor.references_picker {
                picker.move_up();
            }
        }

        // Navigate down
        (KeyModifiers::NONE, KeyCode::Down) | (KeyModifiers::NONE, KeyCode::Char('j')) => {
            if let Some(ref mut picker) = editor.references_picker {
                picker.move_down();
            }
        }

        // Select and jump
        (KeyModifiers::NONE, KeyCode::Enter) => {
            if let Some(picker) = editor.references_picker.take() {
                if let Some(loc) = picker.items.get(picker.selected) {
                    if let Some(path) = crate::lsp::uri_to_path(&loc.uri) {
                        editor.jump_to_lsp_location(path, loc.line, loc.col);
                    }
                }
            }
        }

        _ => {}
    }
}

/// Handle key input for the code actions picker
fn handle_code_actions_picker_key(editor: &mut Editor, key: KeyEvent) {
    match (key.modifiers, key.code) {
        // Close picker
        (KeyModifiers::NONE, KeyCode::Esc) | (KeyModifiers::CONTROL, KeyCode::Char('[')) => {
            editor.hide_code_actions_picker();
        }

        // Navigate up
        (KeyModifiers::NONE, KeyCode::Up) | (KeyModifiers::NONE, KeyCode::Char('k')) => {
            if let Some(ref mut picker) = editor.code_actions_picker {
                picker.move_up();
            }
        }

        // Navigate down
        (KeyModifiers::NONE, KeyCode::Down) | (KeyModifiers::NONE, KeyCode::Char('j')) => {
            if let Some(ref mut picker) = editor.code_actions_picker {
                picker.move_down();
            }
        }

        // Apply selected action
        (KeyModifiers::NONE, KeyCode::Enter) => {
            if let Some(msg) = editor.apply_selected_code_action() {
                editor.set_status(msg);
            }
        }

        // 1-9 apply the action with that number
        (KeyModifiers::NONE, KeyCode::Char(digit @ '1'..='9')) => {
            let index = digit as usize - '1' as usize;
            let exists = editor
                .code_actions_picker
                .as_ref()
                .is_some_and(|picker| index < picker.items.len());
            if exists {
                if let Some(picker) = editor.code_actions_picker.as_mut() {
                    picker.selected = index;
                }
                if let Some(msg) = editor.apply_selected_code_action() {
                    editor.set_status(msg);
                }
            }
        }

        _ => {}
    }
}

/// Preview the theme under the theme picker's selection.
fn preview_selected_theme(editor: &mut Editor) {
    let name = editor
        .theme_picker
        .as_ref()
        .and_then(|picker| picker.selected_name())
        .map(str::to_string);
    if let Some(name) = name {
        editor.preview_theme(&name);
    }
}

/// Handle key input for the theme picker. It has the finder's two input
/// modes and opens in Normal mode, where j/k move; in Insert mode every
/// printable key goes into the filter.
fn handle_theme_picker_key(editor: &mut Editor, key: KeyEvent) {
    let Some(picker) = editor.theme_picker.as_mut() else {
        return;
    };
    let is_normal_mode = picker.is_normal_mode();

    match (key.modifiers, key.code) {
        // Esc: Insert mode goes back to Normal mode, Normal mode cancels
        (KeyModifiers::NONE, KeyCode::Esc) | (KeyModifiers::CONTROL, KeyCode::Char('[')) => {
            if is_normal_mode {
                editor.close_theme_picker(false); // Cancel
            } else {
                picker.enter_normal_mode();
            }
        }

        // Navigate up (both modes). The list is drawn top to bottom.
        (KeyModifiers::NONE, KeyCode::Up)
        | (KeyModifiers::CONTROL, KeyCode::Char('k'))
        | (KeyModifiers::CONTROL, KeyCode::Char('p')) => {
            picker.move_up();
            preview_selected_theme(editor);
        }
        (KeyModifiers::NONE, KeyCode::Char('k')) if is_normal_mode => {
            picker.move_up();
            preview_selected_theme(editor);
        }

        // Navigate down (both modes)
        (KeyModifiers::NONE, KeyCode::Down)
        | (KeyModifiers::CONTROL, KeyCode::Char('j'))
        | (KeyModifiers::CONTROL, KeyCode::Char('n')) => {
            picker.move_down();
            preview_selected_theme(editor);
        }
        (KeyModifiers::NONE, KeyCode::Char('j')) if is_normal_mode => {
            picker.move_down();
            preview_selected_theme(editor);
        }

        // Normal mode: g / G jump to the first / last theme
        (KeyModifiers::NONE, KeyCode::Char('g')) if is_normal_mode => {
            picker.select_first();
            preview_selected_theme(editor);
        }
        (KeyModifiers::NONE | KeyModifiers::SHIFT, KeyCode::Char('G')) if is_normal_mode => {
            picker.select_last();
            preview_selected_theme(editor);
        }

        // Normal mode: i or / start filtering without typing anything
        (KeyModifiers::NONE, KeyCode::Char('i') | KeyCode::Char('/')) if is_normal_mode => {
            picker.enter_insert_mode();
        }

        // Select theme (Enter)
        (KeyModifiers::NONE, KeyCode::Enter) => {
            if picker.filtered.is_empty() {
                // No matches, don't close
                return;
            }
            if let Some(name) = picker.selected_name() {
                let name = name.to_string();
                editor.set_theme(&name);
                // Save theme to config
                match crate::config::save_theme(&name) {
                    Ok(()) => editor.set_status(format!("Theme set to '{}' (saved)", name)),
                    Err(e) => {
                        editor.set_warning(format!("Theme set to '{}' (save failed: {})", name, e))
                    }
                }
            }
            editor.close_theme_picker(true); // Confirm
        }

        // Backspace - delete character from query (both modes)
        (KeyModifiers::NONE, KeyCode::Backspace) => {
            picker.delete_char();
            // Preview first matching theme
            preview_selected_theme(editor);
        }

        // Type character - add to query. In Normal mode this also switches
        // to Insert mode, as in the finder.
        (KeyModifiers::NONE, KeyCode::Char(c)) | (KeyModifiers::SHIFT, KeyCode::Char(c)) => {
            picker.add_char(c);
            // Preview first matching theme
            preview_selected_theme(editor);
        }

        _ => {}
    }
}

fn handle_markdown_preview_key(editor: &mut Editor, key: KeyEvent) {
    let visible_rows = Terminal::markdown_preview_visible_rows(editor).max(1);
    let half_page = (visible_rows / 2).max(1) as isize;

    match (key.modifiers, key.code) {
        (KeyModifiers::NONE, KeyCode::Esc)
        | (KeyModifiers::NONE, KeyCode::Char('q'))
        | (KeyModifiers::CONTROL, KeyCode::Char('[')) => editor.close_markdown_preview(),
        (KeyModifiers::NONE, KeyCode::Char('j')) | (KeyModifiers::NONE, KeyCode::Down) => {
            editor.scroll_markdown_preview(1, visible_rows)
        }
        (KeyModifiers::NONE, KeyCode::Char('k')) | (KeyModifiers::NONE, KeyCode::Up) => {
            editor.scroll_markdown_preview(-1, visible_rows)
        }
        (KeyModifiers::CONTROL, KeyCode::Char('d')) => {
            editor.scroll_markdown_preview(half_page, visible_rows)
        }
        (KeyModifiers::CONTROL, KeyCode::Char('u')) => {
            editor.scroll_markdown_preview(-half_page, visible_rows)
        }
        (KeyModifiers::NONE, KeyCode::Char('g')) => editor.jump_markdown_preview_to_top(),
        (KeyModifiers::SHIFT, KeyCode::Char('G')) | (KeyModifiers::NONE, KeyCode::Char('G')) => {
            editor.jump_markdown_preview_to_bottom(visible_rows)
        }
        _ => {}
    }
}

#[derive(Debug, Clone, Copy)]
struct CursorRowDamageCandidate {
    mode: Mode,
    old_line: usize,
    old_viewport_offset: usize,
    old_h_offset: usize,
    old_active_pane: usize,
    old_buffer_idx: usize,
    pane_y: usize,
    pane_height: usize,
    relative_numbers: bool,
}

impl CursorRowDamageCandidate {
    fn capture(editor: &Editor, key: KeyEvent) -> Option<Self> {
        if Self::can_capture_normal_move(editor, key) || Self::can_capture_insert_move(editor, key)
        {
            Self::from_editor(editor)
        } else {
            None
        }
    }

    fn can_capture_normal_move(editor: &Editor, key: KeyEvent) -> bool {
        matches!(
            (key.modifiers, key.code),
            (KeyModifiers::NONE, KeyCode::Char('j' | 'k'))
        ) && Self::can_capture_normal_state(editor, key)
    }

    fn can_capture_normal_state(editor: &Editor, key: KeyEvent) -> bool {
        editor.mode == Mode::Normal
            && !editor.pending_insert_normal_once
            && !editor.input_state.has_pending_sequence()
            && editor.input_state.count.is_none()
            && editor.input_state.selected_register.is_none()
            && !editor.macros.is_recording()
            && editor.leader_sequence.is_none()
            && editor.leader_pending_action.is_none()
            && editor.pending_expression_register.is_none()
            && editor.labeled_jump.is_none()
            && editor.keymap.get_normal_mapping(key).is_none()
            && !Terminal::has_partial_render_blocking_ui(editor)
    }

    fn can_capture_insert_move(editor: &Editor, key: KeyEvent) -> bool {
        matches!(
            (key.modifiers, key.code),
            (KeyModifiers::NONE, KeyCode::Up | KeyCode::Down)
        ) && editor.mode == Mode::Insert
            && !editor.pending_insert_register
            && !editor.pending_insert_normal_once
            && !editor.macros.is_recording()
            && editor.pending_expression_register.is_none()
            && editor.keymap.remap_insert(key) == key
            && !Terminal::has_partial_render_blocking_ui(editor)
    }

    fn from_editor(editor: &Editor) -> Option<Self> {
        let active_pane = editor.active_pane_idx();
        let pane = &editor.panes()[active_pane];
        Some(Self {
            mode: editor.mode,
            old_line: editor.cursor.line,
            old_viewport_offset: editor.viewport_offset,
            old_h_offset: editor.h_offset,
            old_active_pane: active_pane,
            old_buffer_idx: pane.buffer_idx,
            pane_y: pane.rect.y as usize,
            pane_height: pane.rect.height as usize,
            relative_numbers: editor.settings.editor.line_numbers
                && editor.settings.editor.relative_numbers,
        })
    }

    fn apply(self, editor: &mut Editor) {
        if editor.mode != self.mode
            || editor.active_pane_idx() != self.old_active_pane
            || editor.panes()[editor.active_pane_idx()].buffer_idx != self.old_buffer_idx
            || editor.viewport_offset != self.old_viewport_offset
            || editor.h_offset != self.old_h_offset
            || editor.cursor.line == self.old_line
            || editor.cursor.line.abs_diff(self.old_line) != 1
            || Terminal::has_partial_render_blocking_ui(editor)
        {
            return;
        }

        let Some(old_row) = self.screen_row_for_line(self.old_line) else {
            return;
        };
        let Some(new_row) = self.screen_row_for_line(editor.cursor.line) else {
            return;
        };

        let mut rows = if self.relative_numbers {
            (self.pane_y..self.pane_y + self.pane_height).collect::<Vec<_>>()
        } else {
            let mut rows = vec![old_row, new_row];
            rows.sort_unstable();
            rows.dedup();
            rows
        };

        if !Terminal::can_partial_render_editor_rows(editor, &rows) {
            return;
        }

        editor.render_damage.clear_after_full_render();
        for row in rows.drain(..) {
            editor.render_damage.mark_editor_row(row);
        }
        editor.render_damage.mark_statusline();
    }

    fn screen_row_for_line(&self, line: usize) -> Option<usize> {
        if line < self.old_viewport_offset {
            return None;
        }
        let row = self.pane_y + line - self.old_viewport_offset;
        (row < self.pane_y + self.pane_height).then_some(row)
    }
}

#[derive(Debug, Clone, Copy)]
struct CursorSameRowDamageCandidate {
    old_line: usize,
    old_col: usize,
    old_viewport_offset: usize,
    old_h_offset: usize,
    old_active_pane: usize,
    old_buffer_idx: usize,
    pane_y: usize,
    pane_height: usize,
}

impl CursorSameRowDamageCandidate {
    fn capture(editor: &Editor, key: KeyEvent) -> Option<Self> {
        if !Self::is_same_row_normal_move_key(key)
            || !CursorRowDamageCandidate::can_capture_normal_state(editor, key)
        {
            return None;
        }

        let active_pane = editor.active_pane_idx();
        let pane = &editor.panes()[active_pane];
        Some(Self {
            old_line: editor.cursor.line,
            old_col: editor.cursor.col,
            old_viewport_offset: editor.viewport_offset,
            old_h_offset: editor.h_offset,
            old_active_pane: active_pane,
            old_buffer_idx: pane.buffer_idx,
            pane_y: pane.rect.y as usize,
            pane_height: pane.rect.height as usize,
        })
    }

    fn is_same_row_normal_move_key(key: KeyEvent) -> bool {
        match (key.modifiers, key.code) {
            (KeyModifiers::NONE, KeyCode::Char('h' | 'l' | '0' | 'w' | 'b' | 'e')) => true,
            (KeyModifiers::SHIFT, KeyCode::Char('W' | 'B' | 'E')) => true,
            (modifiers, KeyCode::Char('^' | '$')) => {
                !modifiers.contains(KeyModifiers::CONTROL) && !modifiers.contains(KeyModifiers::ALT)
            }
            _ => false,
        }
    }

    fn apply(self, editor: &mut Editor) {
        if editor.mode != Mode::Normal
            || editor.active_pane_idx() != self.old_active_pane
            || editor.panes()[editor.active_pane_idx()].buffer_idx != self.old_buffer_idx
            || editor.viewport_offset != self.old_viewport_offset
            || editor.h_offset != self.old_h_offset
            || editor.cursor.line != self.old_line
            || editor.cursor.col == self.old_col
            || Terminal::has_partial_render_blocking_ui(editor)
        {
            return;
        }

        let Some(row) = self.screen_row_for_line(self.old_line) else {
            return;
        };
        let rows = vec![row];

        if !Terminal::can_partial_render_editor_rows(editor, &rows) {
            return;
        }

        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_editor_row(row);
        editor.render_damage.mark_statusline();
    }

    fn screen_row_for_line(&self, line: usize) -> Option<usize> {
        if line < self.old_viewport_offset {
            return None;
        }
        let row = self.pane_y + line - self.old_viewport_offset;
        (row < self.pane_y + self.pane_height).then_some(row)
    }
}

#[derive(Debug, Clone, Copy)]
struct ContentRowDamageCandidate {
    old_line: usize,
    old_line_count: usize,
    old_viewport_offset: usize,
    old_h_offset: usize,
    old_active_pane: usize,
    old_buffer_idx: usize,
    pane_y: usize,
    pane_height: usize,
}

impl ContentRowDamageCandidate {
    fn capture(editor: &Editor, key: KeyEvent) -> Option<Self> {
        if editor.mode != Mode::Insert
            || editor.pending_insert_register
            || editor.pending_insert_normal_once
            || editor.macros.is_recording()
            || editor.keymap.remap_insert(key) != key
            || Terminal::has_partial_render_blocking_ui(editor)
            || !Self::is_simple_same_line_insert_row_change(editor, key)
        {
            return None;
        }

        let active_pane = editor.active_pane_idx();
        let pane = &editor.panes()[active_pane];
        Some(Self {
            old_line: editor.cursor.line,
            old_line_count: editor.buffer().len_lines(),
            old_viewport_offset: editor.viewport_offset,
            old_h_offset: editor.h_offset,
            old_active_pane: active_pane,
            old_buffer_idx: pane.buffer_idx,
            pane_y: pane.rect.y as usize,
            pane_height: pane.rect.height as usize,
        })
    }

    fn is_simple_same_line_insert_row_change(editor: &Editor, key: KeyEvent) -> bool {
        Self::is_simple_same_line_edit(editor, key)
            || Self::is_simple_same_line_cursor_move(editor, key)
    }

    fn is_simple_same_line_edit(editor: &Editor, key: KeyEvent) -> bool {
        match (key.modifiers, key.code) {
            (modifiers, KeyCode::Char(ch))
                if !modifiers.contains(KeyModifiers::CONTROL)
                    && !modifiers.contains(KeyModifiers::ALT)
                    && !ch.is_control() =>
            {
                !Self::auto_pair_char_can_edit_more_than_one_char(editor, ch)
            }
            (KeyModifiers::NONE, KeyCode::Backspace) => {
                editor.cursor.col > 0 && !Self::backspace_can_edit_auto_pair(editor)
            }
            _ => false,
        }
    }

    fn is_simple_same_line_cursor_move(editor: &Editor, key: KeyEvent) -> bool {
        match (key.modifiers, key.code) {
            (KeyModifiers::NONE, KeyCode::Left) => editor.cursor.col > 0,
            (KeyModifiers::NONE, KeyCode::Right) => {
                editor.cursor.col < editor.buffer().line_len(editor.cursor.line)
            }
            _ => false,
        }
    }

    fn auto_pair_char_can_edit_more_than_one_char(editor: &Editor, ch: char) -> bool {
        editor.settings.editor.auto_pairs
            && matches!(ch, '(' | '[' | '{' | '"' | '\'' | '`' | ')' | ']' | '}')
    }

    fn backspace_can_edit_auto_pair(editor: &Editor) -> bool {
        if !editor.settings.editor.auto_pairs || editor.cursor.col == 0 {
            return false;
        }

        let line = editor.cursor.line;
        let prev_char = editor.buffer().char_at(line, editor.cursor.col - 1);
        let next_char = editor.buffer().char_at(line, editor.cursor.col);
        matches!(
            (prev_char, next_char),
            (Some('('), Some(')'))
                | (Some('['), Some(']'))
                | (Some('{'), Some('}'))
                | (Some('"'), Some('"'))
                | (Some('\''), Some('\''))
                | (Some('`'), Some('`'))
        )
    }

    fn apply(self, editor: &mut Editor) {
        if editor.mode != Mode::Insert
            || editor.active_pane_idx() != self.old_active_pane
            || editor.panes()[editor.active_pane_idx()].buffer_idx != self.old_buffer_idx
            || editor.buffer().len_lines() != self.old_line_count
            || editor.viewport_offset != self.old_viewport_offset
            || editor.h_offset != self.old_h_offset
            || editor.cursor.line != self.old_line
            || Terminal::has_partial_render_blocking_ui(editor)
        {
            return;
        }

        let Some(row) = self.screen_row_for_line(self.old_line) else {
            return;
        };
        let rows = vec![row];
        if !Terminal::can_partial_render_editor_rows(editor, &rows) {
            return;
        }

        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_editor_row(row);
        editor.render_damage.mark_statusline();
    }

    fn screen_row_for_line(&self, line: usize) -> Option<usize> {
        if line < self.old_viewport_offset {
            return None;
        }
        let row = self.pane_y + line - self.old_viewport_offset;
        (row < self.pane_y + self.pane_height).then_some(row)
    }
}

/// Status for `&` / `g&`, matching what `:s` itself reports.
fn report_repeat_substitute(editor: &mut Editor, result: Result<usize, &'static str>) {
    let message = match result {
        Err(reason) => reason.to_string(),
        Ok(0) => "Pattern not found".to_string(),
        Ok(count) => format!("{count} substitution(s)"),
    };
    editor.set_status(message);
}

/// Handle a key event and update editor state. The active pane's mirror is
/// synced afterwards whatever path the key took, because the renderer
/// draws the active window from the pane struct (see
/// `Editor::sync_active_pane_view`).
pub fn handle_key(editor: &mut Editor, key: KeyEvent) {
    let was_visual = editor.mode.is_visual();
    editor.cancel_mouse_drag();
    handle_key_inner(editor, key);
    editor.finish_mouse_selection();
    if was_visual && editor.mode == Mode::Normal {
        editor.clamp_cursor();
    }
    editor.sync_active_pane_view();
}

fn handle_key_inner(editor: &mut Editor, key: KeyEvent) {
    let cursor_row_damage = CursorRowDamageCandidate::capture(editor, key);
    let cursor_same_row_damage = CursorSameRowDamageCandidate::capture(editor, key);
    let content_row_damage = ContentRowDamageCandidate::capture(editor, key);

    // Default key-driven redraws to full-frame because most keys can affect
    // selections, decorations, overlays, or buffer text. Narrow safe paths can
    // downgrade this after handling.
    editor.render_damage.mark_full();

    // Check for floating terminal toggle (Ctrl-\) - works in any mode
    // Note: Ctrl-\ sends ASCII 28 (File Separator) on Unix terminals
    // We check for both the character and the raw control code
    let is_ctrl_backslash = match (key.modifiers, key.code) {
        (KeyModifiers::CONTROL, KeyCode::Char('\\')) => true,
        (KeyModifiers::CONTROL, KeyCode::Char('4')) => true, // Ctrl-4 = Ctrl-\ on some terminals
        (_, KeyCode::Char('\x1c')) => true,                  // ASCII 28 = File Separator (Ctrl-\)
        _ => false,
    };
    if is_ctrl_backslash {
        editor.floating_terminal.toggle();
        return;
    }

    // If floating terminal is visible, handle its keys
    if editor.floating_terminal.is_visible() {
        if editor
            .floating_terminal
            .handle_session_control_key(key, &editor.settings.terminal)
        {
            return;
        }

        // Terminal apps need Escape; Ctrl-\ is the dedicated toggle key.
        editor.floating_terminal.send_key(key);
        return;
    }

    // If Markdown preview is visible, it owns input until closed.
    if editor.markdown_preview.is_some() {
        handle_markdown_preview_key(editor, key);
        return;
    }

    if editor.pending_expression_register.is_some() {
        match (key.modifiers, key.code) {
            (KeyModifiers::NONE, KeyCode::Esc)
            | (KeyModifiers::CONTROL, KeyCode::Char('['))
            | (KeyModifiers::CONTROL, KeyCode::Char('c')) => {
                editor.cancel_expression_register();
            }
            (KeyModifiers::NONE, KeyCode::Enter) => {
                editor.submit_expression_register();
            }
            (KeyModifiers::NONE, KeyCode::Backspace) => {
                editor.pop_expression_register_char();
            }
            (_, KeyCode::Char(ch)) if !ch.is_control() => {
                editor.push_expression_register_char(ch);
            }
            _ => {}
        }
        return;
    }

    // Handle references picker if active
    if editor.references_picker.is_some() {
        handle_references_picker_key(editor, key);
        return;
    }

    // Handle code actions picker if active
    if editor.code_actions_picker.is_some() {
        handle_code_actions_picker_key(editor, key);
        return;
    }

    // Handle harpoon menu if active
    // Handle theme picker if active
    if editor.theme_picker.is_some() {
        handle_theme_picker_key(editor, key);
        return;
    }

    if editor.labeled_jump.is_some() {
        handle_labeled_jump_key(editor, key);
        return;
    }

    // Clear status message on any key (except for pending operations, command mode, search mode)
    if editor.mode != Mode::Command
        && editor.mode != Mode::Search
        && !editor.mode.is_visual()
        && editor.input_state.pending_operator.is_none()
        && editor.input_state.count.is_none()
    {
        editor.clear_status();
    }

    // Handle macro recording
    if editor.macros.is_recording() {
        // Check if 'q' is pressed in Normal mode to stop recording
        if editor.mode == Mode::Normal
            && key.code == KeyCode::Char('q')
            && key.modifiers == KeyModifiers::NONE
        {
            editor.macros.stop_recording();
            editor.set_status("Recording stopped");
            return;
        }
        // Record the key (we record before processing so all keys including motions are captured)
        editor.macros.record_key(key);
    }

    // Dot repeat: settle the previous key sequence (commit it as the last
    // change if it modified the buffer) and record this key as part of the
    // next candidate. Must read the PRE-key state, so it runs before mode
    // dispatch; overlay keys never get here because of the returns above.
    {
        let mode = editor.mode;
        let pending = editor.input_state.has_pending_sequence();
        let version = editor.buffer().version();
        editor
            .dot_repeat
            .observe(mode, pending, version, editor.current_buffer_index(), key);
    }

    // `.` replays a recorded paste as text, never as the keys it contains.
    if key == crate::dot_repeat::PASTE_KEY {
        if let Some(text) = editor.dot_repeat.next_replay_paste() {
            editor.paste_text(&text);
        }
        return;
    }

    if editor.pending_insert_normal_once && editor.mode == Mode::Normal {
        handle_normal_mode(editor, key);
        if !editor.input_state.has_pending_sequence() {
            // Ctrl-C clears the flag so the editor stays in Normal mode.
            if editor.mode == Mode::Normal && editor.pending_insert_normal_once {
                editor.finish_insert_normal_once();
            } else {
                editor.pending_insert_normal_once = false;
            }
        }
        return;
    }

    match editor.mode {
        Mode::Normal => handle_normal_mode(editor, key),
        Mode::Insert => handle_insert_mode(editor, key),
        Mode::Replace => handle_replace_mode(editor, key),
        Mode::Command => handle_command_mode(editor, key),
        Mode::Search => handle_search_mode(editor, key),
        Mode::Visual | Mode::VisualLine | Mode::VisualBlock => handle_visual_mode(editor, key),
        Mode::Finder => handle_finder_mode(editor, key),
        Mode::Explorer => handle_explorer_mode(editor, key),
        Mode::RenamePrompt => handle_rename_prompt_mode(editor, key),
    }

    if let Some(cursor_row_damage) = cursor_row_damage {
        cursor_row_damage.apply(editor);
    }
    if let Some(cursor_same_row_damage) = cursor_same_row_damage {
        cursor_same_row_damage.apply(editor);
    }
    if let Some(content_row_damage) = content_row_damage {
        content_row_damage.apply(editor);
    }
}

fn handle_labeled_jump_key(editor: &mut Editor, key: KeyEvent) {
    match (key.modifiers, key.code) {
        (KeyModifiers::NONE, KeyCode::Esc) | (KeyModifiers::CONTROL, KeyCode::Char('[')) => {
            editor.cancel_labeled_jump();
        }
        (KeyModifiers::NONE, KeyCode::Backspace) => {
            editor.pop_labeled_jump_query_char();
        }
        (modifiers, KeyCode::Char(ch))
            if !modifiers.contains(KeyModifiers::CONTROL)
                && !modifiers.contains(KeyModifiers::ALT)
                && !ch.is_control() =>
        {
            let query_len = editor
                .labeled_jump
                .as_ref()
                .map(|state| state.query.chars().count())
                .unwrap_or(0);
            if query_len >= 2 {
                editor.select_labeled_jump_label(ch);
            } else {
                editor.push_labeled_jump_query_char(ch);
            }
        }
        _ => {}
    }
}

fn handle_normal_mode(editor: &mut Editor, key: KeyEvent) {
    // Start screen shortcuts: 1-9 open a RECENT entry, h then 1-9 jumps to
    // that harpoon slot. Digits can't start a count here (the scratch is
    // empty) and h can't move left, so both keys are free; a pending leader
    // sequence keeps its own digit meaning (<leader>t1 etc.).
    if editor.dashboard_active()
        && editor.leader_sequence.is_none()
        && key.modifiers == KeyModifiers::NONE
    {
        match key.code {
            KeyCode::Char('h') => {
                editor.dashboard_harpoon_pending = true;
                return;
            }
            KeyCode::Char(c @ '1'..='9') => {
                let number = c as usize - '0' as usize;
                let harpoon = editor.dashboard_harpoon_pending;
                editor.dashboard_harpoon_pending = false;
                let opened = if harpoon {
                    editor.open_dashboard_harpoon(number)
                } else {
                    editor.open_dashboard_entry(number)
                };
                if opened {
                    return;
                }
            }
            _ => editor.dashboard_harpoon_pending = false,
        }
    } else {
        editor.dashboard_harpoon_pending = false;
    }

    // Handle leader key sequences
    if let Some(ref mut sequence) = editor.leader_sequence {
        // We're in leader mode, accumulating a sequence
        // Escape cancels leader mode
        if key.code == KeyCode::Esc {
            editor.leader_sequence = None;
            editor.leader_sequence_start = None;
            editor.leader_pending_action = None;
            editor.clear_status();
            return;
        }

        // Convert key to character and append (Ctrl chords cancel below)
        if let Some(c) = leader_sequence_char(key) {
            sequence.push(c);
            let seq = sequence.clone();

            // New key typed - reset timeout tracking (sequence changed)
            editor.leader_sequence_start = Some(Instant::now());
            editor.leader_pending_action = None;

            // Check for exact match
            let exact_match = editor.keymap.get_leader_action(&seq).cloned();
            let is_prefix = editor.keymap.is_leader_prefix(&seq);

            match (exact_match, is_prefix) {
                (Some(action), true) => {
                    // Exact match AND prefix of longer mapping
                    // Store pending action and wait for timeout or more input
                    editor.leader_pending_action = Some(action);
                    editor.set_status(format!("<leader>{} (waiting...)", seq));
                }
                (Some(action), false) => {
                    // Exact match only, no longer mappings - execute immediately
                    editor.leader_sequence = None;
                    editor.leader_sequence_start = None;
                    editor.leader_pending_action = None;
                    editor.clear_status();
                    execute_leader_action(editor, &action);
                    return;
                }
                (None, true) => {
                    // No exact match but could be prefix - wait for more input
                    editor.set_status(format!("<leader>{}", seq));
                }
                (None, false) => {
                    // No match and not a prefix - cancel leader mode
                    editor.leader_sequence = None;
                    editor.leader_sequence_start = None;
                    editor.leader_pending_action = None;
                    editor.clear_status();
                }
            }
            return;
        }

        // Non-character key in leader mode - cancel
        editor.leader_sequence = None;
        editor.leader_sequence_start = None;
        editor.leader_pending_action = None;
        editor.clear_status();
        return;
    }

    // Check if this key is the leader key
    // A pending key (`[`, `d`, `g`, ...) owns the next press, so the leader
    // must not steal it: `[<Space>` adds a blank line rather than opening a
    // leader sequence.
    if editor.keymap.has_leader_mappings() && !editor.input_state.has_pending_sequence() {
        if editor.keymap.is_leader_key(key) {
            editor.leader_sequence = Some(String::new());
            editor.leader_sequence_start = Some(Instant::now());
            editor.leader_pending_action = None;
            editor.set_status("<leader>");
            return;
        }
    }

    // Check for normal mode custom mapping first
    // But skip if we're in a partial sequence (like g; or g,) - let the input state handle it.
    // Keys that come from a mapping are not mapped again (Vim's noremap).
    if !editor.remap.replaying()
        && editor.input_state.partial_key.is_none()
        && !editor.input_state.pending_window_cmd
    {
        if let Some(mapping) = editor.keymap.get_normal_mapping(key) {
            let mapping = mapping.clone();
            execute_leader_action(editor, &mapping);
            return;
        }
    }

    let register_before_action = editor.input_state.selected_register;
    let action = editor.input_state.process_normal_key(key);

    // Vim: `0` and `^` cancel the end-of-line rule of insert-mode `<C-o>`.
    if matches!(
        action,
        KeyAction::Motion(
            crate::input::Motion::LineStart | crate::input::Motion::FirstNonBlank,
            _
        ) | KeyAction::OperatorMotion(
            _,
            crate::input::Motion::LineStart | crate::input::Motion::FirstNonBlank,
            _
        )
    ) {
        editor.forget_insert_normal_eol();
    }

    match action {
        KeyAction::Pending => {
            // Key was consumed, waiting for more input
            if editor.input_state.selected_register == Some('=') {
                editor.input_state.selected_register = None;
                editor.start_expression_register(ExpressionRegisterTarget::Normal);
            }
        }

        KeyAction::Motion(motion, count) => {
            editor.apply_motion(motion, count);
            // Clear search highlights on non-search movement (like Neovim)
            editor.clear_search_highlights();
        }

        KeyAction::PageMotion(motion, explicit_count) => {
            editor.apply_page_motion(motion, explicit_count);
            editor.clear_search_highlights();
        }

        KeyAction::OperatorMotion(op, motion, count) => {
            let register = editor
                .input_state
                .take_register()
                .or(register_before_action);
            match op {
                Operator::Delete => editor.delete_motion(motion, count, register),
                Operator::Change => editor.change_motion(motion, count, register),
                Operator::Yank => editor.yank_motion(motion, count, register),
                Operator::Indent => editor.indent_motion(motion, count),
                Operator::Dedent => editor.dedent_motion(motion, count),
                Operator::AutoIndent => editor.auto_indent_motion(motion, count),
            }
        }

        KeyAction::OperatorLine(op, count) => {
            let register = editor
                .input_state
                .take_register()
                .or(register_before_action);
            match op {
                Operator::Delete => editor.delete_line(count, register),
                Operator::Change => editor.change_line(count, register),
                Operator::Yank => editor.yank_line(count, register),
                Operator::Indent => editor.indent_line(count),
                Operator::Dedent => editor.dedent_line(count),
                Operator::AutoIndent => editor.auto_indent_line(count),
            }
        }

        KeyAction::OperatorTextObject(op, text_object, count) => {
            let register = editor
                .input_state
                .take_register()
                .or(register_before_action);
            match op {
                Operator::Delete => editor.delete_text_object(text_object, count, register),
                Operator::Change => editor.change_text_object(text_object, count, register),
                Operator::Yank => editor.yank_text_object(text_object, count, register),
                Operator::Indent => editor.indent_text_object(text_object),
                Operator::Dedent => editor.dedent_text_object(text_object),
                Operator::AutoIndent => editor.auto_indent_text_object(text_object),
            }
        }

        KeyAction::SelectTextObject(text_object) => {
            editor.select_text_object(text_object);
        }

        KeyAction::CaseMotion(case_op, motion, count) => {
            editor.case_motion(case_op, motion, count);
        }

        KeyAction::CaseLine(case_op, count) => {
            editor.case_line(case_op, count);
        }

        KeyAction::CaseTextObject(case_op, text_object) => {
            editor.case_text_object(case_op, text_object);
        }

        KeyAction::SetMark(name) => {
            editor.set_mark(name);
        }

        KeyAction::GotoMarkLine(name) => {
            editor.goto_mark_line(name);
        }

        KeyAction::GotoMarkExact(name) => {
            editor.goto_mark_exact(name);
        }

        KeyAction::ReselectVisual => {
            editor.reselect_visual();
        }

        KeyAction::GotoLastInsert => {
            if let Some((line, col)) = editor.last_insert_position {
                editor.enter_insert_mode();
                if editor.mode == Mode::Insert {
                    // Clamp with insert-mode rules: the stored column may be
                    // one past the line's last character (e.g. after `A`),
                    // which normal-mode clamping would pull back.
                    let max_line = editor.buffer().addressable_line_count().saturating_sub(1);
                    editor.cursor.line = line.min(max_line);
                    editor.cursor.col = col.min(editor.buffer().line_len(editor.cursor.line));
                    editor.scroll_to_cursor();
                }
            } else {
                editor.set_status("No previous insert position");
            }
        }

        KeyAction::StartRecordMacro(register) => {
            editor.macros.start_recording(register);
            editor.set_status(&format!("Recording @{}", register));
        }

        KeyAction::StopRecordMacro => {
            // This is normally handled at the top of handle_key, but just in case
            editor.macros.stop_recording();
            editor.set_status("Recording stopped");
        }

        KeyAction::PlayMacro(register, count) => {
            play_macro(editor, register, count);
        }

        KeyAction::ReplayLastMacro(count) => match editor.macros.last_executed() {
            Some(':') => repeat_last_ex_command(editor, count),
            Some(register) => play_macro(editor, register, count),
            None => editor.set_status("No macro recorded"),
        },

        KeyAction::RepeatLastExCommand(count) => {
            repeat_last_ex_command(editor, count);
        }

        KeyAction::ReplayLastRecordedMacro(count) => {
            if let Some(register) = editor.macros.last_recorded() {
                play_macro(editor, register, count);
            } else {
                editor.set_status("No macro recorded");
            }
        }

        KeyAction::EnterInsert(pos, count) => {
            match pos {
                InsertPosition::AtCursor => editor.enter_insert_mode(),
                InsertPosition::AfterCursor => editor.enter_insert_mode_append(),
                InsertPosition::LineStart => editor.enter_insert_mode_start(),
                InsertPosition::LineEnd => editor.enter_insert_mode_end(),
                InsertPosition::NewLineBelow => editor.open_line_below(),
                InsertPosition::NewLineAbove => editor.open_line_above(),
            }
            editor.set_insert_repeat_count(count);
        }

        KeyAction::DeleteChar(count) => {
            let register = editor
                .input_state
                .take_register()
                .or(register_before_action);
            editor.delete_chars_at(count, register);
        }

        KeyAction::DeleteCharBefore(count) => {
            let register = editor
                .input_state
                .take_register()
                .or(register_before_action);
            editor.delete_chars_before_normal(count, register);
        }

        KeyAction::SubstituteChars(count) => {
            let register = editor
                .input_state
                .take_register()
                .or(register_before_action);
            editor.substitute_chars_at(count, register);
        }

        KeyAction::PasteAfter(count) => {
            let register = editor
                .input_state
                .take_register()
                .or(register_before_action);
            editor.paste_after_count(register, count);
        }

        KeyAction::PasteBefore(count) => {
            let register = editor
                .input_state
                .take_register()
                .or(register_before_action);
            editor.paste_before_count(register, count);
        }

        KeyAction::PasteAfterMove(count) => {
            let register = editor
                .input_state
                .take_register()
                .or(register_before_action);
            editor.paste_after_move_count(register, count);
        }

        KeyAction::PasteBeforeMove(count) => {
            let register = editor
                .input_state
                .take_register()
                .or(register_before_action);
            editor.paste_before_move_count(register, count);
        }

        KeyAction::Undo => {
            editor.undo();
        }

        KeyAction::Redo => {
            editor.redo();
        }

        KeyAction::ReplaceChar(c, count) => {
            editor.replace_chars(c, count);
        }

        KeyAction::ToggleCaseChars(count) => {
            editor.toggle_case_chars(count);
        }

        KeyAction::JoinLines(count) => {
            editor.join_lines_count(count);
        }

        // Both run an Ex command underneath (`:&&`, `:%s//~/&`), which `.`
        // never repeats in Vim, so keep them out of the dot-repeat change.
        KeyAction::RepeatSubstitute(count) => {
            let result = editor.repeat_substitute(count);
            report_repeat_substitute(editor, result);
            editor.dot_repeat.abandon_candidate();
        }

        KeyAction::RepeatSubstituteAll => {
            let result = editor.repeat_substitute_all();
            report_repeat_substitute(editor, result);
            editor.dot_repeat.abandon_candidate();
        }

        KeyAction::JoinLinesNoSpace(count) => {
            editor.join_lines_no_space_count(count);
        }

        KeyAction::ScrollCenter(count, first_non_blank) => {
            editor.prepare_scroll_target(count, first_non_blank);
            editor.scroll_cursor_center();
        }

        KeyAction::ScrollTop(count, first_non_blank) => {
            editor.prepare_scroll_target(count, first_non_blank);
            editor.scroll_cursor_top();
        }

        KeyAction::ScrollBottom(count, first_non_blank) => {
            editor.prepare_scroll_target(count, first_non_blank);
            editor.scroll_cursor_bottom();
        }

        KeyAction::ScrollColumns(delta) => {
            editor.scroll_columns(delta);
        }

        KeyAction::ScrollHalfScreenColumns(count) => {
            editor.scroll_half_screen_columns(count);
        }

        KeyAction::ScrollCursorToScreenStart => {
            editor.scroll_cursor_to_screen_start();
        }

        KeyAction::ScrollCursorToScreenEnd => {
            editor.scroll_cursor_to_screen_end();
        }

        KeyAction::ScrollLineDown(count) => {
            editor.scroll_pane_viewport(editor.active_pane_idx(), count as isize);
        }

        KeyAction::AddToNumber(delta) => {
            editor.add_to_number_at_cursor(delta);
        }

        KeyAction::ForceQuit => {
            execute_command(editor, Command::ForceQuit);
        }

        KeyAction::AlternateBuffer => {
            editor.switch_to_alternate_buffer();
        }

        KeyAction::Suspend => {
            editor.pending_suspend = true;
        }

        KeyAction::ShowFileInfo => {
            editor.show_file_info();
        }

        KeyAction::ShowCursorPositionInfo => {
            editor.show_cursor_position_info();
        }

        KeyAction::ScrollLineUp(count) => {
            let delta = -(count.min(isize::MAX as usize) as isize);
            editor.scroll_pane_viewport(editor.active_pane_idx(), delta);
        }

        KeyAction::RepeatLastChange(count) => {
            repeat_last_change(editor, count);
        }

        KeyAction::EnterCommand => {
            editor.enter_command_mode();
        }

        KeyAction::EnterSearchForward => {
            editor.enter_search_forward();
        }

        KeyAction::EnterSearchBackward => {
            editor.enter_search_backward();
        }

        KeyAction::SearchNext(count) => {
            editor.search_next(count);
        }

        KeyAction::SearchPrev(count) => {
            editor.search_prev(count);
        }

        KeyAction::SearchWordForward => {
            editor.search_word_forward();
        }

        KeyAction::SearchWordBackward => {
            editor.search_word_backward();
        }

        KeyAction::SearchWordForwardAnywhere => {
            editor.search_word_forward_anywhere();
        }

        KeyAction::SearchWordBackwardAnywhere => {
            editor.search_word_backward_anywhere();
        }

        KeyAction::BlankLinesAbove(count) => {
            editor.add_blank_lines(count, true);
        }

        KeyAction::BlankLinesBelow(count) => {
            editor.add_blank_lines(count, false);
        }

        KeyAction::PasteAfterAdjustIndent(count) => {
            let register = editor
                .input_state
                .take_register()
                .or(register_before_action);
            editor.paste_with_adjusted_indent(register, count, true);
        }

        KeyAction::PasteBeforeAdjustIndent(count) => {
            let register = editor
                .input_state
                .take_register()
                .or(register_before_action);
            editor.paste_with_adjusted_indent(register, count, false);
        }

        KeyAction::BufferPrev(count) => {
            for _ in 0..count.max(1) {
                editor.prev_buffer();
            }
        }

        KeyAction::BufferNext(count) => {
            for _ in 0..count.max(1) {
                editor.next_buffer();
            }
        }

        KeyAction::BufferFirst(Some(count)) | KeyAction::BufferLast(Some(count)) => {
            if !count
                .checked_sub(1)
                .is_some_and(|idx| editor.switch_to_buffer(idx))
            {
                editor.set_error(format!("E86: Buffer {count} does not exist"));
            }
        }

        KeyAction::BufferFirst(None) => editor.first_buffer(),

        KeyAction::BufferLast(None) => editor.last_buffer(),

        KeyAction::SearchSelectNext(count) => {
            editor.search_select_next(count);
        }

        KeyAction::SearchSelectPrev(count) => {
            editor.search_select_prev(count);
        }

        KeyAction::EnterVisual => {
            editor.enter_visual_mode();
        }

        KeyAction::EnterVisualLine => {
            editor.enter_visual_line_mode();
        }

        KeyAction::EnterVisualBlock => {
            editor.enter_visual_block_mode();
        }

        KeyAction::EnterReplace(count) => {
            editor.enter_replace_mode(count);
        }

        KeyAction::Interrupt { show_exit_hint } => {
            // After i_CTRL-O, Vim's Ctrl-C also drops the return to Insert
            // (restart_edit) and skips the quit guidance.
            let from_insert = std::mem::take(&mut editor.pending_insert_normal_once);
            if show_exit_hint && !from_insert {
                editor.set_status(if editor.has_any_unsaved_changes() {
                    "Type  :qa!  and press <Enter> to abandon all changes and exit Nevi"
                } else {
                    "Type  :qa  and press <Enter> to exit Nevi"
                });
            } else {
                editor.clear_status();
            }
        }

        KeyAction::Save => execute_command(editor, Command::Write(None)),

        KeyAction::WriteQuitIfModified => {
            execute_command(editor, Command::WriteQuitIfModified);
        }

        // Window/pane operations
        KeyAction::WindowSplitVertical => {
            if let Err(e) = editor.vsplit(None) {
                editor.set_error(format!("Couldn't split the window: {}", e));
            }
        }

        KeyAction::WindowSplitHorizontal => {
            if let Err(e) = editor.hsplit(None) {
                editor.set_error(format!("Couldn't split the window: {}", e));
            }
        }

        KeyAction::WindowClose => {
            if editor.panes().len() == 1 && editor.has_pending_saves() {
                editor.set_status("Save still pending; wait or use :q! to discard");
            } else if !editor.close_pane() {
                // Last pane - quit the editor
                editor.should_quit = true;
            }
        }

        KeyAction::WindowCloseKeepLast => {
            if !editor.close_pane() {
                editor.set_error("E444: Cannot close last window");
            }
        }

        KeyAction::WindowCloseOthers => {
            editor.close_other_panes();
        }

        KeyAction::WindowNew => editor.new_window(),

        KeyAction::WindowNext => {
            editor.next_pane();
        }

        KeyAction::WindowPrev => {
            editor.prev_pane();
        }

        KeyAction::WindowLastAccessed => editor.last_accessed_pane(),

        KeyAction::WindowTopLeft => editor.switch_to_pane(0),

        KeyAction::WindowBottomRight => editor.switch_to_pane(editor.pane_count() - 1),

        KeyAction::WindowLeft => {
            editor.move_to_pane_direction(PaneDirection::Left);
        }

        KeyAction::WindowRight => {
            editor.move_to_pane_direction(PaneDirection::Right);
        }

        KeyAction::WindowUp => {
            editor.move_to_pane_direction(PaneDirection::Up);
        }

        KeyAction::WindowDown => {
            editor.move_to_pane_direction(PaneDirection::Down);
        }

        KeyAction::WindowEqualize => {
            editor.equalize_windows();
        }

        KeyAction::WindowRotateDownRight => {
            editor.rotate_windows_down_right();
        }

        KeyAction::WindowRotateUpLeft => {
            editor.rotate_windows_up_left();
        }

        KeyAction::WindowExchangeNext => {
            editor.exchange_window_with_next();
        }

        KeyAction::WindowMoveFarLeft => {
            editor.move_window_far_left();
        }

        KeyAction::WindowMoveFarRight => {
            editor.move_window_far_right();
        }

        KeyAction::WindowMoveTop => {
            editor.move_window_top();
        }

        KeyAction::WindowMoveBottom => {
            editor.move_window_bottom();
        }

        KeyAction::WindowIncreaseHeight => {
            editor.increase_window_height();
        }

        KeyAction::WindowDecreaseHeight => {
            editor.decrease_window_height();
        }

        KeyAction::WindowIncreaseWidth => {
            editor.increase_window_width();
        }

        KeyAction::WindowDecreaseWidth => {
            editor.decrease_window_width();
        }

        KeyAction::WindowMaximizeHeight => {
            editor.maximize_window_height();
        }

        KeyAction::WindowMaximizeWidth => {
            editor.maximize_window_width();
        }

        KeyAction::GotoDefinition => {
            editor.pending_lsp_action = Some(crate::editor::LspAction::GotoDefinition);
        }

        KeyAction::GotoDeclaration => {
            editor.pending_lsp_action = Some(crate::editor::LspAction::GotoDeclaration);
        }

        KeyAction::GotoImplementation => {
            editor.pending_lsp_action = Some(crate::editor::LspAction::GotoImplementation);
        }

        KeyAction::GotoFile => match editor.open_file_under_cursor() {
            Ok(path) => editor.set_status(format!("Opened {}", path.display())),
            Err(err) => editor.set_status(err),
        },

        KeyAction::OpenUrl => match editor.open_url_under_cursor() {
            Ok(url) => editor.set_status(format!("Opened {}", url)),
            Err(err) => editor.set_status(err),
        },

        KeyAction::Hover => {
            editor.pending_lsp_action = Some(crate::editor::LspAction::Hover);
        }

        KeyAction::FindReferences => {
            editor.pending_lsp_action = Some(crate::editor::LspAction::FindReferences);
        }

        KeyAction::CodeActions => {
            editor.pending_lsp_action = Some(crate::editor::LspAction::CodeActions);
        }

        KeyAction::RenameSymbol => {
            // The prompt opens once the server answers prepareRename
            editor.pending_lsp_action = Some(crate::editor::LspAction::PrepareRename);
        }

        KeyAction::JumpBack(count) => {
            if !editor.jump_back(count) {
                editor.set_status("Already at oldest position");
            }
        }

        KeyAction::JumpForward(count) => {
            if !editor.jump_forward(count) {
                editor.set_status("Already at newest position");
            }
        }

        KeyAction::JumpToPreviousPosition => {
            if !editor.jump_to_previous_position_line() {
                editor.set_status("No previous jump position");
            }
        }

        KeyAction::JumpToPreviousPositionExact => {
            if !editor.jump_to_previous_position_exact() {
                editor.set_status("No previous jump position");
            }
        }

        KeyAction::JumpToLastChange => {
            if !editor.jump_to_last_change_line() {
                editor.set_status("No last change position");
            }
        }

        KeyAction::JumpToLastChangeExact => {
            if !editor.jump_to_last_change_exact() {
                editor.set_status("No last change position");
            }
        }

        KeyAction::JumpToLastInsert => {
            if !editor.jump_to_last_insert_line() {
                editor.set_status("No previous insert position");
            }
        }

        KeyAction::JumpToLastInsertExact => {
            if !editor.jump_to_last_insert_exact() {
                editor.set_status("No previous insert position");
            }
        }

        KeyAction::JumpToSpecialMark(mark, exact) => {
            if !editor.jump_to_special_mark(mark, exact) {
                editor.set_status("Mark not set");
            }
        }

        KeyAction::ChangeListOlder => {
            if !editor.change_list_older() {
                editor.set_status("Already at oldest change");
            }
        }

        KeyAction::ChangeListNewer => {
            if !editor.change_list_newer() {
                editor.set_status("Already at newest change");
            }
        }

        KeyAction::NextDiagnostic
        | KeyAction::PrevDiagnostic
        | KeyAction::FirstDiagnostic
        | KeyAction::LastDiagnostic => {
            let moved = match action {
                KeyAction::NextDiagnostic => editor.goto_next_diagnostic(),
                KeyAction::PrevDiagnostic => editor.goto_prev_diagnostic(),
                KeyAction::FirstDiagnostic => editor.goto_first_diagnostic(),
                _ => editor.goto_last_diagnostic(),
            };
            if moved {
                // Show the diagnostic message in status
                if let Some(diag) = editor.diagnostic_at_cursor() {
                    let prefix = match diag.severity {
                        DiagnosticSeverity::Error => "Error",
                        DiagnosticSeverity::Warning => "Warning",
                        DiagnosticSeverity::Information => "Info",
                        DiagnosticSeverity::Hint => "Hint",
                    };
                    editor.set_status(format!("{}: {}", prefix, diag.message));
                }
            } else if editor.current_diagnostics().is_empty() {
                editor.set_status("No diagnostics");
            } else {
                // Only `[D` and `]D` get here: `[d` and `]d` wrap.
                editor.set_status("No more valid diagnostics to move to");
            }
        }

        KeyAction::ShowDiagnosticFloat => {
            // Toggle diagnostic floating popup
            if editor.show_diagnostic_float {
                editor.show_diagnostic_float = false;
            } else {
                let diagnostics = editor.diagnostics_for_line(editor.cursor.line);
                if !diagnostics.is_empty() {
                    editor.show_diagnostic_float = true;
                } else {
                    editor.set_status("No diagnostics on this line");
                }
            }
        }

        KeyAction::DeleteSurround(surround_char) => {
            editor.delete_surrounding(surround_char);
        }

        KeyAction::ChangeSurround(old_char, new_char) => {
            editor.change_surrounding(old_char, new_char);
        }

        KeyAction::AddSurround(text_object, surround_char) => {
            editor.add_surrounding(text_object, surround_char);
        }

        KeyAction::AddSurroundMotion(motion, count, surround_char) => {
            editor.add_surrounding_motion(motion, count, surround_char);
        }

        KeyAction::AddSurroundLine(surround_char) => {
            editor.add_surrounding_line(surround_char);
        }

        KeyAction::ToggleCommentLine => {
            editor.toggle_comment_line();
        }

        KeyAction::ToggleCommentMotion(motion, count) => {
            // Calculate the line range based on the motion
            let start_line = editor.cursor.line;
            let (end_line, _) = crate::input::apply_motion(
                editor.buffer(),
                motion,
                editor.cursor.line,
                editor.cursor.col,
                count,
                editor.text_rows(),
            )
            .unwrap_or((start_line, 0));

            let (first, last) = if start_line <= end_line {
                (start_line, end_line)
            } else {
                (end_line, start_line)
            };

            editor.toggle_comment_lines(first, last);
        }

        KeyAction::ToggleCommentVisual => {
            let (start_line, _, end_line, _) = editor.get_visual_range();
            let (first, last) = if start_line <= end_line {
                (start_line, end_line)
            } else {
                (end_line, start_line)
            };
            editor.toggle_comment_lines(first, last);
            editor.enter_normal_mode();
        }

        KeyAction::HarpoonAdd => {
            if let Some(path) = editor.buffer().path.clone() {
                let msg = editor.harpoon.add_file(&path);
                editor.set_status(msg);
            } else {
                editor.set_warning("Cannot add unsaved buffer to harpoon");
            }
        }

        KeyAction::HarpoonMenu => {
            editor.open_finder_harpoon();
        }

        KeyAction::HarpoonJump(slot) => {
            if let Some(path) = editor.harpoon.get_slot(slot).cloned() {
                if let Err(e) = editor.open_file(path) {
                    editor.set_error(format!("Couldn't open the file: {}", e));
                }
            } else {
                editor.set_status(format!("Harpoon slot {} is empty", slot));
            }
        }

        KeyAction::HarpoonNext => {
            if let Some(path) = editor.harpoon.next().cloned() {
                if let Err(e) = editor.open_file(path) {
                    editor.set_error(format!("Couldn't open the file: {}", e));
                }
            } else {
                editor.set_status("Harpoon is empty");
            }
        }

        KeyAction::HarpoonPrev => {
            if let Some(path) = editor.harpoon.prev().cloned() {
                if let Err(e) = editor.open_file(path) {
                    editor.set_error(format!("Couldn't open the file: {}", e));
                }
            } else {
                editor.set_status("Harpoon is empty");
            }
        }

        // Copilot actions - these are handled by the main event loop
        // They set flags that main.rs picks up
        KeyAction::CopilotAccept => {
            // Signal to main loop to accept Copilot completion
            editor.pending_copilot_action = Some(crate::editor::CopilotAction::Auth);
            // Note: Actual accept is handled in main.rs with access to CopilotManager
        }
        KeyAction::CopilotNextCompletion => {
            // Signal to main loop to cycle next
        }
        KeyAction::CopilotPrevCompletion => {
            // Signal to main loop to cycle prev
        }
        KeyAction::CopilotDismiss => {
            // Signal to main loop to dismiss
        }

        KeyAction::Unknown => {
            // Unknown key, ignore
        }
    }
}

fn completion_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn completion_word_suffix_len(editor: &Editor) -> usize {
    let Some(line) = editor.buffer().line(editor.cursor.line) else {
        return 0;
    };
    let chars: Vec<char> = line.chars().collect();
    let mut col = editor.cursor.col;
    let mut len = 0;
    while col < chars.len() && completion_word_char(chars[col]) {
        len += 1;
        col += 1;
    }
    len
}

fn replace_completion_text(editor: &mut Editor, trigger_col: usize, text: &str) {
    let chars_after_cursor = completion_word_suffix_len(editor);
    for _ in 0..chars_after_cursor {
        editor.delete_char_at();
    }

    let chars_before_cursor = editor.cursor.col.saturating_sub(trigger_col);
    for _ in 0..chars_before_cursor {
        editor.delete_char_before();
    }

    for ch in text.chars() {
        editor.insert_char(ch);
    }
}

fn handle_insert_mode(editor: &mut Editor, key: KeyEvent) {
    let buffer_version_before = editor.buffer().version();
    let had_visible_search_matches = !editor.search_matches.is_empty();

    // Vim inserts the key after <C-v> without mapping, so take it before remap.
    if editor.pending_insert_literal {
        editor.pending_insert_literal = false;
        if let Some(ch) = command_literal_char(key) {
            editor.insert_char(ch);
        }
        return;
    }

    // Apply custom keymap remapping for insert mode
    let key = editor.keymap.remap_insert(key);

    if editor.pending_insert_register {
        editor.pending_insert_register = false;
        if let Some(register) = argument_char(key) {
            if register == '=' {
                editor.start_expression_register(ExpressionRegisterTarget::Insert);
            } else {
                editor.insert_register_text(register);
            }
        }
        return;
    }

    // If completion popup is active, handle completion keys first
    if editor.completion.active {
        match (key.modifiers, key.code) {
            // Navigate completion
            (KeyModifiers::NONE, KeyCode::Up) | (KeyModifiers::CONTROL, KeyCode::Char('p')) => {
                editor.completion.select_prev();
                return;
            }
            (KeyModifiers::NONE, KeyCode::Down) | (KeyModifiers::CONTROL, KeyCode::Char('n')) => {
                editor.completion.select_next();
                return;
            }
            // Accept completion (Ctrl+y is Vim's accept while the popup is up)
            (KeyModifiers::NONE, KeyCode::Enter)
            | (KeyModifiers::NONE, KeyCode::Tab)
            | (KeyModifiers::CONTROL, KeyCode::Char('y')) => {
                // Get completion info before modifying state
                let completion_info = editor.completion.selected_item().cloned();

                if let Some(item) = completion_info {
                    // Record frecency usage
                    editor.record_completion_use(&item.label);

                    let text =
                        if let Some(inserted_text) = editor.apply_completion_item_edits(&item) {
                            inserted_text
                        } else {
                            let text = item
                                .insert_text
                                .as_deref()
                                .unwrap_or(&item.label)
                                .to_string();
                            replace_completion_text(editor, editor.completion.trigger_col, &text);
                            text
                        };

                    // Auto-brackets: add () for functions/methods and position cursor inside
                    let needs_brackets = matches!(
                        item.kind,
                        CompletionKind::Function
                            | CompletionKind::Method
                            | CompletionKind::Constructor
                    );
                    // Only add brackets if the text doesn't already end with ()
                    if needs_brackets && !text.ends_with("()") && !text.ends_with('(') {
                        editor.insert_char('(');
                        editor.insert_char(')');
                        // Move cursor back inside the parentheses
                        if editor.cursor.col > 0 {
                            editor.cursor.col -= 1;
                        }
                    }
                }
                editor.completion.hide();
                return;
            }
            // Cancel completion (Ctrl+e is Vim's close-popup while it is up)
            (KeyModifiers::NONE, KeyCode::Esc) | (KeyModifiers::CONTROL, KeyCode::Char('e')) => {
                editor.completion.hide();
                return;
            }
            // Backspace - let it fall through, filter will be updated after
            (KeyModifiers::NONE, KeyCode::Backspace) => {
                // Continue to normal handling below
            }
            // Word-ending characters - hide completion and continue
            (_, KeyCode::Char(c))
                if matches!(c, ' ' | ';' | '(' | ')' | '{' | '}' | '[' | ']' | ',' | ':') =>
            {
                editor.completion.hide();
                // Continue to normal handling below
            }
            // Regular word character - let it fall through, filter will be updated after
            (_, KeyCode::Char(c)) if !c.is_control() => {
                // Continue to normal handling below
            }
            // Any other key hides completion and continues normal handling
            _ => {
                editor.completion.hide();
            }
        }
    }

    // Handle Copilot keybindings when ghost text is visible
    if editor.copilot_ghost.is_some() {
        match (key.modifiers, key.code) {
            // Accept Copilot completion with Ctrl+L
            (KeyModifiers::CONTROL, KeyCode::Char('l')) => {
                // Signal to main loop to accept completion
                editor.pending_copilot_action = Some(crate::editor::CopilotAction::Accept);
                return;
            }
            // Cycle to next completion with Alt+]
            (KeyModifiers::ALT, KeyCode::Char(']')) => {
                editor.pending_copilot_action = Some(crate::editor::CopilotAction::CycleNext);
                return;
            }
            // Cycle to previous completion with Alt+[
            (KeyModifiers::ALT, KeyCode::Char('[')) => {
                editor.pending_copilot_action = Some(crate::editor::CopilotAction::CyclePrev);
                return;
            }
            // Dismiss on Esc (will fall through to enter normal mode below)
            (KeyModifiers::NONE, KeyCode::Esc) => {
                editor.copilot_ghost = None;
                editor.pending_copilot_action = Some(crate::editor::CopilotAction::Dismiss);
                // Continue to enter normal mode below
            }
            // Movement keys dismiss ghost text
            (KeyModifiers::NONE, KeyCode::Left)
            | (KeyModifiers::NONE, KeyCode::Right)
            | (KeyModifiers::NONE, KeyCode::Up)
            | (KeyModifiers::NONE, KeyCode::Down)
            | (KeyModifiers::NONE, KeyCode::Home)
            | (KeyModifiers::NONE, KeyCode::End)
            | (KeyModifiers::NONE, KeyCode::PageUp)
            | (KeyModifiers::NONE, KeyCode::PageDown) => {
                editor.copilot_ghost = None;
                editor.pending_copilot_action = Some(crate::editor::CopilotAction::Dismiss);
                // Continue to handle the movement
            }
            // Word characters and other typing - let ghost text persist
            // Stale detection in main.rs will dismiss if cursor moves before trigger
            _ => {
                // Don't dismiss - ghost text stays visible while typing continues
                // The main loop's stale detection handles invalidation
            }
        }
    }

    // Track if completion was active before processing key
    let completion_was_active = editor.completion.active;

    match (key.modifiers, key.code) {
        // Exit insert mode
        (KeyModifiers::NONE, KeyCode::Esc) => {
            editor.enter_normal_mode();
        }

        // Also allow Ctrl-[ as escape (like vim)
        (KeyModifiers::CONTROL, KeyCode::Char('[')) => {
            editor.enter_normal_mode();
        }

        // Delete word before cursor (Ctrl+w)
        (KeyModifiers::CONTROL, KeyCode::Char('w')) => {
            editor.delete_word_before();
        }

        // Delete to start of line (Ctrl+u)
        (KeyModifiers::CONTROL, KeyCode::Char('u')) => {
            editor.delete_to_line_start();
        }

        // Increase indentation of current line (Ctrl+t)
        (KeyModifiers::CONTROL, KeyCode::Char('t')) => {
            editor.indent_current_line_in_insert_mode();
        }

        // Decrease indentation of current line (Ctrl+d)
        (KeyModifiers::CONTROL, KeyCode::Char('d')) => {
            editor.dedent_current_line_in_insert_mode();
        }

        // Insert previously inserted text (Ctrl+a)
        (KeyModifiers::CONTROL, KeyCode::Char('a')) => {
            editor.insert_last_inserted_text();
        }

        // Insert the contents of a register (Ctrl+r {register})
        (KeyModifiers::CONTROL, KeyCode::Char('r')) => {
            editor.pending_insert_register = true;
        }

        // Insert the next key literally (Ctrl+v, or Vim's Ctrl+q alias).
        // Digit/unicode entry (<C-v>123, <C-v>u1f600) is not supported, same
        // as the command-line <C-v>.
        (KeyModifiers::CONTROL, KeyCode::Char('v'))
        | (KeyModifiers::CONTROL, KeyCode::Char('q')) => {
            editor.pending_insert_literal = true;
        }

        // Copy the character under the cursor's screen column from the line
        // below / above (Ctrl+e / Ctrl+y). Vim's redo buffer keeps the copied
        // character rather than the key, so `.` re-inserts the same text; a
        // press that copied nothing leaves no trace in the change.
        (KeyModifiers::CONTROL, KeyCode::Char('e'))
        | (KeyModifiers::CONTROL, KeyCode::Char('y')) => {
            let above = key.code == KeyCode::Char('y');
            let replay: Vec<KeyEvent> = editor
                .insert_char_from_adjacent_line(above)
                .map(|ch| {
                    vec![
                        KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL),
                        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                    ]
                })
                .unwrap_or_default();
            editor.dot_repeat.replace_last_key(&replay);
        }

        // Execute one normal-mode command, then return to insert mode (Ctrl+o)
        (KeyModifiers::CONTROL, KeyCode::Char('o')) => {
            // Ends this insert as a change of its own, so `.` redoes it as
            // if <Esc> had been typed (Vim's redo buffer gets ESC here too).
            editor
                .dot_repeat
                .replace_last_key(&[KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)]);
            editor.enter_insert_normal_once();
        }

        // Backspace
        (KeyModifiers::NONE, KeyCode::Backspace) => {
            // Auto-pairs: delete matching pair if cursor is between them
            if editor.settings.editor.auto_pairs {
                let col = editor.cursor.col;
                let line = editor.cursor.line;
                if col > 0 {
                    let prev_char = editor.buffer().char_at(line, col - 1);
                    let next_char = editor.buffer().char_at(line, col);
                    if let (Some(prev), Some(next)) = (prev_char, next_char) {
                        let is_matching_pair = matches!(
                            (prev, next),
                            ('(', ')')
                                | ('[', ']')
                                | ('{', '}')
                                | ('"', '"')
                                | ('\'', '\'')
                                | ('`', '`')
                        );
                        if is_matching_pair {
                            // Delete both characters
                            editor.delete_char_before(); // Delete opening
                            editor.delete_char_at_in_current_group(); // Delete closing (now at cursor)
                            return;
                        }
                    }
                }
            }
            editor.delete_char_before();
        }

        // Delete
        (KeyModifiers::NONE, KeyCode::Delete) => {
            editor.delete_char_under_insert_cursor();
        }

        // Enter
        (KeyModifiers::NONE, KeyCode::Enter) => {
            editor.insert_char('\n');
        }

        // Tab
        (KeyModifiers::NONE, KeyCode::Tab) => {
            // Insert spaces based on the buffer's effective tab width
            for _ in 0..editor.get_effective_tab_width() {
                editor.insert_char(' ');
            }
        }

        // Regular character. SHIFT and AltGr (reported as CONTROL|ALT on some
        // terminals) still type their character, but a bare CONTROL chord is a
        // command key: unhandled ones must not fall through and type the raw
        // letter (Vim treats unmapped insert-mode ctrl keys as no-ops).
        (mods, KeyCode::Char(c))
            if !c.is_control()
                && (!mods.contains(KeyModifiers::CONTROL) || mods.contains(KeyModifiers::ALT)) =>
        {
            if editor.settings.editor.auto_pairs {
                // Auto-pairs: skip over closing pair if next char is the same
                let next_char = editor
                    .buffer()
                    .char_at(editor.cursor.line, editor.cursor.col);
                let is_closing = matches!(c, ')' | ']' | '}' | '"' | '\'' | '`');
                if is_closing && next_char == Some(c) {
                    // Skip over the closing character
                    editor.cursor.col += 1;
                    return;
                }

                // Auto-pairs: insert matching closing pair
                let closing = match c {
                    '(' => Some(')'),
                    '[' => Some(']'),
                    '{' => Some('}'),
                    '"' => Some('"'),
                    '\'' => Some('\''),
                    '`' => Some('`'),
                    _ => None,
                };

                if let Some(close) = closing {
                    editor.insert_char(c);
                    editor.insert_char(close);
                    // Move cursor back between the pair
                    if editor.cursor.col > 0 {
                        editor.cursor.col -= 1;
                    }
                    return;
                }
            }
            editor.insert_char(c);
        }

        (_, KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down)
        | (KeyModifiers::NONE, KeyCode::Home | KeyCode::End) => {
            let previous = editor.cursor;
            match key.code {
                KeyCode::Home => {
                    editor.cursor.col = 0;
                    editor.scroll_to_cursor();
                }
                KeyCode::End => {
                    editor.cursor.col = editor.buffer().line_len(editor.cursor.line);
                    editor.scroll_to_cursor();
                }
                KeyCode::Left => editor.cursor.col = editor.cursor.col.saturating_sub(1),
                KeyCode::Right => {
                    let line_len = editor.buffer().line_len(editor.cursor.line);
                    if editor.cursor.col < line_len {
                        editor.cursor.col += 1;
                    }
                }
                KeyCode::Up if editor.cursor.line > 0 => {
                    editor.cursor.line -= 1;
                    editor.clamp_cursor();
                    editor.scroll_to_cursor();
                }
                KeyCode::Down
                    if editor.cursor.line + 1 < editor.buffer().addressable_line_count() =>
                {
                    editor.cursor.line += 1;
                    editor.clamp_cursor();
                    editor.scroll_to_cursor();
                }
                _ => {}
            }

            // A real move ends the insertion for dot repeat and starts a new
            // undo step, as in Neovim. A blocked arrow does not split either,
            // and neither arrow should be replayed. <Home> and <End> always
            // split, also when the cursor is already there.
            if editor.cursor != previous || matches!(key.code, KeyCode::Home | KeyCode::End) {
                editor
                    .undo_stack
                    .end_undo_group(previous.line, previous.col);
                editor
                    .undo_stack
                    .begin_undo_group(editor.cursor.line, editor.cursor.col);
                editor.drop_insert_repeat_count();
                editor
                    .dot_repeat
                    .replace_last_key(&[KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)]);
                let version = editor.buffer().version();
                editor
                    .dot_repeat
                    .resume_insert(version, editor.current_buffer_index());
            } else {
                editor.dot_repeat.replace_last_key(&[]);
            }
        }

        _ => {}
    }

    // Update completion filter after character changes
    if completion_was_active && editor.completion.active {
        // Get the text typed since trigger position
        if editor.cursor.line == editor.completion.trigger_line {
            let col = editor.cursor.col;
            let trigger_col = editor.completion.trigger_col;

            if col >= trigger_col {
                // Get the prefix from the current line
                if let Some(line) = editor.buffer().line(editor.cursor.line) {
                    let line_str: String = line.chars().collect();
                    let prefix: String = line_str
                        .chars()
                        .skip(trigger_col)
                        .take(col - trigger_col)
                        .collect();

                    // TypeScript auto-import and other server-ranked completions can change as
                    // the prefix becomes more specific. Ask LSP for a fresh list instead of only
                    // fuzzy-filtering stale broad results locally.
                    if prefix != editor.completion.filter_text {
                        editor.needs_completion_refresh = true;
                    }

                    // Update filter with frecency-aware sorting
                    editor.update_completion_filter(&prefix);

                    // Hide if no matches
                    if editor.completion.filtered.is_empty() {
                        editor.completion.hide();
                    }
                }
            } else {
                // Cursor moved before trigger point - hide completion
                editor.completion.hide();
            }
        } else {
            // Cursor moved to different line - hide completion
            editor.completion.hide();
        }
    }

    if had_visible_search_matches && editor.buffer().version() != buffer_version_before {
        editor.refresh_visible_search_matches_for_last_pattern();
    }
}

fn handle_replace_mode(editor: &mut Editor, key: KeyEvent) {
    match (key.modifiers, key.code) {
        // Exit replace mode
        (KeyModifiers::NONE, KeyCode::Esc) | (KeyModifiers::CONTROL, KeyCode::Char('[')) => {
            editor.enter_normal_mode();
        }

        // Backspace restores text overwritten during this replace session.
        (KeyModifiers::NONE, KeyCode::Backspace) => {
            editor.replace_mode_backspace();
        }

        // Enter inserts a newline and keeps replace mode active.
        (KeyModifiers::NONE, KeyCode::Enter) => {
            editor.replace_mode_newline();
        }

        // Arrow keys for navigation
        (_, KeyCode::Left) => {
            if editor.cursor.col > 0 {
                editor.cursor.col -= 1;
                editor.replace_mode_cursor_moved();
            }
        }
        (_, KeyCode::Right) => {
            let line_len = editor.buffer().line_len(editor.cursor.line);
            if editor.cursor.col < line_len {
                editor.cursor.col += 1;
                editor.replace_mode_cursor_moved();
            }
        }
        (_, KeyCode::Up) => {
            if editor.cursor.line > 0 {
                editor.cursor.line -= 1;
                editor.clamp_cursor();
                editor.scroll_to_cursor();
                editor.replace_mode_cursor_moved();
            }
        }
        (_, KeyCode::Down) => {
            if editor.cursor.line + 1 < editor.buffer().addressable_line_count() {
                editor.cursor.line += 1;
                editor.clamp_cursor();
                editor.scroll_to_cursor();
                editor.replace_mode_cursor_moved();
            }
        }

        // Regular character - replace
        (_, KeyCode::Char(c)) if !c.is_control() => {
            editor.replace_mode_char(c);
        }

        _ => {}
    }
}

fn handle_rename_prompt_mode(editor: &mut Editor, key: KeyEvent) {
    match (key.modifiers, key.code) {
        // Cancel rename
        (KeyModifiers::NONE, KeyCode::Esc)
        | (KeyModifiers::CONTROL, KeyCode::Char('['))
        | (KeyModifiers::CONTROL, KeyCode::Char('c')) => {
            editor.cancel_rename();
        }

        // Confirm rename
        (KeyModifiers::NONE, KeyCode::Enter) => {
            editor.confirm_rename();
        }

        // Backspace
        (KeyModifiers::NONE, KeyCode::Backspace) => {
            editor.rename_input_backspace();
        }

        // Clear all (Ctrl+U)
        (KeyModifiers::CONTROL, KeyCode::Char('u')) => {
            editor.rename_input_clear();
        }

        // Regular character input
        (_, KeyCode::Char(c)) if !c.is_control() => {
            editor.rename_input_char(c);
        }

        _ => {}
    }
}

fn execute_command_mode_action(editor: &mut Editor, action: CommandModeAction) {
    match action {
        CommandModeAction::HistoryToggle => {
            editor.command_line.toggle_history_popup();
        }
        CommandModeAction::InsertRegister => {
            editor.command_line.pending_register = true;
        }
        CommandModeAction::InsertLiteral => {
            editor.command_line.pending_literal = true;
        }
        CommandModeAction::InsertDigraph => {
            editor.command_line.pending_digraph = PendingDigraph::First;
        }
        CommandModeAction::ListCompletions => {
            editor.command_line.list_completions();
        }
        CommandModeAction::CompleteLongestCommonPrefix => {
            editor.command_line.complete_longest_common_prefix();
        }
        CommandModeAction::InsertAllCompletions => {
            editor.command_line.insert_all_matching_completions();
        }
        CommandModeAction::OpenCommandLineWindow => {
            editor.command_line.open_command_line_window();
        }
        CommandModeAction::Complete => {
            if editor.command_line.popup_mode == CommandPopupMode::History {
                editor.command_line.accept_history_popup_selection();
            } else {
                editor.command_line.accept_completion_selection();
            }
        }
        CommandModeAction::CompletePrev => {
            if editor.command_line.popup_mode == CommandPopupMode::History {
                editor.command_line.popup_prev();
            } else {
                editor.command_line.popup_prev();
                editor.command_line.accept_completion_selection();
            }
        }
        CommandModeAction::PopupNext => {
            editor.command_line.popup_next();
        }
        CommandModeAction::PopupPrev => {
            editor.command_line.popup_prev();
        }
    }
}

fn handle_command_mode(editor: &mut Editor, key: KeyEvent) {
    if editor.command_line.pending_digraph != PendingDigraph::None {
        handle_command_digraph_key(editor, key);
        return;
    }

    if editor.command_line.pending_literal {
        editor.command_line.pending_literal = false;
        if let Some(ch) = command_literal_char(key) {
            editor.command_line.insert_char(ch);
        }
        return;
    }

    if editor.command_line.pending_register {
        editor.command_line.pending_register = false;
        if let Some(register) = argument_char(key) {
            editor.insert_register_text_into_command_line(register);
        }
        return;
    }

    if let Some(action) = editor.keymap.get_command_action(key) {
        execute_command_mode_action(editor, action);
        return;
    }

    match (key.modifiers, key.code) {
        // Cancel command
        (KeyModifiers::NONE, KeyCode::Esc)
        | (KeyModifiers::CONTROL, KeyCode::Char('['))
        | (KeyModifiers::CONTROL, KeyCode::Char('c')) => {
            editor.exit_command_mode();
        }

        // Execute command (or accept history selection when history window is open)
        (KeyModifiers::NONE, KeyCode::Enter) => {
            if editor.command_line.popup_mode == CommandPopupMode::History {
                editor.command_line.accept_history_popup_selection();
            } else {
                let cmd = editor.command_line.execute();
                editor.mode = Mode::Normal;
                execute_command(editor, cmd);
            }
        }

        // Backspace
        (KeyModifiers::NONE, KeyCode::Backspace) => {
            if editor.command_line.input.is_empty() {
                if editor.command_line.popup_mode == CommandPopupMode::History {
                    editor.command_line.toggle_history_popup();
                } else {
                    editor.exit_command_mode();
                }
            } else {
                editor.command_line.delete_char_before();
            }
        }

        // Delete
        (KeyModifiers::NONE, KeyCode::Delete) => {
            editor.command_line.delete_char_at();
        }

        // Delete word before cursor
        (KeyModifiers::CONTROL, KeyCode::Char('w')) => {
            editor.command_line.delete_word_before();
        }

        // Cursor movement
        (KeyModifiers::NONE, KeyCode::Left) => {
            editor.command_line.move_left();
        }
        (KeyModifiers::NONE, KeyCode::Right) => {
            editor.command_line.move_right();
        }
        (KeyModifiers::CONTROL, KeyCode::Char('a'))
        | (KeyModifiers::CONTROL, KeyCode::Char('b'))
        | (KeyModifiers::NONE, KeyCode::Home) => {
            editor.command_line.move_to_start();
        }
        (KeyModifiers::CONTROL, KeyCode::Char('e')) | (KeyModifiers::NONE, KeyCode::End) => {
            editor.command_line.move_to_end();
        }

        // History navigation
        (KeyModifiers::NONE, KeyCode::Up) => {
            if editor.command_line.popup_mode == CommandPopupMode::History {
                editor.command_line.popup_prev();
            } else {
                editor.command_line.history_prev();
            }
        }
        (KeyModifiers::NONE, KeyCode::Down) => {
            if editor.command_line.popup_mode == CommandPopupMode::History {
                editor.command_line.popup_next();
            } else {
                editor.command_line.history_next();
            }
        }

        // Delete from cursor to start
        (KeyModifiers::CONTROL, KeyCode::Char('u')) => {
            editor.command_line.delete_to_start();
        }

        // Regular character - accept any modifier for printable chars
        (_, KeyCode::Char(c)) if !c.is_control() => {
            editor.command_line.insert_char(c);
        }

        _ => {}
    }
}

fn handle_command_digraph_key(editor: &mut Editor, key: KeyEvent) {
    match editor.command_line.pending_digraph {
        PendingDigraph::None => {}
        PendingDigraph::First => {
            if let Some(first) = command_digraph_char(key) {
                editor.command_line.pending_digraph = PendingDigraph::Second(first);
            } else {
                editor.command_line.pending_digraph = PendingDigraph::None;
            }
        }
        PendingDigraph::Second(first) => {
            editor.command_line.pending_digraph = PendingDigraph::None;
            let Some(second) = command_digraph_char(key) else {
                return;
            };
            if let Some(ch) = vim_latin1_digraph(first, second) {
                editor.command_line.insert_char(ch);
            } else {
                editor.set_status(format!("Unknown digraph: {first}{second}"));
            }
        }
    }
}

fn command_digraph_char(key: KeyEvent) -> Option<char> {
    match (key.modifiers, key.code) {
        (KeyModifiers::NONE, KeyCode::Char(ch))
        | (KeyModifiers::SHIFT, KeyCode::Char(ch))
        | (KeyModifiers::ALT, KeyCode::Char(ch)) => Some(ch),
        _ => None,
    }
}

fn command_literal_char(key: KeyEvent) -> Option<char> {
    match key.code {
        KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::CONTROL) => {
            control_literal_char(c).or(Some(c))
        }
        KeyCode::Char(c) => Some(c),
        KeyCode::Enter => Some('\r'),
        KeyCode::Tab => Some('\t'),
        KeyCode::BackTab => Some('\t'),
        KeyCode::Backspace => Some('\u{8}'),
        KeyCode::Esc => Some('\u{1b}'),
        KeyCode::Delete => Some('\u{7f}'),
        _ => None,
    }
}

fn vim_latin1_digraph(first: char, second: char) -> Option<char> {
    match (first, second) {
        ('A', '!') => Some('À'),
        ('A', '\'') => Some('Á'),
        ('A', '>') => Some('Â'),
        ('A', '?') => Some('Ã'),
        ('A', ':') => Some('Ä'),
        ('A', 'A') => Some('Å'),
        ('A', 'E') => Some('Æ'),
        ('C', ',') => Some('Ç'),
        ('E', '!') => Some('È'),
        ('E', '\'') => Some('É'),
        ('E', '>') => Some('Ê'),
        ('E', ':') => Some('Ë'),
        ('I', '!') => Some('Ì'),
        ('I', '\'') => Some('Í'),
        ('I', '>') => Some('Î'),
        ('I', ':') => Some('Ï'),
        ('N', '?') => Some('Ñ'),
        ('O', '!') => Some('Ò'),
        ('O', '\'') => Some('Ó'),
        ('O', '>') => Some('Ô'),
        ('O', '?') => Some('Õ'),
        ('O', ':') => Some('Ö'),
        ('O', '/') => Some('Ø'),
        ('U', '!') => Some('Ù'),
        ('U', '\'') => Some('Ú'),
        ('U', '>') => Some('Û'),
        ('U', ':') => Some('Ü'),
        ('Y', '\'') => Some('Ý'),
        ('T', 'H') => Some('Þ'),
        ('s', 's') => Some('ß'),
        ('a', '!') => Some('à'),
        ('a', '\'') => Some('á'),
        ('a', '>') => Some('â'),
        ('a', '?') => Some('ã'),
        ('a', ':') => Some('ä'),
        ('a', 'a') => Some('å'),
        ('a', 'e') => Some('æ'),
        ('c', ',') => Some('ç'),
        ('e', '!') => Some('è'),
        ('e', '\'') => Some('é'),
        ('e', '>') => Some('ê'),
        ('e', ':') => Some('ë'),
        ('i', '!') => Some('ì'),
        ('i', '\'') => Some('í'),
        ('i', '>') => Some('î'),
        ('i', ':') => Some('ï'),
        ('n', '?') => Some('ñ'),
        ('o', '!') => Some('ò'),
        ('o', '\'') => Some('ó'),
        ('o', '>') => Some('ô'),
        ('o', '?') => Some('õ'),
        ('o', ':') => Some('ö'),
        ('o', '/') => Some('ø'),
        ('u', '!') => Some('ù'),
        ('u', '\'') => Some('ú'),
        ('u', '>') => Some('û'),
        ('u', ':') => Some('ü'),
        ('y', '\'') => Some('ý'),
        ('t', 'h') => Some('þ'),
        ('y', ':') => Some('ÿ'),
        ('<', '<') => Some('«'),
        ('>', '>') => Some('»'),
        ('!', 'I') => Some('¡'),
        ('?', 'I') => Some('¿'),
        ('C', 'o') => Some('©'),
        ('R', 'g') => Some('®'),
        ('+', '-') => Some('±'),
        ('D', 'G') => Some('°'),
        ('*', 'X') => Some('×'),
        ('-', ':') => Some('÷'),
        ('1', '2') => Some('½'),
        ('1', '4') => Some('¼'),
        ('3', '4') => Some('¾'),
        _ => None,
    }
}

fn handle_search_mode(editor: &mut Editor, key: KeyEvent) {
    if editor.search.pending_register {
        editor.search.pending_register = false;
        if let Some(register) = argument_char(key) {
            if editor.insert_register_text_into_search_prompt(register) {
                editor.update_incremental_search();
            }
        }
        return;
    }

    match (key.modifiers, key.code) {
        // Cancel search
        (KeyModifiers::NONE, KeyCode::Esc)
        | (KeyModifiers::CONTROL, KeyCode::Char('['))
        | (KeyModifiers::CONTROL, KeyCode::Char('c')) => {
            editor.exit_search_mode();
        }

        // Execute search
        (KeyModifiers::NONE, KeyCode::Enter) => {
            editor.execute_search();
        }

        // Backspace
        (KeyModifiers::NONE, KeyCode::Backspace) => {
            if editor.search.input.is_empty() {
                editor.exit_search_mode();
            } else {
                editor.search.delete_char_before();
                // Update incremental search highlights
                editor.update_incremental_search();
            }
        }

        // Cursor movement
        (KeyModifiers::NONE, KeyCode::Left) => {
            editor.search.move_left();
        }
        (KeyModifiers::NONE, KeyCode::Right) => {
            editor.search.move_right();
        }
        (KeyModifiers::CONTROL, KeyCode::Char('b')) => {
            editor.search.move_to_start();
        }
        (KeyModifiers::CONTROL, KeyCode::Char('e')) => {
            editor.search.move_to_end();
        }
        // The named keys do what Ctrl+b and Ctrl+e do, and <Del> removes the
        // character under the prompt cursor (`:h c_<Del>`). The `:` command
        // line has always honoured them; the `/` prompt did not.
        (KeyModifiers::NONE, KeyCode::Home) => {
            editor.search.move_to_start();
        }
        (KeyModifiers::NONE, KeyCode::End) => {
            editor.search.move_to_end();
        }
        // `:h c_<Del>`: the key deletes the character under the prompt cursor,
        // or the one before it at the end of the pattern, where it is the same
        // edit <BS> makes. On an empty prompt it closes the search like <BS>.
        (KeyModifiers::NONE, KeyCode::Delete) => {
            if editor.search.input.is_empty() {
                editor.exit_search_mode();
            } else if editor.search.delete_char_at() {
                editor.update_incremental_search();
            }
        }
        (KeyModifiers::NONE, KeyCode::Up) => {
            editor.search.history_prev();
            editor.update_incremental_search();
        }
        (KeyModifiers::NONE, KeyCode::Down) => {
            editor.search.history_next();
            editor.update_incremental_search();
        }
        (KeyModifiers::CONTROL, KeyCode::Char('w')) => {
            editor.search.delete_word_before();
            editor.update_incremental_search();
        }
        (KeyModifiers::CONTROL, KeyCode::Char('u')) => {
            editor.search.delete_to_start();
            editor.update_incremental_search();
        }
        (KeyModifiers::CONTROL, KeyCode::Char('r')) => {
            editor.search.pending_register = true;
        }
        // Vim steps through matches without leaving the prompt.
        (KeyModifiers::CONTROL, KeyCode::Char('g')) => {
            editor.search_prompt_step(SearchDirection::Forward);
        }
        (KeyModifiers::CONTROL, KeyCode::Char('t')) => {
            editor.search_prompt_step(SearchDirection::Backward);
        }

        // Regular character. A chord the prompt does not handle (Ctrl held)
        // must not type its letter into the pattern. Ctrl+Alt is how some
        // terminals deliver AltGr, and those characters (`@`, `{`, ...) typed
        // in the prompt before, so they keep typing — the same rule insert
        // mode uses.
        (modifiers, KeyCode::Char(c))
            if !c.is_control()
                && (!modifiers.contains(KeyModifiers::CONTROL)
                    || modifiers.contains(KeyModifiers::ALT)) =>
        {
            editor.search.insert_char(c);
            // Update incremental search highlights
            editor.update_incremental_search();
        }

        _ => {}
    }
}

// Vim caps counts at nine digits. A number step can exceed the buffer length.
fn visual_number_count(count: Option<usize>) -> i64 {
    count.unwrap_or(1).min(999_999_999) as i64
}

fn handle_visual_mode(editor: &mut Editor, key: KeyEvent) {
    use crate::input::Motion;

    if editor.input_state.pending_visual_surround {
        editor.input_state.pending_visual_surround = false;
        if let Some(c) = printable_char(key) {
            editor.surround_visual_selection(c);
        }
        return;
    }

    // r{char}: any other key cancels, like Vim.
    if editor.input_state.pending_visual_replace {
        editor.input_state.pending_visual_replace = false;
        if let Some(c) = argument_char(key) {
            // <C-q> and <C-v> quote the next key in Vim, and <C-m> is <CR>
            // and <C-j> a NUL. Nevi supports none of them here.
            if !matches!(c, '\x11' | '\x16' | '\r' | '\n') {
                editor.replace_visual_selection(c);
            }
        }
        return;
    }

    // Handle g-prefixed keys.
    if editor.input_state.pending_comment {
        editor.input_state.pending_comment = false;
        let count = editor.input_state.count.take();
        if let Some(c) = argument_char(key).filter(|c| c.is_control()) {
            match c {
                '\x01' => editor.add_to_visual_numbers(visual_number_count(count), true),
                '\x18' => editor.add_to_visual_numbers(-visual_number_count(count), true),
                '\x03' => editor.exit_visual_mode(),
                _ => {}
            }
            return;
        }
        let case_op = match key.code {
            KeyCode::Char('u') => Some(crate::input::CaseOperator::Lowercase),
            KeyCode::Char('U') => Some(crate::input::CaseOperator::Uppercase),
            KeyCode::Char('~') => Some(crate::input::CaseOperator::ToggleCase),
            _ => None,
        };
        if let Some(op) = case_op {
            editor.case_visual(op);
            return;
        }
        if matches!(key.code, KeyCode::Char('J')) {
            editor.join_visual(false);
            return;
        }
        if matches!(key.code, KeyCode::Char('c')) {
            // gc in visual mode - toggle comments on selection
            let (start_line, _, end_line, _) = editor.get_visual_range();
            let (first, last) = if start_line <= end_line {
                (start_line, end_line)
            } else {
                (end_line, start_line)
            };
            editor.toggle_comment_lines(first, last);
            editor.enter_normal_mode();
            return;
        }
        // A count precedes g. A digit after g belongs to the prefix
        // and cannot become the next command's count.
        if matches!(key.code, KeyCode::Char('1'..='9')) {
            return;
        }
        if matches!(key.code, KeyCode::Char('g')) {
            editor.apply_motion(Motion::FileStart, 1);
            return;
        }
    }

    // Handle text object selection (after i or a was pressed)
    if let Some(modifier) = editor.input_state.pending_text_object.take() {
        let object_type = match (key.modifiers, key.code) {
            // Ctrl+[ is Escape, not a bracket
            _ if printable_char(key).is_none() => None,
            (KeyModifiers::NONE, KeyCode::Char('w')) => Some(TextObjectType::Word),
            (KeyModifiers::SHIFT, KeyCode::Char('W')) => Some(TextObjectType::BigWord),
            (_, KeyCode::Char('"')) => Some(TextObjectType::DoubleQuote),
            (_, KeyCode::Char('\'')) => Some(TextObjectType::SingleQuote),
            (_, KeyCode::Char('`')) => Some(TextObjectType::BackTick),
            (_, KeyCode::Char('(')) | (_, KeyCode::Char(')')) => Some(TextObjectType::Paren),
            (KeyModifiers::NONE, KeyCode::Char('b')) => Some(TextObjectType::Paren),
            (_, KeyCode::Char('{')) | (_, KeyCode::Char('}')) => Some(TextObjectType::Brace),
            (KeyModifiers::SHIFT, KeyCode::Char('B')) => Some(TextObjectType::Brace),
            (_, KeyCode::Char('[')) | (_, KeyCode::Char(']')) => Some(TextObjectType::Bracket),
            (_, KeyCode::Char('<')) | (_, KeyCode::Char('>')) => Some(TextObjectType::AngleBracket),
            (KeyModifiers::NONE, KeyCode::Char('p')) => Some(TextObjectType::Paragraph),
            (KeyModifiers::NONE, KeyCode::Char('s')) => Some(TextObjectType::Sentence),
            (KeyModifiers::NONE, KeyCode::Char('t')) => Some(TextObjectType::Tag),
            _ => None,
        };

        if let Some(obj_type) = object_type {
            let text_object = TextObject {
                modifier,
                object_type: obj_type,
            };
            editor.select_text_object(text_object);
        }
        return;
    }

    // A zero after a count digit extends that count even when 0 has a visual mapping.
    if key.modifiers == KeyModifiers::NONE
        && key.code == KeyCode::Char('0')
        && editor.input_state.count.is_some()
    {
        editor.input_state.accumulate_count('0');
        return;
    }

    // Keys that come from a mapping are not mapped again (Vim's noremap).
    if !editor.remap.replaying() {
        if let Some(mapping) = editor.keymap.get_visual_mapping(key).cloned() {
            execute_visual_keymap_action(editor, &mapping);
            return;
        }
    }

    if let (KeyModifiers::NONE, KeyCode::Char(digit @ '1'..='9')) = (key.modifiers, key.code) {
        editor.input_state.accumulate_count(digit);
        return;
    }
    let typed_count = editor.input_state.count.take();
    let count = typed_count
        .unwrap_or(1)
        .min(editor.buffer().len_chars().saturating_add(1));

    match (key.modifiers, key.code) {
        // Exit visual mode
        (KeyModifiers::NONE, KeyCode::Esc)
        | (KeyModifiers::CONTROL, KeyCode::Char('['))
        | (KeyModifiers::CONTROL, KeyCode::Char('c')) => {
            editor.exit_visual_mode();
        }

        // Suspend like Normal mode; Vim goes back to Normal first
        (KeyModifiers::CONTROL, KeyCode::Char('z')) => {
            editor.exit_visual_mode();
            editor.pending_suspend = true;
        }

        // Toggle visual mode type
        (KeyModifiers::NONE, KeyCode::Char('v')) => {
            if editor.mode == Mode::Visual {
                editor.exit_visual_mode();
            } else {
                editor.mode = Mode::Visual;
            }
        }
        (KeyModifiers::SHIFT, KeyCode::Char('V')) => {
            if editor.mode == Mode::VisualLine {
                editor.exit_visual_mode();
            } else {
                editor.mode = Mode::VisualLine;
            }
        }
        (KeyModifiers::CONTROL, KeyCode::Char('v')) => {
            if editor.mode == Mode::VisualBlock {
                editor.exit_visual_mode();
            } else {
                editor.mode = Mode::VisualBlock;
            }
        }

        // Operators
        (KeyModifiers::NONE, KeyCode::Char('d')) | (KeyModifiers::NONE, KeyCode::Char('x')) => {
            editor.visual_delete();
        }
        (KeyModifiers::SHIFT, KeyCode::Char('D')) | (KeyModifiers::NONE, KeyCode::Char('D')) => {
            editor.visual_delete_to_line_end();
        }
        (KeyModifiers::SHIFT, KeyCode::Char('X')) | (KeyModifiers::NONE, KeyCode::Char('X')) => {
            editor.visual_delete_linewise();
        }
        (KeyModifiers::NONE, KeyCode::Char('c')) | (KeyModifiers::NONE, KeyCode::Char('s')) => {
            editor.visual_change();
        }
        (KeyModifiers::SHIFT, KeyCode::Char('C')) | (KeyModifiers::NONE, KeyCode::Char('C')) => {
            editor.visual_change_to_line_end();
        }
        (KeyModifiers::SHIFT, KeyCode::Char('R')) | (KeyModifiers::NONE, KeyCode::Char('R')) => {
            editor.visual_change_linewise();
        }
        (KeyModifiers::NONE, KeyCode::Char('y')) => {
            editor.visual_yank();
        }
        (KeyModifiers::SHIFT, KeyCode::Char('Y')) | (KeyModifiers::NONE, KeyCode::Char('Y')) => {
            editor.visual_yank_linewise();
        }
        (KeyModifiers::NONE, KeyCode::Char('p')) => {
            let register = editor.input_state.take_register();
            editor.visual_paste(register);
        }
        (KeyModifiers::SHIFT, KeyCode::Char('P')) | (KeyModifiers::NONE, KeyCode::Char('P')) => {
            let register = editor.input_state.take_register();
            editor.visual_paste_keep_register(register);
        }
        (KeyModifiers::SHIFT, KeyCode::Char('I')) if editor.mode == Mode::VisualBlock => {
            editor.enter_visual_block_insert_mode(false);
        }
        (KeyModifiers::SHIFT, KeyCode::Char('A')) if editor.mode == Mode::VisualBlock => {
            editor.enter_visual_block_insert_mode(true);
        }
        (KeyModifiers::SHIFT, KeyCode::Char('S')) => {
            editor.input_state.pending_visual_surround = true;
        }

        // Motions - extend selection
        (KeyModifiers::NONE, KeyCode::Char('h')) | (_, KeyCode::Left) => {
            editor.apply_motion(Motion::Left, count);
        }
        (KeyModifiers::NONE, KeyCode::Char('j')) | (_, KeyCode::Down) => {
            editor.apply_motion(Motion::Down, count);
        }
        (KeyModifiers::NONE, KeyCode::Char('k')) | (_, KeyCode::Up) => {
            editor.apply_motion(Motion::Up, count);
        }
        (KeyModifiers::NONE, KeyCode::Char('l')) | (_, KeyCode::Right) => {
            editor.apply_motion(Motion::Right, count);
        }

        // Word motions
        (KeyModifiers::NONE, KeyCode::Char('w')) => {
            editor.apply_motion(Motion::WordForward, count);
        }
        (KeyModifiers::SHIFT, KeyCode::Char('W')) => {
            editor.apply_motion(Motion::BigWordForward, count);
        }
        (KeyModifiers::NONE, KeyCode::Char('b')) => {
            editor.apply_motion(Motion::WordBackward, count);
        }
        (KeyModifiers::SHIFT, KeyCode::Char('B')) => {
            editor.apply_motion(Motion::BigWordBackward, count);
        }
        (KeyModifiers::NONE, KeyCode::Char('e')) => {
            editor.apply_motion(Motion::WordEnd, count);
        }
        (KeyModifiers::SHIFT, KeyCode::Char('E')) => {
            editor.apply_motion(Motion::BigWordEnd, count);
        }

        // Line motions
        (KeyModifiers::NONE, KeyCode::Char('0') | KeyCode::Home) => {
            editor.apply_motion(Motion::LineStart, 1);
        }
        (_, KeyCode::Char('^')) => {
            editor.apply_motion(Motion::FirstNonBlank, 1);
        }
        (KeyModifiers::NONE | KeyModifiers::SHIFT, KeyCode::Char('_')) => {
            editor.apply_motion(Motion::LinewiseFirstNonBlank, count);
        }
        (_, KeyCode::Char('$')) | (KeyModifiers::NONE, KeyCode::End) => {
            let remaining = editor
                .buffer()
                .addressable_line_count()
                .saturating_sub(editor.cursor.line);
            editor.apply_motion(Motion::LineEnd, count.min(remaining));
        }

        // Paragraph motions
        (_, KeyCode::Char('}')) => {
            editor.apply_motion(Motion::ParagraphForward, count);
        }
        (_, KeyCode::Char('{')) => {
            editor.apply_motion(Motion::ParagraphBackward, count);
        }

        // Bracket matching
        (_, KeyCode::Char('%')) => {
            editor.apply_motion(Motion::MatchingBracket, 1);
        }

        (KeyModifiers::CONTROL, KeyCode::Char('a')) => {
            editor.add_to_visual_numbers(visual_number_count(typed_count), false);
        }
        (KeyModifiers::CONTROL, KeyCode::Char('x')) => {
            editor.add_to_visual_numbers(-visual_number_count(typed_count), false);
        }

        // File motions and g-prefixed commands
        (KeyModifiers::NONE, KeyCode::Char('g')) => {
            editor.input_state.count = typed_count;
            editor.input_state.pending_comment = true;
        }
        (KeyModifiers::SHIFT, KeyCode::Char('G')) => {
            editor.apply_motion(Motion::FileEnd, 1);
        }

        // Page motions
        (KeyModifiers::CONTROL, KeyCode::Char('d')) => {
            editor.apply_motion(Motion::HalfPageDown, 1);
        }
        (KeyModifiers::CONTROL, KeyCode::Char('u')) => {
            editor.apply_motion(Motion::HalfPageUp, 1);
        }

        // Swap cursor to other end of selection
        (KeyModifiers::NONE, KeyCode::Char('o')) => {
            // Swap anchor and cursor
            let old_anchor_line = editor.visual.anchor_line;
            let old_anchor_col = editor.visual.anchor_col;
            editor.visual.anchor_line = editor.cursor.line;
            editor.visual.anchor_col = editor.cursor.col;
            editor.cursor.line = old_anchor_line;
            editor.cursor.col = old_anchor_col;
            editor.scroll_to_cursor();
        }
        (KeyModifiers::SHIFT, KeyCode::Char('O')) if editor.mode == Mode::VisualBlock => {
            // Vim's v_swap_corners: the cursor goes to the block's right
            // edge (or its left edge when it is already there) and the
            // anchor takes the other edge. Each corner is clamped to its own
            // line, one past the end at most, so a short line never holds a
            // column it doesn't have.
            let buffer = editor.buffer();
            let anchor_max = buffer.line_len(editor.visual.anchor_line);
            let cursor_max = buffer.line_len(editor.cursor.line);
            let old_col = editor.cursor.col;
            let left = old_col.min(editor.visual.anchor_col);
            let right = old_col.max(editor.visual.anchor_col);
            let (anchor_col, cursor_col) = if right.min(cursor_max) == old_col {
                (right, left)
            } else {
                (left, right)
            };
            editor.visual.anchor_col = anchor_col.min(anchor_max);
            editor.cursor.col = cursor_col.min(cursor_max);
            editor.scroll_to_cursor();
        }

        // Text object selection (i = inner, a = around)
        (KeyModifiers::NONE, KeyCode::Char('i')) => {
            editor.input_state.pending_text_object = Some(TextObjectModifier::Inner);
        }
        (KeyModifiers::NONE, KeyCode::Char('a')) => {
            editor.input_state.pending_text_object = Some(TextObjectModifier::Around);
        }

        // Indent/dedent selection
        (KeyModifiers::SHIFT, KeyCode::Char('>')) | (KeyModifiers::NONE, KeyCode::Char('>')) => {
            let (start_line, _, end_line, _) = editor.get_visual_range();
            editor.indent_lines(start_line, end_line);
            editor.enter_normal_mode();
        }
        (KeyModifiers::SHIFT, KeyCode::Char('<')) | (KeyModifiers::NONE, KeyCode::Char('<')) => {
            let (start_line, _, end_line, _) = editor.get_visual_range();
            editor.dedent_lines(start_line, end_line);
            editor.enter_normal_mode();
        }

        // Case transformation on selection. These operators leave visual
        // mode themselves so the cursor lands where Vim puts it.
        (KeyModifiers::NONE, KeyCode::Char('u')) => {
            editor.case_visual(crate::input::CaseOperator::Lowercase);
        }
        (KeyModifiers::SHIFT, KeyCode::Char('U')) => {
            editor.case_visual(crate::input::CaseOperator::Uppercase);
        }
        (KeyModifiers::SHIFT, KeyCode::Char('~')) | (KeyModifiers::NONE, KeyCode::Char('~')) => {
            editor.case_visual(crate::input::CaseOperator::ToggleCase);
        }

        (KeyModifiers::NONE, KeyCode::Char('r')) => {
            editor.input_state.pending_visual_replace = true;
        }
        (KeyModifiers::SHIFT, KeyCode::Char('J')) => {
            editor.join_visual(true);
        }
        (_, KeyCode::Char('=')) => {
            editor.auto_indent_visual();
        }

        // Neovim's default `xmap *` / `xmap #`: search for the selection.
        (_, KeyCode::Char('*')) => {
            editor.search_visual_selection(crate::editor::SearchDirection::Forward, count);
        }
        (_, KeyCode::Char('#')) => {
            editor.search_visual_selection(crate::editor::SearchDirection::Backward, count);
        }

        _ => {}
    }
}

fn execute_visual_keymap_action(editor: &mut Editor, action: &LeaderAction) {
    match action {
        LeaderAction::Command(cmd_str) => {
            editor.input_state.count = None;
            let cmd = parse_command(cmd_str);
            execute_command(editor, cmd);
        }
        LeaderAction::Keys(keys) => {
            if !crate::remap::begin(editor) {
                return;
            }
            for key in keys {
                if !editor.mode.is_visual() || editor.remap.aborted() {
                    break;
                }
                handle_visual_mode(editor, *key);
            }
            crate::remap::finish(editor);
        }
    }
}

fn finder_preview_scroll_amount(editor: &Editor) -> usize {
    let preview_enabled = editor.finder.preview_enabled && editor.finder.mode_supports_preview();
    let win = crate::finder::FloatingWindow::centered_with_preview(
        editor.term_width,
        editor.term_height,
        preview_enabled,
    );
    let visible_rows = win.height.saturating_sub(4) as usize;
    (visible_rows / 2).max(1)
}

fn handle_finder_mode(editor: &mut Editor, key: KeyEvent) {
    let t_start = Instant::now();

    // Check if we're in normal mode for vim-like navigation
    let is_normal_mode = editor.finder.is_normal_mode();

    // Track if selection might have changed (for preview update)
    let mut selection_changed = false;

    // Helper to adjust scroll after navigation
    let adjust_scroll = |editor: &mut Editor| {
        let preview_enabled =
            editor.finder.preview_enabled && editor.finder.mode_supports_preview();
        let win = crate::finder::FloatingWindow::centered_with_preview(
            editor.term_width,
            editor.term_height,
            preview_enabled,
        );
        let list_height = (win.height - 4) as usize;
        editor.finder.adjust_scroll(list_height);
    };

    match (key.modifiers, key.code) {
        // Toggle preview panel - Ctrl+t (works in both modes)
        (KeyModifiers::CONTROL, KeyCode::Char('t')) => {
            editor.finder.toggle_preview();
            if editor.finder.preview_enabled && editor.finder.mode_supports_preview() {
                // Mark preview as needing immediate update (skip debounce on toggle)
                editor.update_finder_preview();
            }
        }

        // Scroll preview panel down - Ctrl+d (works in both modes)
        (KeyModifiers::CONTROL, KeyCode::Char('d')) => {
            let amount = finder_preview_scroll_amount(editor);
            editor.finder.scroll_preview_down(amount);
        }

        // Scroll preview panel up - Ctrl+u (works in both modes)
        (KeyModifiers::CONTROL, KeyCode::Char('u')) => {
            let amount = finder_preview_scroll_amount(editor);
            editor.finder.scroll_preview_up(amount);
        }

        // Cancel finder - Ctrl+c always closes
        (KeyModifiers::CONTROL, KeyCode::Char('c')) => {
            editor.close_finder();
        }

        // Esc behavior depends on mode
        (KeyModifiers::NONE, KeyCode::Esc) | (KeyModifiers::CONTROL, KeyCode::Char('[')) => {
            if is_normal_mode {
                // In normal mode, Esc closes the finder
                editor.close_finder();
            } else {
                // In insert mode, Esc switches to normal mode
                editor.finder.enter_normal_mode();
            }
        }

        // Select item
        (KeyModifiers::NONE, KeyCode::Enter) => {
            if editor.finder.mode == crate::finder::FinderMode::Keymaps {
                // Read-only cheatsheet: Enter just closes, no action dispatched.
                editor.finder_select();
            } else if let Some(item) = editor.finder_select() {
                if let Some(position) = item.terminal_session_position {
                    match editor.floating_terminal.select_session(position) {
                        Ok(message) => editor.set_status(message),
                        Err(e) => editor.set_error(format!("Terminal select failed: {}", e)),
                    }
                } else if let Some(buf_idx) = item.buffer_idx {
                    if !editor.switch_to_buffer(buf_idx) {
                        editor.set_status("Buffer not found");
                    } else if let Some(line_num) = item.line {
                        editor.cursor.line = line_num.saturating_sub(1);
                        editor.cursor.col = item.col.unwrap_or(0);
                        editor.clamp_cursor();
                        editor.scroll_to_cursor();
                    }
                } else if item
                    .git_status
                    .map(|status| status.is_deleted())
                    .unwrap_or(false)
                {
                    editor.set_status("File was deleted");
                } else {
                    open_finder_file_with(editor, item, crate::file_opener::launch);
                }
            }
        }

        // Navigate up - works in both modes
        // Note: List is rendered Telescope-style (best match at bottom)
        // Visual UP means going toward higher indices (at visual top)
        (KeyModifiers::NONE, KeyCode::Up)
        | (KeyModifiers::CONTROL, KeyCode::Char('k'))
        | (KeyModifiers::CONTROL, KeyCode::Char('p')) => {
            editor.finder.select_next(); // Visually goes UP
            adjust_scroll(editor);
            selection_changed = true;
        }

        // Navigate down - works in both modes
        // Visual DOWN means going toward lower indices (at visual bottom)
        (KeyModifiers::NONE, KeyCode::Down)
        | (KeyModifiers::CONTROL, KeyCode::Char('j'))
        | (KeyModifiers::CONTROL, KeyCode::Char('n')) => {
            editor.finder.select_prev(); // Visually goes DOWN
            adjust_scroll(editor);
            selection_changed = true;
        }

        // Normal mode specific: j/k for navigation
        // Note: List is rendered Telescope-style (best match at bottom, index 0)
        // So j (down visually) = decrement index, k (up visually) = increment index
        (KeyModifiers::NONE, KeyCode::Char('j')) if is_normal_mode => {
            editor.finder.select_prev(); // Visually goes DOWN (toward index 0 at bottom)
            adjust_scroll(editor);
            selection_changed = true;
        }
        (KeyModifiers::NONE, KeyCode::Char('k')) if is_normal_mode => {
            editor.finder.select_next(); // Visually goes UP (toward higher indices at top)
            adjust_scroll(editor);
            selection_changed = true;
        }

        // Normal mode: 'i' to enter insert mode
        (KeyModifiers::NONE, KeyCode::Char('i')) if is_normal_mode => {
            editor.finder.enter_insert_mode();
        }

        // Normal mode: 'p' to toggle preview
        (KeyModifiers::NONE, KeyCode::Char('p')) if is_normal_mode => {
            editor.finder.toggle_preview();
            if editor.finder.preview_enabled && editor.finder.mode_supports_preview() {
                editor.update_finder_preview();
            }
        }

        // Terminal picker: 'n' creates a new terminal session and opens it
        (KeyModifiers::NONE, KeyCode::Char('n'))
            if is_normal_mode && editor.finder.mode == crate::finder::FinderMode::Terminals =>
        {
            match editor.floating_terminal.create_session(None) {
                Ok(message) => {
                    editor.close_finder();
                    editor.set_status(message);
                }
                Err(e) => editor.set_error(format!("Terminal new failed: {}", e)),
            }
        }

        // Normal mode: 'gg' to go to top (simplified to just 'g' for now)
        (KeyModifiers::NONE, KeyCode::Char('g')) if is_normal_mode => {
            editor.finder.selected = 0;
            editor.finder.scroll_offset = 0;
            selection_changed = true;
        }

        // Normal mode: 'G' to go to bottom
        (KeyModifiers::SHIFT, KeyCode::Char('G')) if is_normal_mode => {
            if !editor.finder.filtered.is_empty() {
                editor.finder.selected = editor.finder.filtered.len() - 1;
                adjust_scroll(editor);
                selection_changed = true;
            }
        }

        // Terminal picker: 'd' kills the selected terminal session
        (KeyModifiers::NONE, KeyCode::Char('d'))
            if is_normal_mode && editor.finder.mode == crate::finder::FinderMode::Terminals =>
        {
            let selected = editor.finder.selected;
            let position = editor
                .finder
                .selected_item()
                .and_then(|item| item.terminal_session_position);

            if let Some(position) = position {
                match editor.floating_terminal.close_session(position) {
                    Ok(message) => {
                        if editor.floating_terminal.session_infos().is_empty() {
                            editor.close_finder();
                            editor.set_status(message);
                        } else {
                            editor.open_terminal_picker();
                            if !editor.finder.filtered.is_empty() {
                                editor.finder.selected =
                                    selected.min(editor.finder.filtered.len() - 1);
                                adjust_scroll(editor);
                            }
                            editor.set_status(message);
                        }
                    }
                    Err(e) => editor.set_error(format!("Terminal kill failed: {}", e)),
                }
            }
        }

        // Terminal picker: 'r' opens command mode prefilled for renaming the selected session
        (KeyModifiers::NONE, KeyCode::Char('r'))
            if is_normal_mode && editor.finder.mode == crate::finder::FinderMode::Terminals =>
        {
            let position = editor
                .finder
                .selected_item()
                .and_then(|item| item.terminal_session_position);

            if let Some(position) = position {
                let name = editor
                    .floating_terminal
                    .session_infos()
                    .into_iter()
                    .find(|session| session.position == position)
                    .map(|session| session.name)
                    .unwrap_or_default();
                editor.close_finder();
                editor.enter_command_mode_with_input(format!("termrename {} {}", position, name));
            }
        }

        // Harpoon mode: 'd' to delete selected item
        (KeyModifiers::NONE, KeyCode::Char('d'))
            if is_normal_mode && editor.finder.mode == crate::finder::FinderMode::Harpoon =>
        {
            if editor.finder.selected < editor.finder.filtered.len() {
                let item_idx = editor.finder.filtered[editor.finder.selected];
                editor.harpoon.remove(item_idx);
                // Check if any files remain
                if editor.harpoon.is_empty() {
                    editor.set_status("Harpoon is empty");
                    editor.close_finder();
                } else {
                    // Refresh the finder with updated harpoon files
                    let files: Vec<_> = editor.harpoon.files().to_vec();
                    editor.finder.open_harpoon(files);
                    adjust_scroll(editor);
                }
            }
        }

        // Harpoon mode: 'K' (shift+k) to move item up
        (KeyModifiers::SHIFT, KeyCode::Char('K'))
            if is_normal_mode && editor.finder.mode == crate::finder::FinderMode::Harpoon =>
        {
            if editor.finder.selected < editor.finder.filtered.len() {
                let item_idx = editor.finder.filtered[editor.finder.selected];
                if item_idx > 0 {
                    editor.harpoon.swap(item_idx, item_idx - 1);
                    // Refresh and adjust selection to follow the moved item
                    let new_selected = editor.finder.selected.saturating_sub(1);
                    let files: Vec<_> = editor.harpoon.files().to_vec();
                    editor.finder.open_harpoon(files);
                    editor.finder.selected = new_selected;
                    adjust_scroll(editor);
                }
            }
        }

        // Harpoon mode: 'J' (shift+j) to move item down
        (KeyModifiers::SHIFT, KeyCode::Char('J'))
            if is_normal_mode && editor.finder.mode == crate::finder::FinderMode::Harpoon =>
        {
            if editor.finder.selected < editor.finder.filtered.len() {
                let item_idx = editor.finder.filtered[editor.finder.selected];
                let harpoon_len = editor.harpoon.len();
                if item_idx + 1 < harpoon_len {
                    editor.harpoon.swap(item_idx, item_idx + 1);
                    // Refresh and adjust selection to follow the moved item
                    let new_selected = (editor.finder.selected + 1).min(harpoon_len - 1);
                    let files: Vec<_> = editor.harpoon.files().to_vec();
                    editor.finder.open_harpoon(files);
                    editor.finder.selected = new_selected;
                    adjust_scroll(editor);
                }
            }
        }

        // Marks mode: 'd' to delete selected mark
        (KeyModifiers::NONE, KeyCode::Char('d'))
            if is_normal_mode && editor.finder.mode == crate::finder::FinderMode::Marks =>
        {
            if editor.finder.selected < editor.finder.filtered.len() {
                let item_idx = editor.finder.filtered[editor.finder.selected];
                if let Some(item) = editor.finder.items.get(item_idx) {
                    // Extract mark name from display string (format: " X   line:col  filename")
                    let mark_name = item.display.chars().nth(1);
                    if let Some(name) = mark_name {
                        // Get buffer key for deletion
                        let buffer_key = editor
                            .buffer()
                            .path
                            .as_ref()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_else(|| format!("buffer_{}", editor.current_buffer_index()));

                        if editor.marks.delete(&buffer_key, name) {
                            editor.set_status(format!("Deleted mark '{}'", name));
                            // Check if any marks remain
                            let local_marks = editor.marks.get_local_marks(&buffer_key);
                            let global_marks = editor.marks.get_global_marks();
                            if local_marks.is_empty() && global_marks.is_empty() {
                                // No more marks, close the finder
                                editor.close_finder();
                            } else {
                                // Refresh the finder with updated marks
                                editor.open_finder_marks();
                                adjust_scroll(editor);
                            }
                        }
                    }
                }
            }
        }

        // Backspace
        (KeyModifiers::NONE, KeyCode::Backspace) => {
            // finder_filter times the query edit + the full re-filter it triggers.
            let started = Instant::now();
            editor.finder.delete_char_before();
            editor
                .flight_recorder
                .record("finder_filter", started.elapsed());
            selection_changed = true; // Filter might have changed selection
        }

        // Regular character - insert mode types, normal mode switches to insert first
        (_, KeyCode::Char(c)) if !c.is_control() => {
            // insert_char already switches to insert mode if needed
            let started = Instant::now();
            editor.finder.insert_char(c);
            editor
                .flight_recorder
                .record("finder_filter", started.elapsed());
            selection_changed = true; // Filter might have changed selection
        }

        _ => {}
    }

    // Mark preview as needing update (debounced in main loop)
    // This avoids the 10-40ms tree-sitter parsing on every keystroke
    if selection_changed && editor.finder.preview_enabled && editor.finder.mode_supports_preview() {
        editor.finder.preview_update_pending = true;
    }

    // Filtering skips highlight-index work; top up the rows about to render.
    editor.ensure_finder_visible_match_indices();

    log_finder_profile(&format!(
        "handle_finder: {:?} key={:?}",
        t_start.elapsed(),
        key.code
    ));
}

/// Open a file picked in the finder. A grep result always opens as text at
/// its line, even when its extension has an `[openers]` program.
fn open_finder_file_with<F>(editor: &mut Editor, item: crate::finder::FinderItem, launch: F)
where
    F: FnOnce(&str, &std::path::Path) -> Result<(), String>,
{
    if item.line.is_none() && crate::file_opener::try_open_with(editor, &item.path, launch) {
        return;
    }
    let target_line = item.line;
    let target_col = item.col;
    if let Err(e) = editor.open_file(item.path) {
        editor.set_error(format!("Couldn't open the file: {}", e));
    } else if let Some(line_num) = target_line {
        // Jump to the line (for grep results)
        editor.cursor.line = line_num.saturating_sub(1);
        editor.cursor.col = target_col.unwrap_or(0);
        editor.clamp_cursor();
        editor.scroll_to_cursor();
    }
}

fn explorer_visible_rows(editor: &Editor) -> usize {
    editor.text_rows().saturating_sub(1).max(1)
}

fn explorer_half_page_rows(editor: &Editor) -> usize {
    (explorer_visible_rows(editor) / 2).max(1)
}

fn handle_explorer_mode(editor: &mut Editor, key: KeyEvent) {
    // The `?` key card closes on the next key, and that key does nothing else.
    if editor.explorer.show_keys {
        editor.explorer.show_keys = false;
        return;
    }

    // Handle search input mode
    if editor.explorer.is_searching {
        match (key.modifiers, key.code) {
            // Cancel search
            (KeyModifiers::NONE, KeyCode::Esc) | (KeyModifiers::CONTROL, KeyCode::Char('[')) => {
                editor.explorer.cancel_search();
            }
            // Confirm search
            (KeyModifiers::NONE, KeyCode::Enter) => {
                editor.explorer.confirm_search();
            }
            // Next match (Ctrl+n or Tab)
            (KeyModifiers::CONTROL, KeyCode::Char('n')) | (KeyModifiers::NONE, KeyCode::Tab) => {
                editor.explorer.next_match();
            }
            // Previous match (Ctrl+p or Shift+Tab)
            (KeyModifiers::CONTROL, KeyCode::Char('p'))
            | (KeyModifiers::SHIFT, KeyCode::BackTab) => {
                editor.explorer.prev_match();
            }
            // Backspace
            (KeyModifiers::NONE, KeyCode::Backspace) => {
                editor.explorer.search_backspace();
            }
            // Delete previous word / delete to start, matching command-line editing.
            (KeyModifiers::CONTROL, KeyCode::Char('w')) => {
                editor.explorer.search_delete_word_before();
            }
            (KeyModifiers::CONTROL, KeyCode::Char('u')) => {
                editor.explorer.search_delete_to_start();
            }
            // Move cursor left
            (KeyModifiers::NONE, KeyCode::Left) => {
                editor.explorer.search_cursor_left();
            }
            // Move cursor right
            (KeyModifiers::NONE, KeyCode::Right) => {
                editor.explorer.search_cursor_right();
            }
            // Type character
            (KeyModifiers::NONE | KeyModifiers::SHIFT, KeyCode::Char(c)) => {
                editor.explorer.search_insert(c);
            }
            _ => {}
        }
        return;
    }

    // Delete asks in a red box and takes one key: y deletes, n or Esc keeps.
    if editor.explorer.pending_action == Some(crate::explorer::ExplorerAction::Delete) {
        match (key.modifiers, key.code) {
            (KeyModifiers::NONE | KeyModifiers::SHIFT, KeyCode::Char('y' | 'Y')) => {
                editor.explorer.input_buffer = "y".to_string();
                execute_explorer_action(editor);
            }
            (KeyModifiers::NONE | KeyModifiers::SHIFT, KeyCode::Char('n' | 'N'))
            | (KeyModifiers::NONE, KeyCode::Esc)
            | (KeyModifiers::CONTROL, KeyCode::Char('[' | 'c')) => {
                editor.explorer.cancel_action();
            }
            _ => {}
        }
        return;
    }

    // Handle input mode for add/rename
    if editor.explorer.has_pending_action() {
        match (key.modifiers, key.code) {
            // Cancel action
            (KeyModifiers::NONE, KeyCode::Esc) | (KeyModifiers::CONTROL, KeyCode::Char('[')) => {
                editor.explorer.cancel_action();
            }
            // Confirm action
            (KeyModifiers::NONE, KeyCode::Enter) => {
                execute_explorer_action(editor);
            }
            // Backspace
            (KeyModifiers::NONE, KeyCode::Backspace) => {
                editor.explorer.input_backspace();
            }
            // Delete
            (KeyModifiers::NONE, KeyCode::Delete) => {
                editor.explorer.input_delete();
            }
            // Move cursor
            (KeyModifiers::NONE, KeyCode::Left) => {
                editor.explorer.input_cursor_left();
            }
            (KeyModifiers::NONE, KeyCode::Right) => {
                editor.explorer.input_cursor_right();
            }
            (KeyModifiers::CONTROL, KeyCode::Char('a')) | (KeyModifiers::NONE, KeyCode::Home) => {
                editor.explorer.input_cursor_home();
            }
            (KeyModifiers::CONTROL, KeyCode::Char('e')) | (KeyModifiers::NONE, KeyCode::End) => {
                editor.explorer.input_cursor_end();
            }
            // Type character
            (KeyModifiers::NONE | KeyModifiers::SHIFT, KeyCode::Char(c)) => {
                editor.explorer.input_insert(c);
            }
            _ => {}
        }
        return;
    }

    // Handle leader key sequences (same as normal mode)
    if let Some(ref mut sequence) = editor.leader_sequence {
        if key.code == KeyCode::Esc {
            editor.leader_sequence = None;
            editor.clear_status();
            return;
        }

        if let Some(c) = leader_sequence_char(key) {
            sequence.push(c);
            let seq = sequence.clone();

            if let Some(action) = editor.keymap.get_leader_action(&seq) {
                let action = action.clone();
                editor.leader_sequence = None;
                editor.clear_status();
                execute_leader_action(editor, &action);
                return;
            }

            if editor.keymap.is_leader_prefix(&seq) {
                editor.set_status(format!("<leader>{}", seq));
                return;
            }

            editor.leader_sequence = None;
            editor.clear_status();
            return;
        }

        editor.leader_sequence = None;
        editor.clear_status();
        return;
    }

    if let Some(ref mut sequence) = editor.explorer_key_sequence {
        if let Some(part) = explorer_sequence_part(key) {
            sequence.push_str(&part);
            let seq = sequence.clone();

            if let Some(action) = editor.keymap.get_explorer_sequence_action(&seq) {
                editor.explorer_key_sequence = None;
                execute_explorer_mode_action(editor, action);
                return;
            }

            if editor.keymap.is_explorer_sequence_prefix(&seq) {
                return;
            }
        }

        editor.explorer_key_sequence = None;
        return;
    }

    // Check if this key is the leader key
    if editor.keymap.has_leader_mappings() && editor.keymap.is_leader_key(key) {
        editor.leader_sequence = Some(String::new());
        editor.set_status("<leader>");
        return;
    }

    if let Some(part) = explorer_sequence_part(key) {
        if editor.keymap.is_explorer_sequence_prefix(&part) {
            editor.explorer_key_sequence = Some(part);
            return;
        }

        if let Some(action) = editor.keymap.get_explorer_sequence_action(&part) {
            execute_explorer_mode_action(editor, action);
            return;
        }
    }

    if let Some(action) = editor.keymap.get_explorer_action(key) {
        execute_explorer_mode_action(editor, action);
    }
}

fn explorer_sequence_part(key: KeyEvent) -> Option<String> {
    match key {
        KeyEvent {
            code: KeyCode::Char(c),
            modifiers,
            ..
        } if modifiers.is_empty() || modifiers == KeyModifiers::SHIFT => Some(c.to_string()),
        _ => None,
    }
}

/// The character a key adds to a pending leader sequence. A bare Ctrl chord
/// is a command, not text (the Insert-mode rule), so it cancels the sequence
/// instead of completing a mapping with its letter: `<C-c>` must not run
/// `<leader>c`. AltGr, reported as Ctrl+Alt by some terminals, still types.
fn leader_sequence_char(key: KeyEvent) -> Option<char> {
    match key.code {
        KeyCode::Char(c)
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                || key.modifiers.contains(KeyModifiers::ALT) =>
        {
            Some(c)
        }
        _ => None,
    }
}

fn execute_explorer_mode_action(editor: &mut Editor, action: crate::config::ExplorerModeAction) {
    use crate::config::ExplorerModeAction;

    match action {
        ExplorerModeAction::Close => editor.close_explorer(),
        ExplorerModeAction::MoveDown => editor.explorer.move_down(),
        ExplorerModeAction::MoveUp => editor.explorer.move_up(),
        ExplorerModeAction::MoveToTop => editor.explorer.move_to_top(),
        ExplorerModeAction::MoveToBottom => editor.explorer.move_to_bottom(),
        ExplorerModeAction::HalfPageDown => editor
            .explorer
            .move_page_down(explorer_half_page_rows(editor)),
        ExplorerModeAction::HalfPageUp => editor
            .explorer
            .move_page_up(explorer_half_page_rows(editor)),
        ExplorerModeAction::PageDown => editor
            .explorer
            .move_page_down(explorer_visible_rows(editor)),
        ExplorerModeAction::PageUp => editor.explorer.move_page_up(explorer_visible_rows(editor)),
        ExplorerModeAction::ToggleOrOpen => toggle_or_open_explorer_selection(editor),
        ExplorerModeAction::ExpandOrOpen => expand_or_open_explorer_selection(editor),
        ExplorerModeAction::CollapseOrParent => editor.explorer.collapse(),
        ExplorerModeAction::ToggleExpand => editor.explorer.toggle_expand(),
        ExplorerModeAction::CollapseAll => editor.explorer.collapse_all(),
        ExplorerModeAction::Refresh => {
            editor.explorer.refresh();
            editor.refresh_explorer_git_statuses();
        }
        ExplorerModeAction::ShowExplorerKeymaps => editor.explorer.show_keys = true,
        ExplorerModeAction::GoToParent => editor.explorer.go_to_parent(),
        ExplorerModeAction::FocusEditor => editor.unfocus_explorer(),
        ExplorerModeAction::WidenSidebar => editor.widen_explorer(),
        ExplorerModeAction::NarrowSidebar => editor.narrow_explorer(),
        ExplorerModeAction::ResetSidebarWidth => editor.reset_explorer_width(),
        ExplorerModeAction::Create => editor.explorer.start_add(),
        ExplorerModeAction::Rename
        | ExplorerModeAction::Delete
        | ExplorerModeAction::Copy
        | ExplorerModeAction::Cut
            if editor.explorer.root_selected() =>
        {
            editor.set_status(EXPLORER_ROOT_REFUSED);
        }
        ExplorerModeAction::Rename => editor.explorer.start_rename(),
        ExplorerModeAction::Delete => editor.explorer.start_delete(),
        ExplorerModeAction::Copy => editor.explorer.copy_selected(),
        ExplorerModeAction::Cut => editor.explorer.cut_selected(),
        ExplorerModeAction::Paste => execute_explorer_paste(editor),
        ExplorerModeAction::Search => editor.explorer.start_search(),
        ExplorerModeAction::NextMatch => editor.explorer.next_match(),
        ExplorerModeAction::PreviousMatch => editor.explorer.prev_match(),
    }
}

fn toggle_or_open_explorer_selection(editor: &mut Editor) {
    if let Some(path) = editor.explorer_selected_path() {
        if path.is_dir() {
            editor.explorer.toggle_expand();
        } else {
            open_explorer_file_with(editor, path, crate::file_opener::launch);
        }
    }
}

fn expand_or_open_explorer_selection(editor: &mut Editor) {
    if let Some(path) = editor.explorer_selected_path() {
        if path.is_dir() {
            editor.explorer.expand();
        } else {
            open_explorer_file_with(editor, path, crate::file_opener::launch);
        }
    }
}

/// Open a file picked in the explorer. A file handed to an `[openers]`
/// program leaves focus in the explorer, since no buffer was opened.
fn open_explorer_file_with<F>(editor: &mut Editor, path: std::path::PathBuf, launch: F)
where
    F: FnOnce(&str, &std::path::Path) -> Result<(), String>,
{
    if crate::file_opener::try_open_with(editor, &path, launch) {
        return;
    }
    if let Err(e) = editor.open_file(path) {
        editor.set_error(format!("Couldn't open the file: {}", e));
    } else {
        editor.mode = Mode::Normal;
    }
}

const EXPLORER_ROOT_REFUSED: &str = "The project root can't be renamed, deleted, copied or cut";

fn execute_explorer_action(editor: &mut Editor) {
    use crate::explorer::ExplorerAction;

    let action = editor.explorer.pending_action.clone();
    let input = editor.explorer.input_buffer.clone();

    // The mouse wheel can move the selection onto the root while the prompt
    // is open, so check again before touching the disk.
    if matches!(
        action,
        Some(ExplorerAction::Rename | ExplorerAction::Delete)
    ) && editor.explorer.root_selected()
    {
        editor.set_status(EXPLORER_ROOT_REFUSED);
        editor.explorer.cancel_action();
        return;
    }

    match action {
        Some(ExplorerAction::Add) => {
            if input.is_empty() {
                editor.explorer.cancel_action();
                return;
            }

            // Get parent directory
            let parent = if let Some(path) = editor.explorer_selected_path() {
                if path.is_dir() {
                    path.clone()
                } else {
                    path.parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| path.clone())
                }
            } else if let Some(root) = &editor.project_root {
                root.clone()
            } else {
                editor.set_status("No directory selected");
                editor.explorer.cancel_action();
                return;
            };

            let new_path = parent.join(&input);
            if new_path.exists() {
                editor.set_status(format!("Already exists: {}", new_path.display()));
                return;
            }

            // Check if it's a directory (ends with /)
            if input.ends_with('/') {
                match std::fs::create_dir_all(&new_path) {
                    Ok(_) => {
                        editor.set_status(format!("Created: {}", new_path.display()));
                        editor.explorer.refresh_and_select_path(&new_path);
                        editor.refresh_explorer_git_statuses();
                    }
                    Err(e) => {
                        editor.set_error(format!("Couldn't create {}: {}", new_path.display(), e));
                        return;
                    }
                }
            } else {
                // Create parent dirs if needed
                if let Some(parent) = new_path.parent() {
                    if let Err(e) = std::fs::create_dir_all(parent) {
                        editor.set_error(format!(
                            "Couldn't create the folder {}: {}",
                            parent.display(),
                            e
                        ));
                        return;
                    }
                }
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&new_path)
                {
                    Ok(_) => {
                        editor.set_status(format!("Created: {}", new_path.display()));
                        editor.explorer.refresh_and_select_path(&new_path);
                        editor.refresh_explorer_git_statuses();
                        // Auto-open the newly created file
                        if let Err(e) = editor.open_file(new_path.clone()) {
                            editor.set_error(format!("Created but couldn't open it: {}", e));
                        } else {
                            editor.mode = Mode::Normal;
                        }
                    }
                    Err(e) => {
                        editor.set_error(format!("Couldn't create {}: {}", new_path.display(), e));
                        return;
                    }
                }
            }
            editor.explorer.cancel_action();
        }
        Some(ExplorerAction::Rename) => {
            if input.is_empty() {
                editor.explorer.cancel_action();
                return;
            }

            if let Some(old_path) = editor.explorer_selected_path() {
                let new_path = if let Some(parent) = old_path.parent() {
                    parent.join(&input)
                } else {
                    std::path::PathBuf::from(&input)
                };

                if new_path != old_path && new_path.exists() {
                    editor.set_status(format!("Already exists: {}", new_path.display()));
                    return;
                }

                match std::fs::rename(&old_path, &new_path) {
                    Ok(_) => {
                        editor.set_status(format!("Renamed to: {}", new_path.display()));
                        editor.explorer.refresh_and_select_path(&new_path);
                        editor.refresh_explorer_git_statuses();
                    }
                    Err(e) => {
                        editor.set_error(format!("Couldn't rename {}: {}", old_path.display(), e));
                        return;
                    }
                }
            }
            editor.explorer.cancel_action();
        }
        Some(ExplorerAction::Delete) => {
            if input.to_lowercase() == "y" || input.to_lowercase() == "yes" {
                if let Some(path) = editor.explorer_selected_path() {
                    let result = if path.is_dir() {
                        std::fs::remove_dir_all(&path)
                    } else {
                        std::fs::remove_file(&path)
                    };

                    match result {
                        Ok(_) => {
                            editor.set_status(format!("Deleted: {}", path.display()));
                            editor.explorer.refresh();
                            editor.refresh_explorer_git_statuses();
                        }
                        Err(e) => {
                            editor.set_error(format!("Couldn't delete {}: {}", path.display(), e));
                        }
                    }
                }
            }
            editor.explorer.cancel_action();
        }
        None => {}
    }
}

fn execute_explorer_paste(editor: &mut Editor) {
    use crate::explorer::ClipboardOp;

    let clipboard = editor.explorer.clipboard.clone();
    if clipboard.is_none() {
        editor.set_status("Nothing to paste");
        return;
    }
    let clipboard = clipboard.unwrap();

    // Get destination directory
    let dest_dir = if let Some(path) = editor.explorer_selected_path() {
        if path.is_dir() {
            path.clone()
        } else {
            path.parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| path.clone())
        }
    } else if let Some(root) = &editor.project_root {
        root.clone()
    } else {
        editor.set_status("No destination directory");
        return;
    };

    let file_name = clipboard
        .path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let dest_path = dest_dir.join(&file_name);

    // A copy would keep finding the folder it just created until the path
    // grows too long, and a move can't put a folder inside itself either.
    if dest_path.starts_with(&clipboard.path) {
        editor.set_status("Can't paste a folder inside itself");
        return;
    }

    // Check if destination exists
    if dest_path.exists() {
        editor.set_status(format!("Already exists: {}", dest_path.display()));
        return;
    }

    let result = match clipboard.op {
        ClipboardOp::Copy => {
            if clipboard.path.is_dir() {
                copy_dir_recursive(&clipboard.path, &dest_path)
            } else {
                std::fs::copy(&clipboard.path, &dest_path).map(|_| ())
            }
        }
        ClipboardOp::Cut => std::fs::rename(&clipboard.path, &dest_path),
    };

    match result {
        Ok(_) => {
            let action = match clipboard.op {
                ClipboardOp::Copy => "Copied",
                ClipboardOp::Cut => "Moved",
            };
            editor.set_status(format!("{} to: {}", action, dest_path.display()));
            if matches!(clipboard.op, ClipboardOp::Cut) {
                editor.explorer.clear_clipboard();
            }
            editor.explorer.refresh_and_select_path(&dest_path);
            editor.refresh_explorer_git_statuses();
        }
        Err(e) => {
            editor.set_error(format!("Couldn't paste {}: {}", dest_path.display(), e));
        }
    }
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dest_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dest_path)?;
        } else {
            std::fs::copy(entry.path(), dest_path)?;
        }
    }
    Ok(())
}

/// Helper to create a file and open it in the editor.
///
/// `create_new` refuses an existing file atomically, so `:new`/`:touch` on a
/// path that already exists opens it (like Vim's `:new file`) instead of
/// truncating it to zero bytes.
fn create_and_open_file(editor: &mut Editor, path: std::path::PathBuf) -> CommandResult {
    let created = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(e) => return CommandResult::Error(format!("Failed to create file: {}", e)),
    };
    if let Err(e) = editor.open_file(path.clone()) {
        return CommandResult::Error(format!("Failed to open {}: {}", path.display(), e));
    }
    if created {
        CommandResult::Message(format!("Created: {}", path.display()))
    } else {
        CommandResult::Message(format!("Opened existing: {}", path.display()))
    }
}

/// Helper to rename a file
fn rename_file_impl(
    editor: &mut Editor,
    old_path: std::path::PathBuf,
    new_path: std::path::PathBuf,
) -> CommandResult {
    // Create parent directories if needed
    if let Some(parent) = new_path.parent() {
        if !parent.exists() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                return CommandResult::Error(format!("Failed to create directories: {}", e));
            }
        }
    }

    // `fs::rename` replaces the destination silently on Unix, so refuse a
    // path that already exists. A same-inode match is allowed so a
    // case-only rename works on case-insensitive filesystems (macOS).
    if new_path.exists() && !is_same_file(&old_path, &new_path) {
        return CommandResult::Error(format!(
            "Failed to rename: {} already exists",
            new_path.display()
        ));
    }

    // Rename the file
    match std::fs::rename(&old_path, &new_path) {
        Ok(_) => {
            // Update buffer path
            editor.set_buffer_path(new_path.clone());
            CommandResult::Message(format!("Renamed to: {}", new_path.display()))
        }
        Err(e) => CommandResult::Error(format!("Failed to rename: {}", e)),
    }
}

/// Whether two paths name the same file on disk (same device and inode).
fn is_same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        a == b
    }
}

/// Shared tail of `:q!`, `:wq`, `:x`, and `ZZ`, Vim's window-close rule: in a
/// split only the pane goes; on the last pane exiting needs every buffer
/// accounted for, so a buffer that still has unsaved changes is shown with
/// Vim's E162 message instead. Only `:qa!` discards everything.
fn close_pane_or_quit(editor: &mut Editor) -> CommandResult {
    if editor.panes().len() > 1 {
        editor.close_pane();
        return CommandResult::Ok;
    }
    match editor.show_first_other_modified_buffer() {
        Some(name) => {
            CommandResult::Error(format!("No write since last change for buffer \"{name}\""))
        }
        None => CommandResult::Quit,
    }
}

/// `@:` runs the last Ex command again. `@@` does the same after that,
/// because the last `@` is recorded as register `:`. A count runs it that
/// many times, as one undo step.
fn repeat_last_ex_command(editor: &mut Editor, count: usize) {
    let Some(command) = editor.command_line.last_executed.clone() else {
        editor.set_status("No previous command line");
        return;
    };

    // `:` is not a macro register. @@ checks for it before playing a register.
    editor.macros.set_last_executed(':');
    // `.` repeats the last normal-mode change, not the command: drop what
    // `@:` would otherwise leave as the candidate.
    editor.dot_repeat.abandon_candidate();
    // The command is already in the history, so skip execute() and its save.
    editor
        .undo_stack
        .begin_compound_group(editor.cursor.line, editor.cursor.col);
    for _ in 0..count.max(1) {
        if editor.should_quit {
            break;
        }
        editor.mode = Mode::Normal;
        execute_command(editor, parse_command(&command));
    }
    editor
        .undo_stack
        .end_compound_group(editor.cursor.line, editor.cursor.col);
}

fn execute_command(editor: &mut Editor, cmd: Command) {
    let result = match cmd {
        command @ (Command::Write(_)
        | Command::ForceWrite(_)
        | Command::WriteAll
        | Command::WriteQuit
        | Command::WriteQuitIfModified
        | Command::WriteQuitAll
        | Command::WriteQuitAllIfModified) => save_commands::execute_write_command(editor, command),
        // :update is :w when the buffer is modified, otherwise nothing.
        Command::Update(_) if !editor.has_unsaved_changes() => CommandResult::Ok,
        Command::Update(path) => save_commands::execute_write_command(editor, Command::Write(path)),
        Command::Pwd => match std::env::current_dir() {
            Ok(cwd) => CommandResult::Message(cwd.display().to_string()),
            Err(e) => CommandResult::Error(format!("Cannot get working directory: {e}")),
        },

        Command::Quit if editor.has_pending_saves() => {
            CommandResult::Error("A requested write is still pending".into())
        }
        Command::Quit => {
            // If multiple panes, :q closes just the active pane after checking
            // the active buffer. If this is the last pane, quitting exits the
            // editor, so all dirty buffers must be accounted for.
            if editor.panes().len() > 1 {
                if editor.has_unsaved_changes() {
                    CommandResult::Error(
                        "No write since last change (add ! to override)".to_string(),
                    )
                } else {
                    editor.close_pane();
                    CommandResult::Ok
                }
            } else if editor.has_any_unsaved_changes() {
                let names = editor.unsaved_buffer_names();
                CommandResult::Error(format!(
                    "No write since last change in: {} (add ! to override)",
                    names.join(", ")
                ))
            } else {
                CommandResult::Quit
            }
        }

        Command::ForceQuit => {
            // Closing a split doesn't exit, so writes already requested must
            // still finish. Only the last pane abandons them.
            if editor.panes().len() == 1 {
                editor.discard_pending_saves();
            }
            close_pane_or_quit(editor)
        }

        Command::QuitAll if editor.has_pending_saves() => {
            CommandResult::Error("A requested write is still pending".into())
        }
        Command::QuitAll => {
            if editor.has_any_unsaved_changes() {
                let names = editor.unsaved_buffer_names();
                CommandResult::Error(format!(
                    "No write since last change in: {} (add ! to override)",
                    names.join(", ")
                ))
            } else {
                CommandResult::Quit
            }
        }

        Command::ForceQuitAll => {
            editor.discard_pending_saves();
            CommandResult::Quit
        }

        Command::Edit(path) => {
            if let Some(p) = path {
                match editor.open_file(p) {
                    Ok(()) => {
                        CommandResult::Message(format!("\"{}\"", editor.buffer().display_name()))
                    }
                    Err(e) => CommandResult::Error(format!("Error opening file: {}", e)),
                }
            } else if editor.buffer().path.is_some() {
                if editor.has_unsaved_changes() {
                    CommandResult::Error(
                        "No write since last change (add ! to override)".to_string(),
                    )
                } else {
                    match editor.reload() {
                        Ok(()) => CommandResult::Ok,
                        Err(e) => CommandResult::Error(format!("Error reloading: {}", e)),
                    }
                }
            } else {
                CommandResult::Error("No filename".to_string())
            }
        }

        Command::Reload => match editor.reload() {
            Ok(()) => CommandResult::Ok,
            Err(e) => CommandResult::Error(format!("Error reloading: {}", e)),
        },

        Command::GotoLine(line) => {
            editor.goto_line(line);
            CommandResult::Ok
        }

        Command::Next => {
            if editor.buffer_count() > 1 {
                editor.next_buffer();
                CommandResult::Message(format!(
                    "Buffer {}/{}",
                    editor.current_buffer_index() + 1,
                    editor.buffer_count()
                ))
            } else {
                CommandResult::Message("Only one buffer".to_string())
            }
        }

        Command::Prev => {
            if editor.buffer_count() > 1 {
                editor.prev_buffer();
                CommandResult::Message(format!(
                    "Buffer {}/{}",
                    editor.current_buffer_index() + 1,
                    editor.buffer_count()
                ))
            } else {
                CommandResult::Message("Only one buffer".to_string())
            }
        }

        Command::BufferFirst | Command::BufferLast => {
            if editor.buffer_count() > 1 {
                if matches!(cmd, Command::BufferFirst) {
                    editor.first_buffer();
                } else {
                    editor.last_buffer();
                }
                CommandResult::Message(format!(
                    "Buffer {}/{}",
                    editor.current_buffer_index() + 1,
                    editor.buffer_count()
                ))
            } else {
                CommandResult::Message("Only one buffer".to_string())
            }
        }

        Command::BufferDelete(force) => {
            if !force && editor.has_unsaved_changes() {
                CommandResult::Error("No write since last change (add ! to override)".to_string())
            } else {
                editor.close_current_buffer();
                CommandResult::Message("Buffer deleted".to_string())
            }
        }

        Command::Set(args) => match editor.set_options(&args) {
            Ok(Some(shown)) => CommandResult::Message(shown),
            Ok(None) => CommandResult::Ok,
            Err(error) => CommandResult::Error(error),
        },

        Command::LazyGit => CommandResult::RunExternal("lazygit".to_string()),

        Command::Suspend => {
            editor.pending_suspend = true;
            CommandResult::Ok
        }

        Command::Shell(shell_cmd) => {
            if shell_cmd.is_empty() {
                CommandResult::Error("No command specified".to_string())
            } else {
                CommandResult::RunExternal(shell_cmd)
            }
        }

        Command::VSplit(path) => match editor.vsplit(path) {
            Ok(()) => CommandResult::Ok,
            Err(e) => CommandResult::Error(format!("Error: {}", e)),
        },

        Command::HSplit(path) => match editor.hsplit(path) {
            Ok(()) => CommandResult::Ok,
            Err(e) => CommandResult::Error(format!("Error: {}", e)),
        },

        Command::Only => {
            editor.close_other_panes();
            CommandResult::Ok
        }

        Command::FindFiles => {
            editor.open_finder_files();
            CommandResult::Ok
        }

        Command::FindBuffers => {
            editor.open_finder_buffers();
            CommandResult::Ok
        }

        Command::BufferSearch => {
            editor.open_finder_buffer_lines();
            CommandResult::Ok
        }

        Command::LiveGrep => {
            editor.open_finder_grep();
            CommandResult::Ok
        }

        Command::SearchWord => {
            editor.open_finder_grep_word();
            CommandResult::Ok
        }

        Command::FindDiagnostics => {
            editor.open_finder_diagnostics();
            CommandResult::Ok
        }

        Command::GitChanges => {
            editor.open_finder_git_changes();
            CommandResult::Ok
        }

        Command::DiagnosticFloat => {
            let diagnostics = editor.diagnostics_for_line(editor.cursor.line);
            if !diagnostics.is_empty() {
                editor.show_diagnostic_float = true;
                CommandResult::Ok
            } else {
                CommandResult::Message("No diagnostics on this line".to_string())
            }
        }

        Command::MarkdownPreview => match editor.open_markdown_preview() {
            Ok(()) => CommandResult::Ok,
            Err(message) => CommandResult::Message(message.to_string()),
        },

        Command::NoHighlight => {
            editor.search_matches.clear();
            CommandResult::Ok
        }

        Command::Substitute {
            entire_file,
            pattern,
            replacement,
            global,
        } => {
            let count = editor.substitute(&pattern, &replacement, entire_file, global);
            if count > 0 {
                CommandResult::Message(format!("{} substitution(s)", count))
            } else {
                CommandResult::Message(format!("Pattern not found: {}", pattern))
            }
        }

        Command::ProjectReplace {
            pattern,
            replacement,
            global,
        } => match editor.preview_project_replace(&pattern, &replacement, global) {
            Ok(count) => {
                if count > 0 {
                    CommandResult::Message(format!("Previewing {} project replacement(s)", count))
                } else {
                    CommandResult::Message(format!("Pattern not found in project: {}", pattern))
                }
            }
            Err(message) => CommandResult::Error(message),
        },

        Command::ProjectReplaceApply => match editor.apply_project_replace_preview() {
            Ok(message) => CommandResult::Message(message),
            Err(message) => CommandResult::Error(message),
        },

        Command::NewFile(path) => {
            // Resolve path relative to project root
            let full_path = if path.is_absolute() {
                path
            } else {
                editor.working_directory().join(&path)
            };

            // Create parent directories if needed
            if let Some(parent) = full_path.parent() {
                if !parent.exists() {
                    if let Err(e) = std::fs::create_dir_all(parent) {
                        CommandResult::Error(format!("Failed to create directories: {}", e))
                    } else {
                        create_and_open_file(editor, full_path)
                    }
                } else {
                    create_and_open_file(editor, full_path)
                }
            } else {
                create_and_open_file(editor, full_path)
            }
        }

        Command::DeleteFile => {
            // Get current file path
            if let Some(path) = editor.buffer().path.clone() {
                CommandResult::ConfirmDelete(path)
            } else {
                CommandResult::Error("No file to delete (buffer has no path)".to_string())
            }
        }

        Command::DeleteFileForce => {
            // Get current file path and delete without confirmation
            if let Some(path) = editor.buffer().path.clone() {
                match std::fs::remove_file(&path) {
                    Ok(_) => {
                        // Close the buffer
                        editor.close_current_buffer();
                        CommandResult::Message(format!("Deleted: {}", path.display()))
                    }
                    Err(e) => CommandResult::Error(format!("Failed to delete: {}", e)),
                }
            } else {
                CommandResult::Error("No file to delete (buffer has no path)".to_string())
            }
        }

        Command::RenameFile(new_name) => {
            if let Some(old_path) = editor.buffer().path.clone() {
                // Resolve new path - if just a name, keep in same directory
                let new_path = if new_name.is_absolute() {
                    new_name
                } else if new_name.components().count() == 1 {
                    // Just a filename, keep in same directory
                    old_path
                        .parent()
                        .unwrap_or(std::path::Path::new("."))
                        .join(&new_name)
                } else {
                    // Relative path, resolve from project root
                    editor.working_directory().join(&new_name)
                };

                rename_file_impl(editor, old_path, new_path)
            } else {
                CommandResult::Error("No file to rename (buffer has no path)".to_string())
            }
        }

        Command::MakeDir(path) => {
            // Resolve path relative to project root
            let full_path = if path.is_absolute() {
                path
            } else {
                editor.working_directory().join(&path)
            };

            match std::fs::create_dir_all(&full_path) {
                Ok(_) => {
                    CommandResult::Message(format!("Created directory: {}", full_path.display()))
                }
                Err(e) => CommandResult::Error(format!("Failed to create directory: {}", e)),
            }
        }

        Command::ToggleExplorer => {
            editor.toggle_explorer();
            CommandResult::Ok
        }

        Command::OpenExplorer => {
            editor.open_explorer();
            CommandResult::Ok
        }

        Command::Format => save_commands::execute_format(editor),

        Command::LspRestart => {
            editor.pending_lsp_action = Some(LspAction::Restart);
            CommandResult::Ok
        }

        Command::CodeAction => {
            // Trigger code actions picker
            editor.pending_lsp_action = Some(LspAction::CodeActions);
            CommandResult::Ok
        }

        Command::Rename(new_name) => {
            // Trigger LSP rename
            editor.pending_lsp_action = Some(LspAction::RenameSymbol(new_name.clone()));
            CommandResult::Message(format!("Renaming to '{}'...", new_name))
        }

        Command::RenamePrompt => {
            // The prompt opens once the server answers prepareRename
            editor.pending_lsp_action = Some(LspAction::PrepareRename);
            CommandResult::Ok
        }

        Command::HarpoonAdd => {
            if let Some(path) = editor.buffer().path.clone() {
                let msg = editor.harpoon.add_file(&path);
                CommandResult::Message(msg)
            } else {
                CommandResult::Error("Cannot add unsaved buffer to harpoon".to_string())
            }
        }

        Command::HarpoonMenu => {
            editor.open_finder_harpoon();
            CommandResult::Ok
        }

        Command::HarpoonJump(slot) => {
            if let Some(path) = editor.harpoon.get_slot(slot).cloned() {
                match editor.open_file(path) {
                    Ok(_) => CommandResult::Ok,
                    Err(e) => CommandResult::Error(format!("Error opening file: {}", e)),
                }
            } else {
                CommandResult::Error(format!("Harpoon slot {} is empty", slot))
            }
        }

        Command::ToggleTerminal => {
            editor.floating_terminal.toggle();
            CommandResult::Ok
        }
        Command::TerminalNew(name) => match editor.floating_terminal.create_session(name) {
            Ok(message) => CommandResult::Message(message),
            Err(e) => CommandResult::Error(format!("Terminal new failed: {}", e)),
        },
        Command::TerminalNext => match editor.floating_terminal.next_session() {
            Ok(message) => CommandResult::Message(message),
            Err(e) => CommandResult::Error(format!("Terminal next failed: {}", e)),
        },
        Command::TerminalPrev => match editor.floating_terminal.previous_session() {
            Ok(message) => CommandResult::Message(message),
            Err(e) => CommandResult::Error(format!("Terminal previous failed: {}", e)),
        },
        Command::TerminalList => CommandResult::Message(editor.floating_terminal.list_sessions()),
        Command::TerminalPicker => {
            editor.open_terminal_picker();
            CommandResult::Ok
        }
        Command::TerminalSelect(index) => match editor.floating_terminal.select_session(index) {
            Ok(message) => CommandResult::Message(message),
            Err(e) => CommandResult::Error(format!("Terminal select failed: {}", e)),
        },
        Command::TerminalRename(position, name) => {
            let result = match position {
                Some(position) => editor.floating_terminal.rename_session(position, name),
                None => editor.floating_terminal.rename_active_session(name),
            };
            match result {
                Ok(message) => CommandResult::Message(message),
                Err(e) => CommandResult::Error(format!("Terminal rename failed: {}", e)),
            }
        }
        Command::TerminalRenamePrompt => {
            if let Some(session) = editor
                .floating_terminal
                .session_infos()
                .into_iter()
                .find(|session| session.active)
            {
                editor.enter_command_mode_with_input(format!(
                    "termrename {} {}",
                    session.position, session.name
                ));
                CommandResult::Ok
            } else {
                CommandResult::Error("Terminal rename failed: No terminal session".to_string())
            }
        }
        Command::TerminalKill => {
            editor.floating_terminal.close();
            CommandResult::Message("Terminal killed".to_string())
        }

        // Copilot commands - these are handled by main.rs through editor flags
        Command::CopilotAuth => {
            editor.pending_copilot_action = Some(crate::editor::CopilotAction::Auth);
            CommandResult::Ok
        }
        Command::CopilotSignOut => {
            editor.pending_copilot_action = Some(crate::editor::CopilotAction::SignOut);
            CommandResult::Ok
        }
        Command::CopilotStatus => {
            editor.pending_copilot_action = Some(crate::editor::CopilotAction::Status);
            CommandResult::Ok
        }
        Command::CopilotToggle => {
            editor.pending_copilot_action = Some(crate::editor::CopilotAction::Toggle);
            CommandResult::Ok
        }

        // Theme commands
        Command::Theme(name) => {
            if editor.set_theme(&name) {
                CommandResult::Message(format!("Theme set to '{}'", name))
            } else {
                CommandResult::Error(format!("Theme '{}' not found", name))
            }
        }
        Command::Themes => {
            editor.open_theme_picker();
            CommandResult::Ok
        }
        Command::Keymaps => {
            editor.open_keymaps_picker();
            CommandResult::Ok
        }
        Command::CheckHealth => {
            editor.open_health_report();
            CommandResult::Ok
        }
        Command::ToolInstall => {
            editor.open_tool_install_report();
            CommandResult::Ok
        }
        Command::FlightRecorder => {
            editor.open_flight_recorder_report();
            CommandResult::Ok
        }
        Command::Jump => {
            editor.start_labeled_jump();
            CommandResult::Ok
        }
        Command::ConfigOpen => match editor.open_user_config_file() {
            Ok(path) => CommandResult::Message(format!("Opened config: {}", path.display())),
            Err(message) => CommandResult::Error(message),
        },
        Command::ConfigDefaults => {
            editor.open_config_defaults_preview();
            CommandResult::Ok
        }

        Command::Macros => {
            editor.open_macros_view();
            CommandResult::Ok
        }

        Command::MacroEdit(register) => match editor.open_macro_edit_buffer(register) {
            Ok(()) => CommandResult::Message(format!(
                "Editing macro @{register} (:w applies the notation)"
            )),
            Err(message) => CommandResult::Error(message),
        },

        Command::Marks => {
            editor.open_finder_marks();
            CommandResult::Ok
        }

        Command::DeleteMarks(arg) => {
            use crate::editor::Marks;

            let buffer_key = editor
                .buffer()
                .path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| format!("buffer_{}", editor.current_buffer_index()));

            let marks_to_delete = Marks::parse_delmarks_arg(&arg);
            let mut deleted_count = 0;

            for mark in marks_to_delete {
                if editor.marks.delete(&buffer_key, mark) {
                    deleted_count += 1;
                }
            }

            if deleted_count > 0 {
                CommandResult::Message(format!(
                    "Deleted {} mark{}",
                    deleted_count,
                    if deleted_count == 1 { "" } else { "s" }
                ))
            } else {
                CommandResult::Message("No marks deleted".to_string())
            }
        }

        Command::DeleteMarksAll => {
            let buffer_key = editor
                .buffer()
                .path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| format!("buffer_{}", editor.current_buffer_index()));

            let deleted_count = editor.marks.delete_all_local(&buffer_key);

            if deleted_count > 0 {
                CommandResult::Message(format!(
                    "Deleted {} mark{}",
                    deleted_count,
                    if deleted_count == 1 { "" } else { "s" }
                ))
            } else {
                CommandResult::Message("No local marks to delete".to_string())
            }
        }

        Command::Unknown(cmd) => {
            if cmd.is_empty() {
                CommandResult::Ok
            } else {
                CommandResult::Error(format!("Not an editor command: {}", cmd))
            }
        }
    };

    // Handle the result
    match result {
        CommandResult::Ok => {}
        CommandResult::Message(msg) => {
            editor.set_status(msg);
        }
        CommandResult::Error(err) => {
            editor.set_error(format!("E: {}", err));
        }
        CommandResult::Quit => {
            editor.should_quit = true;
        }
        CommandResult::RunExternal(cmd) => {
            editor.pending_external_command = Some(cmd);
        }
        CommandResult::ConfirmDelete(path) => {
            editor.set_status(format!(
                "Delete {}? Use :delete! to confirm",
                path.display()
            ));
        }
    }
}

/// Execute a leader key action
pub fn execute_leader_action(editor: &mut Editor, action: &LeaderAction) {
    editor.leader_sequence = None;
    editor.leader_sequence_start = None;
    editor.leader_pending_action = None;

    match action {
        LeaderAction::Command(cmd_str) => {
            // Parse and execute the command
            let cmd = parse_command(cmd_str);
            execute_command(editor, cmd);
        }
        LeaderAction::Keys(keys) => {
            // Execute each key in the sequence
            if !crate::remap::begin(editor) {
                return;
            }
            for key in keys {
                if editor.remap.aborted() {
                    break;
                }
                handle_normal_mode(editor, *key);
            }
            crate::remap::finish(editor);
        }
    }
}

#[cfg(test)]
mod tests {
    mod control_chars;
    mod ctrl_key_arguments;
    mod file_openers;
    mod final_newline;
    mod finder;
    mod hover;
    mod key_log;
    mod lsp_pickers;
    mod normal_interrupt;
    mod remap;
    mod replay;
    mod set_options;
    mod shutdown;
    mod split_buffers;
    mod suspend;
    mod theme_picker;
    mod viewport_rendering;
    mod zero_size;

    use super::{
        INACTIVE_PANE_TEXT_KEEP, PartialRenderKind, RenderLineColors, RenderLineContext,
        RenderLineContextFactory, RenderLineTextScope, RenderTextOptions, Terminal,
        UNNECESSARY_TEXT_KEEP, apply_diagnostic_underline, apply_labeled_jump_style,
        diagnostic_at_col, diagnostic_underline_color, execute_command, execute_leader_action,
        fade_toward, finder_preview_match_ranges, fit_message, ghost_text_cursor_at_end,
        handle_insert_mode, handle_key, has_vim_error_prefix, render_line_text_with_context,
        replace_completion_text, restore_after_labeled_jump, should_show_floating_terminal_cursor,
    };
    use crate::commands::{Command, CommandPopupMode};
    use crate::config::{KeymapEntry, Settings};
    use crate::editor::{Editor, Mode, RegisterContent};
    use crate::explorer::{ExplorerAction, FlatNode};
    use crate::finder::FinderMode;
    use crate::floating_terminal::TerminalCursorShape;
    use crate::input::Motion;
    use crate::lsp::types::{
        CompletionItem, CompletionKind, Diagnostic, DiagnosticSeverity, DiagnosticTags,
    };
    use crate::syntax::{HighlightSpan, SyntaxStyle};
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line};
    use alacritty_terminal::term::{Config as AlacrittyConfig, Term as AlacrittyTerm};
    use alacritty_terminal::vte::ansi::Processor as VteProcessor;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use crossterm::style::{Color, SetBackgroundColor, SetForegroundColor};
    use std::cell::RefCell;
    use std::fmt::Write as FmtWrite;
    use std::io::{self, Write};
    use std::path::Path;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    #[derive(Clone, Copy)]
    struct ReplayDimensions {
        rows: usize,
        cols: usize,
    }

    impl Dimensions for ReplayDimensions {
        fn total_lines(&self) -> usize {
            self.rows
        }

        fn screen_lines(&self) -> usize {
            self.rows
        }

        fn columns(&self) -> usize {
            self.cols
        }
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn shift_key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT)
    }

    fn ctrl_key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn alt_key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT)
    }

    fn enter_key() -> KeyEvent {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }

    fn up_key() -> KeyEvent {
        KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)
    }

    fn down_key() -> KeyEvent {
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)
    }

    fn left_key() -> KeyEvent {
        KeyEvent::new(KeyCode::Left, KeyModifiers::NONE)
    }

    fn right_key() -> KeyEvent {
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE)
    }

    fn backspace_key() -> KeyEvent {
        KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)
    }

    fn esc_key() -> KeyEvent {
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)
    }

    fn numbered_lines(count: usize) -> Vec<String> {
        (1..=count).map(|line| format!("line {}", line)).collect()
    }

    #[derive(Default)]
    struct SharedOutputState {
        bytes: Vec<u8>,
        writes: usize,
        flushes: usize,
    }

    #[derive(Clone, Default)]
    struct SharedOutput(Rc<RefCell<SharedOutputState>>);

    impl SharedOutput {
        fn into_string(&self) -> String {
            String::from_utf8(self.0.borrow().bytes.clone())
                .expect("terminal output should be utf-8")
        }

        fn write_count(&self) -> usize {
            self.0.borrow().writes
        }

        fn flush_count(&self) -> usize {
            self.0.borrow().flushes
        }
    }

    impl Write for SharedOutput {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut state = self.0.borrow_mut();
            state.writes += 1;
            state.bytes.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.borrow_mut().flushes += 1;
            Ok(())
        }
    }

    fn render_editor_to_string(editor: &Editor) -> String {
        crossterm::style::force_color_output(true);
        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal.render(editor).expect("render should succeed");
        output.into_string()
    }

    fn bufferline_test_editor(size: (u16, u16), names: &[&str]) -> Editor {
        let tmp = unique_temp_dir("nevi_bufferline_test");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let mut editor = Editor::default();
        editor.settings.editor.bufferline = true;
        editor.set_size(size.0, size.1);
        for name in names {
            let path = tmp.join(name);
            std::fs::write(&path, "content\n").expect("write buffer");
            editor.open_file(path).expect("open buffer");
        }
        let _ = std::fs::remove_dir_all(&tmp);
        editor
    }

    #[test]
    fn bufferline_renders_entries_active_state_and_modified_glyph() {
        let mut editor = bufferline_test_editor((80, 24), &["first.rs", "second.rs"]);
        editor.buffer_mut().dirty = true;

        let rendered = render_editor_to_string(&editor);
        let row = screen_row_text(&rendered, 0);

        assert!(
            row.contains("first.rs"),
            "bufferline shows first buffer: {row:?}"
        );
        assert!(
            row.contains("second.rs"),
            "bufferline shows active buffer: {row:?}"
        );
        assert!(
            row.contains(editor.ui_glyphs().modified),
            "bufferline shows modified glyph: {row:?}"
        );
        assert!(
            rendered.contains("\x1b[1m second.rs"),
            "active buffer is bold in the ANSI stream: {rendered:?}"
        );
    }

    #[test]
    fn bufferline_clips_to_terminal_width_and_keeps_active_buffer_visible() {
        let editor = bufferline_test_editor(
            (24, 12),
            &["one.rs", "two.rs", "three.rs", "four.rs", "five.rs"],
        );

        let row = screen_row_text(&render_editor_to_string(&editor), 0);

        assert!(
            row.contains("five.rs"),
            "active buffer remains visible: {row:?}"
        );
        assert!(
            row.chars().count() <= 24,
            "bufferline exceeds terminal width: {row:?}"
        );
    }

    #[test]
    fn bufferline_truncates_an_overlong_label_with_ellipsis() {
        let editor = bufferline_test_editor((12, 12), &["a_very_long_buffer_name.rs"]);

        let row = screen_row_text(&render_editor_to_string(&editor), 0);

        assert!(
            row.contains('…'),
            "overlong label is truncated with ellipsis: {row:?}"
        );
        assert!(
            !row.contains("long_buffer_name"),
            "full overlong label is not shown: {row:?}"
        );
        assert!(
            row.chars().count() <= 12,
            "truncated label still fits the terminal: {row:?}"
        );
    }

    #[test]
    fn bufferline_offsets_panes_for_both_split_orientations() {
        let mut vertical = Editor::default();
        vertical.settings.editor.bufferline = true;
        vertical.set_size(80, 24);
        vertical.vsplit(None).expect("vertical split");
        assert!(
            vertical.panes().iter().all(|pane| pane.rect.y == 1),
            "vertical panes start below the bufferline"
        );
        assert_eq!(vertical.panes()[0].rect.height, vertical.text_rows() as u16);

        let mut horizontal = Editor::default();
        horizontal.settings.editor.bufferline = true;
        horizontal.set_size(80, 24);
        horizontal.hsplit(None).expect("horizontal split");
        assert!(
            horizontal.panes().iter().all(|pane| pane.rect.y >= 1),
            "horizontal panes start below the bufferline"
        );
        let total_height: u16 = horizontal.panes().iter().map(|pane| pane.rect.height).sum();
        let separator_rows = horizontal.panes().len() as u16 - 1;
        assert_eq!(total_height + separator_rows, horizontal.text_rows() as u16);
    }

    #[test]
    fn bufferline_offsets_explorer_below_the_bar() {
        let mut editor = Editor::default();
        editor.settings.editor.bufferline = true;
        editor.set_size(80, 24);
        editor.explorer.flat_view = vec![
            crate::explorer::FlatNode {
                path: PathBuf::from("/proj"),
                name: "proj".to_string(),
                is_dir: true,
                depth: 0,
                is_expanded: true,
            },
            crate::explorer::FlatNode {
                path: PathBuf::from("/proj/src"),
                name: "src".to_string(),
                is_dir: true,
                depth: 1,
                is_expanded: true,
            },
            crate::explorer::FlatNode {
                path: PathBuf::from("/proj/src/main.rs"),
                name: "main.rs".to_string(),
                is_dir: false,
                depth: 2,
                is_expanded: false,
            },
        ];
        editor.explorer.selected = 2;
        editor.explorer.root = Some(PathBuf::from("/proj"));

        let rendered = render_explorer_to_string(&editor);

        assert!(
            screen_row_text(&rendered, 0).is_empty(),
            "row 0 is the bufferline row, explorer must not paint there"
        );
        assert!(
            screen_row_text(&rendered, 1).contains("proj"),
            "explorer header starts one row below the bufferline"
        );
    }

    #[test]
    fn explorer_prompts_align_with_cursor_with_and_without_bufferline() {
        for bufferline in [false, true] {
            for search in [false, true] {
                let mut editor = explorer_test_editor();
                editor.settings.editor.bufferline = bufferline;
                editor.set_size(80, 24);
                editor.mode = Mode::Explorer;
                if !search {
                    // Add / rename moved into a box: see the explorer_prompt tests.
                    continue;
                }
                editor.explorer.start_search();
                editor.explorer.search_buffer = "a".to_string();
                editor.explorer.search_cursor = 1;

                let output = SharedOutput::default();
                let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
                terminal.render_explorer(&editor).expect("render explorer");
                terminal.position_cursor(&editor).expect("position cursor");
                let rendered = output.into_string();
                let (row, col) = final_cursor_cell(&rendered);
                assert!(screen_row_text(&rendered, row).starts_with("/a"));
                assert_eq!(row, editor.text_rows() - 1 + usize::from(bufferline));
                assert_eq!(col, 2);
            }
        }
    }

    /// The explorer search bar as drawn, without colors: "/", the query,
    /// then padding and the match count, or "…" when the query is too long.
    fn explorer_search_bar(search: &str) -> (String, usize) {
        let mut editor = explorer_test_editor();
        editor.mode = Mode::Explorer;
        editor.explorer.start_search();
        editor.explorer.search_buffer = search.to_string();
        editor.explorer.search_cursor = search.chars().count();
        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal.render_explorer(&editor).expect("render explorer");
        let plain = without_ansi(&output.into_string());
        let bar = &plain[plain.rfind('/').expect("search bar")..];
        let bar = bar.split('│').next().unwrap_or(bar).to_string();
        (bar, editor.explorer.width as usize)
    }

    /// Typing a long non-ASCII search panicked: the query was cut at a
    /// byte offset that landed inside a character.
    #[test]
    fn explorer_search_cuts_a_long_wide_query_inside_the_sidebar() {
        use unicode_width::UnicodeWidthStr;
        let (bar, width) = explorer_search_bar(&format!("a{}", "日本語".repeat(20)));
        assert!(bar.starts_with("/a日本語") && bar.ends_with('…'), "{bar:?}");
        assert_eq!(UnicodeWidthStr::width(bar.as_str()), width, "{bar:?}");
        // Without the "a" the last wide char would straddle the edge: it is
        // dropped and the column it leaves is blanked.
        let (bar, width) = explorer_search_bar(&"日本語".repeat(20));
        assert!(bar.starts_with("/日本語") && bar.ends_with("… "), "{bar:?}");
        assert_eq!(UnicodeWidthStr::width(bar.as_str()), width, "{bar:?}");
    }

    #[test]
    fn explorer_search_ascii_bar_is_unchanged() {
        let long = "abcdefghij".repeat(10);
        let (bar, width) = explorer_search_bar(&long);
        assert_eq!(bar, format!("/{}…", &long[..width - 2]));
        let (bar, width) = explorer_search_bar("src");
        assert_eq!(
            bar,
            format!("/src{:pad$}No matches", "", pad = width - 1 - 3 - 10)
        );
    }

    /// The explorer and the cursor, as one frame shows them.
    fn render_explorer_with_cursor(editor: &Editor) -> (String, (usize, usize)) {
        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal.render_explorer(editor).expect("render explorer");
        terminal.position_cursor(editor).expect("position cursor");
        let rendered = output.into_string();
        let cursor = final_cursor_cell(&rendered);
        (rendered, cursor)
    }

    #[test]
    fn explorer_add_asks_under_the_selected_row_with_its_folder() {
        for bufferline in [false, true] {
            let mut editor = explorer_test_editor();
            editor.settings.editor.bufferline = bufferline;
            editor.mode = Mode::Explorer;
            editor.explorer.start_add();
            editor.explorer.input_insert('x');

            // Header, then src, then main.rs (selected): the box starts below it.
            let selected_row = 2 + usize::from(bufferline);
            let (rendered, cursor) = render_explorer_with_cursor(&editor);
            let row = |r: usize| screen_row_text(&rendered, r);
            assert!(
                row(selected_row + 1).contains("New file"),
                "{:?}",
                row(selected_row + 1)
            );
            assert!(
                row(selected_row + 2).starts_with("  │ src/x"),
                "{:?}",
                row(selected_row + 2)
            );
            assert!(row(selected_row + 3).contains("end with / for a folder"));
            // After "  │ src/x".
            assert_eq!(cursor, (selected_row + 2, 9));
        }
    }

    #[test]
    fn explorer_add_cursor_counts_cells_for_wide_and_accented_names() {
        // After "  │ src/" (8 cells), then the name's own width.
        for (name, cursor_col) in [("café", 12), ("日本語", 14), ("e\u{301}x", 10)] {
            let mut editor = explorer_test_editor();
            editor.settings.editor.bufferline = false;
            editor.mode = Mode::Explorer;
            editor.explorer.start_add();
            for ch in name.chars() {
                editor.explorer.input_insert(ch);
            }
            let (rendered, cursor) = render_explorer_with_cursor(&editor);
            assert!(rendered.contains(name), "{name}");
            assert_eq!(cursor, (4, cursor_col), "{name}");

            // Back over the last char: one cell for é and x, two for 語.
            editor.explorer.input_cursor_left();
            let (_, cursor) = render_explorer_with_cursor(&editor);
            let last = name.chars().last().map(crate::finder::row::cell_width);
            assert_eq!(cursor, (4, cursor_col - last.unwrap_or(0)), "{name}");
        }
    }

    #[test]
    fn explorer_prompt_opens_above_a_row_at_the_bottom() {
        let mut editor = explorer_test_editor();
        editor.explorer.flat_view.truncate(1);
        editor
            .explorer
            .flat_view
            .extend((0..40).map(|i| crate::explorer::FlatNode {
                path: PathBuf::from(format!("/proj/f{i}.txt")),
                name: format!("f{i}.txt"),
                is_dir: false,
                depth: 1,
                is_expanded: false,
            }));
        editor.explorer.selected = 40;
        editor.explorer.start_rename();

        let prompt = super::explorer_prompt::prompt_box(&editor).expect("prompt");
        // The last list row is the selection; the box ends right above it.
        let selected_row = editor.text_rows() as u16 - 1;
        assert_eq!(prompt.y + 3, selected_row);
        assert_eq!(prompt.title, "Rename");
        assert_eq!(prompt.prefix, "", "files at the root have no folder");
    }

    #[test]
    fn explorer_delete_is_red_names_the_file_and_takes_one_key() {
        let tmp = unique_temp_dir("nevi_explorer_delete");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let file = tmp.join("notes.txt");
        std::fs::write(&file, "x").expect("write file");

        let mut editor = Editor::default();
        editor.set_size(120, 30);
        editor.mode = Mode::Explorer;
        editor.explorer.visible = true;
        editor.explorer.root = Some(tmp.clone());
        editor.explorer.flat_view = vec![
            crate::explorer::FlatNode {
                path: tmp.clone(),
                name: "tmp".to_string(),
                is_dir: true,
                depth: 0,
                is_expanded: true,
            },
            crate::explorer::FlatNode {
                path: file.clone(),
                name: "notes.txt".to_string(),
                is_dir: false,
                depth: 1,
                is_expanded: false,
            },
        ];
        editor.explorer.selected = 1;

        editor.explorer.start_delete();
        let (rendered, _) = render_explorer_with_cursor(&editor);
        let error = foreground_sequence(editor.theme().diagnostic.error);
        assert!(rendered.contains("Delete notes.txt?"));
        assert!(rendered.contains("can't be undone"));
        assert!(rendered.contains(&format!("{error}\x1b[1mDelete notes.txt?")));

        // Anything but y or n is ignored; n keeps the file.
        handle_key(&mut editor, key('x'));
        assert!(editor.explorer.has_pending_action());
        handle_key(&mut editor, key('n'));
        assert!(!editor.explorer.has_pending_action());
        assert!(file.exists());

        // y deletes at once, no Enter.
        editor.explorer.start_delete();
        handle_key(&mut editor, key('y'));
        assert!(!editor.explorer.has_pending_action());
        assert!(!file.exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn explorer_delete_warns_about_unsaved_changes() {
        let mut editor = explorer_test_editor();
        editor.buffer_mut().path = Some(fake_abs("/proj/src/main.rs"));
        editor.buffer_mut().dirty = true;
        editor.explorer.start_delete();
        let prompt = super::explorer_prompt::prompt_box(&editor).expect("prompt");
        assert_eq!(prompt.body, Some("has unsaved changes"));

        editor.explorer.selected = 1;
        editor.explorer.start_delete();
        let prompt = super::explorer_prompt::prompt_box(&editor).expect("prompt");
        assert_eq!(prompt.title, "Delete src?");
        assert_eq!(prompt.body, Some("folder, files with unsaved changes"));
    }

    #[test]
    fn wheel_scrolled_frame_renders_from_new_viewport() {
        let mut editor = Editor::default();
        let content: String = (1..=100).map(|i| format!("line{i}\n")).collect();
        editor.replace_buffer_content(&content);
        editor.set_size(120, 40);
        editor.update_pane_rects();

        // Three wheel ticks = 9 lines; the frame must start at line 10.
        let (col, row) = (30, 10);
        for _ in 0..3 {
            crate::mouse::handle_mouse_event(
                &mut editor,
                crossterm::event::MouseEvent {
                    kind: crossterm::event::MouseEventKind::ScrollDown,
                    column: col,
                    row,
                    modifiers: crossterm::event::KeyModifiers::empty(),
                },
            );
        }
        assert_eq!(editor.viewport_offset, 9);

        let rendered = render_editor_to_string(&editor);
        assert!(
            rendered.contains("line10"),
            "scrolled frame shows line 10 first"
        );
        assert!(
            !rendered.contains("line1\x1b") && !rendered.contains(" 1 "),
            "line 1 no longer on screen"
        );
    }

    #[test]
    fn floating_terminal_cursor_visibility_respects_child_and_local_state() {
        assert!(should_show_floating_terminal_cursor(
            false,
            false,
            TerminalCursorShape::Block,
        ));
        assert!(!should_show_floating_terminal_cursor(
            true,
            false,
            TerminalCursorShape::Block,
        ));
        assert!(!should_show_floating_terminal_cursor(
            false,
            true,
            TerminalCursorShape::Block,
        ));
        assert!(!should_show_floating_terminal_cursor(
            false,
            false,
            TerminalCursorShape::Hidden,
        ));
    }

    #[test]
    fn ghost_text_only_shows_when_cursor_is_at_the_true_end_of_line() {
        // line_len excludes the trailing newline, so col == len is true "end".
        assert!(ghost_text_cursor_at_end(5, 5));
        // A trailing char still after the cursor must not count as "at end".
        assert!(!ghost_text_cursor_at_end(4, 5));
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "floating terminal falls back to /bin/sh when SHELL is unset; see WINDOWS.md"
    )]
    fn terminal_only_render_writes_one_complete_frame() {
        crossterm::style::force_color_output(true);
        let mut editor = Editor::default();
        editor.set_size(100, 40);
        editor
            .floating_terminal
            .create_session(Some("single-write-frame".to_string()))
            .expect("test terminal session");

        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal
            .render_terminal_only(&editor)
            .expect("terminal-only render");

        assert_eq!(
            output.write_count(),
            1,
            "one logical popup frame must reach the host in one write"
        );
        assert_eq!(
            output.flush_count(),
            1,
            "one logical popup frame must be presented by one final flush"
        );
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "hangs: ConPTY reader thread never sees EOF on close; see WINDOWS.md"
    )]
    fn terminal_only_render_hides_cursor_without_synchronized_updates() {
        crossterm::style::force_color_output(true);
        let mut editor = Editor::default();
        editor.set_size(100, 40);
        editor
            .floating_terminal
            .create_session(Some("atomic-frame".to_string()))
            .expect("test terminal session");

        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal
            .render_terminal_only(&editor)
            .expect("terminal-only render");

        let rendered = output.into_string();
        assert!(
            rendered.starts_with("\x1b[?25l"),
            "frame must hide the host cursor before painting: {rendered:?}"
        );
        assert!(
            !rendered.contains("\x1b[?2026h") && !rendered.contains("\x1b[?2026l"),
            "incremental cursor-positioned redraws must not use DEC 2026: {rendered:?}"
        );
        assert!(
            rendered.ends_with("\x1b[?25h"),
            "visible child cursor should be restored after painting: {rendered:?}"
        );
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "hangs: ConPTY reader thread never sees EOF on close; see WINDOWS.md"
    )]
    fn terminal_only_frame_replaces_every_underlying_popup_cell() {
        crossterm::style::force_color_output(true);
        let mut editor = Editor::default();
        editor.set_size(100, 40);
        editor
            .floating_terminal
            .create_session(Some("coverage-frame".to_string()))
            .expect("test terminal session");

        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal
            .render_terminal_only(&editor)
            .expect("terminal-only render");

        let dimensions = ReplayDimensions {
            rows: 40,
            cols: 100,
        };
        let mut replay = AlacrittyTerm::new(AlacrittyConfig::default(), &dimensions, VoidListener);
        let mut processor: VteProcessor = VteProcessor::new();
        let mut seeded_background = String::new();
        for row in 1..=dimensions.rows {
            write!(
                seeded_background,
                "\x1b[{row};1H{}",
                "X".repeat(dimensions.cols)
            )
            .expect("seed background");
        }
        processor.advance(&mut replay, seeded_background.as_bytes());
        processor.advance(&mut replay, output.into_string().as_bytes());

        let (popup_width, popup_height) =
            crate::floating_terminal::popup_size_for_screen(100, 40, 0.9, 0.9);
        let popup_x = (100 - popup_width) / 2;
        let popup_y = (40 - popup_height) / 2;
        let mut stale = Vec::new();
        for row in popup_y..popup_y + popup_height {
            for col in popup_x..popup_x + popup_width {
                if replay.grid()[Line(row as i32)][Column(col as usize)].c == 'X' {
                    stale.push((row, col));
                }
            }
        }

        assert!(
            stale.is_empty(),
            "floating terminal left underlying cells visible at {stale:?}"
        );
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "floating terminal falls back to /bin/sh when SHELL is unset; see WINDOWS.md"
    )]
    fn floating_terminal_wide_glyph_does_not_overflow_right_border() {
        crossterm::style::force_color_output(true);
        let mut editor = Editor::default();
        editor.set_size(100, 40);
        editor
            .floating_terminal
            .create_session(Some("wide-glyph-frame".to_string()))
            .expect("test terminal session");
        editor.floating_terminal.process_bytes("🦀".as_bytes());

        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal
            .render_terminal_only(&editor)
            .expect("terminal-only render");

        let dimensions = ReplayDimensions {
            rows: 40,
            cols: 100,
        };
        let mut replay = AlacrittyTerm::new(AlacrittyConfig::default(), &dimensions, VoidListener);
        let mut processor: VteProcessor = VteProcessor::new();
        let mut seeded_background = String::new();
        for row in 1..=dimensions.rows {
            write!(
                seeded_background,
                "\x1b[{row};1H{}",
                "X".repeat(dimensions.cols)
            )
            .expect("seed background");
        }
        processor.advance(&mut replay, seeded_background.as_bytes());
        processor.advance(&mut replay, output.into_string().as_bytes());

        let (popup_width, popup_height) =
            crate::floating_terminal::popup_size_for_screen(100, 40, 0.9, 0.9);
        let popup_x = (100 - popup_width) / 2;
        let popup_y = (40 - popup_height) / 2;
        let content_row = Line((popup_y + 1) as i32);
        let right_border_col = Column((popup_x + popup_width - 1) as usize);
        let outside_col = Column((popup_x + popup_width) as usize);

        assert_eq!(
            replay.grid()[content_row][right_border_col].c,
            '│',
            "wide glyph must not displace the configured right border"
        );
        assert_eq!(
            replay.grid()[content_row][outside_col].c,
            'X',
            "wide glyph must not paint beyond the popup"
        );
    }

    fn render_completion_to_string(editor: &Editor) -> String {
        crossterm::style::force_color_output(true);
        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal
            .render_completion(editor)
            .expect("completion render should succeed");
        output.into_string()
    }

    fn render_signature_help_to_string(editor: &Editor) -> String {
        crossterm::style::force_color_output(true);
        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal
            .render_signature_help(editor)
            .expect("signature help render should succeed");
        output.into_string()
    }

    fn render_hover_to_string(editor: &Editor) -> String {
        crossterm::style::force_color_output(true);
        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal
            .render_hover(editor)
            .expect("hover render should succeed");
        output.into_string()
    }

    fn render_diagnostic_float_to_string(editor: &Editor) -> String {
        crossterm::style::force_color_output(true);
        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal
            .render_diagnostic_float(editor)
            .expect("diagnostic float render should succeed");
        output.into_string()
    }

    fn render_finder_to_string(editor: &Editor, inherited_background: Color) -> String {
        crossterm::style::force_color_output(true);
        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        crossterm::execute!(terminal.stdout, SetBackgroundColor(inherited_background))
            .expect("seed inherited terminal background");
        terminal
            .render_finder(editor)
            .expect("finder render should succeed");
        output.into_string()
    }

    fn render_explorer_to_string(editor: &Editor) -> String {
        crossterm::style::force_color_output(true);
        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal
            .render_explorer(editor)
            .expect("explorer render should succeed");
        output.into_string()
    }

    /// An absolute path that is never created on disk. Diagnostics reach the
    /// explorer through `file://` URIs, which need a drive letter on Windows,
    /// so there it lives on `C:`.
    fn fake_abs(path: &str) -> PathBuf {
        #[cfg(windows)]
        return PathBuf::from(format!("C:{}", path.replace('/', "\\")));
        #[cfg(not(windows))]
        PathBuf::from(path)
    }

    fn explorer_test_editor() -> Editor {
        let mut editor = Editor::default();
        editor.set_size(120, 30);
        editor.explorer.flat_view = vec![
            crate::explorer::FlatNode {
                path: fake_abs("/proj"),
                name: "proj".to_string(),
                is_dir: true,
                depth: 0,
                is_expanded: true,
            },
            crate::explorer::FlatNode {
                path: fake_abs("/proj/src"),
                name: "src".to_string(),
                is_dir: true,
                depth: 1,
                is_expanded: true,
            },
            crate::explorer::FlatNode {
                path: fake_abs("/proj/src/main.rs"),
                name: "main.rs".to_string(),
                is_dir: false,
                depth: 2,
                is_expanded: false,
            },
        ];
        editor.explorer.selected = 2;
        // rebuild_git_statuses_from clears everything when no root is set
        editor.explorer.root = Some(fake_abs("/proj"));
        let mut statuses = std::collections::HashMap::new();
        statuses.insert(
            fake_abs("/proj/src/main.rs"),
            crate::git::GitFileStatus::Modified,
        );
        editor.explorer.rebuild_git_statuses_from(statuses);
        editor
    }

    #[test]
    fn explorer_shows_the_root_once_in_the_header_with_its_branch() {
        let mut editor = explorer_test_editor();
        editor.git_branch = Some("main".to_string());
        let rendered = render_explorer_to_string(&editor);
        let rows: Vec<String> = (0..6).map(|r| screen_row_text(&rendered, r)).collect();
        assert!(
            rows[0].contains("proj") && rows[0].contains("main"),
            "{rows:?}"
        );
        // The list starts at the root's first child; the root is not a row again.
        assert!(rows[1].contains("src"), "{rows:?}");
        assert_eq!(rows.iter().filter(|row| row.contains("proj")).count(), 1);

        // gg lands on the root: the header takes the selection bar.
        editor.explorer.selected = 0;
        let rendered = render_explorer_to_string(&editor);
        assert!(screen_row_text(&rendered, 0).starts_with('▌'));
        assert!(screen_row_text(&rendered, 1).contains("1"));

        // A long branch is cut to the sidebar, never past it.
        editor.git_branch = Some("feature/a-very-long-branch-name-here".to_string());
        let rendered = render_explorer_to_string(&editor);
        let row = screen_row_text(&rendered, 0);
        let header = row.split('│').next().unwrap_or_default();
        assert!(header.ends_with('…'), "{row:?}");
        let cols = unicode_width::UnicodeWidthStr::width(header);
        assert!(cols <= editor.explorer.width as usize, "{header:?}");
    }

    #[test]
    fn explorer_rich_renders_bar_dot_marker_and_header_icon() {
        let editor = explorer_test_editor();
        let rendered = render_explorer_to_string(&editor);
        assert!(rendered.contains('▌'), "selected row accent bar");
        assert!(
            rendered.contains("● "),
            "modified file gets a dot marker; output={rendered:?}"
        );
        assert!(!rendered.contains("x "), "no legacy letter marker in rich");
        assert!(
            rendered.contains('\u{f07b}'),
            "header shows the folder icon"
        );
    }

    #[test]
    fn explorer_minimal_matches_legacy_chrome() {
        let mut editor = explorer_test_editor();
        editor.settings.ui.style = Some(crate::config::UiStyle::Minimal);
        let rendered = render_explorer_to_string(&editor);
        assert!(rendered.contains("x "), "legacy modified marker");
        assert!(!rendered.contains('▌'));
        assert!(!rendered.contains('\u{f07b}'));
    }

    #[test]
    fn explorer_shows_folder_diagnostic_rollup_badge() {
        let mut editor = explorer_test_editor();
        #[cfg(unix)]
        let uri = "file:///proj/src/main.rs";
        #[cfg(windows)]
        let uri = "file:///C:/proj/src/main.rs";
        editor.set_diagnostics(
            uri.to_string(),
            vec![crate::lsp::Diagnostic {
                line: 0,
                end_line: 0,
                col_start: 0,
                col_end: 1,
                severity: crate::lsp::DiagnosticSeverity::Error,
                message: "boom".to_string(),
                source: None,
                code: None,
                tags: Default::default(),
            }],
        );
        let rendered = render_explorer_to_string(&editor);
        assert!(
            rendered.contains("\u{f057} 1"),
            "dir and file rows show the error rollup badge; output={rendered:?}"
        );
    }

    #[test]
    fn end_of_buffer_filler_follows_ui_style() {
        let mut editor = Editor::default();
        editor.set_size(40, 10);
        editor.replace_buffer_content("only line\n");

        let rendered = render_editor_to_string(&editor);
        assert!(
            !rendered.contains('~'),
            "rich mode hides end-of-buffer tildes; output={rendered:?}"
        );

        editor.settings.ui.style = Some(crate::config::UiStyle::Minimal);
        let rendered = render_editor_to_string(&editor);
        assert!(
            rendered.contains('~'),
            "minimal mode keeps end-of-buffer tildes; output={rendered:?}"
        );
    }

    fn end_of_buffer_rows_with_gutter() -> [[String; 3]; 2] {
        [false, true].map(|wrap| {
            let mut editor = Editor::default();
            editor.set_size(40, 10);
            editor.settings.editor.bufferline = false;
            editor.settings.ui.style = Some(crate::config::UiStyle::Minimal);
            editor.replace_buffer_content("a\n");
            let wrap_option = if wrap { "wrap" } else { "nowrap" };
            editor
                .set_options(&format!("nu scl=yes {wrap_option}"))
                .unwrap();

            let rendered = render_editor_to_string(&editor);
            [0, 1, 2].map(|row| screen_row_text(&rendered, row))
        })
    }

    #[test]
    fn end_of_buffer_fill_starts_at_the_window_edge_with_a_gutter() {
        assert_eq!(end_of_buffer_rows_with_gutter(), [["    1 a", "~", "~"]; 2]);
    }

    #[test]
    #[ignore = "requires NEVI_VIM_ORACLE=1 and nvim on PATH"]
    fn vim_oracle_smoke_end_of_buffer_rows_match_neovim() {
        if std::env::var("NEVI_VIM_ORACLE").as_deref() != Ok("1") {
            return;
        }

        let output = std::process::Command::new("nvim")
            .args(["--clean", "--headless", "-n", "-i", "NONE", "-l"])
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/terminal/end_of_buffer_oracle.lua"
            ))
            .output()
            .expect("start Neovim end-of-buffer oracle");
        assert!(
            output.status.success(),
            "Neovim oracle: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected: [[String; 3]; 2] =
            serde_json::from_slice(&output.stdout).expect("Neovim screen rows");
        assert_eq!(
            end_of_buffer_rows_with_gutter(),
            expected,
            "nowrap and wrap"
        );
    }

    #[test]
    fn partial_render_after_j_keeps_end_of_buffer_fill_at_window_edge() {
        let mut editor = Editor::default();
        editor.set_size(40, 10);
        editor.settings.editor.bufferline = false;
        editor.replace_buffer_content("one\ntwo\n");
        editor
            .set_options("nu rnu scl=yes nowrap fcs=eob:~")
            .unwrap();

        let filler_row = editor.panes()[0].rect.y as usize + 2;
        let initial = render_editor_to_string(&editor);
        assert_eq!(screen_row_text(&initial, filler_row), "~");
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('j'));

        assert_eq!(editor.cursor.line, 1);
        let kind = Terminal::partial_render_kind(&editor);
        assert!(
            matches!(
                &kind,
                Some(PartialRenderKind::EditorRows(rows) | PartialRenderKind::EditorRowsAndStatusLine(rows))
                    if rows.contains(&filler_row)
            ),
            "j should trigger a partial repaint of the filler row: {kind:?}"
        );
        let partial = render_editor_to_string(&editor);
        assert_eq!(screen_row_text(&partial, filler_row), "~");
    }

    #[test]
    fn end_of_buffer_fill_starts_at_each_vertical_split_edge() {
        let markers = [false, true].map(|wrap| {
            let mut editor = Editor::default();
            editor.set_size(40, 10);
            editor.settings.editor.bufferline = false;
            editor.settings.editor.wrap = wrap;
            editor.replace_buffer_content("a\n");
            editor.set_options("nu scl=yes fcs=eob:+").unwrap();
            editor.vsplit(None).unwrap();

            let left = &editor.panes()[0].rect;
            let separator_x = left.x + left.width;
            let rendered = render_editor_to_string(&editor);
            let row = screen_row_text(&rendered, left.y as usize + 1);
            [left.x, separator_x, separator_x + 1].map(|col| row.chars().nth(col as usize))
        });

        assert_eq!(markers, [[Some('+'), Some('│'), Some('+')]; 2]);
    }

    #[test]
    fn horizontal_split_separator_has_a_row_of_its_own() {
        // The separator used to be drawn over the first line of the window
        // below it (#517).
        for windows in [2, 3] {
            let mut editor = Editor::default();
            editor.set_size(40, 20);
            editor.settings.editor.bufferline = false;
            editor.replace_buffer_content("l1\nl2\nl3\n");
            for _ in 1..windows {
                editor.hsplit(None).unwrap();
            }

            let rendered = render_editor_to_string(&editor);
            let panes = editor.panes();
            for (i, pane) in panes.iter().enumerate() {
                let first_row = screen_row_text(&rendered, pane.rect.y as usize);
                assert!(
                    first_row.contains("l1"),
                    "window {i} of {windows} shows its first line: {first_row:?}"
                );
            }
            for (upper, lower) in panes.iter().zip(&panes[1..]) {
                let separator_y = upper.rect.y + upper.rect.height;
                assert_eq!(separator_y + 1, lower.rect.y, "{windows} windows");
                let separator = screen_row_text(&rendered, separator_y as usize);
                assert!(
                    separator.starts_with('─'),
                    "separator row of {windows} windows: {separator:?}"
                );
            }
        }
    }

    #[test]
    fn fillchars_eob_overrides_the_ui_style_filler() {
        // Both filler paths: the plain one and the wrapped one.
        for wrap in [false, true] {
            let mut editor = Editor::default();
            editor.set_size(40, 10);
            editor.settings.editor.wrap = wrap;
            editor.replace_buffer_content("only line\n");
            editor.settings.ui.style = Some(crate::config::UiStyle::Minimal);
            let minimal_tildes = render_editor_to_string(&editor).matches('~').count();
            assert!(minimal_tildes > 0, "wrap={wrap}");

            // Rich hides the tildes; `fillchars=eob:~` brings back Vim's look (#331).
            editor.settings.ui.style = Some(crate::config::UiStyle::Rich);
            editor.set_options("fillchars=eob:~").unwrap();
            let rendered = render_editor_to_string(&editor);
            assert_eq!(
                rendered.matches('~').count(),
                minimal_tildes,
                "one tilde per row past the end, wrap={wrap}; output={rendered:?}"
            );

            // And a blank eob hides them in minimal.
            editor.settings.ui.style = Some(crate::config::UiStyle::Minimal);
            editor.set_options(r"fcs=eob:\ ").unwrap();
            let rendered = render_editor_to_string(&editor);
            assert!(
                !rendered.contains('~'),
                "eob blank hides minimal tildes, wrap={wrap}; output={rendered:?}"
            );
        }
    }

    /// Text painted on one screen row, decoded from the ANSI stream: only
    /// `CSI row;col H` moves are honored, every other escape is dropped.
    fn screen_row_text(rendered: &str, row: usize) -> String {
        let chars: Vec<char> = rendered.chars().collect();
        let mut cells: Vec<char> = Vec::new();
        let (mut cur_row, mut cur_col) = (0usize, 0usize);
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '\x1b' {
                match chars.get(i + 1) {
                    Some('[') => {
                        let start = i + 2;
                        let mut j = start;
                        while j < chars.len() && !('@'..='~').contains(&chars[j]) {
                            j += 1;
                        }
                        if chars.get(j) == Some(&'H') {
                            let params: String = chars[start..j].iter().collect();
                            let mut parts = params.split(';').map(|n| n.parse().unwrap_or(1usize));
                            cur_row = parts.next().unwrap_or(1).saturating_sub(1);
                            cur_col = parts.next().unwrap_or(1).saturating_sub(1);
                        }
                        i = j + 1;
                    }
                    Some(']') => {
                        while i < chars.len() && chars[i] != '\x07' {
                            i += 1;
                        }
                        i += 1;
                    }
                    _ => i += 1,
                }
                continue;
            }
            if cur_row == row {
                if cells.len() <= cur_col {
                    cells.resize(cur_col + 1, ' ');
                }
                cells[cur_col] = chars[i];
            }
            cur_col += 1;
            i += 1;
        }
        cells.into_iter().collect::<String>().trim_end().to_string()
    }

    /// The cursor-line diagnostic echo is for reading, not typing: while
    /// inserting, the line is mid-edit and the server's message (for
    /// example "undefined: fmt.Pr") is stale noise on every keystroke.
    #[test]
    fn diagnostic_echo_hides_while_inserting_and_returns_in_normal_mode() {
        let tmp = unique_temp_dir("nevi_insert_echo");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("main.go");
        std::fs::write(&path, "fmt.Pr\n").expect("write file");

        let mut editor = Editor::default();
        editor.set_size(40, 6);
        editor.open_file(path.clone()).expect("open file");
        editor.set_diagnostics(
            crate::lsp::path_to_uri(&path),
            vec![crate::lsp::Diagnostic {
                line: 0,
                end_line: 0,
                col_start: 0,
                col_end: 6,
                severity: crate::lsp::DiagnosticSeverity::Error,
                message: "undefined: fmt.Pr".to_string(),
                source: None,
                code: None,
                tags: Default::default(),
            }],
        );
        let cmd_row = |editor: &Editor| screen_row_text(&render_editor_to_string(editor), 5);

        assert_eq!(cmd_row(&editor), "Error: undefined: fmt.Pr");
        for mode in [Mode::Insert, Mode::Replace] {
            editor.mode = mode;
            assert_eq!(cmd_row(&editor), "", "no echo in {mode:?}");
        }
        editor.mode = Mode::Normal;
        assert_eq!(cmd_row(&editor), "Error: undefined: fmt.Pr");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn diagnostic_echo_cuts_multibyte_messages_without_panicking() {
        let tmp = unique_temp_dir("nevi_echo_cut");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("main.go");
        std::fs::write(&path, "x\n").expect("write file");

        let mut editor = Editor::default();
        editor.set_size(40, 6);
        editor.open_file(path.clone()).expect("open file");
        editor.set_diagnostics(
            crate::lsp::path_to_uri(&path),
            vec![crate::lsp::Diagnostic {
                line: 0,
                end_line: 0,
                col_start: 0,
                col_end: 1,
                severity: crate::lsp::DiagnosticSeverity::Error,
                // Two bytes per char: the old byte slice landed mid-char.
                message: "ñ".repeat(100),
                source: None,
                code: None,
                tags: Default::default(),
            }],
        );
        let row = screen_row_text(&render_editor_to_string(&editor), 5);
        assert!(row.starts_with("Error: ññ"), "got: {row}");
        assert!(row.ends_with('…'), "got: {row}");
        assert!(row.chars().count() <= 40, "got: {row}");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn messages_take_their_level_color_and_errors_lead_with_the_glyph() {
        let mut editor = Editor::default();
        editor.set_size(60, 6);
        let error_fg = foreground_sequence(editor.theme().diagnostic.error);
        let warning_fg = foreground_sequence(editor.theme().diagnostic.warning);
        let glyph = editor.ui_glyphs().lsp_err;
        let render = |editor: &Editor| {
            let raw = render_editor_to_string(editor);
            (screen_row_text(&raw, 5), raw)
        };

        editor.set_error("Couldn't delete a.txt: denied");
        let (row, raw) = render(&editor);
        assert_eq!(row, format!("{glyph} Couldn't delete a.txt: denied"));
        assert!(raw.contains(&format!("{error_fg}{glyph} Couldn't")));

        // Vim's prefix is the lead already, so no glyph on top of it.
        editor.set_error("E: Not an editor command: foo");
        let (row, raw) = render(&editor);
        assert_eq!(row, "E: Not an editor command: foo");
        assert!(raw.contains(&format!("{error_fg}E: Not")));

        editor.set_warning("Theme set to 'nord' (save failed: denied)");
        let (_, raw) = render(&editor);
        assert!(raw.contains(&format!("{warning_fg}Theme set")));

        // Info replaces the error and drops its color.
        editor.set_status("\"a.txt\" written");
        let (row, raw) = render(&editor);
        assert_eq!(row, "\"a.txt\" written");
        assert!(!raw.contains(&format!("{error_fg}\"a.txt\"")));
        assert!(!raw.contains(&format!("{error_fg}{glyph}")));
    }

    #[test]
    fn long_messages_fit_one_row() {
        let mut editor = Editor::default();
        editor.set_size(40, 6);
        editor.set_error(format!("Couldn't open {}: denied", "/a".repeat(40)));
        let row = screen_row_text(&render_editor_to_string(&editor), 5);
        assert!(row.chars().count() <= 40, "got: {row}");
        assert!(row.contains("/…/"), "got: {row}");
    }

    #[test]
    fn fit_message_shortens_home_then_paths_then_the_end() {
        let msg = "Couldn't open /Users/me/Desktop/a/b/rvim/src/main.rs: denied";
        assert_eq!(
            fit_message(msg, 80, Some("/Users/me")),
            msg,
            "fits: untouched"
        );
        assert_eq!(
            fit_message(msg, 41, Some("/Users/me")),
            "Couldn't open ~/Desktop/…/main.rs: denied"
        );
        assert_eq!(fit_message("日本語のメッセージ", 7, None), "日本語…");
    }

    #[test]
    fn vim_error_prefix_is_e_with_optional_digits_and_a_colon() {
        assert!(has_vim_error_prefix("E: Not an editor command"));
        assert!(has_vim_error_prefix("E492: Not an editor command"));
        assert!(!has_vim_error_prefix("Error: something"));
        assert!(!has_vim_error_prefix("Expression error: x"));
    }

    /// Issue #330: with line numbers off and nothing to mark, `auto` puts
    /// the text flush left like nvim; `yes` keeps the two-cell gutter.
    #[test]
    fn sign_column_auto_hides_gutter_until_a_sign_appears() {
        use crate::config::SignColumn;
        let tmp = std::env::temp_dir().join(format!("nevi_sign_column_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("f");
        std::fs::write(&path, "123\n").expect("write file");

        let mut editor = Editor::default();
        editor.set_size(30, 6);
        editor.settings.editor.line_numbers = false;
        editor.open_file(path.clone()).expect("open file");

        assert_eq!(
            screen_row_text(&render_editor_to_string(&editor), 0),
            "  123"
        );

        editor.settings.editor.sign_column = SignColumn::Auto;
        assert_eq!(screen_row_text(&render_editor_to_string(&editor), 0), "123");

        editor.set_diagnostics(
            crate::lsp::path_to_uri(&path),
            vec![crate::lsp::Diagnostic {
                line: 0,
                end_line: 0,
                col_start: 0,
                col_end: 1,
                severity: crate::lsp::DiagnosticSeverity::Error,
                message: "boom".to_string(),
                source: None,
                code: None,
                tags: Default::default(),
            }],
        );
        // The row continues with the inline diagnostic text, so check the prefix.
        let error_glyph = editor.ui_glyphs().gutter_error;
        let row = screen_row_text(&render_editor_to_string(&editor), 0);
        assert!(
            row.starts_with(&format!(" {error_glyph}123 ")),
            "auto grows the gutter once the buffer has a sign; row={row:?}"
        );

        editor.settings.editor.sign_column = SignColumn::No;
        let row = screen_row_text(&render_editor_to_string(&editor), 0);
        assert!(
            row.starts_with("123 "),
            "no never draws the column, even with a diagnostic; row={row:?}"
        );

        editor.settings.editor.line_numbers = true;
        editor.settings.editor.sign_column = SignColumn::Yes;
        let row = screen_row_text(&render_editor_to_string(&editor), 0);
        assert!(
            row.starts_with(&format!(" {error_glyph}  1 123 ")),
            "yes with line numbers: sign cells, number, separator, text; row={row:?}"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Row and column of the last `CSI row;col H` in the stream, which is
    /// where `position_cursor` leaves the terminal cursor.
    fn final_cursor_cell(rendered: &str) -> (usize, usize) {
        let mut last = (0, 0);
        for (start, _) in rendered.match_indices("\x1b[") {
            let body = &rendered[start + 2..];
            let Some(end) = body.find(|c: char| ('@'..='~').contains(&c)) else {
                continue;
            };
            if &body[end..end + 1] == "H" {
                let mut parts = body[..end]
                    .split(';')
                    .map(|n| n.parse::<usize>().unwrap_or(1));
                last = (
                    parts.next().unwrap_or(1).saturating_sub(1),
                    parts.next().unwrap_or(1).saturating_sub(1),
                );
            }
        }
        last
    }

    #[test]
    fn cursor_cell_follows_the_sign_column_width() {
        use crate::config::SignColumn;
        let mut editor = Editor::default();
        editor.set_size(30, 6);
        editor.settings.editor.line_numbers = false;
        editor.replace_buffer_content("123\n");
        editor.cursor.col = 1;

        assert_eq!(final_cursor_cell(&render_editor_to_string(&editor)), (0, 3));
        editor.settings.editor.sign_column = SignColumn::Auto;
        assert_eq!(final_cursor_cell(&render_editor_to_string(&editor)), (0, 1));
        editor.settings.editor.line_numbers = true;
        assert_eq!(
            final_cursor_cell(&render_editor_to_string(&editor)),
            (0, 3 + 1 + 1)
        );
    }

    /// Enabling the gutter shrinks the text area by two cells. The scroll
    /// offsets were computed against the old width, so without a rescroll a
    /// cursor on the last visible column is drawn outside the pane.
    /// Two panes on one long line, no gutter, left pane scrolled so its
    /// cursor sits on the last visible column (#335 setup).
    fn split_editor_with_left_cursor_at_right_edge() -> Editor {
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.settings.editor.line_numbers = false;
        editor.settings.editor.scroll_off = 0;
        editor.settings.editor.sign_column = crate::config::SignColumn::No;
        editor.replace_buffer_content(&format!("{}\n", "x".repeat(100)));
        editor.vsplit(None).expect("split");
        editor.update_pane_rects();
        editor.focus_pane(0);
        editor.cursor.col = 60;
        editor.scroll_to_cursor();
        let left = editor.panes()[0].rect;
        assert_eq!(editor.h_offset, 60 + 1 - left.width as usize);
        assert_eq!(
            final_cursor_cell(&render_editor_to_string(&editor)),
            (left.y as usize, (left.x + left.width - 1) as usize),
            "cursor starts on the pane's last column"
        );
        editor
    }

    /// #335: the gutter grew while another pane was active, so the left
    /// pane's stored offsets no longer fit. Switching back must clamp them.
    #[test]
    fn switching_back_to_a_pane_rescrolls_after_the_gutter_grew() {
        let mut editor = split_editor_with_left_cursor_at_right_edge();
        let left = editor.panes()[0].rect;

        editor.focus_pane(1);
        execute_command(&mut editor, Command::Set("signcolumn=yes".to_string()));
        editor.focus_pane(0);

        assert_eq!(editor.h_offset, 60 + 1 - (left.width as usize - 2));
        assert_eq!(
            editor.panes()[0].h_offset,
            editor.h_offset,
            "pane mirror synced"
        );
        assert_eq!(
            final_cursor_cell(&render_editor_to_string(&editor)),
            (left.y as usize, (left.x + left.width - 1) as usize),
            "still on the last column, not two cells past it"
        );
    }

    /// Same defect through the trigger that predates the sign column: a
    /// terminal resize while the pane is inactive.
    #[test]
    fn switching_back_to_a_pane_rescrolls_after_a_resize() {
        let mut editor = split_editor_with_left_cursor_at_right_edge();

        editor.focus_pane(1);
        editor.set_size(60, 24);
        editor.focus_pane(0);

        let left = editor.panes()[0].rect;
        assert!(left.width < 40, "panes got narrower: {}", left.width);
        assert_eq!(editor.h_offset, 60 + 1 - left.width as usize);
        let (_, col) = final_cursor_cell(&render_editor_to_string(&editor));
        assert_eq!(col, (left.x + left.width - 1) as usize);
    }

    /// Wrapped panes have the same problem vertically: a narrower text area
    /// reflows the line above onto one more row, pushing the cursor line off
    /// the bottom of the pane.
    #[test]
    fn switching_back_to_a_wrapped_pane_rescrolls_after_reflow() {
        let mut editor = Editor::default();
        editor.set_size(60, 12);
        editor.settings.editor.line_numbers = false;
        editor.settings.editor.scroll_off = 0;
        editor.settings.editor.sign_column = crate::config::SignColumn::No;
        editor.settings.editor.wrap = true;
        editor.settings.editor.wrap_width = 9999;
        editor.replace_buffer_content("placeholder\n");
        editor.vsplit(None).expect("split");
        editor.update_pane_rects();
        let left = editor.panes()[0].rect;
        let (width, rows) = (left.width as usize, left.height as usize);
        // Fills rows - 1 rows at the current width and rows at width - 2.
        let long = "a".repeat((rows - 1) * width - 1);
        editor.replace_buffer_content(&format!("{long}\nsecond\n"));
        editor.focus_pane(0);
        editor.cursor.line = 1;
        editor.scroll_to_cursor();
        assert_eq!(editor.viewport_offset, 0);
        assert_eq!(
            final_cursor_cell(&render_editor_to_string(&editor)),
            ((left.y as usize) + rows - 1, left.x as usize),
            "cursor on the pane's last row before the gutter appears"
        );

        editor.focus_pane(1);
        execute_command(&mut editor, Command::Set("signcolumn=yes".to_string()));
        editor.focus_pane(0);

        let (row, col) = final_cursor_cell(&render_editor_to_string(&editor));
        assert!(
            row < left.y as usize + rows,
            "row {row} is outside the pane"
        );
        assert_eq!(
            editor.viewport_offset, 1,
            "scrolled so line 1 is the top line"
        );
        assert_eq!(col, left.x as usize + 2);
    }

    /// Focus must only clamp. Vim does not re-apply 'scrolloff' when a
    /// window becomes current, so a cursor sitting inside the margin stays
    /// where it is.
    #[test]
    fn switching_panes_does_not_apply_scrolloff() {
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.settings.editor.scroll_off = 8;
        let content: String = (1..=100).map(|i| format!("line{i}\n")).collect();
        editor.replace_buffer_content(&content);
        editor.vsplit(None).expect("split");
        editor.update_pane_rects();
        editor.focus_pane(0);
        editor.viewport_offset = 20;
        editor.cursor.line = 21;

        editor.focus_pane(1);
        editor.focus_pane(0);

        assert_eq!(
            editor.viewport_offset, 20,
            "one row inside the margin, left alone"
        );
        assert_eq!(editor.cursor.line, 21);
    }

    #[test]
    fn set_signcolumn_rescrolls_so_the_cursor_stays_inside_the_pane() {
        use crate::config::SignColumn;
        let mut editor = Editor::default();
        editor.set_size(30, 6);
        editor.update_pane_rects();
        editor.settings.editor.line_numbers = false;
        editor.settings.editor.scroll_off = 0;
        editor.settings.editor.sign_column = SignColumn::No;
        editor.replace_buffer_content(&format!("{}\n", "x".repeat(60)));
        editor.cursor.col = 40;
        editor.scroll_to_cursor();
        assert_eq!(
            editor.h_offset, 11,
            "40 - 30 + 1: cursor on the last of 30 columns"
        );
        assert_eq!(
            final_cursor_cell(&render_editor_to_string(&editor)),
            (0, 29)
        );

        execute_command(&mut editor, Command::Set("signcolumn=yes".to_string()));

        assert_eq!(
            editor.h_offset, 13,
            "rescrolled for the 28-column text area"
        );
        assert_eq!(
            final_cursor_cell(&render_editor_to_string(&editor)),
            (0, 29)
        );
    }

    #[test]
    fn set_signcolumn_rescrolls_wrapped_view_after_reflow() {
        use crate::config::SignColumn;
        let mut editor = Editor::default();
        editor.set_size(20, 6); // 4 text rows
        editor.update_pane_rects();
        editor.settings.editor.line_numbers = false;
        editor.settings.editor.scroll_off = 0;
        editor.settings.editor.wrap = true;
        editor.settings.editor.wrap_width = 9999;
        editor.settings.editor.sign_column = SignColumn::No;
        // Line 0 takes 3 rows at width 20 and 4 rows at width 18.
        editor.replace_buffer_content(&format!("{}\nsecond\n", "a".repeat(56)));
        editor.cursor.line = 1;
        editor.scroll_to_cursor();
        assert_eq!(editor.viewport_offset, 0);
        assert_eq!(final_cursor_cell(&render_editor_to_string(&editor)), (3, 0));

        execute_command(&mut editor, Command::Set("signcolumn=yes".to_string()));

        let (row, col) = final_cursor_cell(&render_editor_to_string(&editor));
        assert!(row < 4, "cursor row {row} must stay inside the 4 text rows");
        assert_eq!(col, 2, "text starts after the 2-cell gutter");
        assert_eq!(
            editor.viewport_offset, 1,
            "view scrolled so line 1 is visible"
        );
    }

    #[test]
    fn gutter_git_markers_render_in_the_first_sign_cell() {
        use crate::git::{GitDiff, GitHunk, GitLineStatus};
        let tmp = std::env::temp_dir().join(format!("nevi_git_gutter_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("g.rs");
        std::fs::write(&path, "one\ntwo\nthree\n").expect("write file");

        let mut editor = Editor::default();
        editor.set_size(30, 6);
        editor.settings.editor.line_numbers = false;
        editor.open_file(path).expect("open file");
        let key = editor
            .buffer()
            .path
            .as_ref()
            .expect("path")
            .to_string_lossy()
            .to_string();
        editor.set_git_diff(
            key,
            GitDiff {
                hunks: vec![
                    GitHunk {
                        line: 0,
                        status: GitLineStatus::Added,
                    },
                    GitHunk {
                        line: 1,
                        status: GitLineStatus::Modified,
                    },
                    GitHunk {
                        line: 2,
                        status: GitLineStatus::Deleted,
                    },
                ],
            },
        );

        let rendered = render_editor_to_string(&editor);
        assert_eq!(screen_row_text(&rendered, 0), "▎ one");
        assert_eq!(screen_row_text(&rendered, 1), "▎ two");
        assert_eq!(screen_row_text(&rendered, 2), "▁ three");

        editor.settings.editor.sign_column = crate::config::SignColumn::No;
        assert_eq!(screen_row_text(&render_editor_to_string(&editor), 0), "one");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sign_column_auto_applies_to_wrapped_rendering_too() {
        use crate::config::SignColumn;
        let mut editor = Editor::default();
        editor.set_size(30, 6);
        editor.settings.editor.line_numbers = false;
        editor.settings.editor.wrap = true;
        editor.settings.editor.wrap_width = 5;
        editor.settings.editor.sign_column = SignColumn::Auto;
        editor.replace_buffer_content("abcdefgh\n");

        let rendered = render_editor_to_string(&editor);
        assert_eq!(screen_row_text(&rendered, 0), "abcde");
        assert_eq!(screen_row_text(&rendered, 1), "fgh");
    }

    #[test]
    fn text_area_x_tracks_sign_column_and_line_numbers() {
        use crate::config::SignColumn;
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.replace_buffer_content("fn main() {}\n");
        let pane_x = editor.panes()[editor.active_pane_idx()].rect.x;

        assert_eq!(Terminal::text_area_x(&editor), pane_x + 2 + 3 + 1);
        editor.settings.editor.line_numbers = false;
        assert_eq!(Terminal::text_area_x(&editor), pane_x + 2);
        editor.settings.editor.sign_column = SignColumn::No;
        assert_eq!(Terminal::text_area_x(&editor), pane_x);
        editor.settings.editor.line_numbers = true;
        assert_eq!(Terminal::text_area_x(&editor), pane_x + 3 + 1);
    }

    #[test]
    fn set_signcolumn_changes_the_setting_and_rejects_bad_values() {
        use crate::config::SignColumn;
        let mut editor = Editor::default();
        for (option, value, expected) in [
            ("signcolumn", "auto", SignColumn::Auto),
            ("scl", "no", SignColumn::No),
            ("signcolumn", "yes", SignColumn::Yes),
        ] {
            execute_command(&mut editor, Command::Set(format!("{option}={value}")));
            assert_eq!(
                editor.settings.editor.sign_column, expected,
                ":set {option}={value}"
            );
        }
        for bad in ["signcolumn=maybe", "signcolumn="] {
            execute_command(&mut editor, Command::Set(bad.to_string()));
            assert_eq!(
                editor.settings.editor.sign_column,
                SignColumn::Yes,
                "unchanged"
            );
            assert!(
                editor
                    .status_message
                    .as_deref()
                    .is_some_and(|m| m.contains("signcolumn: expected auto, yes, or no")),
                "status={:?}",
                editor.status_message
            );
        }
    }

    #[test]
    fn gutter_diagnostic_sign_follows_ui_style() {
        let tmp = std::env::temp_dir().join(format!("nevi_gutter_style_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("gutter.rs");
        std::fs::write(&path, "line one\nline two\n").expect("write file");

        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.open_file(path.clone()).expect("open file");
        let uri = crate::lsp::path_to_uri(&path);
        editor.set_diagnostics(
            uri,
            vec![crate::lsp::Diagnostic {
                line: 0,
                end_line: 0,
                col_start: 0,
                col_end: 4,
                severity: crate::lsp::DiagnosticSeverity::Error,
                message: "problem".to_string(),
                source: None,
                code: None,
                tags: Default::default(),
            }],
        );

        let rendered = render_editor_to_string(&editor);
        assert!(
            rendered.contains('\u{f057}'),
            "rich gutter uses the NF error glyph; output={rendered:?}"
        );

        editor.settings.ui.style = Some(crate::config::UiStyle::Minimal);
        let rendered = render_editor_to_string(&editor);
        assert!(
            rendered.contains('●'),
            "minimal gutter keeps the legacy dot; output={rendered:?}"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn measure_render(editor: &Editor) -> Duration {
        crossterm::style::force_color_output(true);
        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output));
        let start = Instant::now();
        terminal.render(editor).expect("render should succeed");
        start.elapsed()
    }

    /// The frame guard, plus the frame's row for PERF.md.
    fn assert_render_frame_budget(
        name: &str,
        editor: &Editor,
        iterations: usize,
        p95_budget: Duration,
    ) {
        let median = check_render_frame_budget(name, editor, iterations, p95_budget);
        // PERF.md reports the median frame, from a release build.
        crate::perf::print_perf_row(&format!("Drawing: one frame, {name}"), median);
    }

    /// Fails when the p95 frame is over budget; returns the median frame.
    /// On its own, for frames PERF.md doesn't list.
    fn check_render_frame_budget(
        name: &str,
        editor: &Editor,
        iterations: usize,
        p95_budget: Duration,
    ) -> Duration {
        assert!(iterations > 0);
        let _ = measure_render(editor);

        let mut samples: Vec<Duration> = (0..iterations).map(|_| measure_render(editor)).collect();
        samples.sort();
        let p95_idx = ((samples.len() - 1) * 95) / 100;
        let p95 = samples[p95_idx];
        let max = *samples.last().expect("samples");

        eprintln!(
            "{name}: iterations={} p95={:?} max={:?} budget={:?}",
            samples.len(),
            p95,
            max,
            p95_budget
        );
        assert!(
            p95 <= p95_budget,
            "{name} render p95 exceeded budget: p95={p95:?}, budget={p95_budget:?}, max={max:?}"
        );
        samples[samples.len() / 2]
    }

    fn large_numbered_document(line_count: usize) -> String {
        let mut text = String::with_capacity(line_count * 24);
        for line in 0..line_count {
            let _ = writeln!(
                &mut text,
                "line {line:06} old render target with stable viewport text"
            );
        }
        text
    }

    fn minified_js_document(entry_count: usize) -> String {
        let mut text = String::with_capacity(entry_count * 56);
        text.push_str("const data=[");
        for id in 0..entry_count {
            if id > 0 {
                text.push(',');
            }
            let _ = write!(
                &mut text,
                "{{id:{id},name:\"old_render_target_{id}\",active:true,value:{}}}",
                id * 3
            );
        }
        text.push_str("];\n");
        text
    }

    fn background_sequence(color: Color) -> String {
        let mut output = Vec::new();
        crossterm::execute!(output, SetBackgroundColor(color)).expect("write ansi background");
        String::from_utf8(output).expect("ansi background should be utf-8")
    }

    fn foreground_sequence(color: Color) -> String {
        let mut output = Vec::new();
        crossterm::execute!(output, SetForegroundColor(color)).expect("write ansi foreground");
        String::from_utf8(output).expect("ansi foreground should be utf-8")
    }

    fn cursor_position_sequence(x: u16, y: u16) -> String {
        let mut output = Vec::new();
        crossterm::execute!(output, crossterm::cursor::MoveTo(x, y))
            .expect("write cursor position");
        String::from_utf8(output).expect("ansi cursor position should be utf-8")
    }

    fn completion_editor(labels: &[&str], filter: &str) -> Editor {
        let mut editor = Editor::default();
        editor.set_size(120, 30);
        editor.replace_buffer_content("x\n");
        editor.mode = Mode::Insert;
        let items = labels
            .iter()
            .enumerate()
            .map(|(i, label)| CompletionItem {
                item_id: i as u64,
                label: label.to_string(),
                kind: CompletionKind::Function,
                detail: None,
                documentation: None,
                insert_text: None,
                filter_text: None,
                sort_text: Some(format!("{i:02}")),
                text_edit: None,
                additional_text_edits: Vec::new(),
                raw_data: None,
            })
            .collect();
        editor.show_completions(items, 0, 0, false);
        editor.completion.update_filter(filter);
        editor
    }

    #[test]
    fn completion_kind_column_uses_the_icon_in_rich_and_the_letter_in_minimal() {
        let mut editor = completion_editor(&["demo"], "");
        let icon = CompletionKind::Function.icon();
        assert!(render_completion_to_string(&editor).contains(&format!(" {icon} ")));

        editor.settings.ui.style = Some(crate::config::UiStyle::Minimal);
        let rendered = render_completion_to_string(&editor);
        assert!(rendered.contains(" f "), "minimal keeps the ASCII letter");
        assert!(!rendered.contains(icon));
    }

    #[test]
    fn completion_labels_color_the_typed_letters() {
        let editor = completion_editor(&["demo"], "dm");
        let theme = editor.theme();
        let hit = foreground_sequence(theme.ui.finder_match);
        let text = foreground_sequence(theme.ui.foreground);
        let rendered = render_completion_to_string(&editor);
        assert!(
            rendered.contains(&format!("{hit}d{text}e{hit}m{text}o")),
            "d and m are highlighted, e and o are not; output={rendered:?}"
        );
    }

    #[test]
    fn completion_ghost_text_survives_case_folding_that_changes_byte_length() {
        // 'İ' and the Kelvin sign lowercase to a different byte length than
        // they have, so the typed prefix's length cannot locate the ghost.
        let editor = completion_editor(&["\u{130}ndex"], "i");
        assert_eq!(editor.completion.ghost_text().as_deref(), Some("ndex"));

        let editor = completion_editor(&["\u{212A}elvin"], "k");
        assert_eq!(editor.completion.ghost_text().as_deref(), Some("elvin"));

        let editor = completion_editor(&["Demo"], "de");
        assert_eq!(editor.completion.ghost_text().as_deref(), Some("mo"));
    }

    fn theme_picker_editor(themes: &[(&str, bool)], query: &str) -> Editor {
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        let mut picker = crate::editor::ThemePicker::new(themes.to_vec());
        for ch in query.chars() {
            picker.add_char(ch);
        }
        editor.theme_picker = Some(picker);
        editor
    }

    #[test]
    fn theme_picker_highlights_the_first_match_in_an_ascii_name() {
        let editor = theme_picker_editor(&[("gruvbox", true), ("boxed", true)], "box");
        let theme = editor.theme();
        let hit = foreground_sequence(theme.ui.finder_match);
        let text = foreground_sequence(theme.ui.foreground);
        let rendered = render_editor_to_string(&editor);
        assert!(
            rendered.contains(&format!("{text}gruv{hit}box{text}")),
            "output={rendered:?}"
        );
        assert!(
            rendered.contains(&format!("{text}{hit}box{text}ed")),
            "output={rendered:?}"
        );
    }

    #[test]
    fn theme_picker_name_whose_lowercase_is_longer_renders() {
        // 'İ' is 2 bytes and lowercases to 3.
        let editor = theme_picker_editor(&[("\u{130}x", false)], "x");
        let theme = editor.theme();
        let hit = foreground_sequence(theme.ui.finder_match);
        let text = foreground_sequence(theme.ui.foreground);
        let rendered = render_editor_to_string(&editor);
        assert!(
            rendered.contains(&format!("{text}\u{130}{hit}x{text}")),
            "output={rendered:?}"
        );
        assert!(rendered.contains(" (user)"));
    }

    #[test]
    fn theme_picker_query_whose_lowercase_is_longer_renders() {
        // The query 'İ' lowercases to "i\u{307}", which this name spells out.
        let editor = theme_picker_editor(&[("i\u{307}x", false)], "\u{130}");
        assert_eq!(editor.theme_picker.as_ref().unwrap().filtered.len(), 1);
        let rendered = render_editor_to_string(&editor);
        assert!(rendered.contains("\u{307}x"), "output={rendered:?}");
    }

    #[test]
    fn theme_picker_truncated_multibyte_name_renders() {
        let name = "\u{130}".repeat(10) + "b" + &"é".repeat(50);
        let editor = theme_picker_editor(&[(&name, false)], "b");
        let theme = editor.theme();
        let hit = foreground_sequence(theme.ui.finder_match);
        let text = foreground_sequence(theme.ui.foreground);
        let rendered = render_editor_to_string(&editor);
        let shown = "\u{130}".repeat(10) + &hit + "b" + &text + &"é".repeat(35) + "…";
        assert!(rendered.contains(&shown), "output={rendered:?}");
    }

    /// Column of a row's right border, decoded from the ANSI stream.
    fn theme_picker_right_border_col(rendered: &str, row: usize) -> usize {
        let text = screen_row_text(rendered, row);
        let mut left_seen = false;
        for (col, ch) in text.chars().enumerate() {
            if ch == '│' {
                if left_seen {
                    return col;
                }
                left_seen = true;
            }
        }
        panic!("row {row} has no right border: {text:?}");
    }

    #[test]
    fn theme_picker_truncated_ascii_name_keeps_right_border_aligned() {
        let long = "a".repeat(80);
        let editor = theme_picker_editor(&[(&long, true), ("short", true)], "");
        let rendered = render_editor_to_string(&editor);
        assert!(rendered.contains('…'), "name is cut off");
        assert_eq!(
            theme_picker_right_border_col(&rendered, 10),
            theme_picker_right_border_col(&rendered, 11),
        );
    }

    #[test]
    fn theme_picker_non_ascii_name_keeps_right_border_aligned() {
        let editor = theme_picker_editor(&[("café", true), ("plain", true)], "");
        let rendered = render_editor_to_string(&editor);
        assert_eq!(
            theme_picker_right_border_col(&rendered, 10),
            theme_picker_right_border_col(&rendered, 11),
        );
    }

    #[test]
    fn theme_picker_non_ascii_query_keeps_right_border_aligned() {
        let editor = theme_picker_editor(&[("café-dark", true), ("plain", true)], "café");
        let rendered = render_editor_to_string(&editor);
        assert_eq!(
            theme_picker_right_border_col(&rendered, 9),
            theme_picker_right_border_col(&rendered, 10),
        );
    }

    #[test]
    fn completion_highlights_follow_the_list_when_it_scrolls() {
        let labels: Vec<String> = (0..12).map(|i| format!("item{i:02}")).collect();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        let mut editor = completion_editor(&labels, "it");
        assert_eq!(editor.completion.match_indices_for(0), &[0, 1]);
        assert!(
            editor.completion.match_indices_for(11).is_empty(),
            "off screen"
        );

        for _ in 0..11 {
            editor.completion.select_next();
        }
        assert_eq!(editor.completion.scroll_offset(), 2);
        assert!(
            editor.completion.match_indices_for(0).is_empty(),
            "scrolled off"
        );
        assert_eq!(editor.completion.match_indices_for(11), &[0, 1]);
    }

    /// Labels and details are cut by characters: slicing bytes panicked
    /// mid-character on long non-ASCII text.
    #[test]
    fn completion_truncates_long_non_ascii_labels_and_details() {
        let mut editor = completion_editor(&[&"𝑥".repeat(60)], "");
        editor.completion.items[0].detail = Some("→".repeat(60));
        let rendered = render_completion_to_string(&editor);
        let label_chars = rendered.matches('𝑥').count();
        assert!(
            (1..60).contains(&label_chars) && rendered.contains('…'),
            "label is cut with an ellipsis; output={rendered:?}"
        );
        assert!(rendered.contains("→→…"), "detail is cut with an ellipsis");
    }

    /// The doc panel is 45 columns: "│ ", 41 columns of text, " │".
    fn completion_doc_rows(documentation: &str) -> String {
        let mut editor = completion_editor(&["demo"], "");
        editor.completion.items[0].documentation = Some(documentation.to_string());
        without_ansi(&render_completion_to_string(&editor))
    }

    /// A long run of CJK with no spaces cannot be word-wrapped, so it is cut
    /// at the panel edge. Cutting it by bytes panicked inside a character.
    #[test]
    fn completion_docs_cut_wide_text_at_the_panel_edge() {
        use unicode_width::UnicodeWidthStr;
        let plain = completion_doc_rows(&"日本語".repeat(40));
        // 20 wide chars fill 40 of the 41 columns; one space pads the rest.
        let row = format!(
            "│ {} │",
            "日本語".repeat(7).chars().take(20).collect::<String>() + " "
        );
        assert!(plain.contains(&row), "output={plain:?}");
        assert_eq!(UnicodeWidthStr::width(row.as_str()), 45);
    }

    #[test]
    fn completion_docs_ascii_rows_are_unchanged() {
        let plain = completion_doc_rows(&"a".repeat(60));
        assert!(plain.contains(&format!("│ {} │", "a".repeat(41))));
        let plain = completion_doc_rows("Returns an example value.");
        assert!(plain.contains(&format!("│ {:41} │", "Returns an example value.")));
    }

    #[test]
    fn signature_help_uses_theme_colors_and_underlines_the_active_argument() {
        use crate::lsp::types::{ParameterInfo, SignatureHelpResult, SignatureInfo};
        let mut editor = Editor::default();
        editor.set_size(100, 20);
        editor.replace_buffer_content("\n\n\nfmt.Printf(\"x\", )\n");
        editor.cursor.line = 3;
        editor.cursor.col = 16;
        assert!(editor.set_theme("github-light"));
        let label = "Printf(format string, a ...any)";
        let param = |text: &str| {
            let start = label.find(text).unwrap();
            ParameterInfo {
                label_offsets: Some((start, start + text.len())),
                label: text.to_string(),
                documentation: None,
            }
        };
        editor.signature_help = Some(SignatureHelpResult {
            signatures: vec![SignatureInfo {
                label: label.to_string(),
                documentation: None,
                parameters: vec![param("format string"), param("a ...any")],
            }],
            active_signature: 0,
            active_parameter: Some(1),
        });

        let theme = editor.theme().clone();
        let rendered = render_signature_help_to_string(&editor);
        let underline = "\x1b[4m"; // SGR underline
        let no_underline = "\x1b[24m"; // SGR underline off
        let hit = foreground_sequence(theme.ui.finder_match);
        assert!(
            rendered.contains(&format!(
                "{no_underline}Printf(format string, {hit}{underline}a ...any"
            )),
            "only the active argument is underlined; output={rendered:?}"
        );
        assert!(rendered.contains(&background_sequence(theme.ui.completion_bg)));
        assert!(rendered.contains(&foreground_sequence(theme.ui.completion_border)));
    }

    #[test]
    fn signature_help_underlines_the_active_argument_after_non_ascii_text() {
        use crate::lsp::types::{ParameterInfo, SignatureHelpResult, SignatureInfo};
        let mut editor = Editor::default();
        editor.set_size(100, 20);
        editor.replace_buffer_content("\n\n\ngreet(\"x\", )\n");
        editor.cursor.line = 3;
        editor.cursor.col = 11;
        // Offsets are character indices: `x: i32` starts at character 16
        // but byte 20.
        let param = |start: usize, end: usize, text: &str| ParameterInfo {
            label_offsets: Some((start, end)),
            label: text.to_string(),
            documentation: None,
        };
        editor.signature_help = Some(SignatureHelpResult {
            signatures: vec![SignatureInfo {
                label: "greet(名前: &str, x: i32)".to_string(),
                documentation: None,
                parameters: vec![param(6, 14, "名前: &str"), param(16, 22, "x: i32")],
            }],
            active_signature: 0,
            active_parameter: Some(1),
        });

        let hit = foreground_sequence(editor.theme().ui.finder_match);
        let rendered = render_signature_help_to_string(&editor);
        assert!(
            rendered.contains(&format!(
                "\x1b[24mgreet(名前: &str, {hit}\x1b[4mx: i32\x1b[38;"
            )),
            "only `x: i32` is underlined; output={rendered:?}"
        );
    }

    #[test]
    fn completion_render_uses_active_theme_colors() {
        let mut editor = Editor::default();
        editor.set_size(160, 30);
        editor.replace_buffer_content("dem\n");
        editor.mode = Mode::Insert;
        editor.cursor.col = 3;
        assert!(editor.set_theme("github-light"));
        editor.show_completions(
            vec![CompletionItem {
                item_id: 1,
                label: "demo".to_string(),
                kind: CompletionKind::Function,
                detail: Some("fn demo(value: ExampleType)".to_string()),
                documentation: Some("Returns an example value.".to_string()),
                insert_text: None,
                filter_text: None,
                sort_text: Some("01".to_string()),
                text_edit: None,
                additional_text_edits: Vec::new(),
                raw_data: None,
            }],
            0,
            0,
            false,
        );

        let light_theme = editor.theme().clone();
        let light_render = render_completion_to_string(&editor);
        for sequence in [
            background_sequence(light_theme.ui.completion_bg),
            background_sequence(light_theme.ui.completion_selected),
            foreground_sequence(light_theme.ui.completion_border),
            foreground_sequence(light_theme.ui.completion_detail),
            foreground_sequence(light_theme.ui.foreground),
            foreground_sequence(light_theme.syntax.function.fg),
        ] {
            assert!(
                light_render.contains(&sequence),
                "completion render is missing theme sequence {sequence:?}"
            );
        }
        for old_sequence in [
            background_sequence(Color::Rgb {
                r: 30,
                g: 30,
                b: 36,
            }),
            background_sequence(Color::Rgb {
                r: 35,
                g: 35,
                b: 42,
            }),
            foreground_sequence(Color::Rgb {
                r: 220,
                g: 220,
                b: 225,
            }),
            foreground_sequence(Color::Cyan),
        ] {
            assert!(
                !light_render.contains(&old_sequence),
                "completion render leaked old palette sequence {old_sequence:?}"
            );
        }

        assert!(editor.set_theme("onedark"));
        let dark_theme = editor.theme().clone();
        let dark_render = render_completion_to_string(&editor);
        assert!(dark_render.contains(&background_sequence(dark_theme.ui.completion_bg)));
        assert_ne!(light_theme.ui.completion_bg, dark_theme.ui.completion_bg);
        assert_ne!(light_render, dark_render);
    }

    #[test]
    fn hover_render_uses_active_theme_colors() {
        let mut editor = Editor::default();
        editor.set_size(120, 30);
        editor.replace_buffer_content("demo\n");
        assert!(editor.set_theme("github-light"));
        editor.hover = crate::hover::Hover::for_editor(
            &editor,
            "```rust\npub fn demo(value: ExampleType) {}\n```\nReturns an example value.",
        );

        let light_theme = editor.theme().clone();
        let light_render = render_hover_to_string(&editor);
        for sequence in [
            background_sequence(light_theme.ui.popup_bg),
            foreground_sequence(light_theme.ui.popup_border),
            foreground_sequence(light_theme.ui.foreground),
            foreground_sequence(light_theme.syntax.function.fg),
            foreground_sequence(light_theme.syntax.keyword.fg),
            foreground_sequence(light_theme.syntax.type_.fg),
        ] {
            assert!(
                light_render.contains(&sequence),
                "hover render is missing theme sequence {sequence:?}"
            );
        }
        for old_sequence in [
            foreground_sequence(Color::Rgb {
                r: 90,
                g: 90,
                b: 120,
            }),
            background_sequence(Color::Rgb {
                r: 25,
                g: 25,
                b: 35,
            }),
            background_sequence(Color::Rgb {
                r: 35,
                g: 35,
                b: 50,
            }),
            foreground_sequence(Color::Rgb {
                r: 200,
                g: 200,
                b: 210,
            }),
            foreground_sequence(Color::Rgb {
                r: 150,
                g: 200,
                b: 255,
            }),
            foreground_sequence(Color::Rgb {
                r: 255,
                g: 150,
                b: 150,
            }),
            foreground_sequence(Color::Rgb {
                r: 180,
                g: 220,
                b: 180,
            }),
            foreground_sequence(Color::Rgb {
                r: 70,
                g: 70,
                b: 90,
            }),
        ] {
            assert!(
                !light_render.contains(&old_sequence),
                "hover render leaked old palette sequence {old_sequence:?}"
            );
        }

        assert!(editor.set_theme("onedark"));
        let dark_theme = editor.theme().clone();
        let dark_render = render_hover_to_string(&editor);
        assert!(dark_render.contains(&background_sequence(dark_theme.ui.popup_bg)));
        assert_ne!(light_theme.ui.popup_bg, dark_theme.ui.popup_bg);
        assert_ne!(light_render, dark_render);
    }

    #[test]
    fn diagnostic_float_render_uses_active_theme_colors() {
        let root = unique_temp_dir("nevi_diagnostic_float_theme");
        std::fs::create_dir_all(&root).expect("create temp dir");
        let path = root.join("diagnostic.rs");
        std::fs::write(&path, "demo\n").expect("write diagnostic fixture");

        let mut editor = Editor::default();
        editor.set_size(120, 30);
        editor
            .open_file(path.clone())
            .expect("open diagnostic fixture");
        editor.set_diagnostics(
            crate::lsp::path_to_uri(&path),
            vec![
                diagnostic(0, 0, 4, DiagnosticSeverity::Error),
                diagnostic(0, 0, 4, DiagnosticSeverity::Warning),
                diagnostic(0, 0, 4, DiagnosticSeverity::Information),
                diagnostic(0, 0, 4, DiagnosticSeverity::Hint),
            ],
        );
        editor.show_diagnostic_float = true;
        assert!(editor.set_theme("github-light"));

        let light_theme = editor.theme().clone();
        let light_render = render_diagnostic_float_to_string(&editor);
        for sequence in [
            background_sequence(light_theme.ui.popup_bg),
            foreground_sequence(light_theme.ui.popup_border),
            foreground_sequence(light_theme.ui.foreground),
            foreground_sequence(light_theme.diagnostic.error),
            foreground_sequence(light_theme.diagnostic.warning),
            foreground_sequence(light_theme.diagnostic.info),
            foreground_sequence(light_theme.diagnostic.hint),
        ] {
            assert!(
                light_render.contains(&sequence),
                "diagnostic float render is missing theme sequence {sequence:?}"
            );
        }
        for old_sequence in [
            background_sequence(Color::Rgb {
                r: 30,
                g: 30,
                b: 45,
            }),
            foreground_sequence(Color::Rgb {
                r: 100,
                g: 100,
                b: 140,
            }),
            foreground_sequence(Color::Rgb {
                r: 180,
                g: 180,
                b: 200,
            }),
        ] {
            assert!(
                !light_render.contains(&old_sequence),
                "diagnostic float render leaked old palette sequence {old_sequence:?}"
            );
        }

        assert!(editor.set_theme("onedark"));
        let dark_theme = editor.theme().clone();
        let dark_render = render_diagnostic_float_to_string(&editor);
        assert!(dark_render.contains(&background_sequence(dark_theme.ui.popup_bg)));
        assert_ne!(light_theme.ui.popup_bg, dark_theme.ui.popup_bg);
        assert_ne!(light_render, dark_render);

        std::fs::remove_dir_all(root).expect("remove temp dir");
    }

    #[test]
    fn finder_first_frame_sets_active_theme_background_before_top_border() {
        let mut editor = Editor::default();
        editor.set_size(120, 30);
        editor
            .finder
            .open_harpoon(vec![PathBuf::from("manual-theme-test.rs")]);
        editor.finder.preview_enabled = true;
        editor.mode = Mode::Finder;

        for (theme_name, inherited_background) in
            [("github-light", Color::Black), ("onedark", Color::White)]
        {
            assert!(editor.set_theme(theme_name));
            let theme = editor.theme().clone();
            let win = crate::finder::FloatingWindow::centered_with_preview(
                editor.term_width,
                editor.term_height,
                true,
            );
            let rendered = render_finder_to_string(&editor, inherited_background);
            let expected_top_border = format!(
                "{}{}{}{}",
                cursor_position_sequence(win.x, win.y),
                foreground_sequence(theme.ui.finder_border),
                background_sequence(theme.ui.finder_bg),
                editor.ui_glyphs().corner_tl,
            );
            let rendered_prefix: String = rendered.chars().take(80).collect();

            assert!(
                rendered.contains(&expected_top_border),
                "finder top border should establish {theme_name} background on its first frame; expected={expected_top_border:?}, actual prefix={rendered_prefix:?}"
            );
        }
    }

    #[test]
    fn finder_rich_renders_rounded_corners_and_devicons() {
        let mut editor = Editor::default();
        editor.set_size(120, 30);
        editor
            .finder
            .open_harpoon(vec![PathBuf::from("alpha.rs"), PathBuf::from("beta.ts")]);
        editor.mode = Mode::Finder;

        let rendered = render_finder_to_string(&editor, Color::Black);

        assert!(
            rendered.contains('╭') && rendered.contains('╯'),
            "rich finder should use rounded corners"
        );
        assert!(!rendered.contains('┌') && !rendered.contains('┘'));
        assert!(
            rendered.contains('\u{e7a8}'),
            "rust devicon should replace the RS chip; output={rendered:?}"
        );
        assert!(!rendered.contains("RS "));
    }

    #[test]
    fn finder_minimal_matches_legacy_chrome() {
        let mut editor = Editor::default();
        editor.settings.ui.style = Some(crate::config::UiStyle::Minimal);
        editor.set_size(120, 30);
        editor.finder.open_harpoon(vec![PathBuf::from("alpha.rs")]);
        editor.mode = Mode::Finder;

        let rendered = render_finder_to_string(&editor, Color::Black);

        assert!(rendered.contains('┌'), "minimal keeps square corners");
        // A color sequence sits between the mode indicator and the arrow
        // (same as the legacy renderer), so assert the pieces separately.
        assert!(
            rendered.contains("[I]") || rendered.contains("[N]"),
            "minimal keeps the mode indicator; output={rendered:?}"
        );
        assert!(
            rendered.contains(" > "),
            "minimal keeps the legacy arrow prompt; output={rendered:?}"
        );
        assert!(rendered.contains("RS "), "minimal keeps two-char chips");
        assert!(!rendered.contains('╭') && !rendered.contains('▌'));
    }

    #[test]
    fn finder_rich_marks_selected_row_with_accent_bar() {
        let mut editor = Editor::default();
        editor.set_size(120, 30);
        editor
            .finder
            .open_harpoon(vec![PathBuf::from("alpha.rs"), PathBuf::from("beta.ts")]);
        editor.mode = Mode::Finder;

        let rendered = render_finder_to_string(&editor, Color::Black);

        assert_eq!(
            rendered.matches('▌').count(),
            1,
            "exactly one selected-row accent bar; output={rendered:?}"
        );
    }

    #[test]
    fn leader_popup_rich_draws_bordered_box_with_title() {
        let mut editor = Editor::default();
        editor.set_size(100, 30);
        handle_key(&mut editor, key(' '));
        assert!(!editor.leader_popup_items().is_empty());

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains('╭') && rendered.contains('╰'),
            "rich leader popup should be a rounded-corner box; output={rendered:?}"
        );
        assert!(
            rendered.contains("<leader>"),
            "border title should carry the pending leader sequence"
        );
        assert!(
            rendered.contains("Esc:cancel"),
            "cancel hint should sit in the top border"
        );
        assert!(
            !rendered.contains("[LEADER"),
            "rich mode replaces the flat header bar"
        );
    }

    #[test]
    fn leader_popup_minimal_keeps_flat_header() {
        let mut editor = Editor::default();
        editor.settings.ui.style = Some(crate::config::UiStyle::Minimal);
        editor.set_size(100, 30);
        handle_key(&mut editor, key(' '));
        assert!(!editor.leader_popup_items().is_empty());

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains("[LEADER"),
            "minimal keeps the legacy header bar; output={rendered:?}"
        );
        assert!(!rendered.contains('╭') && !rendered.contains('╰'));
    }

    #[test]
    fn command_popup_rich_draws_bordered_box_with_selection_bar() {
        let mut editor = Editor::default();
        editor.set_size(100, 30);
        editor.enter_command_mode_with_input("w");
        handle_key(&mut editor, ctrl_key('d'));
        assert_eq!(editor.command_line.popup_mode, CommandPopupMode::Completion);

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains('╭') && rendered.contains('╰'),
            "rich command popup should be a rounded-corner box; output={rendered:?}"
        );
        assert!(
            rendered.contains("Commands"),
            "border title should name the popup"
        );
        assert!(
            !rendered.contains("[COMMANDS]"),
            "rich mode replaces the flat header bar"
        );
        assert_eq!(
            rendered.matches('▌').count(),
            1,
            "selected suggestion carries the accent bar; output={rendered:?}"
        );
    }

    #[test]
    fn command_popup_minimal_keeps_flat_header() {
        let mut editor = Editor::default();
        editor.settings.ui.style = Some(crate::config::UiStyle::Minimal);
        editor.set_size(100, 30);
        editor.enter_command_mode_with_input("w");
        handle_key(&mut editor, ctrl_key('d'));
        assert_eq!(editor.command_line.popup_mode, CommandPopupMode::Completion);

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains("[COMMANDS]"),
            "minimal keeps the legacy header bar; output={rendered:?}"
        );
        assert!(!rendered.contains('╭') && !rendered.contains('▌'));
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "hangs: ConPTY reader thread never sees EOF on close; see WINDOWS.md"
    )]
    fn floating_terminal_rich_uses_glyph_table_corners_and_title_icon() {
        crossterm::style::force_color_output(true);
        let mut editor = Editor::default();
        editor.set_size(100, 40);
        editor
            .floating_terminal
            .create_session(Some("rich-chrome".to_string()))
            .expect("test terminal session");

        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal
            .render_terminal_only(&editor)
            .expect("terminal-only render");
        let rendered = output.into_string();

        assert!(
            rendered.contains('╭') && rendered.contains('╯'),
            "rich floating terminal keeps rounded corners"
        );
        assert!(
            rendered.contains('\u{f120}'),
            "rich floating terminal title carries the terminal icon"
        );
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "hangs: ConPTY reader thread never sees EOF on close; see WINDOWS.md"
    )]
    fn floating_terminal_minimal_uses_square_corners() {
        crossterm::style::force_color_output(true);
        let mut editor = Editor::default();
        editor.settings.ui.style = Some(crate::config::UiStyle::Minimal);
        editor.set_size(100, 40);
        editor
            .floating_terminal
            .create_session(Some("minimal-chrome".to_string()))
            .expect("test terminal session");

        let output = SharedOutput::default();
        let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
        terminal
            .render_terminal_only(&editor)
            .expect("terminal-only render");
        let rendered = output.into_string();

        assert!(
            rendered.contains('┌') && rendered.contains('┘'),
            "minimal floating terminal matches the finder's square corners"
        );
        assert!(!rendered.contains('╭') && !rendered.contains('\u{f120}'));
    }

    fn dashboard_test_editor(name: &str) -> (Editor, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("nevi-dashboard-render-{name}"));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let mut editor = Editor::default();
        editor.set_size(100, 30);
        editor.recent_files =
            crate::recent_files::RecentFiles::load_from(base.join("recents.json"));
        editor.project_root = Some(base.clone());
        (editor, base)
    }

    #[test]
    fn dashboard_renders_on_untouched_scratch_and_vanishes_after_open() {
        let (mut editor, base) = dashboard_test_editor("visible");
        let file = base.join("recent.rs");
        std::fs::write(&file, "fn main() {}\n").unwrap();
        editor.recent_files.record(&file);

        let rendered = render_editor_to_string(&editor);
        assert!(
            rendered.contains("N E V I"),
            "start screen shows the brand title; output={rendered:?}"
        );
        assert!(rendered.contains("your vim muscle memory"));
        assert!(rendered.contains("RECENT"));
        assert!(rendered.contains("recent.rs"));
        assert!(rendered.contains("find files"), "key hints are listed");
        // The empty pane must never be painted beneath the start screen —
        // paint-then-cover is visible as flicker on every keypress.
        assert_eq!(
            rendered.matches('~').count(),
            0,
            "no tilde rows under the dashboard; output={rendered:?}"
        );

        editor.open_file(file).unwrap();
        let rendered = render_editor_to_string(&editor);
        assert!(
            !rendered.contains("RECENT"),
            "start screen disappears once a real buffer is open"
        );
    }

    #[test]
    fn dashboard_h_digit_opens_harpoon_slot() {
        let (mut editor, base) = dashboard_test_editor("harpoon-key");
        let pin_a = base.join("pin_a.rs");
        let pin_b = base.join("pin_b.rs");
        std::fs::write(&pin_a, "a\n").unwrap();
        std::fs::write(&pin_b, "b\n").unwrap();
        editor.harpoon.add_file(&pin_a);
        editor.harpoon.add_file(&pin_b);

        handle_key(&mut editor, key('h'));
        assert!(editor.dashboard_active(), "h alone just arms the shortcut");
        handle_key(&mut editor, key('2'));

        assert_eq!(
            editor
                .buffer()
                .path
                .as_ref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str()),
            Some("pin_b.rs"),
            "h2 opens harpoon slot 2"
        );
        assert!(!editor.dashboard_harpoon_pending);
    }

    #[test]
    fn dashboard_digit_opens_numbered_entry_via_key() {
        let (mut editor, base) = dashboard_test_editor("digit");
        let first = base.join("first.rs");
        let second = base.join("second.rs");
        std::fs::write(&first, "a\n").unwrap();
        std::fs::write(&second, "b\n").unwrap();
        editor.recent_files.record(&first);
        editor.recent_files.record(&first);
        editor.recent_files.record(&second);

        handle_key(&mut editor, key('2'));

        assert_eq!(
            editor.buffer().path.as_deref(),
            Some(crate::paths::canonicalize(&second).unwrap().as_path()),
            "pressing 2 opens the second numbered entry"
        );
        assert!(!editor.dashboard_active());
    }

    #[test]
    fn dashboard_digit_without_entries_falls_through() {
        let (mut editor, _base) = dashboard_test_editor("empty");

        handle_key(&mut editor, key('3'));

        assert!(
            editor.dashboard_active(),
            "digit with no entry behaves like a normal count prefix"
        );
        assert!(editor.buffer().path.is_none());
    }

    #[test]
    fn full_render_harness_captures_buffer_text() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta\n");

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains("alpha"),
            "full render output should include first buffer line; output={rendered:?}"
        );
        assert!(
            rendered.contains("beta"),
            "full render output should include second buffer line; output={rendered:?}"
        );
    }

    #[test]
    #[ignore = "CI render frame-budget guard; run explicitly with cargo test render_frame_budget -- --ignored --nocapture"]
    fn render_frame_budget_large_multiline_file_stays_bounded() {
        let mut editor = Editor::default();
        editor.set_size(120, 40);
        editor.replace_buffer_content(&large_numbered_document(100_000));
        editor.cursor.line = 50_000;
        editor.viewport_offset = 49_985;
        editor.render_damage.clear_after_full_render();

        assert_render_frame_budget(
            "large multiline file",
            &editor,
            5,
            Duration::from_millis(100),
        );
    }

    #[test]
    #[ignore = "CI render frame-budget guard; run explicitly with cargo test render_frame_budget -- --ignored --nocapture"]
    fn render_frame_budget_minified_one_line_file_stays_bounded() {
        let mut editor = Editor::default();
        editor.set_size(120, 40);
        editor.replace_buffer_content(&minified_js_document(25_000));
        editor.cursor.line = 0;
        editor.cursor.col = 350_000;
        editor.h_offset = 4_800;
        editor.render_damage.clear_after_full_render();

        assert_render_frame_budget(
            "minified one-line file",
            &editor,
            5,
            Duration::from_millis(500),
        );
    }

    #[test]
    fn full_render_after_search_workflow_keeps_search_highlights_visible() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("# Nevi\nA fast Nevi editor\n");

        let _ = render_editor_to_string(&editor);
        handle_key(&mut editor, key('/'));
        for ch in "Nevi".chars() {
            handle_key(&mut editor, key(ch));
        }
        handle_key(&mut editor, enter_key());

        assert_eq!(editor.mode, Mode::Normal);
        assert!(!editor.search_matches.is_empty());

        let rendered = render_editor_to_string(&editor);
        let search_bg = background_sequence(editor.theme().ui.search_match_bg);

        assert!(
            rendered.contains(&search_bg),
            "search workflow render should include search highlight background; output={rendered:?}"
        );
        assert!(
            rendered.contains("Nevi"),
            "search workflow render should include matched text; output={rendered:?}"
        );
    }

    #[test]
    fn match_under_the_cursor_uses_the_current_search_colors() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("foo one\nfoo two\n");
        handle_key(&mut editor, key('/'));
        for ch in "foo".chars() {
            handle_key(&mut editor, key(ch));
        }
        handle_key(&mut editor, enter_key());
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));

        let theme = editor.theme();
        let rendered = render_editor_to_string(&editor);
        assert!(rendered.contains(&background_sequence(theme.ui.search_current_bg)));
        assert!(rendered.contains(&background_sequence(theme.ui.search_match_bg)));
        let current =
            |editor: &Editor| RenderLineContextFactory::new(editor, None, 4).current_search_match;
        assert_eq!(current(&editor), Some((1, 0, 3)));
        // The bold match ends with SGR 22; SGR 21 underlines the rest of the line.
        assert!(rendered.contains("\x1b[22m"));
        assert!(!rendered.contains("\x1b[21m"));

        // `n` wraps to the first line and the current color follows it.
        handle_key(&mut editor, key('n'));
        assert_eq!(current(&editor), Some((0, 0, 3)));
    }

    #[test]
    fn insert_edit_before_confirmed_search_match_refreshes_visible_search_highlights() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("## Why Nevi?\n");

        let _ = render_editor_to_string(&editor);
        handle_key(&mut editor, key('/'));
        for ch in "Nevi".chars() {
            handle_key(&mut editor, key(ch));
        }
        handle_key(&mut editor, enter_key());

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.search_matches, vec![(0, 7, 11)]);

        editor.cursor.line = 0;
        editor.cursor.col = 7;
        handle_key(&mut editor, key('i'));
        for ch in "testing".chars() {
            handle_key(&mut editor, key(ch));
        }

        assert_eq!(
            editor.buffer().line(0).unwrap().to_string(),
            "## Why testingNevi?\n"
        );
        assert_eq!(
            editor.search_matches,
            vec![(0, 14, 18)],
            "search highlight range should move with the match after insert edits"
        );
    }

    #[test]
    fn mouse_drag_selection_is_highlighted_until_escape() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        let mut editor = Editor::default();
        editor.replace_buffer_content("alpha beta\n");
        editor.set_size(80, 12);
        let gutter = editor.gutter_width(editor.current_buffer_index()) as u16;
        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();
        for (kind, column) in [
            (MouseEventKind::Down(MouseButton::Left), gutter + 1),
            (MouseEventKind::Drag(MouseButton::Left), gutter + 4),
            (MouseEventKind::Up(MouseButton::Left), gutter + 4),
        ] {
            crate::mouse::handle_mouse_event(
                &mut editor,
                MouseEvent {
                    kind,
                    column,
                    row: 0,
                    modifiers: KeyModifiers::NONE,
                },
            );
        }
        assert_eq!(editor.mode, Mode::Visual);
        assert_eq!(editor.get_visual_range(), (0, 1, 0, 4));
        assert!(editor.render_damage.requires_full_render());
        let selection_bg = background_sequence(editor.theme().ui.selection);
        let rendered = render_editor_to_string(&editor);
        assert!(rendered.contains(&selection_bg));
        assert!(rendered.contains("lpha"));
        handle_key(&mut editor, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!render_editor_to_string(&editor).contains(&selection_bg));
    }

    #[test]
    fn full_render_after_visual_workflow_keeps_selection_highlight_visible() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("A fast, Neovim-inspired terminal editor\n");

        let _ = render_editor_to_string(&editor);
        handle_key(&mut editor, key('v'));
        handle_key(&mut editor, key('l'));
        handle_key(&mut editor, key('l'));

        assert_eq!(editor.mode, Mode::Visual);
        assert_eq!(editor.get_visual_range(), (0, 0, 0, 2));

        let rendered = render_editor_to_string(&editor);
        let selection_bg = background_sequence(editor.theme().ui.selection);

        assert!(
            rendered.contains(&selection_bg),
            "visual workflow render should include selection background; output={rendered:?}"
        );
        assert!(
            rendered.contains("A f") && rendered.contains("ast, Neovim-inspired"),
            "visual workflow render should include selected line text; output={rendered:?}"
        );
    }

    #[test]
    fn full_render_after_insert_workflow_shows_inserted_text_and_dirty_status() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\n");

        let _ = render_editor_to_string(&editor);
        handle_key(&mut editor, key('i'));
        for ch in "fast ".chars() {
            handle_key(&mut editor, key(ch));
        }

        assert_eq!(editor.mode, Mode::Insert);
        assert!(editor.buffer().dirty);

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains("fast alpha"),
            "insert workflow render should include inserted text; output={rendered:?}"
        );
        assert!(
            rendered.contains("INSERT"),
            "insert workflow render should show insert mode in statusline; output={rendered:?}"
        );
        assert!(
            rendered.contains('●'),
            "insert workflow render should show dirty marker in statusline; output={rendered:?}"
        );
    }

    #[test]
    fn statusline_rich_renders_powerline_segments() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\n");

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains("\u{e0b0}"),
            "rich statusline should use powerline separators; output={rendered:?}"
        );
        assert!(
            !rendered.contains(" | "),
            "legacy pipe separators should be gone in rich mode; output={rendered:?}"
        );
    }

    #[test]
    fn statusline_minimal_renders_flat_ascii() {
        let mut editor = Editor::default();
        editor.settings.ui.style = Some(crate::config::UiStyle::Minimal);
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\n");

        let rendered = render_editor_to_string(&editor);

        assert!(
            !rendered.contains("\u{e0b0}"),
            "minimal statusline must not use powerline glyphs; output={rendered:?}"
        );
        assert!(rendered.contains("NORMAL"));
    }

    #[test]
    fn statusline_renders_wide_filename_without_panic() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\n");
        editor.buffer_mut().path = Some(std::path::PathBuf::from("日本語ファイル.rs"));

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains("日本語ファイル.rs"),
            "double-width filename should render; output={rendered:?}"
        );
    }

    #[test]
    fn full_render_after_command_prompt_workflow_shows_command_input() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\n");

        let _ = render_editor_to_string(&editor);
        handle_key(&mut editor, key(':'));
        handle_key(&mut editor, key('w'));

        assert_eq!(editor.mode, Mode::Command);

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains(":w"),
            "command prompt render should include typed command input; output={rendered:?}"
        );
    }

    #[test]
    fn full_render_after_search_prompt_workflow_shows_search_input() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("Nevi search target\nanother Nevi target\n");

        let _ = render_editor_to_string(&editor);
        handle_key(&mut editor, key('/'));
        for ch in "Nev".chars() {
            handle_key(&mut editor, key(ch));
        }

        assert_eq!(editor.mode, Mode::Search);
        assert!(!editor.search_matches.is_empty());

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains("/Nev"),
            "search prompt render should include typed search input; output={rendered:?}"
        );
        assert!(
            rendered.contains(&background_sequence(editor.theme().ui.search_match_bg)),
            "search prompt render should include incremental search highlights; output={rendered:?}"
        );
    }

    #[test]
    fn search_prompt_ctrl_chords_do_not_type_their_letter() {
        // Issue #474: unhandled Ctrl chords fell through to the printable arm.
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("al\nbob\n");

        handle_key(&mut editor, key('/'));
        for ch in "al".chars() {
            handle_key(&mut editor, key(ch));
        }
        handle_key(&mut editor, ctrl_key('g'));
        handle_key(&mut editor, ctrl_key('t'));
        handle_key(&mut editor, ctrl_key('y'));

        assert_eq!(editor.mode, Mode::Search);
        assert_eq!(editor.search.input, "al");
    }

    #[test]
    fn search_prompt_ctrl_g_and_ctrl_t_step_through_matches() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("foo\nbar foo\nfoo baz\n");

        handle_key(&mut editor, key('/'));
        for ch in "foo".chars() {
            handle_key(&mut editor, key(ch));
        }
        // The prompt previews the first match after the origin (0,0).
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));

        handle_key(&mut editor, ctrl_key('g'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));
        assert_eq!(editor.mode, Mode::Search);
        assert_eq!(editor.search.input, "foo");

        handle_key(&mut editor, ctrl_key('t'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));
        assert_eq!(editor.mode, Mode::Search);
    }

    #[test]
    fn search_prompt_enter_after_a_step_keeps_the_stepped_match() {
        // Review of #474: Enter re-ran the pattern from the origin, so a
        // Ctrl+g step was thrown away and the cursor jumped back to the first
        // match. The stepped match is the match the user is looking at.
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("foo\nbar foo\nfoo baz\n");

        handle_key(&mut editor, key('/'));
        for ch in "foo".chars() {
            handle_key(&mut editor, key(ch));
        }
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));

        handle_key(&mut editor, ctrl_key('g'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));

        handle_key(&mut editor, enter_key());

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));
    }

    #[test]
    fn search_prompt_typing_after_a_step_searches_from_the_step() {
        // Same review: typing another letter restored the origin too, so the
        // step was lost on the next keystroke.
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("foo\nbar foo\nfoo baz\n");

        handle_key(&mut editor, key('/'));
        for ch in "foo".chars() {
            handle_key(&mut editor, key(ch));
        }
        handle_key(&mut editor, ctrl_key('g'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));

        // "foob" matches nothing. Neovim leaves the cursor on the step's
        // search start, the match Ctrl+g left, not on the origin (0, 0).
        handle_key(&mut editor, key('b'));

        assert_eq!(editor.mode, Mode::Search);
        assert_eq!(editor.search.input, "foob");
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));
    }

    #[test]
    fn search_prompt_typing_a_letter_that_still_matches_keeps_the_step() {
        // Review of #474, third round: a step moved the cursor but the pattern
        // was still evaluated from the origin, so each further keystroke found
        // the *next* match and the step walked forward. Vim evaluates from the
        // stepped match, so a letter that still matches stays on it.
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("foo1\nfoo2\nfoo3\nfoo4\n");

        handle_key(&mut editor, key('/'));
        for ch in "fo".chars() {
            handle_key(&mut editor, key(ch));
        }
        handle_key(&mut editor, ctrl_key('g'));
        let stepped = (editor.cursor.line, editor.cursor.col);
        assert_eq!(stepped, (2, 0));

        // "foo" still matches the line the step landed on, so the cursor must
        // stay there instead of moving on to "foo4".
        handle_key(&mut editor, key('o'));

        assert_eq!(editor.mode, Mode::Search);
        assert_eq!(editor.search.input, "foo");
        assert_eq!((editor.cursor.line, editor.cursor.col), stepped);
    }

    #[test]
    fn search_prompt_enter_after_a_non_matching_keystroke_reports_not_found() {
        // `/foo`, Ctrl+g, x, Enter: Neovim runs "foox" from the step's search
        // start, finds nothing, reports E486 and leaves the cursor on that
        // start, the match the step left.
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("foo\nbar foo\nfoo baz\n");

        handle_key(&mut editor, key('/'));
        for ch in "foo".chars() {
            handle_key(&mut editor, key(ch));
        }
        handle_key(&mut editor, ctrl_key('g'));
        handle_key(&mut editor, key('x'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));

        handle_key(&mut editor, enter_key());

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));
        let status = editor.status_message.clone().unwrap_or_default();
        assert!(
            status.contains("Pattern not found: foox"),
            "unexpected status message: {status}"
        );
    }

    fn search_prompt_lines(editor: &mut Editor, keys: &[KeyEvent]) -> Vec<usize> {
        keys.iter()
            .map(|k| {
                handle_key(editor, *k);
                editor.cursor.line
            })
            .collect()
    }

    fn search_prompt_step_editor() -> Editor {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("foo1\nfoo2\nfoo3\nfoo4\nbar\nfoo5\n");
        editor
    }

    #[test]
    fn search_prompt_widening_after_a_step_searches_from_the_step_start() {
        // Neovim: `/fo`, Ctrl+g, `o4`, Backspace evaluates every pattern from
        // the match the step left, so "foo" goes back to the stepped foo3.
        let mut editor = search_prompt_step_editor();
        let keys = [
            key('/'),
            key('f'),
            key('o'),
            ctrl_key('g'),
            key('o'),
            key('4'),
            backspace_key(),
        ];
        assert_eq!(
            search_prompt_lines(&mut editor, &keys),
            vec![0, 1, 1, 2, 2, 3, 2]
        );
    }

    #[test]
    fn search_prompt_failed_enter_after_a_step_records_the_origin_jump() {
        // Neovim: `/foo`, Ctrl+g, x, Enter fails on the step start, and
        // Ctrl+o still returns to where the prompt opened.
        let mut editor = search_prompt_step_editor();
        let keys = [
            key('/'),
            key('f'),
            key('o'),
            key('o'),
            ctrl_key('g'),
            key('x'),
            enter_key(),
            ctrl_key('o'),
        ];
        assert_eq!(
            search_prompt_lines(&mut editor, &keys),
            vec![0, 1, 1, 1, 2, 1, 1, 0]
        );
    }

    #[test]
    fn search_prompt_enter_after_a_step_records_the_origin_jump() {
        // Neovim: `/foo`, Ctrl+g, Enter, then Ctrl+o returns to the origin.
        let mut editor = search_prompt_step_editor();
        let keys = [
            key('/'),
            key('f'),
            key('o'),
            key('o'),
            ctrl_key('g'),
            enter_key(),
            ctrl_key('o'),
        ];
        assert_eq!(
            search_prompt_lines(&mut editor, &keys),
            vec![0, 1, 1, 1, 2, 2, 0]
        );
    }

    #[test]
    fn search_prompt_backward_ctrl_g_then_a_letter_keeps_the_wrapped_match() {
        // Neovim: `?fo`, Ctrl+g wraps to foo1, and "foo" still matches there.
        let mut editor = search_prompt_step_editor();
        let keys = [key('?'), key('f'), key('o'), ctrl_key('g'), key('o')];
        assert_eq!(search_prompt_lines(&mut editor, &keys), vec![0, 5, 5, 0, 0]);
    }

    #[test]
    fn search_prompt_backward_ctrl_t_then_a_letter_keeps_the_step() {
        // Neovim: `?fo`, Ctrl+t steps back to foo4, and "foo" stays on it.
        let mut editor = search_prompt_step_editor();
        let keys = [key('?'), key('f'), key('o'), ctrl_key('t'), key('o')];
        assert_eq!(search_prompt_lines(&mut editor, &keys), vec![0, 5, 5, 3, 3]);
    }

    #[test]
    fn search_prompt_enter_after_a_step_against_the_prompt_keeps_the_new_match() {
        // Neovim: `?foo`, Ctrl+g wraps to foo1, and Enter accepts foo1.
        let mut editor = search_prompt_step_editor();
        let keys = [
            key('?'),
            key('f'),
            key('o'),
            key('o'),
            ctrl_key('g'),
            enter_key(),
        ];
        assert_eq!(
            search_prompt_lines(&mut editor, &keys),
            vec![0, 5, 5, 5, 0, 0]
        );
    }

    #[test]
    fn search_prompt_wrapped_forward_step_searches_from_the_new_match() {
        // Neovim: a Ctrl+g that wraps back to foo1 starts the search there,
        // so narrowing to "fo" stays on foo1 instead of the `fo` line.
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("fo\nfoo1\nfoo2\n");
        let keys = [
            key('/'),
            key('f'),
            key('o'),
            key('o'),
            ctrl_key('g'),
            ctrl_key('g'),
            backspace_key(),
        ];
        assert_eq!(
            search_prompt_lines(&mut editor, &keys),
            vec![0, 1, 1, 1, 2, 1, 1]
        );
    }

    #[test]
    fn search_prompt_backspace_after_a_failed_letter_returns_to_the_step() {
        // Neovim: `/foo`, Ctrl+g, x falls back to the step start, and
        // Backspace finds the stepped match again from there.
        let mut editor = search_prompt_step_editor();
        let keys = [
            key('/'),
            key('f'),
            key('o'),
            key('o'),
            ctrl_key('g'),
            key('x'),
            backspace_key(),
        ];
        assert_eq!(
            search_prompt_lines(&mut editor, &keys),
            vec![0, 1, 1, 1, 2, 1, 2]
        );
    }

    #[test]
    fn search_prompt_emptied_pattern_after_a_step_searches_from_the_origin() {
        // Vim keeps the prompt-open position separately from the one it
        // searches from, and drops the step when the pattern becomes empty:
        // Enter then repeats the previous pattern from where `/` opened, not
        // from the stepped match.
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("foo\nbar foo\nfoo baz\n");

        // A previous search, so the prompt has a last pattern to repeat.
        handle_key(&mut editor, key('/'));
        for ch in "foo".chars() {
            handle_key(&mut editor, key(ch));
        }
        handle_key(&mut editor, enter_key());
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));

        // Second prompt: type, step away, then empty the pattern.
        handle_key(&mut editor, key('/'));
        for ch in "foo".chars() {
            handle_key(&mut editor, key(ch));
        }
        handle_key(&mut editor, ctrl_key('g'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));

        for _ in 0..3 {
            handle_key(
                &mut editor,
                KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            );
        }

        assert_eq!(editor.search.input, "");
        // Emptying the pattern drops the step and returns to the origin.
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));

        handle_key(&mut editor, enter_key());

        assert_eq!(editor.mode, Mode::Normal);
        // The last pattern is repeated from the origin, past the match the
        // cursor is on, which is where Vim's second position would be.
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));
    }

    #[test]
    fn search_prompt_altgr_control_alt_chord_still_types_its_char() {
        // Some terminals send AltGr as CONTROL|ALT. The guard that stops bare
        // Ctrl chords typing into the pattern must not swallow those, the same
        // way insert mode keeps them typing.
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("a@b\n");

        handle_key(&mut editor, key('/'));
        handle_key(
            &mut editor,
            KeyEvent::new(
                KeyCode::Char('@'),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            ),
        );

        assert_eq!(editor.mode, Mode::Search);
        assert_eq!(editor.search.input, "@");
    }

    #[test]
    fn full_render_after_visual_line_workflow_keeps_line_selection_highlight_visible() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha line\nbeta line\ngamma line\n");

        let _ = render_editor_to_string(&editor);
        handle_key(&mut editor, shift_key('V'));
        handle_key(&mut editor, key('j'));

        assert_eq!(editor.mode, Mode::VisualLine);
        assert_eq!(editor.get_visual_range(), (0, 0, 1, 9));

        let rendered = render_editor_to_string(&editor);
        let selection_bg = background_sequence(editor.theme().ui.selection);

        assert!(
            rendered.contains(&selection_bg),
            "visual-line workflow render should include selection background; output={rendered:?}"
        );
        assert!(
            rendered.contains("alpha line") && rendered.contains("beta line"),
            "visual-line workflow render should include selected lines; output={rendered:?}"
        );
    }

    #[test]
    fn full_render_after_visual_block_workflow_keeps_block_selection_highlight_visible() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("abcd\nefgh\nijkl\n");

        let _ = render_editor_to_string(&editor);
        handle_key(&mut editor, ctrl_key('v'));
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('l'));

        assert_eq!(editor.mode, Mode::VisualBlock);
        assert_eq!(editor.get_visual_range(), (0, 0, 1, 1));

        let rendered = render_editor_to_string(&editor);
        let selection_bg = background_sequence(editor.theme().ui.selection);

        assert!(
            rendered.contains(&selection_bg),
            "visual-block workflow render should include selection background; output={rendered:?}"
        );
        assert!(
            rendered.contains("ab") && rendered.contains("ef"),
            "visual-block workflow render should include selected block text; output={rendered:?}"
        );
    }

    #[test]
    fn full_render_after_labeled_jump_workflow_keeps_actionable_labels_visible() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha line\nbeta line\ngamma line\n");

        let _ = render_editor_to_string(&editor);
        execute_command(&mut editor, Command::Jump);
        handle_key(&mut editor, key('l'));
        handle_key(&mut editor, key('i'));

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.labeled_jump_labels_for_line(0), vec![(6, 'a')]);

        let rendered = render_editor_to_string(&editor);
        let jump_label_bg = background_sequence(editor.theme().ui.finder_match);

        assert!(
            rendered.contains(&jump_label_bg),
            "labeled-jump render should include label background; output={rendered:?}"
        );
        assert!(
            rendered.contains("a") && rendered.contains("s") && rendered.contains("d"),
            "labeled-jump render should include visible labels; output={rendered:?}"
        );
    }

    #[test]
    fn full_render_after_finder_workflow_shows_finder_overlay() {
        let mut editor = Editor::default();
        editor.set_size(100, 24);
        editor.finder.open_buffers(vec![
            (0, "alpha.rs".to_string(), PathBuf::from("alpha.rs")),
            (1, "beta.rs".to_string(), PathBuf::from("beta.rs")),
        ]);
        editor.mode = Mode::Finder;

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains("Buffers"),
            "finder render should include finder title; output={rendered:?}"
        );
        assert!(
            rendered.contains("alpha.rs") && rendered.contains("beta.rs"),
            "finder render should include finder results; output={rendered:?}"
        );
    }

    #[test]
    fn partial_render_after_status_change_updates_statusline_without_repainting_buffer_text() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("statusline target\n");

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();
        editor.set_lsp_state((crate::lsp::LspStatus::Ready, "LSP: ready".into()));

        let rendered = render_editor_to_string(&editor);

        assert!(
            !rendered.contains("statusline target"),
            "statusline-only render should not repaint buffer text; output={rendered:?}"
        );
        assert!(
            rendered.contains('✓'),
            "statusline update render should show the LSP idle indicator (raw \
             status text moved to :checkhealth); output={rendered:?}"
        );
    }

    #[test]
    fn partial_render_kind_allows_simple_editor_row_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha target\nbeta target\ngamma target\n");

        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_editor_row(1);

        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRows(vec![1])),
            "simple editor-row damage should be eligible for editor-row partial rendering"
        );
    }

    #[test]
    fn partial_render_kind_rejects_bufferline_damage() {
        let mut editor = Editor::default();
        editor.buffer_mut().path = Some(PathBuf::from("named.rs"));
        editor.settings.editor.bufferline = true;

        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_bufferline();

        assert_eq!(Terminal::partial_render_kind(&editor), None);
    }

    #[test]
    fn partial_render_kind_allows_statusline_damage_with_clean_bufferline() {
        let mut editor = Editor::default();
        editor.buffer_mut().path = Some(PathBuf::from("named.rs"));
        editor.settings.editor.bufferline = true;

        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_statusline();

        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::StatusLine)
        );
    }

    #[test]
    fn partial_render_after_editor_row_damage_repaints_only_dirty_row() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha target\nbeta target\ngamma target\n");

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_editor_row(1);

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains("beta target"),
            "dirty editor-row render should include the marked row; output={rendered:?}"
        );
        assert!(
            !rendered.contains("alpha target") && !rendered.contains("gamma target"),
            "dirty editor-row render should not repaint neighboring rows; output={rendered:?}"
        );
    }

    #[test]
    fn partial_render_after_normal_j_repaints_old_and_new_cursor_rows_only() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('j'));

        assert_eq!(editor.cursor.line, 1);
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRowsAndStatusLine(vec![0, 1]))
        );

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains("alpha row") && rendered.contains("beta row"),
            "cursor-row partial render should repaint old and new cursor rows; output={rendered:?}"
        );
        assert!(
            !rendered.contains("gamma row"),
            "cursor-row partial render should not repaint untouched rows; output={rendered:?}"
        );
    }

    #[test]
    fn normal_j_marks_only_old_and_new_cursor_rows_plus_statusline() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta\ngamma\n");

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('j'));

        assert_eq!(editor.cursor.line, 1);
        assert!(
            !editor.render_damage.requires_full_render(),
            "simple j movement should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![0, 1]);
        assert!(editor.render_damage.statusline());
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRowsAndStatusLine(vec![0, 1]))
        );
    }

    #[test]
    fn normal_k_marks_only_old_and_new_cursor_rows_plus_statusline() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta\ngamma\n");
        editor.cursor.line = 2;
        editor.scroll_to_cursor();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('k'));

        assert_eq!(editor.cursor.line, 1);
        assert!(
            !editor.render_damage.requires_full_render(),
            "simple k movement should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1, 2]);
        assert!(editor.render_damage.statusline());
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRowsAndStatusLine(vec![1, 2]))
        );
    }

    #[test]
    fn normal_h_marks_current_cursor_row_plus_statusline() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta row\ngamma\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('h'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 3));
        assert!(
            !editor.render_damage.requires_full_render(),
            "simple h movement should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1]);
        assert!(editor.render_damage.statusline());
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRowsAndStatusLine(vec![1]))
        );
    }

    #[test]
    fn normal_l_marks_current_cursor_row_plus_statusline() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta row\ngamma\n");
        editor.cursor.line = 1;
        editor.cursor.col = 3;

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('l'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));
        assert!(
            !editor.render_damage.requires_full_render(),
            "simple l movement should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1]);
        assert!(editor.render_damage.statusline());
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRowsAndStatusLine(vec![1]))
        );
    }

    #[test]
    fn normal_0_marks_current_cursor_row_plus_statusline() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta row\ngamma\n");
        editor.cursor.line = 1;
        editor.cursor.col = 5;

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('0'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
        assert!(
            !editor.render_damage.requires_full_render(),
            "line-start motion should stay on partial-render path when it stays on the same row"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1]);
        assert!(editor.render_damage.statusline());
    }

    #[test]
    fn normal_caret_marks_current_cursor_row_plus_statusline() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\n    beta row\ngamma\n");
        editor.cursor.line = 1;
        editor.cursor.col = 9;

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('^'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));
        assert!(
            !editor.render_damage.requires_full_render(),
            "first-non-blank motion should stay on partial-render path when it stays on the same row"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1]);
        assert!(editor.render_damage.statusline());
    }

    #[test]
    fn normal_dollar_marks_current_cursor_row_plus_statusline() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta row\ngamma\n");
        editor.cursor.line = 1;
        editor.cursor.col = 1;

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('$'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 7));
        assert!(
            !editor.render_damage.requires_full_render(),
            "line-end motion should stay on partial-render path when it stays on the same row"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1]);
        assert!(editor.render_damage.statusline());
    }

    #[test]
    fn normal_h_at_line_start_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta row\ngamma\n");
        editor.cursor.line = 1;
        editor.cursor.col = 0;

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('h'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
        assert!(
            editor.render_damage.requires_full_render(),
            "no-op h movement should not enter a partial-render path"
        );
    }

    #[test]
    fn normal_horizontal_motion_with_count_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta row\ngamma\n");
        editor.cursor.line = 1;
        editor.cursor.col = 1;

        handle_key(&mut editor, key('2'));
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('l'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 3));
        assert!(
            editor.render_damage.requires_full_render(),
            "counted horizontal movement should stay on full-render path"
        );
    }

    #[test]
    fn normal_horizontal_motion_with_search_highlights_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta row\ngamma\n");
        editor.cursor.line = 1;
        editor.cursor.col = 1;
        editor.search_matches = vec![(1, 0, 4)];

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('l'));

        assert!(
            editor.render_damage.requires_full_render(),
            "active search highlights should keep horizontal movement on full-render path"
        );
    }

    #[test]
    fn normal_horizontal_motion_with_wrap_enabled_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.settings.editor.wrap = true;
        editor.replace_buffer_content("alpha\nbeta row\ngamma\n");
        editor.cursor.line = 1;
        editor.cursor.col = 1;

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('l'));

        assert!(
            editor.render_damage.requires_full_render(),
            "wrapped layout horizontal movement must stay on full-render path"
        );
    }

    #[test]
    fn normal_horizontal_motion_with_relative_numbers_marks_current_row_only() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.settings.editor.relative_numbers = true;
        editor.replace_buffer_content("alpha\nbeta row\ngamma\n");
        editor.cursor.line = 1;
        editor.cursor.col = 1;

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('l'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 2));
        assert!(
            !editor.render_damage.requires_full_render(),
            "relative numbers do not require all visible rows for same-line cursor movement"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1]);
        assert!(editor.render_damage.statusline());
    }

    fn assert_normal_word_motion_marks_current_row(
        key: KeyEvent,
        start_col: usize,
        expected_col: usize,
    ) {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("header\nalpha beta gamma\nfooter\n");
        editor.cursor.line = 1;
        editor.cursor.col = start_col;

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key);

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, expected_col));
        assert!(
            !editor.render_damage.requires_full_render(),
            "same-row word motion should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1]);
        assert!(editor.render_damage.statusline());
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRowsAndStatusLine(vec![1]))
        );
    }

    #[test]
    fn normal_w_marks_current_cursor_row_plus_statusline() {
        assert_normal_word_motion_marks_current_row(key('w'), 0, 6);
    }

    #[test]
    fn normal_b_marks_current_cursor_row_plus_statusline() {
        assert_normal_word_motion_marks_current_row(key('b'), 11, 6);
    }

    #[test]
    fn normal_e_marks_current_cursor_row_plus_statusline() {
        assert_normal_word_motion_marks_current_row(key('e'), 0, 4);
    }

    #[test]
    fn normal_big_w_marks_current_cursor_row_plus_statusline() {
        assert_normal_word_motion_marks_current_row(shift_key('W'), 0, 6);
    }

    #[test]
    fn normal_big_b_marks_current_cursor_row_plus_statusline() {
        assert_normal_word_motion_marks_current_row(shift_key('B'), 11, 6);
    }

    #[test]
    fn normal_big_e_marks_current_cursor_row_plus_statusline() {
        assert_normal_word_motion_marks_current_row(shift_key('E'), 0, 4);
    }

    #[test]
    fn normal_word_motion_that_crosses_line_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta gamma\n");
        editor.cursor.line = 0;
        editor.cursor.col = 0;

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('w'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
        assert!(
            editor.render_damage.requires_full_render(),
            "word motion crossing a line should stay on full-render path"
        );
    }

    #[test]
    fn normal_word_motion_with_count_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("header\nalpha beta gamma\nfooter\n");
        editor.cursor.line = 1;
        editor.cursor.col = 0;

        handle_key(&mut editor, key('2'));
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('w'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 11));
        assert!(
            editor.render_damage.requires_full_render(),
            "counted word motion should stay on full-render path"
        );
    }

    #[test]
    fn normal_word_motion_with_search_highlights_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("header\nalpha beta gamma\nfooter\n");
        editor.cursor.line = 1;
        editor.cursor.col = 0;
        editor.search_matches = vec![(1, 6, 10)];

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('w'));

        assert!(
            editor.render_damage.requires_full_render(),
            "active search highlights should keep word movement on full-render path"
        );
    }

    #[test]
    fn normal_word_motion_with_wrap_enabled_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.settings.editor.wrap = true;
        editor.replace_buffer_content("header\nalpha beta gamma\nfooter\n");
        editor.cursor.line = 1;
        editor.cursor.col = 0;

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('w'));

        assert!(
            editor.render_damage.requires_full_render(),
            "wrapped layout word movement must stay on full-render path"
        );
    }

    #[test]
    fn normal_word_motion_with_relative_numbers_marks_current_row_only() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.settings.editor.relative_numbers = true;
        editor.replace_buffer_content("header\nalpha beta gamma\nfooter\n");
        editor.cursor.line = 1;
        editor.cursor.col = 0;

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('w'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 6));
        assert!(
            !editor.render_damage.requires_full_render(),
            "relative numbers do not require all visible rows for same-row word movement"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1]);
        assert!(editor.render_damage.statusline());
    }

    #[test]
    fn content_row_partial_render_after_insert_char_repaints_current_row_only() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('X'));

        assert_eq!(editor.buffer().line(1).unwrap().to_string(), "betaX row\n");
        assert!(
            !editor.render_damage.requires_full_render(),
            "same-line insert should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1]);
        assert!(editor.render_damage.statusline());
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRowsAndStatusLine(vec![1]))
        );
    }

    #[test]
    fn content_row_partial_render_after_backspace_repaints_current_row_only() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, backspace_key());

        assert_eq!(editor.buffer().line(1).unwrap().to_string(), "bet row\n");
        assert!(
            !editor.render_damage.requires_full_render(),
            "same-line backspace should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1]);
        assert!(editor.render_damage.statusline());
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRowsAndStatusLine(vec![1]))
        );
    }

    #[test]
    fn content_row_partial_render_after_insert_newline_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, enter_key());

        assert!(
            editor.render_damage.requires_full_render(),
            "multi-line insert must stay on full-render path"
        );
    }

    #[test]
    fn content_row_partial_render_after_insert_with_search_highlights_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        editor.search_matches = vec![(1, 0, 4)];
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('X'));

        assert!(
            editor.render_damage.requires_full_render(),
            "active search highlights should keep insert edits on full-render path"
        );
    }

    #[test]
    fn content_row_partial_render_after_insert_with_wrap_enabled_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.settings.editor.wrap = true;
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('X'));

        assert!(
            editor.render_damage.requires_full_render(),
            "wrapped layout insert edits must stay on full-render path"
        );
    }

    #[test]
    fn insert_cursor_partial_render_after_right_repaints_current_row_only() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, right_key());

        assert_eq!(editor.cursor.line, 1);
        assert_eq!(editor.cursor.col, 5);
        assert!(
            !editor.render_damage.requires_full_render(),
            "same-line insert-mode right movement should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1]);
        assert!(editor.render_damage.statusline());
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRowsAndStatusLine(vec![1]))
        );
    }

    #[test]
    fn insert_cursor_partial_render_after_left_repaints_current_row_only() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, left_key());

        assert_eq!(editor.cursor.line, 1);
        assert_eq!(editor.cursor.col, 3);
        assert!(
            !editor.render_damage.requires_full_render(),
            "same-line insert-mode left movement should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1]);
        assert!(editor.render_damage.statusline());
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRowsAndStatusLine(vec![1]))
        );
    }

    #[test]
    fn insert_cursor_partial_render_left_at_line_start_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 0;
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, left_key());

        assert_eq!(editor.cursor.line, 1);
        assert_eq!(editor.cursor.col, 0);
        assert!(
            editor.render_damage.requires_full_render(),
            "no-op insert-mode left movement should not enter a partial-render path"
        );
    }

    #[test]
    fn insert_cursor_partial_render_with_search_highlights_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        editor.search_matches = vec![(1, 0, 4)];
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, right_key());

        assert!(
            editor.render_damage.requires_full_render(),
            "active search highlights should keep insert cursor movement on full-render path"
        );
    }

    #[test]
    fn insert_cursor_partial_render_with_wrap_enabled_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.settings.editor.wrap = true;
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, right_key());

        assert!(
            editor.render_damage.requires_full_render(),
            "wrapped layout insert cursor movement must stay on full-render path"
        );
    }

    #[test]
    fn insert_vertical_partial_render_after_down_repaints_old_and_new_rows_only() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\ndelta row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, down_key());

        assert_eq!(editor.cursor.line, 2);
        assert_eq!(editor.cursor.col, 4);
        assert!(
            !editor.render_damage.requires_full_render(),
            "same-viewport insert-mode down movement should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1, 2]);
        assert!(editor.render_damage.statusline());
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRowsAndStatusLine(vec![1, 2]))
        );
    }

    #[test]
    fn insert_vertical_partial_render_after_up_repaints_old_and_new_rows_only() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\ndelta row\n");
        editor.cursor.line = 2;
        editor.cursor.col = 4;
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, up_key());

        assert_eq!(editor.cursor.line, 1);
        assert_eq!(editor.cursor.col, 4);
        assert!(
            !editor.render_damage.requires_full_render(),
            "same-viewport insert-mode up movement should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), vec![1, 2]);
        assert!(editor.render_damage.statusline());
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::EditorRowsAndStatusLine(vec![1, 2]))
        );
    }

    #[test]
    fn insert_vertical_partial_render_with_relative_numbers_marks_all_visible_rows() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.settings.editor.relative_numbers = true;
        editor.replace_buffer_content("alpha\nbeta\ngamma\ndelta\n");
        editor.cursor.line = 1;
        editor.cursor.col = 2;
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, down_key());

        let pane = &editor.panes()[editor.active_pane_idx()];
        let expected_rows: Vec<usize> =
            (pane.rect.y as usize..pane.rect.y as usize + pane.rect.height as usize).collect();

        assert_eq!(editor.cursor.line, 2);
        assert!(
            !editor.render_damage.requires_full_render(),
            "relative-number insert-mode vertical movement should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), expected_rows);
        assert!(editor.render_damage.statusline());
    }

    #[test]
    fn insert_vertical_partial_render_down_that_scrolls_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 5);
        editor.replace_buffer_content("alpha\nbeta\ngamma\ndelta\nepsilon\n");
        editor.settings.editor.scroll_off = 0;
        editor.cursor.line = 2;
        editor.cursor.col = 2;
        editor.viewport_offset = 0;
        editor.enter_insert_mode();
        editor.scroll_to_cursor();
        assert_eq!(editor.viewport_offset, 0);

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, down_key());

        assert_eq!(editor.cursor.line, 3);
        assert!(
            editor.render_damage.requires_full_render(),
            "insert-mode vertical movement that scrolls must stay on full-render path"
        );
    }

    #[test]
    fn insert_vertical_partial_render_with_search_highlights_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        editor.search_matches = vec![(1, 0, 4)];
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, down_key());

        assert!(
            editor.render_damage.requires_full_render(),
            "active search highlights should keep insert vertical movement on full-render path"
        );
    }

    #[test]
    fn insert_vertical_partial_render_with_wrap_enabled_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.settings.editor.wrap = true;
        editor.replace_buffer_content("alpha row\nbeta row\ngamma row\n");
        editor.cursor.line = 1;
        editor.cursor.col = 4;
        editor.enter_insert_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, down_key());

        assert!(
            editor.render_damage.requires_full_render(),
            "wrapped layout insert vertical movement must stay on full-render path"
        );
    }

    #[test]
    fn normal_j_that_scrolls_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 5);
        editor.replace_buffer_content("alpha\nbeta\ngamma\ndelta\nepsilon\n");
        editor.settings.editor.scroll_off = 0;
        editor.cursor.line = 2;
        editor.viewport_offset = 0;
        editor.scroll_to_cursor();
        assert_eq!(editor.viewport_offset, 0);

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('j'));

        assert_eq!(editor.cursor.line, 3);
        assert!(
            editor.render_damage.requires_full_render(),
            "movement that changes viewport must stay on full-render path"
        );
    }

    #[test]
    fn normal_j_with_search_highlights_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta\ngamma\n");
        editor.search_matches = vec![(1, 0, 4)];

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('j'));

        assert!(
            editor.render_damage.requires_full_render(),
            "active search highlights should keep cursor movement on full-render path"
        );
    }

    #[test]
    fn visual_j_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta\ngamma\n");
        editor.enter_visual_mode();

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('j'));

        assert!(
            editor.render_damage.requires_full_render(),
            "visual selection movement must stay on full-render path"
        );
    }

    #[test]
    fn normal_j_with_wrap_enabled_keeps_full_render_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.settings.editor.wrap = true;
        editor.replace_buffer_content("alpha\nbeta\ngamma\n");

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('j'));

        assert!(
            editor.render_damage.requires_full_render(),
            "wrapped layout cursor movement must stay on full-render path"
        );
    }

    #[test]
    fn normal_j_with_relative_numbers_marks_all_visible_rows_plus_statusline() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.settings.editor.relative_numbers = true;
        editor.replace_buffer_content("alpha\nbeta\ngamma\ndelta\n");

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('j'));

        let pane = &editor.panes()[editor.active_pane_idx()];
        let expected_rows: Vec<usize> =
            (pane.rect.y as usize..pane.rect.y as usize + pane.rect.height as usize).collect();

        assert_eq!(editor.cursor.line, 1);
        assert!(
            !editor.render_damage.requires_full_render(),
            "relative-number cursor movement should stay on partial-render path"
        );
        assert_eq!(editor.render_damage.dirty_editor_rows(), expected_rows);
        assert!(editor.render_damage.statusline());
    }

    #[test]
    fn partial_render_kind_rejects_editor_rows_when_layout_is_not_simple() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha target\nbeta target\ngamma target\n");

        editor.settings.editor.wrap = true;
        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_editor_row(1);
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            None,
            "wrapped rows should stay on the full-render path"
        );

        editor.settings.editor.wrap = false;
        editor.explorer.visible = true;
        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_editor_row(1);
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            None,
            "explorer layout should stay on the full-render path"
        );

        editor.explorer.visible = false;
        editor.vsplit(None).expect("vertical split should succeed");
        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_editor_row(1);
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            None,
            "split layouts should stay on the full-render path"
        );
    }

    #[test]
    fn partial_render_kind_rejects_editor_rows_mixed_with_other_damage() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha target\nbeta target\ngamma target\n");

        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_editor_row(1);
        editor.render_damage.mark_command_line();

        assert_eq!(
            Terminal::partial_render_kind(&editor),
            None,
            "mixed editor/command-line damage should stay on the full-render path"
        );
    }

    #[test]
    fn partial_render_after_editor_row_and_statusline_damage_repaints_both_only() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha target\nbeta target\ngamma target\n");

        let _ = render_editor_to_string(&editor);
        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_editor_row(1);
        editor.set_lsp_state((crate::lsp::LspStatus::Ready, "LSP: ready".into()));

        let rendered = render_editor_to_string(&editor);

        assert!(
            rendered.contains("beta target"),
            "combined editor/status render should include the marked row; output={rendered:?}"
        );
        assert!(
            rendered.contains('✓'),
            "combined editor/status render should include the statusline's LSP \
             indicator; output={rendered:?}"
        );
        assert!(
            !rendered.contains("alpha target") && !rendered.contains("gamma target"),
            "combined editor/status render should not repaint neighboring rows; output={rendered:?}"
        );
    }

    #[test]
    fn command_ctrl_b_moves_to_beginning_of_command_line() {
        let mut editor = Editor::default();
        editor.enter_command_mode_with_input("write buffer");

        handle_key(&mut editor, ctrl_key('b'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "write buffer");
        assert_eq!(editor.command_line.cursor, 0);
    }

    #[test]
    fn command_ctrl_e_moves_to_end_of_command_line() {
        let mut editor = Editor::default();
        editor.enter_command_mode_with_input("write buffer");
        editor.command_line.cursor = 2;

        handle_key(&mut editor, ctrl_key('e'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "write buffer");
        assert_eq!(editor.command_line.cursor, "write buffer".chars().count());
    }

    #[test]
    fn search_ctrl_b_moves_to_beginning_of_search_prompt() {
        let mut editor = Editor::default();
        editor.enter_search_forward();
        editor.search.input = "needle".to_string();
        editor.search.cursor = 4;

        handle_key(&mut editor, ctrl_key('b'));

        assert_eq!(editor.mode, Mode::Search);
        assert_eq!(editor.search.input, "needle");
        assert_eq!(editor.search.cursor, 0);
    }

    #[test]
    fn search_ctrl_e_moves_to_end_of_search_prompt() {
        let mut editor = Editor::default();
        editor.enter_search_backward();
        editor.search.input = "naive".to_string();
        editor.search.cursor = 2;

        handle_key(&mut editor, ctrl_key('e'));

        assert_eq!(editor.mode, Mode::Search);
        assert_eq!(editor.search.input, "naive");
        assert_eq!(editor.search.cursor, "naive".chars().count());
    }

    #[test]
    fn typed_forward_search_finds_match_deep_in_single_long_line() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        let content = (1..=25_000)
            .map(|idx| format!("{{id:{idx},name:\"old_render_target_{idx}\"}},"))
            .collect::<String>();
        let pattern = "old_render_target_24000";
        editor.replace_buffer_content(&content);

        handle_key(&mut editor, key('/'));
        for ch in pattern.chars() {
            handle_key(&mut editor, key(ch));
        }
        handle_key(&mut editor, enter_key());

        let first_match = (editor.cursor.line, editor.cursor.col);
        for _ in 0..3 {
            handle_key(&mut editor, key('n'));
            assert_eq!((editor.cursor.line, editor.cursor.col), first_match);
            assert_ne!(
                editor.status_message.as_deref(),
                Some("Pattern not found: old_render_target_24000")
            );
        }

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.search.last_pattern.as_deref(), Some(pattern));
        assert!(
            editor
                .buffer()
                .line(editor.cursor.line)
                .is_some_and(|line| {
                    line.slice(editor.cursor.col..)
                        .chars()
                        .take(pattern.chars().count())
                        .eq(pattern.chars())
                }),
            "cursor should land on the typed search match, status={:?}, cursor={:?}",
            editor.status_message,
            editor.cursor
        );
        assert_ne!(
            editor.status_message.as_deref(),
            Some("Pattern not found: old_render_target_24000")
        );
    }

    #[test]
    fn search_up_down_navigates_search_history() {
        let mut editor = Editor::default();

        editor.enter_search_forward();
        editor.search.input = "alpha".to_string();
        editor.search.cursor = "alpha".chars().count();
        handle_key(&mut editor, enter_key());

        editor.enter_search_forward();
        editor.search.input = "beta".to_string();
        editor.search.cursor = "beta".chars().count();
        handle_key(&mut editor, enter_key());

        editor.enter_search_forward();
        handle_key(&mut editor, up_key());
        assert_eq!(editor.mode, Mode::Search);
        assert_eq!(editor.search.input, "beta");
        assert_eq!(editor.search.cursor, "beta".chars().count());

        handle_key(&mut editor, up_key());
        assert_eq!(editor.search.input, "alpha");
        assert_eq!(editor.search.cursor, "alpha".chars().count());

        handle_key(&mut editor, down_key());
        assert_eq!(editor.search.input, "beta");
        assert_eq!(editor.search.cursor, "beta".chars().count());

        handle_key(&mut editor, down_key());
        assert_eq!(editor.search.input, "");
        assert_eq!(editor.search.cursor, 0);
    }

    #[test]
    fn search_history_restores_in_progress_input_and_resets_after_edit() {
        let mut editor = Editor::default();

        editor.enter_search_forward();
        editor.search.input = "stored".to_string();
        editor.search.cursor = "stored".chars().count();
        handle_key(&mut editor, enter_key());

        editor.enter_search_forward();
        editor.search.input = "draft".to_string();
        editor.search.cursor = "draft".chars().count();
        handle_key(&mut editor, up_key());
        assert_eq!(editor.search.input, "stored");

        handle_key(&mut editor, down_key());
        assert_eq!(editor.search.input, "draft");
        assert_eq!(editor.search.cursor, "draft".chars().count());

        handle_key(&mut editor, up_key());
        handle_key(&mut editor, key('x'));
        assert_eq!(editor.search.input, "storedx");
        assert_eq!(editor.search.cursor, "storedx".chars().count());

        handle_key(&mut editor, down_key());
        assert_eq!(editor.search.input, "storedx");
        assert_eq!(editor.search.cursor, "storedx".chars().count());
    }

    #[test]
    fn search_ctrl_w_deletes_word_before_search_prompt_cursor() {
        let mut editor = Editor::default();
        editor.enter_search_forward();
        editor.search.input = "foo bar baz".to_string();
        editor.search.cursor = "foo bar baz".chars().count();

        handle_key(&mut editor, ctrl_key('w'));

        assert_eq!(editor.mode, Mode::Search);
        assert_eq!(editor.search.input, "foo bar ");
        assert_eq!(editor.search.cursor, "foo bar ".chars().count());
    }

    #[test]
    fn search_ctrl_w_skips_trailing_spaces_before_deleting_word() {
        let mut editor = Editor::default();
        editor.enter_search_forward();
        editor.search.input = "foo bar   ".to_string();
        editor.search.cursor = "foo bar   ".chars().count();

        handle_key(&mut editor, ctrl_key('w'));

        assert_eq!(editor.mode, Mode::Search);
        assert_eq!(editor.search.input, "foo ");
        assert_eq!(editor.search.cursor, "foo ".chars().count());
    }

    #[test]
    fn search_ctrl_u_deletes_from_search_prompt_cursor_to_start() {
        let mut editor = Editor::default();
        editor.enter_search_forward();
        editor.search.input = "foo bar baz".to_string();
        editor.search.cursor = "foo bar ".chars().count();

        handle_key(&mut editor, ctrl_key('u'));

        assert_eq!(editor.mode, Mode::Search);
        assert_eq!(editor.search.input, "baz");
        assert_eq!(editor.search.cursor, 0);
    }

    #[test]
    fn search_ctrl_r_inserts_named_register_text_at_search_cursor() {
        let mut editor = Editor::default();
        editor
            .registers
            .yank(Some('a'), RegisterContent::Chars("needle".to_string()));
        editor.enter_search_backward();
        editor.search.input = "foo bar".to_string();
        editor.search.cursor = "foo ".chars().count();

        handle_key(&mut editor, ctrl_key('r'));
        handle_key(&mut editor, key('a'));

        assert_eq!(editor.mode, Mode::Search);
        assert_eq!(editor.search.input, "foo needlebar");
        assert_eq!(editor.search.cursor, "foo needle".chars().count());
    }

    #[test]
    fn command_ctrl_w_deletes_word_before_command_line_cursor() {
        let mut editor = Editor::default();
        editor.enter_command_mode_with_input("write foo bar");

        handle_key(&mut editor, ctrl_key('w'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "write foo ");
        assert_eq!(editor.command_line.cursor, "write foo ".chars().count());
    }

    #[test]
    fn command_ctrl_w_skips_trailing_spaces_before_deleting_word() {
        let mut editor = Editor::default();
        editor.enter_command_mode_with_input("write foo   ");

        handle_key(&mut editor, ctrl_key('w'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "write ");
        assert_eq!(editor.command_line.cursor, "write ".chars().count());
    }

    #[test]
    fn command_ctrl_u_deletes_from_command_line_cursor_to_start() {
        let mut editor = Editor::default();
        editor.enter_command_mode_with_input("write foo bar");
        editor.command_line.cursor = "write foo ".chars().count();

        handle_key(&mut editor, ctrl_key('u'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "bar");
        assert_eq!(editor.command_line.cursor, 0);
    }

    #[test]
    fn command_ctrl_r_inserts_named_register_text_at_command_cursor() {
        let mut editor = Editor::default();
        editor
            .registers
            .yank(Some('a'), RegisterContent::Chars("nevi.txt".to_string()));
        editor.enter_command_mode_with_input("write bar");
        editor.command_line.cursor = "write ".chars().count();

        handle_key(&mut editor, ctrl_key('r'));
        handle_key(&mut editor, key('a'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "write nevi.txtbar");
        assert_eq!(editor.command_line.cursor, "write nevi.txt".chars().count());
    }

    #[test]
    fn command_ctrl_d_lists_command_line_completions_without_accepting() {
        let mut editor = Editor::default();
        editor.enter_command_mode_with_input("w");
        editor.command_line.popup_mode = CommandPopupMode::None;

        handle_key(&mut editor, ctrl_key('d'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "w");
        assert_eq!(editor.command_line.cursor, 1);
        assert_eq!(editor.command_line.popup_mode, CommandPopupMode::Completion);
        assert!(
            editor
                .command_line
                .suggestions
                .iter()
                .any(|item| item.command == "w")
        );
    }

    #[test]
    fn command_ctrl_l_completes_longest_common_command_prefix() {
        let mut editor = Editor::default();
        editor.enter_command_mode_with_input("Term");

        handle_key(&mut editor, ctrl_key('l'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "Terminal");
        assert_eq!(editor.command_line.cursor, "Terminal".chars().count());
        assert_eq!(editor.command_line.popup_mode, CommandPopupMode::Completion);
    }

    #[test]
    fn command_ctrl_a_inserts_all_matching_command_completions() {
        let mut editor = Editor::default();
        editor.enter_command_mode_with_input("Term");

        handle_key(&mut editor, ctrl_key('a'));

        let expected = "Terminal TerminalList TerminalNew TerminalSelect TerminalKill TerminalNext TerminalPrev Terminals TerminalRename";
        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, expected);
        assert_eq!(editor.command_line.cursor, expected.chars().count());
        assert_eq!(editor.command_line.popup_mode, CommandPopupMode::None);
    }

    #[test]
    fn command_ctrl_f_opens_command_line_window_without_changing_input() {
        let mut editor = Editor::default();
        editor.command_line.history = vec!["write".to_string(), "quit".to_string()];
        editor.enter_command_mode_with_input("w");
        editor.command_line.popup_mode = CommandPopupMode::None;

        handle_key(&mut editor, ctrl_key('f'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "w");
        assert_eq!(editor.command_line.cursor, 1);
        assert_eq!(editor.command_line.popup_mode, CommandPopupMode::History);
        assert!(
            editor
                .command_line
                .history_popup_items
                .iter()
                .any(|item| item == "write")
        );
    }

    #[test]
    fn command_alt_r_toggles_command_history_popup() {
        let mut editor = Editor::default();
        editor.command_line.history = vec!["write".to_string()];
        editor.enter_command_mode();

        handle_key(&mut editor, alt_key('r'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.popup_mode, CommandPopupMode::History);

        handle_key(&mut editor, alt_key('r'));

        assert_ne!(editor.command_line.popup_mode, CommandPopupMode::History);
    }

    #[test]
    fn command_ctrl_v_inserts_next_control_key_literally() {
        let mut editor = Editor::default();
        editor.enter_command_mode_with_input("write keep");

        handle_key(&mut editor, ctrl_key('v'));
        handle_key(&mut editor, ctrl_key('u'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "write keep\u{15}");
        assert_eq!(editor.command_line.display(), ":write keep^U");
        assert_eq!(
            editor.command_line.cursor,
            "write keep\u{15}".chars().count()
        );
    }

    #[test]
    fn command_ctrl_q_inserts_next_control_key_literally() {
        let mut editor = Editor::default();
        editor.enter_command_mode_with_input("write keep");

        handle_key(&mut editor, ctrl_key('q'));
        handle_key(&mut editor, ctrl_key('w'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "write keep\u{17}");
        assert_eq!(editor.command_line.display(), ":write keep^W");
        assert_eq!(
            editor.command_line.cursor,
            "write keep\u{17}".chars().count()
        );
    }

    #[test]
    fn insert_ctrl_v_inserts_next_control_key_literally() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("\n");
        handle_key(&mut editor, key('i'));

        handle_key(&mut editor, ctrl_key('v'));
        handle_key(&mut editor, ctrl_key('y'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.buffer().content(), "\u{19}\n");
    }

    #[test]
    fn insert_ctrl_v_esc_inserts_literal_escape_and_stays_in_insert() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("\n");
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('A'));

        handle_key(&mut editor, ctrl_key('v'));
        handle_key(&mut editor, esc_key());
        assert_eq!(editor.mode, Mode::Insert);

        handle_key(&mut editor, key('B'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.buffer().content(), "A\u{1b}B\n");
    }

    #[test]
    fn insert_ctrl_v_literal_bypasses_auto_pairs() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("\n");
        assert!(editor.settings.editor.auto_pairs);
        handle_key(&mut editor, key('i'));

        handle_key(&mut editor, ctrl_key('v'));
        handle_key(&mut editor, key('('));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "(\n");
    }

    #[test]
    fn insert_ctrl_q_aliases_ctrl_v_literal_insert() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("\n");
        handle_key(&mut editor, key('i'));

        handle_key(&mut editor, ctrl_key('q'));
        handle_key(&mut editor, ctrl_key('u'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "\u{15}\n");
    }

    #[test]
    fn insert_ctrl_e_copies_by_screen_column_past_a_tab() {
        // The tab on the cursor line is 4 columns wide, so the character
        // copied from below is the one under column 4, not char index 1.
        // Tabs are oracle-invisible: nvim's tabstop is 8, Nevi's default 4.
        let mut editor = Editor::default();
        assert_eq!(editor.settings.editor.tab_width, 4);
        editor.replace_buffer_content("\tX\nabcdefgh\n");
        handle_key(&mut editor, key('l'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, ctrl_key('e'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "\teX\nabcdefgh\n");
    }

    #[test]
    fn insert_ctrl_y_copies_a_tab_that_spans_the_cursor_column() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("\tz\nabc\n");
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('l'));
        handle_key(&mut editor, key('l'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, ctrl_key('y'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "\tz\nab\tc\n");
    }

    #[test]
    fn insert_count_is_dropped_after_an_arrow_key() {
        // Vim: `3iX<Right>Y<Esc>` gives `XaYbc`, the count no longer applies.
        for (keys, expected) in [(vec!['3', 'i'], "XaYbc\n"), (vec!['3', 'a'], "aXbYc\n")] {
            let mut editor = Editor::default();
            editor.replace_buffer_content("abc\n");
            for k in keys {
                handle_key(&mut editor, key(k));
            }
            handle_key(&mut editor, key('X'));
            handle_key(
                &mut editor,
                KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            );
            handle_key(&mut editor, key('Y'));
            handle_key(&mut editor, esc_key());
            assert_eq!(editor.buffer().content(), expected);
        }
    }

    #[test]
    fn insert_count_is_kept_after_a_blocked_arrow_key() {
        // Vim: `3i<Left>X<Esc>` on `abc` gives `XXXabc`, the cursor did not move.
        let mut editor = Editor::default();
        editor.replace_buffer_content("abc\n");
        for k in ['3', 'i'] {
            handle_key(&mut editor, key(k));
        }
        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
        );
        handle_key(&mut editor, key('X'));
        handle_key(&mut editor, esc_key());
        assert_eq!(editor.buffer().content(), "XXXabc\n");
    }

    #[test]
    fn insert_count_still_applies_without_an_arrow_key() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abc\n");
        for k in ['3', 'i', 'X', 'Y'] {
            handle_key(&mut editor, key(k));
        }
        handle_key(&mut editor, esc_key());
        assert_eq!(editor.buffer().content(), "XYXYXYabc\n");
    }

    #[test]
    fn insert_ctrl_e_that_copied_nothing_is_dropped_from_dot_repeat() {
        // On the last line <C-e> has nothing to copy. Replaying the key on
        // another line would insert something Vim never did.
        let mut editor = Editor::default();
        editor.replace_buffer_content("ab\ncd\n");
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, ctrl_key('e'));
        handle_key(&mut editor, key('x'));
        handle_key(&mut editor, esc_key());
        handle_key(&mut editor, key('k'));
        handle_key(&mut editor, key('.'));

        assert_eq!(editor.buffer().content(), "xab\nxcd\n");
    }

    #[test]
    fn insert_ctrl_e_closes_the_completion_popup_instead_of_copying() {
        // Vim: with the popup up, Ctrl+e ends completion and keeps the typed
        // text. Without the popup this press would copy the `l` from below.
        let mut editor = Editor::default();
        editor.replace_buffer_content("de\nbelow\n");
        handle_key(&mut editor, shift_key('A'));
        assert_eq!(editor.mode, Mode::Insert);
        editor.show_completions(Vec::new(), 0, 0, false);
        assert!(editor.completion.active);

        handle_key(&mut editor, ctrl_key('e'));

        assert!(!editor.completion.active);
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!(editor.buffer().content(), "de\nbelow\n");
    }

    #[test]
    fn insert_ctrl_y_goes_to_the_completion_popup_instead_of_copying() {
        // Vim: with the popup up, Ctrl+y accepts the selection (the same
        // path as Enter and Tab). An empty popup keeps this test off the
        // accept path's frecency file write; without the popup this press
        // would copy the `o` from above.
        let mut editor = Editor::default();
        editor.replace_buffer_content("above\nde\n");
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, shift_key('A'));
        assert_eq!(editor.mode, Mode::Insert);
        editor.show_completions(Vec::new(), 1, 0, false);

        handle_key(&mut editor, ctrl_key('y'));

        assert!(!editor.completion.active);
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!(editor.buffer().content(), "above\nde\n");
    }

    #[test]
    fn bracket_p_counts_source_tabs_by_tab_width() {
        // Tabs are oracle-invisible (Neovim tabstop 8, Nevi 4): a leading
        // tab is 4 columns of indent here, so pasting onto an unindented
        // line drops it entirely.
        let mut editor = Editor::default();
        assert_eq!(editor.settings.editor.tab_width, 4);
        editor.replace_buffer_content("\tfoo\nq\n");
        handle_key(&mut editor, key('y'));
        handle_key(&mut editor, key('y'));
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key(']'));
        handle_key(&mut editor, key('p'));

        assert_eq!(editor.buffer().content(), "\tfoo\nq\nfoo\n");
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));
    }

    #[test]
    fn bracket_p_writes_the_target_indent_as_spaces() {
        // The current line is indented with a tab; the pasted line gets the
        // same width in spaces, the unit `>>` uses.
        let mut editor = Editor::default();
        editor.replace_buffer_content("foo\n\tq\n");
        handle_key(&mut editor, key('y'));
        handle_key(&mut editor, key('y'));
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('['));
        handle_key(&mut editor, key('p'));

        assert_eq!(editor.buffer().content(), "foo\n    foo\n\tq\n");
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));
    }

    #[test]
    fn z_horizontal_scroll_keys_reach_the_editor() {
        // zs, ze, zH and zL leave no trace in the oracle snapshot, so pin
        // the key dispatch here; the column math has editor-level tests.
        let mut editor = Editor::default();
        editor.set_size(40, 10);
        editor.settings.editor.wrap = false;
        editor.replace_buffer_content(&format!("{}\n", "x".repeat(200)));

        handle_key(&mut editor, key('z'));
        handle_key(&mut editor, shift_key('L'));
        assert!(editor.h_offset > 0);
        assert_eq!(editor.cursor.col, editor.h_offset);

        handle_key(&mut editor, key('z'));
        handle_key(&mut editor, shift_key('H'));
        assert_eq!(editor.h_offset, 0);

        editor.cursor.col = 100;
        handle_key(&mut editor, key('z'));
        handle_key(&mut editor, key('s'));
        assert_eq!(editor.h_offset, 100);

        handle_key(&mut editor, key('z'));
        handle_key(&mut editor, key('e'));
        assert!(editor.h_offset > 0 && editor.h_offset < 100);
        assert_eq!(editor.cursor.col, 100);
    }

    // The after-key pane-mirror sync touches every key, so pin the paths
    // where copying editor state into the active pane could go wrong:
    // overlays with their own selection, pane switching, and a per-pane
    // horizontal offset.
    #[test]
    fn explorer_navigation_leaves_the_file_cursor_and_its_mirror_alone() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("a\nb\nc\nd\n");
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('j'));
        assert_eq!(editor.cursor.line, 2);

        editor.mode = Mode::Explorer;
        editor.explorer.visible = true;
        editor.explorer.flat_view = (0..5)
            .map(|idx| FlatNode {
                path: PathBuf::from(format!("/tmp/nevi-explorer-sync/file_{idx}.txt")),
                name: format!("file_{idx}.txt"),
                is_dir: false,
                depth: 1,
                is_expanded: false,
            })
            .collect();
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('j'));
        assert_eq!(
            editor.explorer.selected, 2,
            "explorer moved its own selection"
        );
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(
            editor.cursor.line, 2,
            "file cursor untouched by the explorer"
        );
        assert_eq!(
            editor.panes()[editor.active_pane_idx()].cursor,
            editor.cursor
        );
    }

    #[test]
    fn switching_panes_keeps_each_panes_cursor_mirror() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("a\nb\nc\nd\n");
        editor.set_size(80, 24);
        editor.vsplit(None).expect("vsplit");
        editor.update_pane_rects();
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('j'));
        let first = editor.active_pane_idx();

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('w'));
        let second = editor.active_pane_idx();
        assert_ne!(first, second);
        assert_eq!(
            editor.panes()[first].cursor.line,
            2,
            "left pane remembers its cursor"
        );
        assert_eq!(editor.cursor.line, 0, "the other pane has its own cursor");

        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('w'));
        assert_eq!(editor.active_pane_idx(), first);
        assert_eq!(editor.cursor.line, 2);
        assert_eq!(editor.panes()[second].cursor.line, 1);
        assert_eq!(editor.panes()[first].cursor, editor.cursor);
    }

    #[test]
    fn zl_scrolls_only_the_active_pane() {
        let mut editor = Editor::default();
        editor.set_size(120, 24);
        editor.settings.editor.wrap = false;
        editor.replace_buffer_content(&format!("{}\n", "x".repeat(300)));
        editor.vsplit(None).expect("vsplit");
        editor.update_pane_rects();
        let active = editor.active_pane_idx();
        let other = 1 - active;

        handle_key(&mut editor, key('5'));
        handle_key(&mut editor, key('z'));
        handle_key(&mut editor, key('l'));
        assert_eq!(editor.h_offset, 5);
        assert_eq!(editor.panes()[active].h_offset, 5);
        assert_eq!(editor.panes()[other].h_offset, 0);

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('w'));
        assert_eq!(editor.h_offset, 0, "the other pane keeps its own offset");
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('w'));
        assert_eq!(editor.h_offset, 5, "and the scrolled pane keeps its own");
    }

    /// Split the window, move the first pane's cursor to line 3, then focus
    /// the other pane. Returns the index of the now-unfocused first pane.
    fn split_with_unfocused_cursor_on_line_three() -> (Editor, usize) {
        let mut editor = Editor::default();
        editor.replace_buffer_content("a\nb\nc\nd\ne\n");
        editor.set_size(80, 24);
        editor.settings.editor.line_numbers = true;
        editor.settings.editor.relative_numbers = true;
        editor.vsplit(None).expect("vsplit");
        editor.update_pane_rects();
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('j'));
        let unfocused = editor.active_pane_idx();
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('w'));
        assert_ne!(editor.active_pane_idx(), unfocused);
        (editor, unfocused)
    }

    #[test]
    fn unfocused_split_keeps_relative_numbers_from_its_own_cursor() {
        let (editor, unfocused) = split_with_unfocused_cursor_on_line_three();
        let rendered = render_editor_to_string(&editor);
        let rect = editor.panes()[unfocused].rect;

        let numbers: Vec<String> = (0..5)
            .map(|row| {
                let text: String = screen_row_text(&rendered, rect.y as usize + row)
                    .chars()
                    .skip(rect.x as usize)
                    .take(rect.width as usize)
                    .collect();
                text.split_whitespace()
                    .find(|token| token.parse::<usize>().is_ok())
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        // Its cursor sits on line 3, so it shows 3 there and distances around it.
        assert_eq!(numbers, ["2", "1", "3", "1", "2"]);
    }

    #[test]
    fn unfocused_split_fades_its_text_toward_the_background() {
        let (editor, _) = split_with_unfocused_cursor_on_line_three();
        let theme = editor.theme();
        let faded = foreground_sequence(fade_toward(
            theme.ui.foreground,
            theme.ui.background,
            INACTIVE_PANE_TEXT_KEEP,
        ));
        assert_ne!(faded, foreground_sequence(theme.ui.foreground));

        let split = render_editor_to_string(&editor);
        assert!(
            split.contains(&faded),
            "the unfocused pane uses the faded color"
        );

        let mut single = Editor::default();
        single.replace_buffer_content("a\nb\nc\nd\ne\n");
        single.set_size(80, 24);
        let rendered = render_editor_to_string(&single);
        assert!(!rendered.contains(&faded), "a lone pane is never faded");
    }

    #[test]
    fn fade_toward_keeps_the_given_share_of_the_color() {
        let white = Color::Rgb {
            r: 255,
            g: 255,
            b: 255,
        };
        let black = Color::Rgb { r: 0, g: 0, b: 0 };
        // Light theme: dark text fades up toward the white background.
        assert_eq!(
            fade_toward(black, white, 0.55),
            Color::Rgb {
                r: 115,
                g: 115,
                b: 115
            }
        );
        assert_eq!(fade_toward(white, black, 1.0), white);
        assert_eq!(fade_toward(Color::White, black, 0.55), Color::DarkGrey);
    }

    #[test]
    fn cancelling_a_search_restores_the_view_the_screen_draws_from() {
        // Found by the oracle's pane-mirror guard: the Esc restore reset the
        // editor's viewport but left the pane mirror at the distant match,
        // so the screen stayed there until the next key.
        let mut editor = Editor::default();
        editor.set_size(40, 10);
        let mut content = String::new();
        for i in 0..40 {
            content.push_str(&format!("filler {i}\n"));
        }
        content.push_str("beta\n");
        editor.replace_buffer_content(&content);

        for k in "/beta".chars() {
            handle_key(&mut editor, key(k));
        }
        assert!(
            editor.viewport_offset > 0,
            "the preview scrolled to the match"
        );
        assert_eq!(
            editor.panes()[editor.active_pane_idx()].viewport_offset,
            editor.viewport_offset
        );

        handle_key(&mut editor, esc_key());

        assert_eq!((editor.viewport_offset, editor.cursor.line), (0, 0));
        let pane = &editor.panes()[editor.active_pane_idx()];
        assert_eq!(pane.viewport_offset, 0, "the screen draws from the pane");
        assert_eq!(pane.cursor, editor.cursor);
    }

    fn type_command(editor: &mut Editor, command: &str) {
        for ch in command.chars() {
            handle_key(editor, key(ch));
        }
        handle_key(editor, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }

    #[test]
    fn pwd_shows_the_working_directory() {
        let mut editor = Editor::default();
        type_command(&mut editor, ":pwd");
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            editor.status_message.as_deref(),
            Some(cwd.display().to_string().as_str())
        );
    }

    #[test]
    fn ampersand_reports_status_like_substitute() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("a a\nx\n");

        handle_key(&mut editor, key('&'));
        assert_eq!(
            editor.status_message.as_deref(),
            Some("No previous substitute")
        );

        type_command(&mut editor, ":s/a/b/");
        assert_eq!(editor.buffer().content(), "b a\nx\n");

        handle_key(&mut editor, key('&'));
        assert_eq!(editor.buffer().content(), "b b\nx\n");
        assert_eq!(editor.status_message.as_deref(), Some("1 substitution(s)"));

        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('&'));
        assert_eq!(editor.buffer().content(), "b b\nx\n");
        assert_eq!(editor.status_message.as_deref(), Some("Pattern not found"));

        // A count past the last line is Vim's E16, not a clamp.
        handle_key(&mut editor, key('5'));
        handle_key(&mut editor, key('&'));
        assert_eq!(editor.buffer().content(), "b b\nx\n");
        assert_eq!(editor.status_message.as_deref(), Some("Invalid range"));
    }

    #[test]
    fn last_substitute_is_shared_across_buffers_like_vim() {
        let root = unique_temp_dir("nevi_ampersand_buffers");
        std::fs::create_dir_all(&root).expect("create temp dir");
        let first = root.join("first.txt");
        let second = root.join("second.txt");
        std::fs::write(&first, "a\n").expect("write first");
        std::fs::write(&second, "a a\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first).expect("open first");
        type_command(&mut editor, ":s/a/b/g");
        assert_eq!(editor.buffer().content(), "b\n");

        editor.open_file(second).expect("open second");
        handle_key(&mut editor, key('&'));
        assert_eq!(editor.buffer().content(), "b b\n");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn insert_unhandled_ctrl_chord_does_not_type_its_letter() {
        // Issue #281: i<C-v><C-y> wrote "vy" because unhandled ctrl chords
        // fell through to the plain-character arm.
        let mut editor = Editor::default();
        editor.replace_buffer_content("\n");
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('A'));

        handle_key(&mut editor, ctrl_key('g'));
        handle_key(&mut editor, key('B'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.buffer().content(), "AB\n");
    }

    #[test]
    fn insert_ctrl_v_takes_key_before_insert_remaps() {
        // Vim inserts the key after ctrl-v without mapping, so a user's
        // escape-style insert remap must not fire on it.
        let mut settings = Settings::default();
        settings.keymap.insert.push(KeymapEntry {
            from: "j".to_string(),
            to: "<Esc>".to_string(),
        });
        let mut editor = Editor::new(settings);
        editor.replace_buffer_content("\n");

        // Sanity: the remap is active - a plain j leaves insert mode.
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('j'));
        assert_eq!(editor.mode, Mode::Normal);

        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, ctrl_key('v'));
        handle_key(&mut editor, key('j'));
        assert_eq!(editor.mode, Mode::Insert);
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "j\n");
    }

    #[test]
    fn insert_altgr_control_alt_chord_still_types_its_char() {
        // AltGr chars arrive as CONTROL|ALT on some terminals; they must keep
        // typing even though bare CONTROL chords no longer fall through.
        let mut editor = Editor::default();
        editor.replace_buffer_content("\n");
        handle_key(&mut editor, key('i'));

        handle_key(
            &mut editor,
            KeyEvent::new(
                KeyCode::Char('@'),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            ),
        );
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "@\n");
    }

    #[test]
    fn command_ctrl_k_inserts_vim_digraph() {
        let mut editor = Editor::default();
        editor.enter_command_mode_with_input("echo ");

        handle_key(&mut editor, ctrl_key('k'));
        handle_key(&mut editor, key('a'));
        handle_key(&mut editor, key(':'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "echo ä");
        assert_eq!(editor.command_line.cursor, "echo ä".chars().count());
    }

    #[test]
    fn command_ctrl_k_inserts_second_vim_digraph() {
        let mut editor = Editor::default();
        editor.enter_command_mode_with_input("echo ");

        handle_key(&mut editor, ctrl_key('k'));
        handle_key(&mut editor, key('n'));
        handle_key(&mut editor, key('?'));

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "echo ñ");
        assert_eq!(editor.command_line.cursor, "echo ñ".chars().count());
    }

    #[test]
    fn editor_char_display_width_expands_tabs_and_sanitizes_controls() {
        assert_eq!(super::editor_char_display_width('\t', 4), 4);
        assert_eq!(super::editor_char_display_width('\t', 0), 1);
        assert_eq!(super::editor_char_display_width('\u{0007}', 4), 1);
        assert_eq!(super::editor_char_display_width('a', 4), 1);
    }

    #[test]
    fn editor_char_display_width_counts_full_width_characters() {
        assert_eq!(super::editor_char_display_width('，', 4), 2);
        assert_eq!(super::text_display_width("，，，，", 4), 8);
        assert_eq!(super::take_display_width("，，，", 0, 4, 4), "，，");
    }

    #[test]
    fn take_display_width_stops_before_expanded_tab_overflows() {
        assert_eq!(super::take_display_width("ab\tcd", 0, 5, 4), "ab");
        assert_eq!(super::take_display_width("ab\tcd", 0, 6, 4), "ab\t");
    }

    #[test]
    fn take_display_width_cuts_on_char_boundaries_by_columns() {
        let take = |text, width| super::take_display_width(text, 0, width, 1);
        assert_eq!(take("", 5), "");
        assert_eq!(take("abc", 0), "");
        assert_eq!(take("abc", 3), "abc");
        assert_eq!(take("abcd", 3), "abc");
        // A wide char that would straddle the limit is left out whole.
        assert_eq!(take("a日本", 4), "a日");
        assert_eq!(take("日本", 1), "");
        // Combining marks take no column and stay with their base char.
        assert_eq!(take("e\u{301}x", 1), "e\u{301}");
    }

    #[test]
    fn take_rope_display_width_slices_from_large_horizontal_offset() {
        let rope = ropey::Rope::from_str(&format!("{}target\twide，，tail\n", "x".repeat(50_000)));
        let line = rope.line(0);

        assert_eq!(
            super::take_rope_display_width(line, 50_000, 14, 4),
            "target\twide"
        );
    }

    #[test]
    fn display_width_between_rope_char_cols_slices_large_prefix() {
        let rope = ropey::Rope::from_str(&format!("{}a，\tbc\n", "x".repeat(50_000)));
        let line = rope.line(0);

        assert_eq!(
            super::display_width_between_rope_char_cols(line, 50_000, 50_004, 4),
            8
        );
    }

    #[test]
    fn display_width_between_char_cols_measures_visible_cursor_prefix() {
        assert_eq!(
            super::display_width_between_char_cols("，，，，", 0, 4, 4),
            8
        );
        assert_eq!(super::display_width_between_char_cols("a，b", 0, 2, 4), 3);
        assert_eq!(super::display_width_between_char_cols("ab，，", 1, 4, 4), 5);
        assert_eq!(super::display_width_between_char_cols("x\tz", 0, 2, 4), 5);
    }

    #[test]
    fn explorer_action_input_view_keeps_cursor_visible_for_long_names() {
        let input = "abcdefghijklmnopqrstuvwxyz";

        let (visible, cursor_x) = super::explorer_action_input_view(input, input.len(), 10);

        assert_eq!(visible, "…stuvwxyz");
        assert_eq!(cursor_x, 9);
    }

    #[test]
    fn explorer_action_input_view_preserves_prefix_while_cursor_near_start() {
        let input = "abcdefghijklmnopqrstuvwxyz";

        let (visible, cursor_x) = super::explorer_action_input_view(input, 5, 10);

        assert_eq!(visible, "abcdefghij");
        assert_eq!(cursor_x, 5);
    }

    #[test]
    fn explorer_action_input_view_scrolls_wide_names_by_cells() {
        // 8 cells of 日本語 before the cursor in a 6-cell field.
        let (visible, cursor_x) = super::explorer_action_input_view("日本語日x", 5, 6);
        assert_eq!(visible, "…日x");
        assert_eq!(cursor_x, 4);

        // Cursor at the start of a long wide name: no "…", nothing past the field.
        let (visible, cursor_x) = super::explorer_action_input_view("日本語日本語", 0, 7);
        assert_eq!(visible, "日本語");
        assert_eq!(cursor_x, 0);

        // Cursor on a wide char mid-name stays inside the field.
        let (visible, cursor_x) = super::explorer_action_input_view("abcdef日本語", 7, 6);
        assert_eq!(visible, "…f日本");
        assert_eq!(cursor_x, 4);
    }

    #[test]
    fn explorer_g_and_gg_follow_regular_buffer_top_bottom_motions() {
        let mut editor = editor_with_explorer_rows(5);
        editor.explorer.selected = 2;

        handle_key(&mut editor, shift_key('G'));
        assert_eq!(editor.mode, Mode::Explorer);
        assert_eq!(editor.explorer.selected, 4);

        handle_key(&mut editor, key('g'));
        assert_eq!(
            editor.explorer.selected, 4,
            "single g should wait for a second g"
        );

        handle_key(&mut editor, key('g'));
        assert_eq!(editor.explorer.selected, 0);
    }

    #[test]
    fn explorer_ctrl_page_motions_follow_regular_buffer_scrolling() {
        let mut editor = editor_with_explorer_rows(30);
        editor.set_size(100, 12);
        editor.explorer.selected = 10;

        handle_key(&mut editor, ctrl_key('d'));
        assert_eq!(editor.explorer.selected, 14);

        handle_key(&mut editor, ctrl_key('u'));
        assert_eq!(editor.explorer.selected, 10);

        handle_key(&mut editor, ctrl_key('f'));
        assert_eq!(editor.explorer.selected, 19);

        handle_key(&mut editor, ctrl_key('b'));
        assert_eq!(editor.explorer.selected, 10);
    }

    #[test]
    fn explorer_width_keys_resize_and_reset_sidebar() {
        let settings: Settings = toml::from_str(
            r#"
            [explorer]
            width = 42
            "#,
        )
        .expect("parse settings");
        let mut editor = Editor::new(settings);
        editor.set_size(100, 24);
        editor.open_explorer();

        assert_eq!(editor.explorer.width, 42);
        assert_eq!(editor.panes()[0].rect.x, 43);

        handle_key(&mut editor, key('>'));
        assert_eq!(editor.mode, Mode::Explorer);
        assert_eq!(editor.explorer.width, 47);
        assert_eq!(editor.panes()[0].rect.x, 48);

        handle_key(&mut editor, key('<'));
        assert_eq!(editor.explorer.width, 42);
        assert_eq!(editor.panes()[0].rect.x, 43);

        handle_key(&mut editor, key('>'));
        handle_key(&mut editor, key('>'));
        assert_eq!(editor.explorer.width, 52);

        handle_key(&mut editor, key('='));
        assert_eq!(editor.explorer.width, 42);
        assert_eq!(editor.panes()[0].rect.x, 43);
    }

    #[test]
    fn explorer_keymap_can_rebind_sidebar_width_action() {
        let settings: Settings = toml::from_str(
            r#"
            [[keymap.explorer]]
            key = "o"
            action = "widen_sidebar"
            desc = "Widen explorer sidebar"
            "#,
        )
        .expect("parse settings");
        let mut editor = Editor::new(settings);
        editor.set_size(100, 24);
        editor.open_explorer();

        assert_eq!(editor.explorer.width, 35);

        handle_key(&mut editor, key('o'));
        assert_eq!(editor.mode, Mode::Explorer);
        assert_eq!(editor.explorer.width, 40);

        handle_key(&mut editor, key('>'));
        assert_eq!(
            editor.explorer.width, 40,
            "user binding should replace the default for the same explorer action"
        );
    }

    #[test]
    fn invalid_explorer_keymap_keeps_default_binding_and_reports_error() {
        let settings: Settings = toml::from_str(
            r#"
            [[keymap.explorer]]
            key = "<Nope>"
            action = "widen_sidebar"
            desc = "Widen explorer sidebar"
            "#,
        )
        .expect("parse settings");
        let mut editor = Editor::new(settings);
        editor.set_size(100, 24);
        editor.open_explorer();

        handle_key(&mut editor, key('>'));
        assert_eq!(editor.explorer.width, 40);

        let errors = editor.take_startup_errors();
        assert!(
            errors
                .iter()
                .any(|error| error.contains("invalid explorer mode key '<Nope>'")),
            "expected invalid explorer keymap error, got {errors:?}"
        );
    }

    #[test]
    fn explorer_question_shows_a_key_card_that_the_next_key_closes() {
        // A remapped key shows on the card as it is bound.
        let mut settings = Settings::default();
        settings.keymap.explorer.retain(|m| m.action != "create");
        settings
            .keymap
            .explorer
            .push(crate::config::ExplorerModeMapping {
                key: "o".to_string(),
                action: "create".to_string(),
                desc: None,
            });
        let mut editor = Editor::new(settings);
        editor.set_size(100, 24);
        editor.mode = Mode::Explorer;
        editor.explorer.visible = true;
        editor.explorer.flat_view = editor_with_explorer_rows(5).explorer.flat_view;

        handle_key(&mut editor, key('?'));
        assert_eq!(editor.mode, Mode::Explorer);
        let rendered = render_editor_to_string(&editor);
        let screen: Vec<String> = (0..24).map(|r| screen_row_text(&rendered, r)).collect();
        let card = screen.join("\n");
        assert!(card.contains("Explorer keys"), "{card}");
        assert!(card.contains(":Keymaps for everything"), "{card}");
        // A plain key wins over <Esc>; four columns fit in 100.
        assert!(
            screen.iter().any(|row| row.contains("o new")
                && row.contains("r rename")
                && row.contains("d delete")
                && row.contains("c copy")),
            "{card}"
        );
        assert!(card.contains("q close"), "{card}");
        assert!(!card.contains("a new"), "{card}");

        // The next key only closes the card.
        editor.explorer.selected = 2;
        handle_key(&mut editor, key('j'));
        assert!(!editor.explorer.show_keys);
        assert_eq!(editor.explorer.selected, 2);
        let rendered = render_editor_to_string(&editor);
        assert!(!rendered.contains("Explorer keys"));
    }

    #[test]
    fn explorer_search_ctrl_w_and_ctrl_u_edit_query() {
        let mut editor = editor_with_explorer_rows(12);
        editor.explorer.flat_view[1].name = "file_1 match.txt".to_string();

        handle_key(&mut editor, key('/'));
        for ch in "file_1 file_".chars() {
            handle_key(&mut editor, key(ch));
        }

        handle_key(&mut editor, ctrl_key('w'));
        assert_eq!(editor.mode, Mode::Explorer);
        assert!(editor.explorer.is_searching);
        assert_eq!(editor.explorer.search_buffer, "file_1 ");
        assert_eq!(editor.explorer.search_matches, vec![1]);

        handle_key(&mut editor, ctrl_key('u'));
        assert_eq!(editor.explorer.search_buffer, "");
        assert!(editor.explorer.search_matches.is_empty());
    }

    #[test]
    fn explorer_add_and_rename_take_non_ascii_names_through_keys() {
        let root = unique_temp_dir("nevi_explorer_non_ascii");
        std::fs::create_dir_all(&root).expect("create root");
        let mut editor = editor_with_project_explorer(&root);
        assert_eq!(editor.mode, Mode::Explorer);

        // Type "cafe.txt" with a typo, fix it after the é: needs the cursor
        // to step over a two-byte char.
        handle_key(&mut editor, key('a'));
        assert_eq!(editor.explorer.pending_action, Some(ExplorerAction::Add));
        for ch in "caféx.txt".chars() {
            handle_key(&mut editor, key(ch));
        }
        for _ in 0..4 {
            handle_key(&mut editor, left_key());
        }
        handle_key(&mut editor, backspace_key());
        handle_key(&mut editor, KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        assert_eq!(editor.explorer.input_buffer, "café.txt");
        handle_key(&mut editor, enter_key());
        assert_eq!(editor.explorer.pending_action, None);
        let created = root.join("café.txt");
        assert!(created.is_file(), "{}", created.display());

        // Add opens the new file; come back to the explorer to rename it.
        editor.mode = Mode::Explorer;
        select_explorer_path(&mut editor, &created);
        handle_key(&mut editor, key('r'));
        assert_eq!(editor.explorer.pending_action, Some(ExplorerAction::Rename));
        for _ in 0..4 {
            handle_key(&mut editor, left_key());
        }
        for ch in "-日本語".chars() {
            handle_key(&mut editor, key(ch));
        }
        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Home, KeyModifiers::NONE),
        );
        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE),
        );
        handle_key(&mut editor, key('C'));
        assert_eq!(editor.explorer.input_buffer, "Café-日本語.txt");
        handle_key(&mut editor, enter_key());
        assert!(root.join("Café-日本語.txt").is_file());
        assert!(!created.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explorer_create_existing_file_does_not_overwrite_and_keeps_prompt_open() {
        let root = unique_temp_dir("nevi_explorer_create_collision");
        std::fs::create_dir_all(&root).expect("create root");
        let existing = root.join("existing.rs");
        std::fs::write(&existing, "keep me").expect("write existing file");

        let mut editor = editor_with_project_explorer(&root);
        editor.explorer.start_add();
        editor.explorer.input_buffer = "existing.rs".to_string();

        super::execute_explorer_action(&mut editor);

        assert_eq!(
            std::fs::read_to_string(&existing).expect("read existing file"),
            "keep me"
        );
        assert_eq!(editor.explorer.pending_action, Some(ExplorerAction::Add));
        assert!(
            editor
                .status_message
                .as_deref()
                .unwrap_or_default()
                .contains("Already exists")
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explorer_rename_existing_file_does_not_overwrite_and_keeps_prompt_open() {
        let root = unique_temp_dir("nevi_explorer_rename_collision");
        std::fs::create_dir_all(&root).expect("create root");
        let source = root.join("source.rs");
        let target = root.join("target.rs");
        std::fs::write(&source, "source").expect("write source file");
        std::fs::write(&target, "target").expect("write target file");

        let mut editor = editor_with_project_explorer(&root);
        select_explorer_path(&mut editor, &source);
        editor.explorer.start_rename();
        editor.explorer.input_buffer = "target.rs".to_string();

        super::execute_explorer_action(&mut editor);

        assert_eq!(
            std::fs::read_to_string(&source).expect("read source file"),
            "source"
        );
        assert_eq!(
            std::fs::read_to_string(&target).expect("read target file"),
            "target"
        );
        assert_eq!(editor.explorer.pending_action, Some(ExplorerAction::Rename));
        assert!(
            editor
                .status_message
                .as_deref()
                .unwrap_or_default()
                .contains("Already exists")
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explorer_file_operations_leave_the_project_root_alone() {
        // The root row is the project directory. `gg d y <CR>` used to
        // remove_dir_all it, with no trash to recover from.
        let root = unique_temp_dir("nevi_explorer_root_guard");
        std::fs::create_dir_all(root.join("src")).expect("create root");
        std::fs::write(root.join("src/main.rs"), "fn main() {}").expect("write file");

        for keys in ["ggdy<CR>", "ggr", "ggc", "ggx"] {
            let mut editor = editor_with_project_explorer(&root);
            for key in crate::input::key_notation::parse_key_sequence(keys).expect("keys") {
                handle_key(&mut editor, key);
            }
            assert!(root.join("src/main.rs").exists(), "{keys}");
            assert_eq!(editor.explorer.pending_action, None, "{keys}");
            assert!(editor.explorer.clipboard.is_none(), "{keys}");
        }

        // Prompt opened on a folder, then the wheel moves to the root row.
        let mut editor = editor_with_project_explorer(&root);
        select_explorer_path(&mut editor, &root.join("src"));
        editor.explorer.start_delete();
        editor.explorer.input_buffer = "y".to_string();
        editor.explorer.selected = 0;
        super::execute_explorer_action(&mut editor);
        assert!(root.join("src/main.rs").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explorer_refuses_to_paste_a_folder_inside_itself() {
        let root = unique_temp_dir("nevi_explorer_paste_into_self");
        let src = root.join("src");
        std::fs::create_dir_all(&src).expect("create root");
        std::fs::write(src.join("main.rs"), "fn main() {}").expect("write file");

        for cut in [false, true] {
            let mut editor = editor_with_project_explorer(&root);
            select_explorer_path(&mut editor, &src);
            if cut {
                editor.explorer.cut_selected();
            } else {
                editor.explorer.copy_selected();
            }
            // A folder selected as the destination means "paste into it".
            super::execute_explorer_paste(&mut editor);

            assert!(!src.join("src").exists(), "cut={cut}");
            assert!(src.join("main.rs").exists(), "cut={cut}");
            assert!(
                editor
                    .status_message
                    .as_deref()
                    .unwrap_or_default()
                    .contains("inside itself"),
                "cut={cut}"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wrap_segments_measure_tabs_by_display_width() {
        let segments = super::calculate_wrap_segments("ab\tcd", 5, true, 4);

        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].text, "ab");
        assert_eq!(segments[1].text, "\tc");
        assert_eq!(segments[2].text, "d");
        assert!(
            segments
                .iter()
                .all(|segment| super::text_display_width(&segment.text, 4) <= 5)
        );
    }

    #[test]
    fn wrapped_continuation_indent_does_not_shift_source_columns() {
        let line = "    url: 'https://services.arcgis.com/EDxZDh4hQQ1a9KvA/arcgis/rest/services/whippoints/FeatureServer/0',";
        let segments = super::calculate_wrap_segments(line, 80, true, 4);
        let continuation = segments
            .iter()
            .find(|segment| !segment.is_first)
            .expect("long URL should wrap");

        assert_eq!(continuation.virtual_prefix_chars, 4);
        assert_eq!(
            super::source_col_for_wrap_segment_char(
                continuation,
                continuation.virtual_prefix_chars
            ),
            Some(continuation.start_col)
        );
        assert_eq!(
            super::source_col_for_wrap_segment_char(
                continuation,
                continuation.virtual_prefix_chars + 1
            ),
            Some(continuation.start_col + 1)
        );
        assert_eq!(
            super::source_col_for_wrap_segment_char(continuation, 0),
            None
        );
    }

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        std::env::temp_dir().join(format!("{}_{}_{}", prefix, std::process::id(), nanos))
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

    fn editor_with_explorer_rows(count: usize) -> Editor {
        let mut editor = Editor::default();
        editor.mode = Mode::Explorer;
        editor.explorer.visible = true;
        editor.explorer.flat_view = (0..count)
            .map(|idx| FlatNode {
                path: PathBuf::from(format!("/tmp/nevi-explorer-motion/file_{idx}.txt")),
                name: format!("file_{idx}.txt"),
                is_dir: false,
                depth: 1,
                is_expanded: false,
            })
            .collect();
        editor
    }

    // A project entry that is not a regular file (here a symlink to a
    // device) fails with a status message on every way in, and the buffer
    // the user was on stays put.
    #[cfg(unix)]
    #[test]
    fn opening_a_non_file_reports_an_error_and_keeps_the_buffer() {
        let root = unique_temp_dir("nevi_open_non_file");
        std::fs::create_dir_all(&root).expect("create root");
        let notes = root.join("notes.md");
        std::fs::write(&notes, "notes\n").expect("write notes");
        let link = root.join("zero.md");
        std::os::unix::fs::symlink("/dev/null", &link).expect("symlink");
        let not_a_file = format!("\"{}\" is not a file", link.display());

        let mut editor = Editor::default();
        editor.set_project_root(root.clone());
        editor.open_file(notes.clone()).expect("open notes");
        let assert_on_notes = |editor: &Editor, expected: &str| {
            assert_eq!(editor.status_message.as_deref(), Some(expected));
            assert_eq!(editor.buffer().path.as_ref(), Some(&notes));
            assert_eq!(editor.buffer().content(), "notes\n");
            assert_eq!(editor.buffer_count(), 1);
        };

        type_command(&mut editor, &format!(":e {}", link.display()));
        assert_on_notes(&editor, &format!("E: Error opening file: {not_a_file}"));

        editor.harpoon.add_file(&link);
        type_command(&mut editor, ":Harpoon1");
        assert_on_notes(&editor, &format!("E: Error opening file: {not_a_file}"));

        editor.open_explorer();
        select_explorer_path(&mut editor, &link);
        super::toggle_or_open_explorer_selection(&mut editor);
        assert_on_notes(&editor, &format!("Couldn't open the file: {not_a_file}"));

        editor.mode = Mode::Normal;
        std::fs::remove_file(&notes).expect("remove notes");
        std::os::unix::fs::symlink("/dev/null", &notes).expect("replace notes");
        type_command(&mut editor, ":e!");
        let notes_not_a_file = format!("\"{}\" is not a file", notes.display());
        assert_on_notes(&editor, &format!("E: Error reloading: {notes_not_a_file}"));

        let _ = std::fs::remove_dir_all(&root);
    }

    fn editor_with_project_explorer(root: &std::path::Path) -> Editor {
        let mut editor = Editor::default();
        editor.set_project_root(root.to_path_buf());
        editor.open_explorer();
        editor
    }

    fn select_explorer_path(editor: &mut Editor, path: &std::path::Path) {
        editor.explorer.selected = editor
            .explorer
            .flat_view
            .iter()
            .position(|node| node.path == path)
            .expect("path should be visible in explorer");
    }

    fn completion_item(label: &str) -> CompletionItem {
        CompletionItem {
            item_id: 0,
            label: label.to_string(),
            kind: CompletionKind::Function,
            detail: None,
            documentation: None,
            insert_text: None,
            filter_text: None,
            sort_text: Some(label.to_string()),
            text_edit: None,
            additional_text_edits: Vec::new(),
            raw_data: None,
        }
    }

    fn diagnostic(
        line: usize,
        col_start: usize,
        col_end: usize,
        severity: DiagnosticSeverity,
    ) -> Diagnostic {
        Diagnostic {
            line,
            col_start,
            end_line: line,
            col_end,
            message: "diagnostic".to_string(),
            severity,
            source: None,
            code: None,
            tags: Default::default(),
        }
    }

    #[test]
    fn diagnostic_underline_color_marks_error_range_only() {
        let diag = diagnostic(0, 4, 10, DiagnosticSeverity::Error);
        let diagnostics = vec![&diag];
        let underline_color = Color::Rgb { r: 255, g: 0, b: 0 };

        assert_eq!(
            diagnostic_at_col(&diagnostics, 0, 6)
                .0
                .and_then(|diag| diagnostic_underline_color(diag, underline_color)),
            Some(underline_color)
        );
        assert!(diagnostic_at_col(&diagnostics, 0, 3).0.is_none());
        assert!(diagnostic_at_col(&diagnostics, 0, 10).0.is_none());
    }

    const UNUSED: DiagnosticTags = DiagnosticTags {
        unnecessary: true,
        deprecated: false,
    };
    const DEPRECATED: DiagnosticTags = DiagnosticTags {
        unnecessary: false,
        deprecated: true,
    };

    fn tagged(mut diag: Diagnostic, tags: DiagnosticTags) -> Diagnostic {
        diag.tags = tags;
        diag
    }

    const TAG_TEST_BG: Color = Color::Rgb { r: 0, g: 0, b: 0 };
    const TAG_TEST_SYNTAX: Color = Color::Rgb {
        r: 200,
        g: 100,
        b: 40,
    };

    /// Columns 0..8 carry a bold italic syntax span on line 0.
    fn tag_test_highlights() -> Vec<HighlightSpan> {
        vec![HighlightSpan {
            start_col: 0,
            end_col: 8,
            fg: TAG_TEST_SYNTAX,
            style: SyntaxStyle {
                fg: TAG_TEST_SYNTAX,
                bold: true,
                italic: true,
            },
        }]
    }

    fn tag_test_context<'a>(
        highlights: &'a [HighlightSpan],
        diagnostics: &'a [&'a Diagnostic],
        search_matches: &'a [(usize, usize, usize)],
        visual_range: Option<(usize, usize, usize, usize)>,
        mode: &'a Mode,
    ) -> RenderLineContext<'a> {
        RenderLineContext {
            line_idx: 0,
            col_offset: 0,
            virtual_prefix_chars: 0,
            highlights,
            visual_range,
            mode,
            is_cursor_line: false,
            search_matches,
            current_search_match: None,
            jump_labels: &[],
            diagnostics,
            colors: RenderLineColors {
                editor_bg: TAG_TEST_BG,
                editor_fg: Color::White,
                cursor_line_bg: Color::DarkGrey,
                selection_bg: Color::DarkBlue,
                search_match_bg: Color::Yellow,
                search_match_fg: Color::Black,
                search_current_bg: Color::DarkYellow,
                search_current_fg: Color::Black,
                jump_label_bg: Color::Green,
                jump_label_fg: Color::Black,
                diagnostic_error_color: Color::Red,
                diagnostic_warning_color: Color::Magenta,
                diagnostic_hint_color: Color::DarkGrey,
            },
            tab_width: 4,
        }
    }

    #[test]
    fn unnecessary_tag_fades_syntax_color_and_keeps_bold_italic() {
        let highlights = tag_test_highlights();
        let unused = tagged(diagnostic(0, 2, 5, DiagnosticSeverity::Hint), UNUSED);
        let diagnostics = vec![&unused];
        let context = tag_test_context(&highlights, &diagnostics, &[], None, &Mode::Normal);

        let cell = context.style_for_source_col(3);
        assert_eq!(
            cell.fg,
            fade_toward(TAG_TEST_SYNTAX, TAG_TEST_BG, UNNECESSARY_TEXT_KEEP)
        );
        assert_ne!(cell.fg, TAG_TEST_SYNTAX);
        assert!(cell.bold && cell.italic, "syntax style survives the fade");
        assert!(!cell.strikeout);
        assert_eq!(context.style_for_source_col(5).fg, TAG_TEST_SYNTAX);

        // An untagged hint keeps today's hint recolor.
        let hint = diagnostic(0, 2, 5, DiagnosticSeverity::Hint);
        let diagnostics = vec![&hint];
        let context = tag_test_context(&highlights, &diagnostics, &[], None, &Mode::Normal);
        assert_eq!(context.style_for_source_col(3).fg, Color::DarkGrey);
    }

    #[test]
    fn deprecated_tag_strikes_through_in_syntax_color() {
        let highlights = tag_test_highlights();
        let old = tagged(diagnostic(0, 2, 5, DiagnosticSeverity::Warning), DEPRECATED);
        let diagnostics = vec![&old];
        let context = tag_test_context(&highlights, &diagnostics, &[], None, &Mode::Normal);

        let cell = context.style_for_source_col(2);
        assert!(cell.strikeout);
        assert_eq!(cell.fg, TAG_TEST_SYNTAX);
        assert!(cell.bold && cell.italic);
        assert_eq!(
            (cell.underline_color, cell.underline_straight),
            (Some(Color::Magenta), true),
            "a plain warning-colored underline backs up the strike"
        );
        for outside in [1, 5] {
            let cell = context.style_for_source_col(outside);
            assert!(!cell.strikeout);
            assert_eq!(cell.underline_color, None);
        }
    }

    #[test]
    fn error_over_deprecated_keeps_the_error_undercurl() {
        let highlights = tag_test_highlights();
        let error = diagnostic(0, 0, 8, DiagnosticSeverity::Error);
        let old = tagged(diagnostic(0, 2, 5, DiagnosticSeverity::Hint), DEPRECATED);
        let diagnostics = vec![&error, &old];
        let context = tag_test_context(&highlights, &diagnostics, &[], None, &Mode::Normal);

        let cell = context.style_for_source_col(3);
        assert!(cell.strikeout);
        assert_eq!(
            (cell.underline_color, cell.underline_straight),
            (Some(Color::Red), false)
        );
    }

    #[test]
    fn error_over_unused_hint_keeps_underline_and_fade() {
        let highlights = tag_test_highlights();
        let error = diagnostic(0, 0, 8, DiagnosticSeverity::Error);
        let unused = tagged(diagnostic(0, 2, 5, DiagnosticSeverity::Hint), UNUSED);
        let diagnostics = vec![&error, &unused];
        let context = tag_test_context(&highlights, &diagnostics, &[], None, &Mode::Normal);

        let cell = context.style_for_source_col(3);
        assert_eq!(cell.underline_color, Some(Color::Red));
        assert_eq!(
            cell.fg,
            fade_toward(TAG_TEST_SYNTAX, TAG_TEST_BG, UNNECESSARY_TEXT_KEEP)
        );
        let outside = context.style_for_source_col(6);
        assert_eq!(outside.underline_color, Some(Color::Red));
        assert_eq!(outside.fg, TAG_TEST_SYNTAX);
    }

    #[test]
    fn visual_selection_and_search_override_unnecessary_fade() {
        let highlights = tag_test_highlights();
        let unused = tagged(
            diagnostic(0, 0, 8, DiagnosticSeverity::Hint),
            DiagnosticTags {
                unnecessary: true,
                deprecated: true,
            },
        );
        let diagnostics = vec![&unused];

        let visual = tag_test_context(
            &highlights,
            &diagnostics,
            &[],
            Some((0, 0, 0, 2)),
            &Mode::Visual,
        );
        let cell = visual.style_for_source_col(1);
        assert_eq!(cell.bg, Color::DarkBlue);
        assert_eq!(
            cell.fg, TAG_TEST_SYNTAX,
            "selection shows the unfaded color"
        );
        assert!(!cell.strikeout);
        assert_eq!(cell.underline_color, None);

        let search_matches = vec![(0, 0, 3)];
        let search = tag_test_context(
            &highlights,
            &diagnostics,
            &search_matches,
            None,
            &Mode::Normal,
        );
        let cell = search.style_for_source_col(1);
        assert_eq!((cell.bg, cell.fg), (Color::Yellow, Color::Black));
        assert!(!cell.strikeout);
        assert_eq!(cell.underline_color, None);
    }

    /// One file line with a single diagnostic, rendered with and without wrap.
    /// `name` keeps the temp dir apart from other tests running in parallel:
    /// `unique_temp_dir` only differs by clock time within one process.
    fn render_with_diagnostic(
        name: &str,
        text: &str,
        diag: Diagnostic,
        wrap: bool,
    ) -> (Editor, String) {
        let tmp = unique_temp_dir(&format!("nevi_diag_tags_{name}"));
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("notes.txt");
        std::fs::write(&path, text).expect("write file");

        let mut editor = Editor::default();
        editor.set_size(60, 6);
        editor.settings.editor.wrap = wrap;
        editor.open_file(path.clone()).expect("open file");
        editor.set_diagnostics(crate::lsp::path_to_uri(&path), vec![diag]);
        let rendered = render_editor_to_string(&editor);
        let _ = std::fs::remove_dir_all(&tmp);
        (editor, rendered)
    }

    #[test]
    fn deprecated_range_is_struck_through_and_reset_right_after() {
        for wrap in [false, true] {
            let old = tagged(diagnostic(0, 4, 7, DiagnosticSeverity::Warning), DEPRECATED);
            let (_, rendered) = render_with_diagnostic("strike", "let old = 1;\n\n", old, wrap);

            // Strike on, then a plain underline (SGR 4, not the 4:3 curl) with
            // its color; both are off again before the next character.
            let start = rendered
                .find("let \x1b[9m\x1b[4m")
                .expect("strike starts at the range");
            let range = &rendered[start..];
            let text = range
                .find("mold\x1b[29m\x1b[24m")
                .unwrap_or_else(|| panic!("wrap={wrap}: both end right after it; got {range:?}"));
            assert!(
                range[..text].contains("\x1b[58:"),
                "wrap={wrap}: underline color is set; output={rendered:?}"
            );
            assert!(
                !range[..text].contains("old"),
                "wrap={wrap}: nothing but style codes before the range text"
            );
            assert_eq!(rendered.matches("\x1b[9m").count(), 1, "wrap={wrap}");
            assert_eq!(rendered.matches("\x1b[4m").count(), 1, "wrap={wrap}");
        }
    }

    #[test]
    fn tagged_hint_has_no_sign_or_end_of_line_message() {
        for wrap in [false, true] {
            let unused = Diagnostic {
                message: "unused variable".to_string(),
                ..tagged(diagnostic(0, 4, 10, DiagnosticSeverity::Hint), UNUSED)
            };
            let (editor, rendered) =
                render_with_diagnostic("hint", "let unused = 1;\n\n", unused, wrap);
            let row = screen_row_text(&rendered, 0);

            assert!(
                !row.contains(editor.ui_glyphs().gutter_hint),
                "wrap={wrap}: {row}"
            );
            assert!(!row.contains("unused variable"), "wrap={wrap}: {row}");
            assert!(row.contains("let unused = 1;"), "wrap={wrap}: {row}");
        }
    }

    #[test]
    fn tagged_warning_keeps_sign_and_end_of_line_message() {
        for wrap in [false, true] {
            let unused = Diagnostic {
                message: "unused variable".to_string(),
                ..tagged(diagnostic(0, 4, 10, DiagnosticSeverity::Warning), UNUSED)
            };
            let (editor, rendered) =
                render_with_diagnostic("warning", "let unused = 1;\n\n", unused, wrap);
            let row = screen_row_text(&rendered, 0);

            assert!(
                row.contains(editor.ui_glyphs().gutter_warn),
                "wrap={wrap}: {row}"
            );
            assert!(row.contains("unused variable"), "wrap={wrap}: {row}");
        }
    }

    #[test]
    fn diagnostic_underline_color_skips_hints() {
        let diag = diagnostic(0, 0, 5, DiagnosticSeverity::Hint);

        assert_eq!(
            diagnostic_underline_color(&diag, Color::Rgb { r: 255, g: 0, b: 0 }),
            None
        );
    }

    #[test]
    fn render_line_context_prefers_search_over_syntax_and_clears_underline() {
        let diagnostics = Vec::<&Diagnostic>::new();
        let highlights = vec![HighlightSpan {
            start_col: 2,
            end_col: 5,
            fg: Color::Blue,
            style: SyntaxStyle {
                fg: Color::Blue,
                bold: true,
                italic: false,
            },
        }];
        let search_matches = vec![(3, 2, 5)];
        let jump_labels = Vec::<(usize, char)>::new();
        let colors = RenderLineColors {
            editor_bg: Color::Black,
            editor_fg: Color::White,
            cursor_line_bg: Color::DarkGrey,
            selection_bg: Color::DarkBlue,
            search_match_bg: Color::Yellow,
            search_match_fg: Color::Black,
            search_current_bg: Color::DarkYellow,
            search_current_fg: Color::Black,
            jump_label_bg: Color::Green,
            jump_label_fg: Color::Black,
            diagnostic_error_color: Color::Red,
            diagnostic_warning_color: Color::Magenta,
            diagnostic_hint_color: Color::DarkGrey,
        };
        let context = RenderLineContext {
            line_idx: 3,
            col_offset: 0,
            virtual_prefix_chars: 0,
            highlights: &highlights,
            visual_range: None,
            mode: &Mode::Normal,
            is_cursor_line: false,
            search_matches: &search_matches,
            current_search_match: None,
            jump_labels: &jump_labels,
            diagnostics: &diagnostics,
            colors,
            tab_width: 4,
        };

        let cell = context.style_for_source_col(2);

        assert_eq!(cell.bg, Color::Yellow);
        assert_eq!(cell.fg, Color::Black);
        assert!(!cell.bold, "search match should not inherit syntax bold");
        assert_eq!(cell.underline_color, None);
    }

    #[test]
    fn render_line_context_draws_only_the_current_match_in_current_colors() {
        let diagnostics = Vec::<&Diagnostic>::new();
        let highlights = Vec::<HighlightSpan>::new();
        let search_matches = vec![(3, 2, 5), (3, 7, 10)];
        let jump_labels = Vec::<(usize, char)>::new();
        let colors = RenderLineColors {
            editor_bg: Color::Black,
            editor_fg: Color::White,
            cursor_line_bg: Color::DarkGrey,
            selection_bg: Color::DarkBlue,
            search_match_bg: Color::Yellow,
            search_match_fg: Color::Black,
            search_current_bg: Color::DarkYellow,
            search_current_fg: Color::White,
            jump_label_bg: Color::Green,
            jump_label_fg: Color::Black,
            diagnostic_error_color: Color::Red,
            diagnostic_warning_color: Color::Magenta,
            diagnostic_hint_color: Color::DarkGrey,
        };
        let context = RenderLineContext {
            line_idx: 3,
            col_offset: 0,
            virtual_prefix_chars: 0,
            highlights: &highlights,
            visual_range: None,
            mode: &Mode::Normal,
            is_cursor_line: true,
            search_matches: &search_matches,
            current_search_match: Some((3, 7, 10)),
            jump_labels: &jump_labels,
            diagnostics: &diagnostics,
            colors,
            tab_width: 4,
        };

        let other = context.style_for_source_col(2);
        assert_eq!(
            (other.bg, other.fg, other.bold),
            (Color::Yellow, Color::Black, false)
        );
        for col in 7..10 {
            let current = context.style_for_source_col(col);
            assert_eq!(
                (current.bg, current.fg, current.bold),
                (Color::DarkYellow, Color::White, true)
            );
        }
        let after = context.style_for_source_col(10);
        assert_eq!(after.bg, Color::DarkGrey, "past the match is plain text");
    }

    #[test]
    fn render_line_context_factory_applies_editor_render_defaults() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha\nbeta\n");
        editor.search_matches = vec![(1, 0, 4)];
        let highlights = Vec::<HighlightSpan>::new();
        let diagnostics = Vec::<&Diagnostic>::new();
        let jump_labels = Vec::<(usize, char)>::new();

        let factory = RenderLineContextFactory::new(&editor, Some((1, 0, 1, 3)), 8);
        let context = factory.context(1, 2, 1, &highlights, true, &jump_labels, &diagnostics);

        assert_eq!(context.line_idx, 1);
        assert_eq!(context.col_offset, 2);
        assert_eq!(context.virtual_prefix_chars, 1);
        assert_eq!(context.visual_range, Some((1, 0, 1, 3)));
        assert_eq!(context.mode, &editor.mode);
        assert_eq!(context.search_matches, editor.search_matches.as_slice());
        assert_eq!(context.colors.editor_bg, editor.theme().ui.background);
        assert_eq!(context.colors.editor_fg, editor.theme().ui.foreground);
        assert_eq!(context.colors.cursor_line_bg, editor.theme().ui.cursor_line);
        assert_eq!(context.colors.selection_bg, editor.theme().ui.selection);
        assert_eq!(
            context.colors.search_match_bg,
            editor.theme().ui.search_match_bg
        );
        assert_eq!(
            context.colors.search_match_fg,
            editor.theme().ui.search_match_fg
        );
        assert_eq!(context.tab_width, 8);
    }

    #[test]
    fn render_line_text_with_context_can_extend_visual_selection_past_line_end() {
        crossterm::style::force_color_output(true);
        let diagnostics = Vec::<&Diagnostic>::new();
        let highlights = Vec::<HighlightSpan>::new();
        let search_matches = Vec::<(usize, usize, usize)>::new();
        let jump_labels = Vec::<(usize, char)>::new();
        let colors = RenderLineColors {
            editor_bg: Color::Black,
            editor_fg: Color::White,
            cursor_line_bg: Color::DarkGrey,
            selection_bg: Color::DarkBlue,
            search_match_bg: Color::Yellow,
            search_match_fg: Color::Black,
            search_current_bg: Color::DarkYellow,
            search_current_fg: Color::Black,
            jump_label_bg: Color::Green,
            jump_label_fg: Color::Black,
            diagnostic_error_color: Color::Red,
            diagnostic_warning_color: Color::Magenta,
            diagnostic_hint_color: Color::DarkGrey,
        };
        let context = RenderLineContext {
            line_idx: 0,
            col_offset: 0,
            virtual_prefix_chars: 0,
            highlights: &highlights,
            visual_range: Some((0, 0, 0, 2)),
            mode: &Mode::Visual,
            is_cursor_line: false,
            search_matches: &search_matches,
            current_search_match: None,
            jump_labels: &jump_labels,
            diagnostics: &diagnostics,
            colors,
            tab_width: 4,
        };
        let mut output = Vec::new();

        let rendered_cols = render_line_text_with_context(
            &mut output,
            "ab",
            &context,
            RenderTextOptions {
                extend_visual_selection_past_line_end: true,
            },
        )
        .expect("render line text");

        assert_eq!(rendered_cols, 3);
        let rendered = String::from_utf8(output).expect("utf8");
        assert!(rendered.contains("ab"));
        assert!(rendered.contains("\x1b[48;5;4m "));
    }

    #[test]
    fn terminal_render_line_text_scope_preserves_wrapped_vs_logical_line_eol_selection() {
        crossterm::style::force_color_output(true);
        let diagnostics = Vec::<&Diagnostic>::new();
        let highlights = Vec::<HighlightSpan>::new();
        let search_matches = Vec::<(usize, usize, usize)>::new();
        let jump_labels = Vec::<(usize, char)>::new();
        let colors = RenderLineColors {
            editor_bg: Color::Black,
            editor_fg: Color::White,
            cursor_line_bg: Color::DarkGrey,
            selection_bg: Color::DarkBlue,
            search_match_bg: Color::Yellow,
            search_match_fg: Color::Black,
            search_current_bg: Color::DarkYellow,
            search_current_fg: Color::Black,
            jump_label_bg: Color::Green,
            jump_label_fg: Color::Black,
            diagnostic_error_color: Color::Red,
            diagnostic_warning_color: Color::Magenta,
            diagnostic_hint_color: Color::DarkGrey,
        };
        let context = RenderLineContext {
            line_idx: 0,
            col_offset: 0,
            virtual_prefix_chars: 0,
            highlights: &highlights,
            visual_range: Some((0, 0, 0, 2)),
            mode: &Mode::Visual,
            is_cursor_line: false,
            search_matches: &search_matches,
            current_search_match: None,
            jump_labels: &jump_labels,
            diagnostics: &diagnostics,
            colors,
            tab_width: 4,
        };

        let wrapped_output = SharedOutput::default();
        let mut wrapped_terminal = Terminal::new_for_test(Box::new(wrapped_output.clone()));
        let wrapped_cols = wrapped_terminal
            .render_line_text("ab", &context, RenderLineTextScope::WrappedSegment)
            .expect("render wrapped segment");

        assert_eq!(wrapped_cols, 2);
        assert!(
            !wrapped_output.into_string().contains("\x1b[48;5;4m "),
            "wrapped segment rendering should not extend visual selection past line end"
        );

        let logical_output = SharedOutput::default();
        let mut logical_terminal = Terminal::new_for_test(Box::new(logical_output.clone()));
        let logical_cols = logical_terminal
            .render_line_text("ab", &context, RenderLineTextScope::LogicalLine)
            .expect("render logical line");

        assert_eq!(logical_cols, 3);
        assert!(
            logical_output.into_string().contains("\x1b[48;5;4m "),
            "logical line rendering should extend visual selection past line end"
        );
    }

    #[test]
    fn diagnostic_underline_keeps_token_foreground_after_enabling() {
        crossterm::style::force_color_output(true);
        let mut output = Vec::new();
        let token_fg = Color::Rgb {
            r: 97,
            g: 175,
            b: 239,
        };

        apply_diagnostic_underline(
            &mut output,
            Some(Color::Rgb { r: 255, g: 0, b: 0 }),
            false,
            token_fg,
        )
        .expect("apply underline");

        let rendered = String::from_utf8(output).expect("utf8");
        assert!(rendered.contains("\x1b[4:3m"));
        assert!(rendered.contains("\x1b[38;2;97;175;239m"));
        assert!(rendered.ends_with("\x1b[58:2:255:0:0m"));
    }

    #[test]
    fn diagnostic_underline_keeps_token_foreground_after_disabling() {
        crossterm::style::force_color_output(true);
        let mut output = Vec::new();
        let token_fg = Color::Rgb {
            r: 198,
            g: 120,
            b: 221,
        };

        apply_diagnostic_underline(&mut output, None, false, token_fg).expect("clear underline");

        let rendered = String::from_utf8(output).expect("utf8");
        assert!(rendered.contains("\x1b[24m"));
        assert!(rendered.contains("\x1b[59m"));
        assert!(rendered.ends_with("\x1b[38;2;198;120;221m"));
    }

    #[test]
    fn labeled_jump_style_resets_existing_text_attributes() {
        crossterm::style::force_color_output(true);
        let mut output = Vec::new();

        apply_labeled_jump_style(&mut output, Color::Yellow, Color::Black)
            .expect("apply jump label style");

        let rendered = String::from_utf8(output).expect("utf8");
        assert!(
            rendered.contains("\x1b[0m"),
            "jump label style should reset inherited underline and text attributes"
        );
    }

    #[test]
    fn labeled_jump_restore_resets_label_attributes_after_label() {
        crossterm::style::force_color_output(true);
        let mut output = Vec::new();

        restore_after_labeled_jump(&mut output, Color::Rgb { r: 1, g: 2, b: 3 }, Color::White)
            .expect("restore after jump label");

        let rendered = String::from_utf8(output).expect("utf8");
        assert!(
            rendered.starts_with("\x1b[0m"),
            "restoring after a jump label should reset label-only attributes first"
        );
        assert!(
            rendered.contains("\x1b[24m"),
            "restoring after a jump label should explicitly clear underline"
        );
        assert!(
            rendered.contains("\x1b[59m"),
            "restoring after a jump label should reset underline color"
        );
        assert!(rendered.contains("\x1b[48;2;1;2;3m"));
        assert!(rendered.ends_with("\x1b[38;5;15m"));
    }

    #[test]
    fn markdown_preview_command_opens_only_for_markdown_buffers() {
        let tmp = unique_temp_dir("nevi_markdown_preview_command");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let markdown_path = tmp.join("notes.md");
        let rust_path = tmp.join("main.rs");
        std::fs::write(&markdown_path, "# Notes\n").expect("write markdown");
        std::fs::write(&rust_path, "fn main() {}\n").expect("write rust");

        let mut markdown = Editor::default();
        markdown.open_file(markdown_path).expect("open markdown");
        execute_command(&mut markdown, Command::MarkdownPreview);
        assert!(markdown.markdown_preview.is_some());

        let mut rust = Editor::default();
        rust.open_file(rust_path).expect("open rust");
        execute_command(&mut rust, Command::MarkdownPreview);
        assert!(rust.markdown_preview.is_none());
        assert_eq!(
            rust.status_message.as_deref(),
            Some("Markdown preview is only available for Markdown buffers")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn checkhealth_command_opens_health_report_buffer() {
        let mut editor = Editor::default();

        execute_command(&mut editor, Command::CheckHealth);

        assert!(editor.markdown_preview.is_none());
        assert_eq!(editor.buffer().display_name(), "[health]");
        assert!(editor.buffer().is_read_only());
        assert!(!editor.buffer().dirty);
        let text = editor.buffer().content();
        assert!(text.contains("Nevi Health"));
        assert!(text.contains("Configuration"));
        assert!(text.contains("Keymaps"));
        assert!(text.contains("Performance"));
        assert!(text.contains("LSP"));
    }

    #[test]
    fn tool_install_command_opens_tool_installer_report_buffer() {
        let mut editor = Editor::default();

        execute_command(&mut editor, Command::ToolInstall);

        assert!(editor.markdown_preview.is_none());
        assert_eq!(editor.buffer().display_name(), "[tool-installer]");
        assert!(editor.buffer().is_read_only());
        assert!(!editor.buffer().dirty);
        let text = editor.buffer().content();
        assert!(text.contains("Nevi Tool Installer"));
        assert!(text.contains(":checkhealth"));
    }

    #[test]
    fn flight_recorder_command_opens_flight_report_buffer() {
        let mut editor = Editor::default();
        editor
            .flight_recorder
            .record("handle_key", Duration::from_micros(1_500));

        execute_command(&mut editor, Command::FlightRecorder);

        assert!(editor.markdown_preview.is_none());
        assert_eq!(editor.buffer().display_name(), "[flight-recorder]");
        assert!(editor.buffer().is_read_only());
        assert!(!editor.buffer().dirty);
        let text = editor.buffer().content();
        assert!(text.contains("Nevi Flight Recorder"));
        assert!(text.contains("handle_key"));
        assert!(text.contains("slow"));
    }

    #[test]
    fn macro_edit_write_command_applies_notation_to_register() {
        use crate::input::key_notation::parse_key_sequence;

        let mut editor = Editor::default();

        execute_command(&mut editor, crate::commands::parse_command("MacroEdit a"));
        assert_eq!(editor.buffer().display_name(), "[macro-a]");
        assert!(!editor.buffer().is_read_only());

        editor.replace_buffer_content("0dw<Esc>");
        editor.buffer_mut().dirty = true;
        execute_command(&mut editor, Command::Write(None));

        assert_eq!(
            editor.macros.get_macro('a'),
            Some(&parse_key_sequence("0dw<Esc>").unwrap())
        );
        assert!(!editor.buffer().dirty, ":w must apply and mark clean");
    }

    #[test]
    fn macros_command_opens_read_only_overview() {
        use crate::input::key_notation::parse_key_sequence;

        let mut editor = Editor::default();
        editor
            .macros
            .set_macro('a', parse_key_sequence("ciw<Esc>").unwrap());

        execute_command(&mut editor, crate::commands::parse_command("Macros"));

        assert_eq!(editor.buffer().display_name(), "[macros]");
        assert!(editor.buffer().is_read_only());
        assert!(editor.buffer().content().contains("@a  ciw<Esc>"));
    }

    #[test]
    fn recorded_macro_shows_in_view_with_real_key_events() {
        // Record through handle_key so the encoder sees genuine recorded
        // events (q/register markers excluded), not string-parsed ones.
        let mut editor = Editor::default();
        editor.replace_buffer_content("alpha beta\n");

        for k in [key('q'), key('a'), key('d'), key('w'), key('q')] {
            handle_key(&mut editor, k);
        }
        assert_eq!(editor.buffer().content(), "beta\n");

        execute_command(&mut editor, crate::commands::parse_command("Macros"));

        assert!(
            editor.buffer().content().contains("@a  dw"),
            "recording markers must not leak into the notation: {}",
            editor.buffer().content()
        );
    }

    #[test]
    fn edited_macro_replays_through_the_key_pipeline() {
        use crate::commands::parse_command;

        let mut editor = Editor::default();
        editor.replace_buffer_content("alpha one\nbeta two\ngamma three\n");

        // Author a macro purely through the lens: edit buffer, :w, back.
        execute_command(&mut editor, parse_command("MacroEdit a"));
        editor.replace_buffer_content("0dwj");
        execute_command(&mut editor, Command::Write(None));
        execute_command(&mut editor, Command::Prev);
        assert_eq!(
            editor.buffer().content(),
            "alpha one\nbeta two\ngamma three\n"
        );

        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key('a'));
        assert_eq!(editor.buffer().content(), "one\nbeta two\ngamma three\n");

        // `@@` must replay the lens-authored macro as the last executed one.
        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key('@'));
        assert_eq!(editor.buffer().content(), "one\ntwo\ngamma three\n");
    }

    #[test]
    fn force_write_applies_macro_notation_like_write() {
        use crate::input::key_notation::parse_key_sequence;

        let mut editor = Editor::default();
        execute_command(&mut editor, crate::commands::parse_command("MacroEdit a"));
        editor.replace_buffer_content("x");
        editor.buffer_mut().dirty = true;

        execute_command(&mut editor, Command::ForceWrite(None));

        assert_eq!(
            editor.macros.get_macro('a'),
            Some(&parse_key_sequence("x").unwrap())
        );
        assert!(!editor.buffer().dirty);
    }

    #[test]
    fn write_with_explicit_path_in_macro_buffer_writes_a_file_not_the_register() {
        let mut editor = Editor::default();
        execute_command(&mut editor, crate::commands::parse_command("MacroEdit a"));
        editor.replace_buffer_content("dw");

        let path = std::env::temp_dir().join(format!(
            "nevi_macro_lens_save_as_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        execute_command(&mut editor, Command::Write(Some(path.clone())));

        assert_eq!(
            editor.macros.get_macro('a'),
            None,
            ":w {{path}} must not touch the register"
        );
        // The buffer normalizes a missing final newline ('fixendofline'
        // parity), so the written file ends with one.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "dw\n");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn configdefaults_command_opens_default_config_buffer() {
        let mut editor = Editor::default();

        execute_command(
            &mut editor,
            crate::commands::parse_command("ConfigDefaults"),
        );

        assert!(editor.markdown_preview.is_none());
        assert_eq!(editor.buffer().display_name(), "[config-defaults]");
        assert!(editor.buffer().is_read_only());
        assert!(editor.buffer().path.is_none());
        assert!(!editor.buffer().dirty);
        let text = editor.buffer().content();
        assert!(text.contains("# Nevi Configuration"));
        assert!(text.contains("show_leader_popup"));
        assert!(text.contains("explorer"));
        assert!(!text.starts_with("```toml"));
    }

    #[test]
    fn jump_command_starts_labeled_jump_state() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("alpha old\nbeta old\n");

        execute_command(&mut editor, Command::Jump);

        let state = editor.labeled_jump.as_ref().expect("jump state");
        assert_eq!(state.query, "");
        assert!(state.targets.is_empty());
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Jump: type 2 chars, label to jump, Esc cancels")
        );
    }

    #[test]
    fn labeled_jump_jumps_to_selected_visible_match() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("first old\nsecond old\nthird\n");
        editor.term_height = 8;
        editor.update_pane_rects();

        execute_command(&mut editor, Command::Jump);
        handle_key(&mut editor, key('o'));
        handle_key(&mut editor, key('l'));

        let state = editor.labeled_jump.as_ref().expect("jump state");
        assert_eq!(state.query, "ol");
        assert_eq!(state.targets.len(), 2);
        assert_eq!(state.targets[0].label, 'a');
        assert_eq!((state.targets[0].line, state.targets[0].col), (0, 6));
        assert_eq!(state.targets[1].label, 's');
        assert_eq!((state.targets[1].line, state.targets[1].col), (1, 7));

        handle_key(&mut editor, key('s'));

        assert!(editor.labeled_jump.is_none());
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 7));
    }

    #[test]
    fn labeled_jump_does_not_show_labels_until_query_is_actionable() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("alpha line\nbeta line\ngamma line\n");
        editor.term_height = 8;
        editor.update_pane_rects();

        execute_command(&mut editor, Command::Jump);
        handle_key(&mut editor, key('l'));

        assert_eq!(
            editor.labeled_jump_labels_for_line(0),
            Vec::<(usize, char)>::new(),
            "labels should not render while label keys are still interpreted as query text"
        );
    }

    #[test]
    fn labeled_jump_two_char_query_selects_label_from_later_cursor_line() {
        let mut editor = Editor::default();
        editor.replace_buffer_content(
            "alpha line\nbeta line\ngamma line\ndelta line\nepsilon line\nzeta line\n",
        );
        editor.term_height = 10;
        editor.update_pane_rects();
        editor.cursor.line = 5;

        execute_command(&mut editor, Command::Jump);
        handle_key(&mut editor, key('l'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('a'));

        assert!(editor.labeled_jump.is_none());
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 6));
    }

    #[test]
    fn escape_cancels_labeled_jump() {
        let mut editor = Editor::default();

        execute_command(&mut editor, Command::Jump);
        handle_key(&mut editor, esc_key());

        assert!(editor.labeled_jump.is_none());
        assert_eq!(editor.status_message.as_deref(), Some("Jump cancelled"));
    }

    #[test]
    fn force_write_command_overwrites_external_change() {
        let tmp = unique_temp_dir("nevi_force_write_external_change");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "original\n").expect("write original");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open file");
        editor.replace_buffer_content("local edit\n");
        write_until_external_change_is_detected(&editor, &path, "external edit\n");

        execute_command(&mut editor, Command::ForceWrite(None));

        assert_eq!(
            std::fs::read_to_string(&path).expect("read file"),
            "local edit\n"
        );
        assert!(!editor.buffer().dirty);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normal_zz_writes_modified_file_and_quits() {
        let tmp = unique_temp_dir("nevi_normal_zz_write_quit");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "original\n").expect("write original");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open file");
        editor.replace_buffer_content("local edit\n");

        handle_key(&mut editor, shift_key('Z'));
        handle_key(&mut editor, shift_key('Z'));

        assert!(editor.should_quit);
        assert_eq!(
            std::fs::read_to_string(&path).expect("read saved file"),
            "local edit\n"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn visual_equals_reindents_selection_like_double_equals() {
        // `=` on a selection is Nevi's own indenter, the same one `==` uses,
        // so the check is consistency with `==` rather than a Vim snapshot.
        let content = "fn main() {\nlet x = 1;\n    let y = 2;\n}\n";
        let mut reference = Editor::default();
        reference.replace_buffer_content(content);
        reference.auto_indent_lines(1, 2);

        let mut editor = Editor::default();
        editor.replace_buffer_content(content);
        editor.cursor.line = 1;
        handle_key(&mut editor, shift_key('V'));
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('='));

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.buffer().content(), reference.buffer().content());
        assert_eq!(editor.cursor.line, 1);
        let indent_width = reference
            .buffer()
            .line(1)
            .map(|line| line.chars().take_while(|ch| *ch == ' ').count())
            .unwrap_or(0);
        assert_eq!(editor.cursor.col, indent_width);
    }

    #[test]
    fn visual_star_and_hash_search_for_the_selected_text() {
        // Issue #495: Neovim's default `xmap *` / `xmap #` search for the
        // selection as plain text, leave visual mode, and set the last
        // search pattern without touching the unnamed register.
        let mut editor = Editor::default();
        editor.replace_buffer_content("a.b\naxb\na.b\nx a.b\n");
        for c in ['v', 'l', 'l', '*'] {
            handle_key(&mut editor, key(c));
        }
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));
        assert_eq!(editor.search.last_pattern.as_deref(), Some("\\Va.b"));
        assert!(editor.registers.get(None).is_none());

        // `n` continues with the same text.
        handle_key(&mut editor, key('n'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (3, 2));

        // `#` skips the selection itself even with the cursor on its end,
        // and `n` keeps searching backward.
        for c in ['v', 'l', 'l', '#'] {
            handle_key(&mut editor, key(c));
        }
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));
        handle_key(&mut editor, key('n'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));

        // A count skips that many matches, like `<Esc>{count}n`.
        for c in ['v', 'l', 'l', '2', '*'] {
            handle_key(&mut editor, key(c));
        }
        assert_eq!((editor.cursor.line, editor.cursor.col), (3, 2));
    }

    #[test]
    fn ctrl_g_shows_file_name_modified_state_and_line_count() {
        // Issue #469: Neovim's `Ctrl+g` with its default 'ruler' on.
        let mut editor = Editor::default();
        handle_key(&mut editor, ctrl_key('g'));
        assert_eq!(
            editor.status_message.as_deref(),
            Some("\"[No Name]\" --No lines in buffer--")
        );

        editor.replace_buffer_content("foo bar\nbaz qux quux\n\nend\n");
        editor.buffer_mut().path = Some(std::path::PathBuf::from("a.txt"));
        editor.buffer_mut().dirty = false;
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, ctrl_key('g'));
        assert_eq!(
            editor.status_message.as_deref(),
            Some("\"a.txt\" 4 lines --50%--")
        );

        handle_key(&mut editor, key('x'));
        handle_key(&mut editor, ctrl_key('g'));
        assert_eq!(
            editor.status_message.as_deref(),
            Some("\"a.txt\" [Modified] 4 lines --50%--")
        );
    }

    #[test]
    fn g_ctrl_g_shows_cursor_position_in_words_and_bytes() {
        // Issue #469: Neovim's `g Ctrl+g`, messages copied from nvim 0.11.
        let mut editor = Editor::default();
        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, ctrl_key('g'));
        assert_eq!(
            editor.status_message.as_deref(),
            Some("--No lines in buffer--")
        );

        editor.replace_buffer_content("foo bar\nbaz qux quux\n\nend\n");
        for k in [key('j'), key('w'), key('g'), ctrl_key('g')] {
            handle_key(&mut editor, k);
        }
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Col 5 of 12; Line 2 of 4; Word 4 of 6; Byte 13 of 26")
        );

        // An empty line.
        for k in [key('j'), key('g'), ctrl_key('g')] {
            handle_key(&mut editor, k);
        }
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Col 1 of 0; Line 3 of 4; Word 5 of 6; Byte 22 of 26")
        );

        // Multibyte text: byte and screen columns differ and `Char` shows.
        editor.replace_buffer_content("h\u{e9}llo w\u{f6}rld\nx\n");
        editor.cursor.line = 0;
        editor.cursor.col = 7;
        for k in [key('g'), ctrl_key('g')] {
            handle_key(&mut editor, k);
        }
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Col 9-8 of 13-11; Line 1 of 2; Word 2 of 3; Char 8 of 14; Byte 10 of 16")
        );
    }

    #[test]
    fn ctrl_g_names_the_file_relative_to_the_working_directory() {
        // Neovim names the file relative to the directory `:pwd` shows, not
        // the project root, and gives the full path for a file outside it.
        let cwd = std::env::current_dir().expect("cwd");
        let mut editor = Editor::default();
        editor.project_root = Some(cwd.join("sub"));
        editor.replace_buffer_content("hi\n");
        editor.buffer_mut().dirty = false;

        editor.buffer_mut().path = Some(cwd.join("sub").join("a.txt"));
        handle_key(&mut editor, ctrl_key('g'));
        let relative = std::path::Path::new("sub").join("a.txt");
        assert_eq!(
            editor.status_message,
            Some(format!("\"{}\" 1 line --100%--", relative.display()))
        );

        let outside = cwd
            .parent()
            .expect("cwd has a parent")
            .join("nevi_ctrl_g_outside.txt");
        editor.buffer_mut().path = Some(outside.clone());
        handle_key(&mut editor, ctrl_key('g'));
        assert_eq!(
            editor.status_message,
            Some(format!("\"{}\" 1 line --100%--", outside.display()))
        );
    }

    /// `g Ctrl+g` on `content` with the cursor at `col` of the first line
    /// and a tab width of 4 (`:set ts=4`).
    fn g_ctrl_g_message(content: &str, col: usize) -> Option<String> {
        let mut editor = Editor::default();
        editor.settings.editor.tab_width = 4;
        editor.replace_buffer_content(content);
        editor.cursor.line = 0;
        editor.cursor.col = col;
        for k in [key('g'), ctrl_key('g')] {
            handle_key(&mut editor, k);
        }
        editor.status_message
    }

    #[test]
    fn g_ctrl_g_puts_the_screen_column_on_the_last_cell_of_a_tab() {
        // Message copied from nvim 0.11.3.
        assert_eq!(
            g_ctrl_g_message("\tabcdefg\nx\n", 0).as_deref(),
            Some("Col 1-4 of 8-11; Line 1 of 2; Word 0 of 2; Byte 1 of 11")
        );
    }

    #[test]
    fn g_ctrl_g_splits_words_only_on_ascii_blanks() {
        // A non-breaking space does not separate words. From nvim 0.11.3.
        assert_eq!(
            g_ctrl_g_message("a\u{a0}b c\n", 0).as_deref(),
            Some("Col 1 of 6-5; Line 1 of 1; Word 1 of 2; Char 1 of 6; Byte 1 of 7")
        );
    }

    #[test]
    fn g_ctrl_g_does_not_count_the_cr_of_a_crlf_line_as_a_column() {
        // From nvim 0.11.3 on a file with CRLF line endings.
        assert_eq!(
            g_ctrl_g_message("ab\r\ncd\r\n", 1).as_deref(),
            Some("Col 2 of 2; Line 1 of 2; Word 1 of 2; Byte 2 of 8")
        );
    }

    #[test]
    fn normal_zz_refuses_dirty_unnamed_buffer_without_quitting() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("scratch edit\n");

        handle_key(&mut editor, shift_key('Z'));
        handle_key(&mut editor, shift_key('Z'));

        assert!(!editor.should_quit);
        assert_eq!(editor.status_message.as_deref(), Some("E: No filename"));
    }

    #[test]
    fn normal_zq_quits_without_saving() {
        let tmp = unique_temp_dir("nevi_normal_zq_quit");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "original\n").expect("write original");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open file");
        editor.replace_buffer_content("local edit\n");

        handle_key(&mut editor, shift_key('Z'));
        handle_key(&mut editor, shift_key('Q'));

        assert!(editor.should_quit);
        assert_eq!(
            std::fs::read_to_string(&path).expect("read file"),
            "original\n"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normal_zq_closes_only_the_active_pane_when_split() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("scratch\n");
        editor.vsplit(None).expect("split");
        assert_eq!(editor.panes().len(), 2);

        handle_key(&mut editor, shift_key('Z'));
        handle_key(&mut editor, shift_key('Q'));

        assert!(!editor.should_quit);
        assert_eq!(editor.panes().len(), 1);
    }

    #[test]
    fn normal_ctrl_caret_toggles_between_the_last_two_buffers() {
        let tmp = unique_temp_dir("nevi_alternate_buffer");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        std::fs::write(&first, "first\n").expect("write first");
        std::fs::write(&second, "second\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first.clone()).expect("open first");
        editor.open_file(second.clone()).expect("open second");
        assert_eq!(editor.buffer().path.as_deref(), Some(second.as_path()));

        handle_key(&mut editor, ctrl_key('^'));
        assert_eq!(editor.buffer().path.as_deref(), Some(first.as_path()));

        handle_key(&mut editor, ctrl_key('^'));
        assert_eq!(editor.buffer().path.as_deref(), Some(second.as_path()));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normal_ctrl_caret_reopens_a_closed_alternate() {
        let tmp = unique_temp_dir("nevi_alternate_buffer_reopen");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        std::fs::write(&first, "first\n").expect("write first");
        std::fs::write(&second, "second\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first.clone()).expect("open first");
        editor.open_file(second.clone()).expect("open second");
        editor.close_current_buffer();
        assert_eq!(editor.buffer().path.as_deref(), Some(first.as_path()));

        handle_key(&mut editor, ctrl_key('^'));

        assert_eq!(editor.buffer().path.as_deref(), Some(second.as_path()));
        assert_eq!(editor.buffer().content(), "second\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bracket_b_cycles_buffers_with_a_count() {
        let tmp = unique_temp_dir("nevi_bracket_b");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let files: Vec<_> = ["a.txt", "b.txt", "c.txt"]
            .iter()
            .map(|name| {
                let path = tmp.join(name);
                std::fs::write(&path, format!("{name}\n")).expect("write");
                path
            })
            .collect();

        let mut editor = Editor::default();
        for path in &files {
            editor.open_file(path.clone()).expect("open");
        }
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[2]));

        handle_key(&mut editor, key(']'));
        handle_key(&mut editor, key('b'));
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[0]), "]b wraps");

        handle_key(&mut editor, key('['));
        handle_key(&mut editor, key('b'));
        assert_eq!(
            editor.buffer().path.as_ref(),
            Some(&files[2]),
            "[b wraps back"
        );

        handle_key(&mut editor, key('2'));
        handle_key(&mut editor, key('['));
        handle_key(&mut editor, key('b'));
        assert_eq!(
            editor.buffer().path.as_ref(),
            Some(&files[0]),
            "2[b goes back two"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bracket_capital_b_and_ex_commands_jump_to_first_and_last_buffer() {
        use crate::commands::parse_command;

        let tmp = unique_temp_dir("nevi_bracket_capital_b");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let files: Vec<_> = ["a.txt", "b.txt", "c.txt"]
            .iter()
            .map(|name| {
                let path = tmp.join(name);
                std::fs::write(&path, format!("{name}\n")).expect("write");
                path
            })
            .collect();

        let mut editor = Editor::default();
        for path in &files {
            editor.open_file(path.clone()).expect("open");
        }
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[2]));

        // `]B` on the last buffer stays put; `[B` goes to the first.
        handle_key(&mut editor, key(']'));
        handle_key(&mut editor, shift_key('B'));
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[2]), "]B on last");
        handle_key(&mut editor, key('['));
        handle_key(&mut editor, shift_key('B'));
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[0]), "[B");
        handle_key(&mut editor, key('['));
        handle_key(&mut editor, shift_key('B'));
        assert_eq!(
            editor.buffer().path.as_ref(),
            Some(&files[0]),
            "[B on first"
        );
        handle_key(&mut editor, key(']'));
        handle_key(&mut editor, shift_key('B'));
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[2]), "]B");

        handle_key(&mut editor, key('2'));
        handle_key(&mut editor, key(']'));
        handle_key(&mut editor, shift_key('B'));
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[1]), "2]B");
        handle_key(&mut editor, ctrl_key('^'));
        assert_eq!(
            editor.buffer().path.as_ref(),
            Some(&files[2]),
            "alternate after 2]B"
        );

        handle_key(&mut editor, key('2'));
        handle_key(&mut editor, key('['));
        handle_key(&mut editor, shift_key('B'));
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[1]), "2[B");

        handle_key(&mut editor, key('5'));
        handle_key(&mut editor, key(']'));
        handle_key(&mut editor, shift_key('B'));
        assert_eq!(
            editor.status_message.as_deref(),
            Some("E86: Buffer 5 does not exist")
        );
        assert_eq!(
            editor.buffer().path.as_ref(),
            Some(&files[1]),
            "5]B stays put"
        );
        handle_key(&mut editor, ctrl_key('^'));
        assert_eq!(
            editor.buffer().path.as_ref(),
            Some(&files[2]),
            "alternate after 5]B"
        );

        editor.switch_to_buffer(1);
        handle_key(&mut editor, key('3'));
        handle_key(&mut editor, key('['));
        handle_key(&mut editor, shift_key('B'));
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[2]), "3[B");

        // The Ex forms, from the middle buffer with unsaved changes in it.
        editor.switch_to_buffer(1);
        editor.buffer_mut().dirty = true;
        execute_command(&mut editor, parse_command("blast"));
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[2]), ":blast");
        execute_command(&mut editor, parse_command("blast"));
        assert_eq!(
            editor.buffer().path.as_ref(),
            Some(&files[2]),
            ":blast on last"
        );
        execute_command(&mut editor, parse_command("bfirst"));
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[0]), ":bfirst");
        execute_command(&mut editor, parse_command("brewind"));
        assert_eq!(
            editor.buffer().path.as_ref(),
            Some(&files[0]),
            ":brewind on first"
        );
        editor.switch_to_buffer(2);
        execute_command(&mut editor, parse_command("br"));
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[0]), ":br");
        editor.switch_to_buffer(2);
        execute_command(&mut editor, parse_command("bf"));
        assert_eq!(editor.buffer().path.as_ref(), Some(&files[0]), ":bf");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn first_and_last_buffer_with_a_single_buffer_do_nothing() {
        use crate::commands::parse_command;

        let mut editor = Editor::default();
        editor.replace_buffer_content("only\n");
        for name in ["bfirst", "blast", "brewind"] {
            execute_command(&mut editor, parse_command(name));
        }
        for bracket in ['[', ']'] {
            handle_key(&mut editor, key(bracket));
            handle_key(&mut editor, shift_key('B'));
        }
        assert_eq!(editor.buffer().content(), "only\n");
        assert_eq!(editor.buffer_count(), 1);
    }

    #[test]
    fn bracket_space_is_not_taken_by_the_space_leader() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("one\ntwo\n");
        assert!(
            editor.keymap.has_leader_mappings(),
            "default config maps a leader"
        );
        editor.cursor.line = 1;

        handle_key(&mut editor, key(']'));
        handle_key(&mut editor, key(' '));

        assert_eq!(editor.buffer().content(), "one\ntwo\n\n");
        assert!(editor.leader_sequence.is_none());
    }

    #[test]
    fn bracket_left_space_adds_blank_above_with_space_leader() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("one\ntwo\n");
        assert!(editor.keymap.has_leader_mappings());
        editor.cursor.line = 1;

        handle_key(&mut editor, key('['));
        handle_key(&mut editor, key(' '));

        assert_eq!(editor.buffer().content(), "one\n\ntwo\n");
        assert!(editor.leader_sequence.is_none());
    }

    #[test]
    fn bracket_space_does_nothing_in_a_read_only_buffer() {
        let tmp = unique_temp_dir("nevi_bracket_space_ro");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("ro.txt");
        std::fs::write(&path, "one\ntwo\n").expect("write file");

        let mut editor = Editor::default();
        editor.open_file_read_only(path).expect("open read-only");
        assert!(editor.buffer().is_read_only());

        handle_key(&mut editor, key(']'));
        handle_key(&mut editor, key(' '));

        assert_eq!(editor.buffer().content(), "one\ntwo\n");
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Buffer is read-only")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn space_leader_yields_to_any_pending_sequence_not_just_brackets() {
        // The leader gate skips while a sequence is pending, so `f<Space>`
        // finds the next literal space instead of opening the Space leader.
        let mut editor = Editor::default();
        editor.replace_buffer_content("ab cd\n");
        assert!(editor.keymap.has_leader_mappings());

        handle_key(&mut editor, key('f'));
        handle_key(&mut editor, key(' '));

        assert!(editor.leader_sequence.is_none());
        assert_eq!(editor.cursor.col, 2);
    }

    #[test]
    fn normal_ctrl_caret_without_alternate_reports_and_stays() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("only\n");

        handle_key(&mut editor, ctrl_key('^'));

        assert_eq!(editor.buffer().content(), "only\n");
        assert_eq!(editor.status_message.as_deref(), Some("No alternate file"));
    }

    #[test]
    fn normal_ctrl_caret_keeps_unsaved_edits_in_the_hidden_buffer() {
        let tmp = unique_temp_dir("nevi_alternate_buffer_hidden_edit");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        std::fs::write(&first, "first\n").expect("write first");
        std::fs::write(&second, "second\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first.clone()).expect("open first");
        editor.open_file(second.clone()).expect("open second");
        editor.replace_buffer_content("second edited\n");

        handle_key(&mut editor, ctrl_key('^'));
        assert_eq!(editor.buffer().path.as_deref(), Some(first.as_path()));
        handle_key(&mut editor, ctrl_key('^'));

        assert_eq!(editor.buffer().path.as_deref(), Some(second.as_path()));
        assert_eq!(editor.buffer().content(), "second edited\n");
        assert!(editor.buffer().dirty);
        assert_eq!(
            std::fs::read_to_string(&second).expect("read second"),
            "second\n"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normal_ctrl_caret_on_a_deleted_alternate_opens_it_as_a_new_file() {
        let tmp = unique_temp_dir("nevi_alternate_buffer_deleted");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        std::fs::write(&first, "first\n").expect("write first");
        std::fs::write(&second, "second\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first.clone()).expect("open first");
        editor.open_file(second.clone()).expect("open second");
        editor.close_current_buffer();
        std::fs::remove_file(&second).expect("delete second");

        handle_key(&mut editor, ctrl_key('^'));

        // Same as `:e` on a name that does not exist yet: an empty buffer
        // under that path, ready to be written.
        assert_eq!(editor.buffer().path.as_deref(), Some(second.as_path()));
        assert!(editor.buffer().content().trim().is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normal_keymap_can_bind_custom_key_to_write_quit_if_modified() {
        let tmp = unique_temp_dir("nevi_normal_keymap_write_quit");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "original\n").expect("write original");

        let mut settings = Settings::default();
        settings.keymap.normal.push(KeymapEntry {
            from: "Q".to_string(),
            to: ":x<CR>".to_string(),
        });
        let mut editor = Editor::new(settings);
        editor.open_file(path.clone()).expect("open file");
        editor.replace_buffer_content("local edit\n");

        handle_key(&mut editor, shift_key('Q'));

        assert!(editor.should_quit);
        assert_eq!(
            std::fs::read_to_string(&path).expect("read saved file"),
            "local edit\n"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn write_command_rejects_after_focus_external_change_warning() {
        let tmp = unique_temp_dir("nevi_write_external_change_after_focus");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "original\n").expect("write original");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open file");
        editor.replace_buffer_content("local edit\n");
        write_until_external_change_is_detected(&editor, &path, "external edit\n");
        let warning = editor
            .handle_focus_gained()
            .expect("focus should report external change warning");
        editor.set_status(warning);

        execute_command(&mut editor, Command::Write(None));

        assert_eq!(
            std::fs::read_to_string(&path).expect("read file"),
            "external edit\n"
        );
        assert!(editor.buffer().dirty);
        assert!(
            editor
                .status_message
                .as_deref()
                .is_some_and(|message| message.contains("changed on disk")),
            "expected changed-on-disk status, got {:?}",
            editor.status_message
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn colon_write_key_sequence_rejects_after_external_change_warning() {
        let tmp = unique_temp_dir("nevi_colon_write_external_change_after_focus");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "original\n").expect("write original");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open file");
        editor.replace_buffer_content("local edit\n");
        write_until_external_change_is_detected(&editor, &path, "external edit\n");
        let warning = editor
            .handle_focus_gained()
            .expect("focus should report external change warning");
        editor.set_status(warning);

        handle_key(&mut editor, key(':'));
        handle_key(&mut editor, key('w'));
        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );

        assert_eq!(
            std::fs::read_to_string(&path).expect("read file"),
            "external edit\n"
        );
        assert!(editor.buffer().dirty);
        assert!(
            editor
                .status_message
                .as_deref()
                .is_some_and(|message| message.contains("changed on disk")),
            "expected changed-on-disk status, got {:?}",
            editor.status_message
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn colon_write_rejects_external_change_before_format_on_save() {
        let tmp = unique_temp_dir("nevi_colon_write_external_change_format_on_save");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "original\n").expect("write original");

        let mut editor = Editor::default();
        editor.settings.editor.format_on_save = true;
        editor.open_file(path.clone()).expect("open file");
        editor.replace_buffer_content("local edit\n");
        write_until_external_change_is_detected(&editor, &path, "external edit\n");

        handle_key(&mut editor, key(':'));
        handle_key(&mut editor, key('w'));
        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );

        assert_eq!(
            std::fs::read_to_string(&path).expect("read file"),
            "external edit\n"
        );
        assert!(editor.buffer().dirty);
        assert!(editor.pending_lsp_action.is_none());
        assert!(!editor.has_pending_saves());
        assert!(
            editor
                .status_message
                .as_deref()
                .is_some_and(|message| message.contains("Write blocked")),
            "expected write-blocked status, got {:?}",
            editor.status_message
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn markdown_preview_rect_uses_ninety_percent_width_for_reading() {
        let mut editor = Editor::default();
        editor.set_size(140, 50);

        let rect = Terminal::markdown_preview_rect(&editor);

        assert_eq!(rect.width, 126);
        assert_eq!(rect.height, 46);
        assert_eq!(rect.x, 7);
        assert_eq!(rect.y, 2);
    }

    #[test]
    fn markdown_preview_keys_scroll_and_close_the_overlay() {
        let tmp = unique_temp_dir("nevi_markdown_preview_keys");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let markdown_path = tmp.join("notes.md");
        std::fs::write(&markdown_path, "# Notes\n").expect("write markdown");

        let mut editor = Editor::default();
        editor.open_file(markdown_path).expect("open markdown");
        editor.replace_buffer_content(&(0..30).map(|i| format!("line {i}\n")).collect::<String>());
        editor.open_markdown_preview().expect("open preview");

        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
        );
        assert_eq!(editor.markdown_preview.as_ref().unwrap().scroll, 1);

        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
        );
        assert!(editor.markdown_preview.as_ref().unwrap().scroll > 1);

        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
        );
        assert!(editor.markdown_preview.is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn markdown_preview_keys_jump_to_top_and_bottom() {
        let tmp = unique_temp_dir("nevi_markdown_preview_jump_keys");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let markdown_path = tmp.join("notes.md");
        std::fs::write(&markdown_path, "# Notes\n").expect("write markdown");

        let mut editor = Editor::default();
        editor.set_size(80, 20);
        editor.open_file(markdown_path).expect("open markdown");
        editor.replace_buffer_content(&(0..50).map(|i| format!("line {i}\n")).collect::<String>());
        editor.open_markdown_preview().expect("open preview");

        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Char('G'), KeyModifiers::NONE),
        );
        let visible_rows = Terminal::markdown_preview_visible_rows(&editor).max(1);
        let max_scroll = editor
            .markdown_preview
            .as_ref()
            .unwrap()
            .max_scroll(visible_rows);
        assert_eq!(editor.markdown_preview.as_ref().unwrap().scroll, max_scroll);

        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
        );
        assert_eq!(editor.markdown_preview.as_ref().unwrap().scroll, 0);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn markdown_preview_footer_includes_position_and_jump_hint() {
        assert_eq!(
            Terminal::markdown_preview_footer(12, 42, 10),
            " j/k scroll • Ctrl-d/u page • g/G top/bottom • 13-22/42 • q close "
        );
        assert_eq!(
            Terminal::markdown_preview_footer(0, 1, 10),
            " j/k scroll • Ctrl-d/u page • g/G top/bottom • 1/1 • q close "
        );
    }

    #[test]
    fn mouse_capture_follows_editor_setting() {
        let mut editor = Editor::default();
        assert!(
            Terminal::should_capture_mouse(&editor),
            "capture is on by default (ADR 0001)"
        );

        editor.settings.editor.mouse = false;
        assert!(!Terminal::should_capture_mouse(&editor));
    }

    #[test]
    fn set_mouse_accepts_vim_string_forms() {
        let mut editor = Editor::default();
        for (option, value, expect) in [
            ("nomouse", None, false),
            ("mouse", None, true),
            ("mouse", Some(""), false), // vim reflex `:set mouse=` disables
            ("mouse", Some("a"), true),
            ("mouse", Some("nvi"), true),
        ] {
            let args = match value {
                Some(value) => format!("{option}={value}"),
                None => option.to_string(),
            };
            execute_command(&mut editor, Command::Set(args));
            assert_eq!(
                editor.settings.editor.mouse, expect,
                ":set {option}={value:?}"
            );
        }
    }

    #[test]
    fn markdown_preview_does_not_capture_mouse_while_overlay_is_open() {
        let tmp = unique_temp_dir("nevi_markdown_preview_mouse_capture");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let markdown_path = tmp.join("notes.md");
        std::fs::write(&markdown_path, "# Notes\n").expect("write markdown");

        let mut editor = Editor::default();
        // The preview alone must not force capture; disable the default-on
        // mouse setting so that is what this test observes.
        editor.settings.editor.mouse = false;
        editor.open_file(markdown_path).expect("open markdown");
        assert!(!Terminal::should_capture_mouse(&editor));

        editor.open_markdown_preview().expect("open preview");
        assert!(!Terminal::should_capture_mouse(&editor));

        editor.close_markdown_preview();
        assert!(!Terminal::should_capture_mouse(&editor));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn markdown_preview_skips_background_redraw_while_overlay_is_open() {
        let tmp = unique_temp_dir("nevi_markdown_preview_skip_background");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let markdown_path = tmp.join("notes.md");
        std::fs::write(&markdown_path, "# Notes\n").expect("write markdown");

        let mut editor = Editor::default();
        editor.open_file(markdown_path).expect("open markdown");
        assert!(!Terminal::should_skip_background(&editor));

        editor.open_markdown_preview().expect("open preview");
        assert!(Terminal::should_skip_background(&editor));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn partial_render_kind_allows_only_statusline_damage() {
        let mut editor = Editor::default();
        // A pathless untouched scratch would show the start screen, which
        // blocks partial rendering; name the buffer to opt out.
        editor.buffer_mut().path = Some(PathBuf::from("named.rs"));
        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_statusline();
        assert_eq!(
            Terminal::partial_render_kind(&editor),
            Some(PartialRenderKind::StatusLine)
        );
    }

    #[test]
    fn partial_render_kind_rejects_full_editor_or_overlay_damage() {
        let mut editor = Editor::default();
        assert_eq!(Terminal::partial_render_kind(&editor), None);

        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_editor_row(3);
        assert_eq!(Terminal::partial_render_kind(&editor), None);

        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_command_line();
        assert_eq!(Terminal::partial_render_kind(&editor), None);

        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_statusline();
        editor.render_damage.mark_command_line();
        assert_eq!(Terminal::partial_render_kind(&editor), None);

        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_statusline();
        editor.mode = Mode::Finder;
        assert_eq!(Terminal::partial_render_kind(&editor), None);

        editor.mode = Mode::Command;
        editor.command_line.popup_mode = CommandPopupMode::History;
        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_command_line();
        assert_eq!(Terminal::partial_render_kind(&editor), None);
    }

    #[test]
    fn partial_render_kind_rejects_statusline_damage_when_search_highlights_are_visible() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("# Nevi\n\nNevi editor\n");
        editor.enter_search_forward();
        editor.search.input = "Nevi".to_string();
        editor.update_incremental_search();
        assert!(
            !editor.search_matches.is_empty(),
            "test setup should produce visible search highlights"
        );

        editor.render_damage.clear_after_full_render();
        editor.set_lsp_status("LSP: ready");

        assert_eq!(Terminal::partial_render_kind(&editor), None);
    }

    #[test]
    fn partial_render_kind_rejects_editor_row_damage_when_labeled_jump_labels_are_visible() {
        let mut editor = Editor::default();
        editor.set_size(80, 12);
        editor.replace_buffer_content("alpha line\nbeta line\ngamma line\n");

        execute_command(&mut editor, Command::Jump);
        handle_key(&mut editor, key('l'));
        handle_key(&mut editor, key('i'));
        assert!(
            !editor.labeled_jump_labels_for_line(0).is_empty(),
            "test setup should produce visible labeled-jump labels"
        );

        editor.render_damage.clear_after_full_render();
        editor.render_damage.mark_editor_row(1);

        assert_eq!(Terminal::partial_render_kind(&editor), None);
    }

    #[test]
    fn partial_render_kind_rejects_statusline_damage_while_visual_selection_is_active() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("alpha beta\n");
        editor.enter_visual_mode();
        editor.cursor.col = 4;

        editor.render_damage.clear_after_full_render();
        editor.set_lsp_status("LSP: ready");

        assert_eq!(Terminal::partial_render_kind(&editor), None);
    }

    #[test]
    fn handled_key_events_mark_full_render_damage() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("one\ntwo\n");
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('j'));

        assert!(editor.render_damage.requires_full_render());

        editor.enter_visual_mode();
        editor.render_damage.clear_after_full_render();

        handle_key(&mut editor, key('l'));

        assert!(editor.render_damage.requires_full_render());
    }

    /// Wrapped layout for the popup anchor tests (#333): line 0 takes two
    /// rows at the 40-cell text width, so the cursor on line 1 sits on
    /// screen row 2 even though it is only one buffer line down.
    fn wrapped_popup_editor() -> Editor {
        let mut editor = Editor::default();
        editor.set_size(40, 12);
        editor.settings.editor.line_numbers = false;
        editor.settings.editor.sign_column = crate::config::SignColumn::No;
        editor.settings.editor.scroll_off = 0;
        editor.settings.editor.wrap = true;
        editor.settings.editor.wrap_width = 9999;
        editor.replace_buffer_content(&format!("{}\nsecond line\n", "a".repeat(70)));
        editor.cursor.line = 1;
        editor.cursor.col = 3;
        editor
    }

    fn first_row_containing(rendered: &str, needle: char) -> Option<usize> {
        (0..12).find(|&row| screen_row_text(rendered, row).contains(needle))
    }

    #[test]
    fn screen_cell_for_counts_wrapped_rows_and_continuation_offsets() {
        let mut editor = wrapped_popup_editor();
        assert_eq!(Terminal::cursor_screen_cell(&editor), (3, 2));
        // A position on line 0's second wrapped row: col 45 is 5 cells into row 1.
        assert_eq!(Terminal::screen_cell_for(&editor, 0, 45), (5, 1));
        // Same buffer, wrap off: plain line - viewport arithmetic again,
        // for the cursor and for an arbitrary position.
        editor.settings.editor.wrap = false;
        assert_eq!(Terminal::cursor_screen_cell(&editor), (3, 1));
        assert_eq!(Terminal::screen_cell_for(&editor, 0, 45), (45, 0));
        // Splits offset by the pane origin (rects are laid out by the render
        // loop, so refresh them here the way the mouse tests do).
        editor.settings.editor.wrap = true;
        editor.vsplit(None).expect("split");
        editor.update_pane_rects();
        // The new pane starts at (0, 0); put its cursor on line 1 col 3 too.
        editor.cursor.line = 1;
        editor.cursor.col = 3;
        let pane = editor.panes()[editor.active_pane_idx()].rect;
        assert!(pane.x > 0 && pane.width > 0);
        let line0_rows = super::calculate_wrap_segments(
            &"a".repeat(70),
            pane.width as usize,
            true,
            editor.get_effective_tab_width(),
        )
        .len() as u16;
        assert!(line0_rows >= 2);
        assert_eq!(
            Terminal::cursor_screen_cell(&editor),
            (pane.x + 3, pane.y + line0_rows)
        );
    }

    #[test]
    fn diagnostic_float_position_accounts_for_wrapped_rows_above_cursor() {
        let editor = wrapped_popup_editor();
        assert_eq!(final_cursor_cell(&render_editor_to_string(&editor)), (2, 3));

        let (popup_x, popup_y) = Terminal::diagnostic_float_position(&editor, 10, 3);

        assert_eq!(
            popup_y, 3,
            "one row below the cursor's screen row, not its buffer row"
        );
        assert_eq!(popup_x, 3);
    }

    #[test]
    fn completion_popup_sits_below_the_wrapped_cursor_row() {
        let mut editor = wrapped_popup_editor();
        editor.completion.active = true;
        editor.completion.items = vec![completion_item("second_thing")];
        editor.completion.filtered = vec![0];
        editor.completion.selected = 0;
        editor.completion.trigger_line = 1;
        editor.completion.trigger_col = 0;

        let rendered = render_editor_to_string(&editor);

        // Below-cursor placement leaves one row gap: cursor row 2, border row 4.
        assert_eq!(
            first_row_containing(&rendered, '╭'),
            Some(4),
            "popup top border; rows={:?}",
            (0..12)
                .map(|r| screen_row_text(&rendered, r))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn hover_popup_anchors_to_the_wrapped_cursor_row() {
        let mut editor = wrapped_popup_editor();
        editor.hover = crate::hover::Hover::for_editor(&editor, "doc");

        let rendered = render_editor_to_string(&editor);

        // Not enough room above a 3-row box at screen row 2, so it opens on row 3.
        assert_eq!(first_row_containing(&rendered, '╭'), Some(3));
    }

    #[test]
    fn diagnostic_float_position_uses_active_pane_cursor_origin() {
        let mut editor = Editor::default();
        editor.set_size(120, 40);
        editor.replace_buffer_content("fn main() {\n    missing();\n}\n");
        editor.hsplit(None).expect("split");
        editor.open_explorer();
        editor.cursor.line = 1;
        editor.cursor.col = 4;

        let active_pane = &editor.panes()[editor.active_pane_idx()];
        assert!(active_pane.rect.x > 0, "explorer should offset pane x");
        assert!(
            active_pane.rect.y > 0,
            "horizontal split should offset pane y"
        );

        let line_num_width = editor.buffer().len_lines().to_string().len().max(3) as u16;
        let (popup_x, popup_y) = Terminal::diagnostic_float_position(&editor, 24, 5);

        assert_eq!(popup_x, active_pane.rect.x + 2 + line_num_width + 1 + 4);
        assert_eq!(popup_y, active_pane.rect.y + 2);
    }

    #[test]
    fn normal_ctrl_w_equal_equalizes_windows() {
        let mut editor = Editor::default();
        editor.set_size(100, 20);
        editor.vsplit(None).expect("split");

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('='));

        assert_eq!(editor.panes().len(), 2);
        assert_eq!(editor.status_message.as_deref(), Some("Windows equalized"));
    }

    #[test]
    fn normal_ctrl_w_width_keys_resize_and_maximize_vertical_windows() {
        let mut editor = Editor::default();
        editor.set_size(100, 20);
        editor.vsplit(None).expect("split");

        assert_eq!(editor.active_pane_idx(), 1);
        assert_eq!(editor.panes()[0].rect.width, 50);
        assert_eq!(editor.panes()[1].rect.width, 50);

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('>'));

        assert_eq!(editor.panes()[0].rect.width, 45);
        assert_eq!(editor.panes()[1].rect.width, 55);
        assert_eq!(editor.status_message.as_deref(), Some("Window resized"));

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('<'));

        assert_eq!(editor.panes()[0].rect.width, 50);
        assert_eq!(editor.panes()[1].rect.width, 50);

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('|'));

        assert_eq!(editor.panes()[0].rect.width, 10);
        assert_eq!(editor.panes()[1].rect.width, 90);
        assert_eq!(editor.status_message.as_deref(), Some("Window maximized"));

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('='));

        assert_eq!(editor.panes()[0].rect.width, 50);
        assert_eq!(editor.panes()[1].rect.width, 50);
    }

    #[test]
    fn normal_ctrl_w_height_keys_resize_and_maximize_horizontal_windows() {
        let mut editor = Editor::default();
        // 21 text rows: 20 for the two windows and one for the separator.
        editor.set_size(100, 23);
        editor.hsplit(None).expect("split");

        assert_eq!(editor.active_pane_idx(), 1);
        assert_eq!(editor.panes()[0].rect.height, 10);
        assert_eq!(editor.panes()[1].rect.height, 10);

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('+'));

        assert_eq!(editor.panes()[0].rect.height, 5);
        assert_eq!(editor.panes()[1].rect.height, 15);
        assert_eq!(editor.status_message.as_deref(), Some("Window resized"));

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('-'));

        assert_eq!(editor.panes()[0].rect.height, 10);
        assert_eq!(editor.panes()[1].rect.height, 10);

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('_'));

        assert_eq!(editor.panes()[0].rect.height, 3);
        assert_eq!(editor.panes()[1].rect.height, 17);
        assert_eq!(editor.status_message.as_deref(), Some("Window maximized"));

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('='));

        assert_eq!(editor.panes()[0].rect.height, 10);
        assert_eq!(editor.panes()[1].rect.height, 10);
    }

    #[test]
    fn normal_ctrl_w_r_and_shift_r_rotate_windows() {
        let mut editor = Editor::default();
        editor.set_size(100, 20);
        editor.vsplit(None).expect("first split");
        editor.vsplit(None).expect("second split");

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('r'));

        assert_eq!(editor.status_message.as_deref(), Some("Windows rotated"));

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, shift_key('R'));

        assert_eq!(
            editor.status_message.as_deref(),
            Some("Windows rotated reverse")
        );
    }

    #[test]
    fn normal_ctrl_w_x_exchanges_window() {
        let mut editor = Editor::default();
        editor.set_size(100, 20);
        editor.vsplit(None).expect("first split");
        editor.vsplit(None).expect("second split");

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('x'));

        assert_eq!(editor.status_message.as_deref(), Some("Windows exchanged"));
    }

    #[test]
    fn normal_ctrl_w_c_closes_window_but_not_the_last_one() {
        let mut editor = Editor::default();
        editor.set_size(100, 20);
        editor.vsplit(None).expect("split");

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('c'));
        assert_eq!(editor.panes().len(), 1);
        assert!(!editor.should_quit);

        // Unlike `Ctrl-w q`, `:close` never quits (`:h E444`).
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('c'));
        assert_eq!(editor.panes().len(), 1);
        assert!(!editor.should_quit);
        assert_eq!(
            editor.status_message.as_deref(),
            Some("E444: Cannot close last window")
        );
    }

    #[test]
    fn normal_ctrl_w_p_goes_to_the_previously_used_window() {
        let mut editor = Editor::default();
        editor.set_size(120, 20);

        // A single window has no previous window.
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('p'));
        assert_eq!(editor.active_pane_idx(), 0);

        editor.vsplit(None).expect("first split");
        editor.vsplit(None).expect("second split");
        assert_eq!(editor.active_pane_idx(), 2);

        // The split left window 1, so `p` returns there, then back again.
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('p'));
        assert_eq!(editor.active_pane_idx(), 1);
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('p'));
        assert_eq!(editor.active_pane_idx(), 2);

        // The previous window follows the window, not its position.
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, shift_key('H'));
        assert_eq!(editor.active_pane_idx(), 0);
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('p'));
        assert_eq!(editor.active_pane_idx(), 2);

        // Closing the current window keeps the previous one, like Vim.
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('t'));
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('l'));
        assert_eq!(editor.active_pane_idx(), 1);
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('c'));
        assert_eq!(editor.active_pane_idx(), 1);
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('p'));
        assert_eq!(editor.active_pane_idx(), 0);

        // A closed previous window cannot be returned to.
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('o'));
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('p'));
        assert_eq!(editor.panes().len(), 1);
        assert_eq!(editor.active_pane_idx(), 0);
    }

    fn editor_with_three_diagnostics(name: &str) -> (Editor, std::path::PathBuf) {
        let root = unique_temp_dir(name);
        std::fs::create_dir_all(&root).expect("create temp dir");
        let path = root.join("diagnostics.rs");
        std::fs::write(&path, "one two\nthree four\nfive six\nseven\n").expect("write fixture");

        let mut editor = Editor::default();
        editor.set_size(120, 30);
        editor.open_file(path.clone()).expect("open fixture");
        // Out of position order on purpose: first and last go by position.
        editor.set_diagnostics(
            crate::lsp::path_to_uri(&path),
            vec![
                diagnostic(1, 6, 10, DiagnosticSeverity::Warning),
                diagnostic(2, 5, 8, DiagnosticSeverity::Hint),
                diagnostic(0, 4, 7, DiagnosticSeverity::Error),
            ],
        );
        (editor, root)
    }

    #[test]
    fn bracket_capital_d_jumps_to_first_and_last_diagnostic() {
        let (mut editor, root) = editor_with_three_diagnostics("nevi_bracket_capital_d");
        editor.cursor.line = 1;
        editor.cursor.col = 2;

        handle_key(&mut editor, key(']'));
        handle_key(&mut editor, shift_key('D'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 5), "]D");
        assert_eq!(editor.status_message.as_deref(), Some("Hint: diagnostic"));

        handle_key(&mut editor, key('['));
        handle_key(&mut editor, shift_key('D'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 4), "[D");
        assert_eq!(editor.status_message.as_deref(), Some("Error: diagnostic"));

        // A count is ignored, as in Neovim.
        handle_key(&mut editor, key('2'));
        handle_key(&mut editor, key(']'));
        handle_key(&mut editor, shift_key('D'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 5), "2]D");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bracket_capital_d_does_not_move_back_past_the_cursor() {
        let (mut editor, root) = editor_with_three_diagnostics("nevi_bracket_capital_d_no_wrap");

        // On the last diagnostic, after it on the same line, and on a later
        // line, `]D` stays put, as in Neovim.
        for (line, col) in [(2, 5), (2, 7), (3, 0)] {
            editor.cursor.line = line;
            editor.cursor.col = col;
            editor.clear_status();
            handle_key(&mut editor, key(']'));
            handle_key(&mut editor, shift_key('D'));
            assert_eq!(
                (editor.cursor.line, editor.cursor.col),
                (line, col),
                "]D from {line}:{col}"
            );
            assert_eq!(
                editor.status_message.as_deref(),
                Some("No more valid diagnostics to move to")
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bracket_capital_d_does_not_move_forward_past_the_cursor() {
        let (mut editor, root) =
            editor_with_three_diagnostics("nevi_bracket_capital_d_no_wrap_back");

        // On the first diagnostic and before it, `[D` stays put, as in Neovim.
        for (line, col) in [(0, 4), (0, 2), (0, 0)] {
            editor.cursor.line = line;
            editor.cursor.col = col;
            editor.clear_status();
            handle_key(&mut editor, key('['));
            handle_key(&mut editor, shift_key('D'));
            assert_eq!(
                (editor.cursor.line, editor.cursor.col),
                (line, col),
                "[D from {line}:{col}"
            );
            assert_eq!(
                editor.status_message.as_deref(),
                Some("No more valid diagnostics to move to")
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bracket_capital_d_without_diagnostics_reports_like_bracket_d() {
        let mut editor = Editor::default();
        editor.set_size(120, 30);
        editor.replace_buffer_content("alpha\nbeta\n");
        editor.cursor.line = 1;

        for bracket in ['[', ']'] {
            editor.clear_status();
            handle_key(&mut editor, key(bracket));
            handle_key(&mut editor, shift_key('D'));
            assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
            assert_eq!(editor.status_message.as_deref(), Some("No diagnostics"));
        }
    }

    #[test]
    fn normal_ctrl_w_d_opens_the_diagnostic_float() {
        let (mut editor, root) = editor_with_three_diagnostics("nevi_ctrl_w_d");

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('d'));
        assert!(editor.show_diagnostic_float, "Ctrl+w d");
        assert!(render_diagnostic_float_to_string(&editor).contains("diagnostic"));

        editor.show_diagnostic_float = false;
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, ctrl_key('d'));
        assert!(editor.show_diagnostic_float, "Ctrl+w Ctrl+d");

        // A line without diagnostics keeps the float closed, like `gl`.
        editor.show_diagnostic_float = false;
        editor.cursor.line = 3;
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('d'));
        assert!(!editor.show_diagnostic_float);
        assert_eq!(
            editor.status_message.as_deref(),
            Some("No diagnostics on this line")
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn normal_ctrl_w_n_opens_an_empty_buffer_in_a_new_window() {
        let mut editor = Editor::default();
        editor.set_size(100, 22);
        editor.replace_buffer_content("alpha\n");

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('n'));

        assert_eq!(editor.panes().len(), 2);
        assert_eq!(editor.buffer_count(), 2);
        assert_ne!(editor.current_buffer_index(), 0);
        assert!(editor.buffer().is_empty());
        assert!(editor.buffer().path.is_none());
        // The other window still shows the first buffer.
        assert_eq!(editor.panes()[0].buffer_idx, 0);
        assert!(editor.panes()[1].rect.y > editor.panes()[0].rect.y);
    }

    #[test]
    fn normal_ctrl_w_t_and_b_go_to_the_first_and_last_window() {
        let mut editor = Editor::default();
        editor.set_size(120, 20);
        editor.vsplit(None).expect("first split");
        editor.vsplit(None).expect("second split");

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('t'));
        assert_eq!(editor.active_pane_idx(), 0);
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('b'));
        assert_eq!(editor.active_pane_idx(), 2);
        // `t` counts as a window change for `Ctrl-w p`.
        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, key('p'));
        assert_eq!(editor.active_pane_idx(), 0);
    }

    #[test]
    fn normal_keymaps_do_not_intercept_pending_window_commands() {
        let mut settings = Settings::default();
        settings.keymap.normal.push(KeymapEntry {
            from: "H".to_string(),
            to: "^".to_string(),
        });
        settings.keymap.normal.push(KeymapEntry {
            from: "L".to_string(),
            to: "$".to_string(),
        });
        let mut editor = Editor::new(settings);
        editor.set_size(100, 20);
        editor.vsplit(None).expect("first split");
        editor.vsplit(None).expect("second split");

        assert_eq!(editor.active_pane_idx(), 2);

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, shift_key('H'));

        assert_eq!(editor.active_pane_idx(), 0);
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Window moved far left")
        );

        handle_key(&mut editor, ctrl_key('w'));
        handle_key(&mut editor, shift_key('L'));

        assert_eq!(editor.active_pane_idx(), 2);
        assert_eq!(
            editor.status_message.as_deref(),
            Some("Window moved far right")
        );
    }

    #[test]
    fn diagnostic_float_position_tracks_cursor_column_inside_right_split() {
        let mut editor = Editor::default();
        editor.set_size(160, 40);
        editor.replace_buffer_content("const value = getMergedRepos();\n");
        editor.open_explorer();
        editor.vsplit(None).expect("split");
        editor.mode = Mode::Normal;
        editor.cursor.line = 0;
        editor.cursor.col = 14;

        let active_pane = &editor.panes()[editor.active_pane_idx()];
        assert!(active_pane.rect.x > editor.explorer.width);

        let line_num_width = editor.buffer().len_lines().to_string().len().max(3) as u16;
        let text_area_x = active_pane.rect.x + 2 + line_num_width + 1;
        let (popup_x, _) = Terminal::diagnostic_float_position(&editor, 24, 5);

        assert_eq!(popup_x, text_area_x + 14);
    }

    #[test]
    fn diagnostic_float_width_fits_active_pane_text_area() {
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.replace_buffer_content("fn main() {\n    let bodyStream = ;\n}\n");
        editor.vsplit(None).expect("split");
        editor.cursor.line = 1;

        let active_pane = &editor.panes()[editor.active_pane_idx()];
        let line_num_width = editor.buffer().len_lines().to_string().len().max(3) as u16;
        let text_area_x = active_pane.rect.x + 2 + line_num_width + 1;

        let popup_width = Terminal::diagnostic_float_width(&editor, 80);

        assert!(popup_width >= 4);
        assert!(text_area_x + popup_width <= active_pane.rect.x + active_pane.rect.width);
    }

    #[test]
    fn diagnostic_float_position_does_not_shift_before_active_pane_for_wide_messages() {
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.replace_buffer_content("fn main() {\n    let bodyStream = ;\n}\n");
        editor.vsplit(None).expect("split");
        editor.cursor.line = 1;

        let active_pane = &editor.panes()[editor.active_pane_idx()];
        let line_num_width = editor.buffer().len_lines().to_string().len().max(3) as u16;
        let text_area_x = active_pane.rect.x + 2 + line_num_width + 1;
        let (popup_x, _) = Terminal::diagnostic_float_position(&editor, 41, 5);

        assert_eq!(popup_x, text_area_x);
    }

    #[test]
    fn quit_last_pane_refuses_when_hidden_buffer_is_dirty() {
        let tmp = unique_temp_dir("nevi_quit_dirty_hidden");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let dirty = tmp.join("dirty.rs");
        let clean = tmp.join("clean.rs");
        std::fs::write(&dirty, "fn dirty() {}\n").expect("write dirty");
        std::fs::write(&clean, "fn clean() {}\n").expect("write clean");

        let mut editor = Editor::default();
        editor.open_file(dirty).expect("open dirty");
        editor.buffer_mut().insert_char(0, 0, 'x');
        editor.open_file(clean).expect("open clean");

        execute_command(&mut editor, Command::Quit);

        assert!(!editor.should_quit);
        assert!(
            editor
                .status_message
                .as_deref()
                .unwrap_or_default()
                .contains("No write since last change")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // Vim's last-window rule: :q!, :wq, :x and ZZ may abandon the current
    // buffer, but exiting needs every buffer accounted for. Another buffer
    // with unsaved changes is shown instead of exiting. Only :qa! discards
    // everything.
    fn two_files_with_a_hidden_edit(
        prefix: &str,
    ) -> (std::path::PathBuf, std::path::PathBuf, Editor) {
        let tmp = unique_temp_dir(prefix);
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let hidden = tmp.join("hidden.txt");
        let current = tmp.join("current.txt");
        std::fs::write(&hidden, "hidden\n").expect("write hidden");
        std::fs::write(&current, "current\n").expect("write current");

        let mut editor = Editor::default();
        editor.open_file(hidden.clone()).expect("open hidden");
        editor.buffer_mut().insert_char(0, 0, 'x');
        editor.open_file(current.clone()).expect("open current");
        (hidden, current, editor)
    }

    #[test]
    fn force_quit_on_last_pane_shows_the_other_modified_buffer_instead_of_exiting() {
        let (hidden, current, mut editor) = two_files_with_a_hidden_edit("nevi_force_quit_hidden");
        editor.buffer_mut().insert_char(0, 0, 'y');

        execute_command(&mut editor, Command::ForceQuit);

        assert!(!editor.should_quit);
        assert_eq!(editor.buffer().path.as_ref(), Some(&hidden));
        assert_eq!(editor.buffer().content(), "xhidden\n");
        // The current buffer's edit was discarded, as :q! asks.
        assert_eq!(editor.buffer_count(), 1);
        assert_eq!(
            std::fs::read_to_string(&current).expect("read current"),
            "current\n"
        );
        assert!(
            editor
                .status_message
                .as_deref()
                .unwrap_or_default()
                .contains("No write since last change for buffer \"hidden.txt\"")
        );

        let _ = std::fs::remove_dir_all(hidden.parent().expect("tmp dir"));
    }

    #[test]
    fn write_quit_on_last_pane_saves_then_shows_the_other_modified_buffer() {
        let (hidden, current, mut editor) = two_files_with_a_hidden_edit("nevi_write_quit_hidden");
        editor.buffer_mut().insert_char(0, 0, 'y');

        execute_command(&mut editor, Command::WriteQuit);

        assert!(!editor.should_quit);
        assert_eq!(
            std::fs::read_to_string(&current).expect("read current"),
            "ycurrent\n"
        );
        assert_eq!(editor.buffer().path.as_ref(), Some(&hidden));
        assert!(
            editor
                .status_message
                .as_deref()
                .unwrap_or_default()
                .contains("No write since last change for buffer")
        );

        let _ = std::fs::remove_dir_all(hidden.parent().expect("tmp dir"));
    }

    #[test]
    fn zz_on_last_pane_shows_the_other_modified_buffer() {
        let (hidden, _current, mut editor) = two_files_with_a_hidden_edit("nevi_zz_hidden");

        handle_key(&mut editor, shift_key('Z'));
        handle_key(&mut editor, shift_key('Z'));

        assert!(!editor.should_quit);
        assert_eq!(editor.buffer().path.as_ref(), Some(&hidden));

        let _ = std::fs::remove_dir_all(hidden.parent().expect("tmp dir"));
    }

    #[test]
    fn force_quit_exits_when_no_other_buffer_is_modified() {
        let tmp = unique_temp_dir("nevi_force_quit_clean_others");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        std::fs::write(&first, "first\n").expect("write first");
        std::fs::write(&second, "second\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first).expect("open first");
        editor.open_file(second).expect("open second");
        editor.buffer_mut().insert_char(0, 0, 'y');

        execute_command(&mut editor, Command::ForceQuit);

        assert!(editor.should_quit);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn write_quit_in_a_split_closes_only_the_pane() {
        let tmp = unique_temp_dir("nevi_write_quit_split");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("note.txt");
        std::fs::write(&path, "note\n").expect("write note");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open note");
        editor.vsplit(None).expect("split");
        editor.buffer_mut().insert_char(0, 0, 'y');

        execute_command(&mut editor, Command::WriteQuit);

        assert!(!editor.should_quit);
        assert_eq!(editor.panes().len(), 1);
        assert_eq!(
            std::fs::read_to_string(&path).expect("read note"),
            "ynote\n"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn buffer_delete_closes_clean_buffer_and_refuses_dirty_buffer_without_force() {
        let tmp = unique_temp_dir("nevi_buffer_delete");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let dirty = tmp.join("dirty.rs");
        let clean = tmp.join("clean.rs");
        std::fs::write(&dirty, "fn dirty() {}\n").expect("write dirty");
        std::fs::write(&clean, "fn clean() {}\n").expect("write clean");

        let mut editor = Editor::default();
        editor.open_file(dirty.clone()).expect("open dirty");
        editor.buffer_mut().insert_char(0, 0, 'x');
        editor.open_file(clean.clone()).expect("open clean");
        assert_eq!(editor.buffer_count(), 2);

        execute_command(&mut editor, Command::BufferDelete(false));

        assert_eq!(editor.buffer_count(), 1);
        assert_eq!(editor.buffer().path.as_ref(), Some(&dirty));

        execute_command(&mut editor, Command::BufferDelete(false));

        assert_eq!(editor.buffer_count(), 1);
        assert_eq!(editor.buffer().path.as_ref(), Some(&dirty));
        assert!(
            editor
                .status_message
                .as_deref()
                .unwrap_or_default()
                .contains("No write since last change")
        );

        execute_command(&mut editor, Command::BufferDelete(true));

        assert_eq!(editor.buffer_count(), 1);
        assert!(editor.buffer().path.is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn active_completion_prefix_changes_request_lsp_refresh() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("us\n");
        editor.mode = Mode::Insert;
        editor.cursor.line = 0;
        editor.cursor.col = 2;
        editor.show_completions(vec![completion_item("useEffect")], 0, 0, false);
        editor.update_completion_filter("us");
        editor.needs_completion_refresh = false;

        handle_insert_mode(&mut editor, key('E'));

        assert_eq!(editor.buffer().content(), "usE\n");
        assert_eq!(editor.completion.filter_text, "usE");
        assert!(editor.needs_completion_refresh);
    }

    #[test]
    fn insert_ctrl_t_indents_current_line_and_keeps_insert_position() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("  alpha\nbeta\n");
        editor.mode = Mode::Insert;
        editor.cursor.line = 0;
        editor.cursor.col = 7;

        handle_insert_mode(&mut editor, ctrl_key('t'));

        assert_eq!(editor.buffer().content(), "      alpha\nbeta\n");
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 11));
    }

    #[test]
    fn insert_ctrl_d_dedents_current_line_and_keeps_insert_position() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("      alpha\nbeta\n");
        editor.mode = Mode::Insert;
        editor.cursor.line = 0;
        editor.cursor.col = 11;

        handle_insert_mode(&mut editor, ctrl_key('d'));

        assert_eq!(editor.buffer().content(), "  alpha\nbeta\n");
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 7));
    }

    #[test]
    fn finder_preview_match_ranges_are_literal_case_insensitive() {
        assert_eq!(
            finder_preview_match_ranges("main Main remain", "MAIN", 80),
            vec![(0, 4), (5, 9), (12, 16)]
        );
    }

    #[test]
    fn finder_preview_match_ranges_skip_overlapping_matches() {
        assert_eq!(
            finder_preview_match_ranges("aaaa", "aa", 80),
            vec![(0, 2), (2, 4)]
        );
    }

    #[test]
    fn finder_preview_match_ranges_only_search_the_visible_part() {
        let line = format!("xx needle{}needle", "x".repeat(3_000_000));
        // A match the right edge cuts still counts, one past the edge doesn't.
        assert_eq!(
            finder_preview_match_ranges(&line, "NEEDLE", 5),
            vec![(3, 9)]
        );
        assert_eq!(
            finder_preview_match_ranges(&line, "needle", 3),
            Vec::<(usize, usize)>::new()
        );
        // A query longer than the visible part still highlights to the edge.
        assert_eq!(
            finder_preview_match_ranges(&line, "xx needlexxx", 4),
            vec![(0, 12)]
        );
    }

    #[test]
    fn finder_insert_mode_navigation_escape_and_close_keys_follow_documented_behavior() {
        let mut editor = Editor::default();
        editor.finder.open_buffers(vec![
            (0, "alpha.rs".to_string(), PathBuf::from("alpha.rs")),
            (1, "beta.rs".to_string(), PathBuf::from("beta.rs")),
            (2, "gamma.rs".to_string(), PathBuf::from("gamma.rs")),
        ]);
        editor.mode = Mode::Finder;

        handle_key(&mut editor, ctrl_key('k'));
        assert_eq!(editor.finder.selected, 1);
        handle_key(&mut editor, ctrl_key('j'));
        assert_eq!(editor.finder.selected, 0);

        handle_key(&mut editor, ctrl_key('n'));
        assert_eq!(editor.finder.selected, 0);
        handle_key(&mut editor, ctrl_key('p'));
        assert_eq!(editor.finder.selected, 1);

        handle_key(&mut editor, key('b'));
        assert_eq!(editor.finder.query, "b");
        assert_eq!(editor.finder.cursor, 1);
        assert_eq!(editor.finder.selected, 0);
        assert_eq!(
            editor
                .finder
                .selected_item()
                .map(|item| item.display.as_str()),
            Some("2: beta.rs")
        );

        handle_key(&mut editor, esc_key());
        assert!(editor.finder.is_normal_mode());
        assert_eq!(editor.mode, Mode::Finder);

        handle_key(&mut editor, ctrl_key('c'));
        assert_eq!(editor.mode, Mode::Normal);
    }

    #[test]
    fn finder_normal_mode_navigation_preview_and_insert_keys_follow_documented_behavior() {
        let mut editor = Editor::default();
        editor.finder.open_buffers(vec![
            (0, "alpha.rs".to_string(), PathBuf::from("alpha.rs")),
            (1, "beta.rs".to_string(), PathBuf::from("beta.rs")),
            (2, "gamma.rs".to_string(), PathBuf::from("gamma.rs")),
        ]);
        editor.mode = Mode::Finder;
        editor.finder.enter_normal_mode();

        handle_key(&mut editor, shift_key('G'));
        assert_eq!(editor.finder.selected, 2);
        handle_key(&mut editor, key('j'));
        assert_eq!(editor.finder.selected, 1);
        handle_key(&mut editor, key('k'));
        assert_eq!(editor.finder.selected, 2);
        handle_key(&mut editor, key('g'));
        assert_eq!(editor.finder.selected, 0);

        assert!(!editor.finder.preview_enabled);
        handle_key(&mut editor, key('p'));
        assert!(editor.finder.preview_enabled);

        handle_key(&mut editor, key('i'));
        assert!(!editor.finder.is_normal_mode());

        handle_key(&mut editor, esc_key());
        assert!(editor.finder.is_normal_mode());
        handle_key(&mut editor, esc_key());
        assert_eq!(editor.mode, Mode::Normal);
    }

    #[test]
    fn finder_preview_ctrl_d_and_ctrl_u_scroll_preview_without_changing_query_or_selection() {
        let mut editor = Editor::default();
        editor.set_size(100, 30);
        editor.finder.open_harpoon(vec![PathBuf::from("alpha.rs")]);
        editor.mode = Mode::Finder;
        editor.finder.preview_enabled = true;
        editor
            .finder
            .set_preview_content(PathBuf::from("alpha.rs"), numbered_lines(40));

        handle_key(&mut editor, ctrl_key('d'));

        assert_eq!(editor.finder.preview_scroll, 8);
        assert_eq!(editor.finder.query, "");
        assert_eq!(editor.finder.selected, 0);

        handle_key(&mut editor, ctrl_key('u'));

        assert_eq!(editor.finder.preview_scroll, 0);
        assert_eq!(editor.finder.query, "");
        assert_eq!(editor.finder.selected, 0);
    }

    #[test]
    fn finder_enter_opens_selected_buffer_item() {
        let tmp = unique_temp_dir("nevi_finder_buffer_select");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.rs");
        let second = tmp.join("second.rs");
        std::fs::write(&first, "fn first() {}\n").expect("write first");
        std::fs::write(&second, "fn second() {}\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first).expect("open first");
        editor.open_file(second).expect("open second");
        assert_eq!(editor.current_buffer_index(), 1);

        editor.open_finder_buffers();
        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.current_buffer_index(), 0);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn finder_enter_jumps_to_selected_buffer_line() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("alpha\nneedle here\nomega\n");
        editor.open_finder_buffer_lines();

        for ch in "needle".chars() {
            editor.finder.insert_char(ch);
        }
        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
    }

    #[test]
    fn git_changes_enter_opens_existing_file() {
        let tmp = unique_temp_dir("nevi_git_changes_enter_open");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("changed.rs");
        std::fs::write(&path, "fn changed() {}\n").expect("write file");

        let mut editor = Editor::default();
        editor.finder.open_git_changes(vec![
            crate::finder::FinderItem::new("M changed.rs".to_string(), path.clone())
                .with_git_status(crate::git::GitFileStatus::Modified),
        ]);
        editor.mode = Mode::Finder;

        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.buffer().path.as_ref(), Some(&path));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn git_changes_enter_refuses_deleted_file() {
        let tmp = unique_temp_dir("nevi_git_changes_enter_deleted");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("deleted.rs");

        let mut editor = Editor::default();
        editor.finder.open_git_changes(vec![
            crate::finder::FinderItem::new("D deleted.rs".to_string(), path)
                .with_git_status(crate::git::GitFileStatus::Deleted),
        ]);
        editor.mode = Mode::Finder;

        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.status_message.as_deref(), Some("File was deleted"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normal_gf_opens_file_under_cursor_relative_to_current_file() {
        let tmp = unique_temp_dir("nevi_gf_file_under_cursor");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let current = tmp.join("current.txt");
        let target = tmp.join("target.txt");
        std::fs::write(&current, "open target.txt now\n").expect("write current");
        std::fs::write(&target, "target file\n").expect("write target");

        let mut editor = Editor::default();
        editor.open_file(current.clone()).expect("open current");
        editor.cursor.line = 0;
        editor.cursor.col = 7;

        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('f'));

        assert_eq!(editor.buffer().path.as_ref(), Some(&target));
        assert_eq!(editor.buffer().content(), "target file\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normal_gx_reports_missing_url_under_cursor() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("not a url\n");
        editor.cursor.line = 0;
        editor.cursor.col = 2;

        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('x'));

        assert_eq!(
            editor.status_message.as_deref(),
            Some("No URL under cursor")
        );
    }

    #[test]
    fn normal_g_shift_d_sets_goto_declaration_lsp_action() {
        let mut editor = Editor::default();

        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, shift_key('D'));

        assert_eq!(
            format!("{:?}", editor.pending_lsp_action),
            "Some(GotoDeclaration)"
        );
    }

    #[test]
    fn normal_g_shift_i_sets_goto_implementation_lsp_action() {
        let mut editor = Editor::default();

        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, shift_key('I'));

        assert_eq!(
            format!("{:?}", editor.pending_lsp_action),
            "Some(GotoImplementation)"
        );
    }

    #[test]
    fn normal_apostrophe_apostrophe_jumps_to_previous_jump_line_first_non_blank() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("current\n  previous spot\n");
        editor.cursor.line = 0;
        editor.cursor.col = 3;
        editor.previous_jump_position = Some((None, 1, 11));

        handle_key(&mut editor, key('\''));
        handle_key(&mut editor, key('\''));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 2));
    }

    #[test]
    fn normal_backtick_backtick_jumps_to_previous_jump_exact_position() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("current\n  previous spot\n");
        editor.cursor.line = 0;
        editor.cursor.col = 3;
        editor.previous_jump_position = Some((None, 1, 11));

        handle_key(&mut editor, key('`'));
        handle_key(&mut editor, key('`'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 11));
    }

    #[test]
    fn normal_apostrophe_dot_jumps_to_last_change_line_first_non_blank() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("current\n  changed spot\n");
        editor.cursor.line = 0;
        editor.cursor.col = 3;
        editor.change_list.record(1, 10);

        handle_key(&mut editor, key('\''));
        handle_key(&mut editor, key('.'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 2));
    }

    #[test]
    fn normal_backtick_dot_jumps_to_last_change_exact_position() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("current\n  changed spot\n");
        editor.cursor.line = 0;
        editor.cursor.col = 3;
        editor.change_list.record(1, 10);

        handle_key(&mut editor, key('`'));
        handle_key(&mut editor, key('.'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 10));
    }

    #[test]
    fn normal_apostrophe_caret_jumps_to_last_insert_line_first_non_blank() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("current\n  insert spot\n");
        editor.cursor.line = 0;
        editor.cursor.col = 3;
        editor.last_insert_position = Some((1, 10));

        handle_key(&mut editor, key('\''));
        handle_key(&mut editor, key('^'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 2));
    }

    #[test]
    fn normal_backtick_caret_jumps_to_last_insert_exact_position() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("current\n  insert spot\n");
        editor.cursor.line = 0;
        editor.cursor.col = 3;
        editor.last_insert_position = Some((1, 10));

        handle_key(&mut editor, key('`'));
        handle_key(&mut editor, key('^'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 10));
    }

    #[test]
    fn harpoon_finder_delete_and_reorder_keys_follow_documented_behavior() {
        let mut editor = Editor::default();
        let one = PathBuf::from("/tmp/one.rs");
        let two = PathBuf::from("/tmp/two.rs");
        let three = PathBuf::from("/tmp/three.rs");
        editor.harpoon.add_file(&one);
        editor.harpoon.add_file(&two);
        editor.harpoon.add_file(&three);

        editor.open_finder_harpoon();
        editor.finder.selected = 1;
        handle_key(&mut editor, shift_key('K'));
        assert_eq!(
            editor.harpoon.files(),
            [two.clone(), one.clone(), three.clone()]
        );
        assert_eq!(editor.finder.selected, 0);

        handle_key(&mut editor, shift_key('J'));
        assert_eq!(
            editor.harpoon.files(),
            [one.clone(), two.clone(), three.clone()]
        );
        assert_eq!(editor.finder.selected, 1);

        handle_key(&mut editor, key('d'));
        assert_eq!(editor.harpoon.files(), [one, three]);
        assert_eq!(editor.mode, Mode::Finder);
    }

    #[test]
    fn normal_tilde_toggles_counted_chars() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("aBcD\n");

        handle_key(&mut editor, key('3'));
        handle_key(&mut editor, shift_key('~'));

        assert_eq!(editor.buffer().content(), "AbCD\n");
    }

    #[test]
    fn normal_counted_x_deletes_multiple_chars() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abcd\n");

        handle_key(&mut editor, key('3'));
        handle_key(&mut editor, key('x'));

        assert_eq!(editor.buffer().content(), "d\n");
    }

    #[test]
    fn normal_plus_minus_move_to_first_non_blank_on_target_line() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("zero\n    one\n  two\nthree\n");
        editor.cursor.line = 0;
        editor.cursor.col = 2;

        handle_key(&mut editor, key('+'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));

        handle_key(&mut editor, key('+'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 2));

        handle_key(&mut editor, key('-'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));

        let mut counted = Editor::default();
        counted.replace_buffer_content("zero\n    one\n  two\nthree\n");
        counted.cursor.line = 0;
        counted.cursor.col = 2;

        handle_key(&mut counted, key('2'));
        handle_key(&mut counted, key('+'));

        assert_eq!((counted.cursor.line, counted.cursor.col), (2, 2));
    }

    #[test]
    fn normal_enter_moves_to_first_non_blank_on_next_line() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("zero\n    one\n  two\nthree\n");
        editor.cursor.line = 0;
        editor.cursor.col = 2;

        handle_key(&mut editor, enter_key());

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));

        handle_key(&mut editor, key('2'));
        handle_key(&mut editor, enter_key());

        assert_eq!((editor.cursor.line, editor.cursor.col), (3, 0));
    }

    #[test]
    fn normal_delete_enter_deletes_through_next_line() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("zero\n    one\n  two\nthree\n");
        editor.cursor.line = 0;
        editor.cursor.col = 2;

        handle_key(&mut editor, key('d'));
        handle_key(&mut editor, enter_key());

        assert_eq!(editor.buffer().content(), "  two\nthree\n");
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 2));
    }

    #[test]
    fn normal_gj_gk_move_by_wrapped_display_lines() {
        let mut editor = Editor::default();
        editor.set_size(40, 12);
        editor.settings.editor.wrap = true;
        editor.settings.editor.wrap_width = 5;
        editor.settings.editor.line_numbers = false;
        editor.replace_buffer_content("abcdefghij\nklmno\n");
        editor.cursor.line = 0;
        editor.cursor.col = 1;

        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('j'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 6));

        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('j'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 1));

        handle_key(&mut editor, key('2'));
        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('k'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 1));
    }

    #[test]
    fn normal_g0_g_dollar_g_caret_target_current_wrapped_row() {
        let mut editor = Editor::default();
        editor.set_size(40, 12);
        editor.settings.editor.wrap = true;
        editor.settings.editor.wrap_width = 5;
        editor.settings.editor.line_numbers = false;
        editor.replace_buffer_content("  abcdefghij\n");
        editor.cursor.line = 0;

        editor.cursor.col = 6;
        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('0'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 5));

        editor.cursor.col = 6;
        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('$'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 7));

        editor.cursor.col = 6;
        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('^'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 5));
    }

    #[test]
    fn normal_equal_equal_auto_indents_current_line() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("fn main() {\nprintln!(\"hi\");\n}\n");
        editor.cursor.line = 1;

        handle_key(&mut editor, key('='));
        handle_key(&mut editor, key('='));

        assert_eq!(
            editor.buffer().content(),
            "fn main() {\n    println!(\"hi\");\n}\n"
        );
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));
    }

    #[test]
    fn normal_equal_motion_auto_indents_motion_line_range() {
        let mut editor = Editor::default();
        editor.replace_buffer_content(
            "fn main() {\nprintln!(\"hi\");\nif true {\nprintln!(\"nested\");\n}\n}\n",
        );
        editor.cursor.line = 1;

        handle_key(&mut editor, key('='));
        handle_key(&mut editor, key('j'));

        assert_eq!(
            editor.buffer().content(),
            "fn main() {\n    println!(\"hi\");\n    if true {\nprintln!(\"nested\");\n}\n}\n"
        );
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));
    }

    #[test]
    fn normal_gn_selects_next_search_match() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("alpha target beta\ntarget gamma\n");
        editor.search.last_pattern = Some("target".to_string());
        editor.cursor.line = 0;
        editor.cursor.col = 0;

        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('n'));

        assert_eq!(editor.mode, Mode::Visual);
        assert_eq!(editor.get_visual_range(), (0, 6, 0, 11));

        handle_key(&mut editor, key('y'));

        assert_eq!(
            editor.registers.get(None),
            Some(&RegisterContent::Chars("target".to_string()))
        );
    }

    /// x and X honor a register. The oracle checks this against nvim, but
    /// only when nvim is available; this keeps it in the normal suite.
    #[test]
    fn x_and_shift_x_write_the_named_register_only() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abcd\n");
        editor
            .registers
            .yank(None, RegisterContent::Chars("kept".to_string()));

        for ch in ['"', '_', 'x'] {
            handle_key(&mut editor, key(ch));
        }
        assert_eq!(editor.buffer().line(0).unwrap().to_string(), "bcd\n");
        assert_eq!(
            editor.registers.get(None),
            Some(&RegisterContent::Chars("kept".to_string())),
            "\"_x leaves the unnamed register alone"
        );

        for ch in ['"', 'a', 'x', '$', '"', 'A'] {
            handle_key(&mut editor, key(ch));
        }
        handle_key(&mut editor, shift_key('X'));
        assert_eq!(editor.buffer().line(0).unwrap().to_string(), "d\n");
        assert_eq!(
            editor.registers.get(Some('a')),
            Some(&RegisterContent::Chars("bc".to_string())),
            "\"ax fills a and \"AX appends to it"
        );
        assert_eq!(
            editor.registers.get(Some('0')),
            Some(&RegisterContent::Chars("kept".to_string())),
            "deletes leave \"0 alone"
        );
    }

    #[test]
    fn normal_g_shift_n_selects_previous_search_match() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("target alpha\nmiddle\ngamma target\n");
        editor.search.last_pattern = Some("target".to_string());
        editor.cursor.line = 1;
        editor.cursor.col = 0;

        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, shift_key('N'));

        assert_eq!(editor.mode, Mode::Visual);
        assert_eq!(editor.get_visual_range(), (0, 0, 0, 5));

        handle_key(&mut editor, key('y'));

        assert_eq!(
            editor.registers.get(None),
            Some(&RegisterContent::Chars("target".to_string()))
        );
    }

    #[test]
    fn normal_paren_motions_move_between_sentence_starts() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("First sentence. Second sentence! Third sentence?\n");
        editor.cursor.line = 0;
        editor.cursor.col = 3;

        handle_key(&mut editor, key(')'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 16));

        handle_key(&mut editor, key(')'));

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 33));

        handle_key(&mut editor, key('('));

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 16));

        handle_key(&mut editor, key('('));

        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));

        let mut counted = Editor::default();
        counted.replace_buffer_content("First sentence. Second sentence! Third sentence?\n");

        handle_key(&mut counted, key('2'));
        handle_key(&mut counted, key(')'));

        assert_eq!((counted.cursor.line, counted.cursor.col), (0, 33));
    }

    #[test]
    fn normal_shift_c_keeps_insert_point_at_deleted_range_start() {
        let mut editor = Editor::default();
        let prefix = "EXPO_PUBLIC_API_URL=";
        editor.replace_buffer_content(&format!("{prefix}https://example.test\n"));
        editor.cursor.col = prefix.chars().count();

        handle_key(&mut editor, shift_key('C'));

        assert_eq!(editor.buffer().content(), format!("{prefix}\n"));
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!(editor.cursor.col, prefix.chars().count());

        handle_key(&mut editor, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.cursor.col, prefix.chars().count() - 1);
    }

    #[test]
    fn normal_shift_d_deletes_to_eol_and_stays_on_last_remaining_char() {
        let mut editor = Editor::default();
        let prefix = "EXPO_PUBLIC_API_URL=";
        editor.replace_buffer_content(&format!("{prefix}https://example.test\n"));
        editor.cursor.col = prefix.chars().count();

        handle_key(&mut editor, shift_key('D'));

        assert_eq!(editor.buffer().content(), format!("{prefix}\n"));
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.cursor.col, prefix.chars().count() - 1);
    }

    #[test]
    fn normal_c_dollar_keeps_insert_point_at_eol_without_trailing_newline() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abc");
        editor.cursor.col = 2;

        handle_key(&mut editor, key('c'));
        handle_key(&mut editor, key('$'));

        // The no-EOL source text is normalized on load (fixendofline).
        assert_eq!(editor.buffer().content(), "ab\n");
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!(editor.cursor.col, 2);

        handle_key(&mut editor, esc_key());

        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.cursor.col, 1);
    }

    #[test]
    fn normal_s_substitutes_counted_chars_and_enters_insert() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abcdef\n");
        editor.cursor.col = 2;

        handle_key(&mut editor, key('3'));
        handle_key(&mut editor, key('s'));

        assert_eq!(editor.buffer().content(), "abf\n");
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!(editor.cursor.col, 2);

        handle_key(&mut editor, key('X'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "abXf\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.cursor.col, 2);
    }

    #[test]
    fn normal_s_on_empty_line_enters_insert() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("\n");

        handle_key(&mut editor, key('s'));
        handle_key(&mut editor, key('x'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "x\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.cursor.col, 0);
    }

    #[test]
    fn normal_shift_s_changes_current_line() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abc\nnext\n");
        editor.cursor.col = 1;

        handle_key(&mut editor, shift_key('S'));

        assert_eq!(editor.buffer().content(), "\nnext\n");
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!(editor.cursor.col, 0);

        handle_key(&mut editor, key('X'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "X\nnext\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.cursor.col, 0);
    }

    #[test]
    fn normal_insert_entry_commands_keep_expected_positions() {
        let mut append = Editor::default();
        append.replace_buffer_content("  abc\n");
        handle_key(&mut append, shift_key('A'));
        assert_eq!(append.mode, Mode::Insert);
        assert_eq!(append.cursor.col, 5);
        handle_key(&mut append, esc_key());
        assert_eq!(append.cursor.col, 4);

        let mut insert = Editor::default();
        insert.replace_buffer_content("  abc\n");
        insert.cursor.col = 4;
        handle_key(&mut insert, shift_key('I'));
        assert_eq!(insert.mode, Mode::Insert);
        assert_eq!(insert.cursor.col, 2);

        let mut below = Editor::default();
        below.replace_buffer_content("  abc\nnext\n");
        handle_key(&mut below, key('o'));
        assert_eq!(below.buffer().content(), "  abc\n  \nnext\n");
        assert_eq!(below.mode, Mode::Insert);
        assert_eq!((below.cursor.line, below.cursor.col), (1, 2));

        let mut above = Editor::default();
        above.replace_buffer_content("  abc\nnext\n");
        above.cursor.line = 1;
        handle_key(&mut above, shift_key('O'));
        assert_eq!(above.buffer().content(), "  abc\n\nnext\n");
        assert_eq!(above.mode, Mode::Insert);
        assert_eq!((above.cursor.line, above.cursor.col), (1, 0));
    }

    #[test]
    fn visual_mode_entry_toggle_exit_and_reselect_keys_manage_selection_modes() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abc\ndef\n");

        handle_key(&mut editor, key('v'));
        assert_eq!(editor.mode, Mode::Visual);
        assert_eq!(
            (editor.visual.anchor_line, editor.visual.anchor_col),
            (0, 0)
        );

        handle_key(&mut editor, key('l'));
        assert_eq!(editor.get_visual_range(), (0, 0, 0, 1));

        handle_key(&mut editor, key('o'));
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
        assert_eq!(
            (editor.visual.anchor_line, editor.visual.anchor_col),
            (0, 1)
        );
        assert_eq!(editor.get_visual_range(), (0, 0, 0, 1));

        handle_key(&mut editor, esc_key());
        assert_eq!(editor.mode, Mode::Normal);

        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('v'));
        assert_eq!(editor.mode, Mode::Visual);
        assert_eq!(editor.get_visual_range(), (0, 0, 0, 1));

        handle_key(&mut editor, key('v'));
        assert_eq!(editor.mode, Mode::Normal);

        handle_key(&mut editor, shift_key('V'));
        assert_eq!(editor.mode, Mode::VisualLine);
        handle_key(&mut editor, shift_key('V'));
        assert_eq!(editor.mode, Mode::Normal);

        handle_key(&mut editor, ctrl_key('v'));
        assert_eq!(editor.mode, Mode::VisualBlock);
        handle_key(&mut editor, ctrl_key('v'));
        assert_eq!(editor.mode, Mode::Normal);
    }

    #[test]
    fn visual_block_shift_o_moves_to_other_corner_on_cursor_line() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abcd\nefgh\n");

        handle_key(&mut editor, ctrl_key('v'));
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('l'));
        handle_key(&mut editor, key('l'));
        assert_eq!(editor.mode, Mode::VisualBlock);
        assert_eq!(
            (editor.visual.anchor_line, editor.visual.anchor_col),
            (0, 0)
        );
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 2));
        assert_eq!(editor.get_visual_range(), (0, 0, 1, 2));

        handle_key(&mut editor, shift_key('O'));

        assert_eq!(editor.mode, Mode::VisualBlock);
        assert_eq!(
            (editor.visual.anchor_line, editor.visual.anchor_col),
            (0, 2)
        );
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
        assert_eq!(editor.get_visual_range(), (0, 0, 1, 2));
    }

    #[test]
    fn visual_block_i_inserts_typed_text_on_each_selected_line() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("alpha\nbravo\ncharlie\n");
        editor.cursor.col = 1;

        handle_key(&mut editor, ctrl_key('v'));
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, shift_key('I'));

        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 1));

        handle_key(&mut editor, key('X'));
        handle_key(&mut editor, key('Y'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "aXYlpha\nbXYravo\ncXYharlie\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 1));

        handle_key(&mut editor, key('u'));

        assert_eq!(editor.buffer().content(), "alpha\nbravo\ncharlie\n");
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 1));
    }

    #[test]
    fn visual_block_a_appends_typed_text_after_each_selected_block() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("alpha\nbravo\ncharlie\n");
        editor.cursor.col = 1;

        handle_key(&mut editor, ctrl_key('v'));
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('l'));
        handle_key(&mut editor, shift_key('A'));

        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 3));

        handle_key(&mut editor, key('_'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "alp_ha\nbra_vo\ncha_rlie\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 1));
    }

    #[test]
    fn visual_yank_and_delete_keys_update_registers_and_buffer() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("hello world\n");

        handle_key(&mut editor, key('v'));
        handle_key(&mut editor, key('e'));
        handle_key(&mut editor, key('y'));

        assert_eq!(editor.buffer().content(), "hello world\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(
            editor.registers.get(None),
            Some(&RegisterContent::Chars("hello".to_string()))
        );

        editor.cursor.col = 6;
        handle_key(&mut editor, key('v'));
        handle_key(&mut editor, key('e'));
        handle_key(&mut editor, key('d'));

        assert_eq!(editor.buffer().content(), "hello \n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(
            editor.registers.get(None),
            Some(&RegisterContent::Chars("world".to_string()))
        );
    }

    #[test]
    fn visual_change_keeps_insert_point_at_selection_start() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("foo bar\n");
        editor.cursor.col = 4;

        editor.enter_visual_mode();
        editor.apply_motion(Motion::WordEnd, 1);
        handle_key(&mut editor, key('c'));

        assert_eq!(editor.buffer().content(), "foo \n");
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!(editor.cursor.col, 4);

        handle_key(&mut editor, key('X'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "foo X\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.cursor.col, 4);
    }

    #[test]
    fn visual_s_changes_selection_like_c() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("foo bar\n");
        editor.cursor.col = 4;

        editor.enter_visual_mode();
        editor.apply_motion(Motion::WordEnd, 1);
        handle_key(&mut editor, key('s'));

        assert_eq!(editor.buffer().content(), "foo \n");
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!(editor.cursor.col, 4);
    }

    #[test]
    fn visual_indent_dedent_and_comment_keys_operate_on_selected_lines() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("one\ntwo\nthree\n");

        handle_key(&mut editor, shift_key('V'));
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('>'));

        assert_eq!(editor.buffer().content(), "    one\n    two\nthree\n");
        assert_eq!(editor.mode, Mode::Normal);

        handle_key(&mut editor, shift_key('V'));
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('<'));

        assert_eq!(editor.buffer().content(), "one\ntwo\nthree\n");
        assert_eq!(editor.mode, Mode::Normal);

        let mut comments = Editor::default();
        comments.replace_buffer_content("one\ntwo\nthree\n");

        handle_key(&mut comments, shift_key('V'));
        handle_key(&mut comments, key('j'));
        handle_key(&mut comments, key('g'));
        handle_key(&mut comments, key('c'));

        assert_eq!(comments.buffer().content(), "// one\n// two\nthree\n");
        assert_eq!(comments.mode, Mode::Normal);
    }

    #[test]
    fn visual_case_keys_transform_selection_and_exit_to_normal() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("FOO Bar\n");

        handle_key(&mut editor, key('v'));
        handle_key(&mut editor, key('e'));
        handle_key(&mut editor, key('u'));

        assert_eq!(editor.buffer().content(), "foo Bar\n");
        assert_eq!(editor.mode, Mode::Normal);

        editor.cursor.col = 4;
        handle_key(&mut editor, key('v'));
        handle_key(&mut editor, key('e'));
        handle_key(&mut editor, shift_key('U'));

        assert_eq!(editor.buffer().content(), "foo BAR\n");
        assert_eq!(editor.mode, Mode::Normal);

        editor.cursor.col = 0;
        handle_key(&mut editor, key('v'));
        handle_key(&mut editor, key('e'));
        handle_key(&mut editor, shift_key('~'));

        assert_eq!(editor.buffer().content(), "FOO BAR\n");
        assert_eq!(editor.mode, Mode::Normal);
    }

    #[test]
    fn visual_text_object_keys_select_and_yank_documented_objects() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("foo (bar baz) qux\n");
        editor.cursor.col = 6;

        handle_key(&mut editor, key('v'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('('));
        assert_eq!(editor.get_visual_range(), (0, 5, 0, 11));

        handle_key(&mut editor, key('y'));
        assert_eq!(
            editor.registers.get(None),
            Some(&RegisterContent::Chars("bar baz".to_string()))
        );
        assert_eq!(editor.mode, Mode::Normal);
    }

    #[test]
    fn normal_dip_deletes_inner_paragraph_without_blank_separator() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("one\n\ntwo\nthree\n\nfour\n");
        editor.cursor.line = 2;
        editor.cursor.col = 1;

        handle_key(&mut editor, key('d'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('p'));

        assert_eq!(editor.buffer().content(), "one\n\n\nfour\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));
    }

    #[test]
    fn normal_dap_deletes_paragraph_and_following_blank_separator() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("one\n\ntwo\nthree\n\nfour\n");
        editor.cursor.line = 2;
        editor.cursor.col = 1;

        handle_key(&mut editor, key('d'));
        handle_key(&mut editor, key('a'));
        handle_key(&mut editor, key('p'));

        assert_eq!(editor.buffer().content(), "one\n\nfour\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));
    }

    #[test]
    fn normal_dis_deletes_inner_sentence_without_separator() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("Alpha one. Beta two! Gamma three?\n");
        editor.cursor.line = 0;
        editor.cursor.col = 14;

        handle_key(&mut editor, key('d'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('s'));

        assert_eq!(editor.buffer().content(), "Alpha one.  Gamma three?\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 11));
    }

    #[test]
    fn normal_das_deletes_sentence_and_following_separator() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("Alpha one. Beta two! Gamma three?\n");
        editor.cursor.line = 0;
        editor.cursor.col = 14;

        handle_key(&mut editor, key('d'));
        handle_key(&mut editor, key('a'));
        handle_key(&mut editor, key('s'));

        assert_eq!(editor.buffer().content(), "Alpha one. Gamma three?\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 11));
    }

    #[test]
    fn visual_is_selects_and_yanks_inner_sentence() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("Alpha one. Beta two! Gamma three?\n");
        editor.cursor.line = 0;
        editor.cursor.col = 14;

        handle_key(&mut editor, key('v'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('s'));
        handle_key(&mut editor, key('y'));

        assert_eq!(
            editor.registers.get(None),
            Some(&RegisterContent::Chars("Beta two!".to_string()))
        );
        assert_eq!(editor.mode, Mode::Normal);
    }

    #[test]
    fn normal_dit_deletes_inner_tag_text_object_with_attributes() {
        let mut editor = Editor::default();
        editor.replace_buffer_content(
            "before <div class=\"x\">hello <span>world</span></div> after\n",
        );
        editor.cursor.line = 0;
        editor.cursor.col = 24;

        handle_key(&mut editor, key('d'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('t'));

        assert_eq!(
            editor.buffer().content(),
            "before <div class=\"x\"></div> after\n"
        );
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 22));
    }

    #[test]
    fn normal_dat_deletes_around_tag_text_object_with_attributes() {
        let mut editor = Editor::default();
        editor.replace_buffer_content(
            "before <div class=\"x\">hello <span>world</span></div> after\n",
        );
        editor.cursor.line = 0;
        editor.cursor.col = 24;

        handle_key(&mut editor, key('d'));
        handle_key(&mut editor, key('a'));
        handle_key(&mut editor, key('t'));

        assert_eq!(editor.buffer().content(), "before  after\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 7));
    }

    #[test]
    fn normal_dit_prefers_nearest_nested_same_name_tag_text_object() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("<div>outer <div>inner</div> tail</div>\n");
        editor.cursor.line = 0;
        editor.cursor.col = 18;

        handle_key(&mut editor, key('d'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('t'));

        assert_eq!(
            editor.buffer().content(),
            "<div>outer <div></div> tail</div>\n"
        );
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 16));
    }

    #[test]
    fn visual_it_yanks_inner_tag_text_object() {
        let mut editor = Editor::default();
        editor.replace_buffer_content(
            "before <div class=\"x\">hello <span>world</span></div> after\n",
        );
        editor.cursor.line = 0;
        editor.cursor.col = 24;

        handle_key(&mut editor, key('v'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('t'));
        handle_key(&mut editor, key('y'));

        assert_eq!(
            editor.registers.get(None),
            Some(&RegisterContent::Chars(
                "hello <span>world</span>".to_string()
            ))
        );
        assert_eq!(editor.mode, Mode::Normal);
    }

    #[test]
    fn change_text_object_keeps_insert_point_at_deleted_word_start() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("foo bar\n");
        editor.cursor.col = 5;

        handle_key(&mut editor, key('c'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('w'));

        assert_eq!(editor.buffer().content(), "foo \n");
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!(editor.cursor.col, 4);

        handle_key(&mut editor, key('X'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "foo X\n");
        assert_eq!(editor.mode, Mode::Normal);
        assert_eq!(editor.cursor.col, 4);
    }

    #[test]
    fn completion_replacement_removes_word_suffix_after_cursor() {
        let mut editor = Editor::default();
        editor.buffer_mut().insert_str(0, 0, "use std::fs;\n");
        editor.cursor.line = 0;
        editor.cursor.col = "use st".chars().count();

        replace_completion_text(&mut editor, "use ".chars().count(), "std");

        assert_eq!(editor.buffer().content(), "use std::fs;\n");
        assert_eq!(editor.cursor.col, "use std".chars().count());
    }

    #[test]
    fn normal_counted_replace_replaces_multiple_chars() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abcd\n");

        handle_key(&mut editor, key('3'));
        handle_key(&mut editor, key('r'));
        handle_key(&mut editor, key('x'));

        assert_eq!(editor.buffer().content(), "xxxd\n");
    }

    #[test]
    fn normal_counted_named_paste_repeats_content() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("ab\n");
        editor
            .registers
            .yank(Some('a'), RegisterContent::Chars("x".to_string()));

        handle_key(&mut editor, key('"'));
        handle_key(&mut editor, key('a'));
        handle_key(&mut editor, key('3'));
        handle_key(&mut editor, key('p'));

        assert_eq!(editor.buffer().content(), "axxxb\n");
    }

    #[test]
    fn normal_quote_percent_pastes_current_filename() {
        let tmp = unique_temp_dir("nevi_current_filename_register");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("current.txt");
        std::fs::write(&path, "x\n").expect("write current file");

        let mut editor = Editor::default();
        editor.open_file(path.clone()).expect("open current file");
        editor.cursor.line = 0;
        editor.cursor.col = 0;

        handle_key(&mut editor, key('"'));
        handle_key(&mut editor, key('%'));
        handle_key(&mut editor, key('p'));

        let expected = format!("x{}\n", path.to_string_lossy());
        assert_eq!(editor.buffer().content(), expected);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normal_quote_colon_pastes_last_command() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("x\n");
        editor.command_line.history = vec!["write".to_string(), "buffers".to_string()];
        editor.cursor.line = 0;
        editor.cursor.col = 0;

        handle_key(&mut editor, key('"'));
        handle_key(&mut editor, key(':'));
        handle_key(&mut editor, key('p'));

        assert_eq!(editor.buffer().content(), "xbuffers\n");
    }

    fn press_enter(editor: &mut Editor) {
        handle_key(editor, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }

    #[test]
    fn at_colon_repeats_the_last_ex_command() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("a\nb\nc\nd\n");

        handle_key(&mut editor, key(':'));
        handle_key(&mut editor, key('3'));
        press_enter(&mut editor);
        assert_eq!(editor.cursor.line, 2);

        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('g'));
        assert_eq!(editor.cursor.line, 0);

        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key(':'));
        assert_eq!(editor.cursor.line, 2);

        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key('@'));
        assert_eq!(editor.cursor.line, 2);
    }

    #[test]
    fn counted_at_colon_repeats_the_last_ex_command() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("aaa\n");

        handle_key(&mut editor, key(':'));
        handle_key(&mut editor, key('s'));
        handle_key(&mut editor, key('/'));
        handle_key(&mut editor, key('a'));
        handle_key(&mut editor, key('/'));
        handle_key(&mut editor, key('b'));
        handle_key(&mut editor, key('/'));
        press_enter(&mut editor);
        assert_eq!(editor.buffer().content(), "baa\n");

        handle_key(&mut editor, key('2'));
        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key(':'));
        assert_eq!(editor.buffer().content(), "bbb\n");
    }

    #[test]
    fn at_colon_with_no_previous_command_reports_that() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("a\nb\n");
        editor.cursor.line = 1;

        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key(':'));

        assert_eq!(editor.cursor.line, 1);
        assert_eq!(
            editor.status_message.as_deref(),
            Some("No previous command line")
        );
    }

    #[test]
    fn at_colon_ignores_history_from_a_previous_session() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("a\nb\n");
        editor.cursor.line = 1;
        // History loaded from disk, but no command run yet this session.
        editor.command_line.history = vec!["q".to_string()];

        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key(':'));

        assert!(!editor.should_quit);
        assert_eq!(editor.cursor.line, 1);
        assert_eq!(
            editor.status_message.as_deref(),
            Some("No previous command line")
        );
    }

    #[test]
    fn counted_at_colon_undoes_as_one_step() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("aaaa\n");

        for c in ":s/a/b/".chars() {
            handle_key(&mut editor, key(c));
        }
        press_enter(&mut editor);
        assert_eq!(editor.buffer().content(), "baaa\n");

        handle_key(&mut editor, key('3'));
        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key(':'));
        assert_eq!(editor.buffer().content(), "bbbb\n");

        handle_key(&mut editor, key('u'));
        assert_eq!(editor.buffer().content(), "baaa\n");
    }

    #[test]
    fn dot_after_at_colon_repeats_the_last_normal_change() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("aaaa\n");

        for c in ":s/a/b/".chars() {
            handle_key(&mut editor, key(c));
        }
        press_enter(&mut editor);
        assert_eq!(editor.buffer().content(), "baaa\n");

        handle_key(&mut editor, key('x'));
        assert_eq!(editor.buffer().content(), "aaa\n");
        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key(':'));
        assert_eq!(editor.buffer().content(), "baa\n");

        handle_key(&mut editor, key('.'));
        assert_eq!(editor.buffer().content(), "aa\n");
    }

    #[test]
    fn at_colon_that_switches_buffers_leaves_no_undo_group_open() {
        let tmp = unique_temp_dir("nevi_at_colon_switches_buffers");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        std::fs::write(&first, "abc\n").expect("write first");
        std::fs::write(&second, "xyz\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first).expect("open first");
        editor.open_file(second).expect("open second");

        // :bn goes to first.txt; @: runs it again and opens a compound undo
        // group there before switching to second.txt.
        for c in ":bn".chars() {
            handle_key(&mut editor, key(c));
        }
        press_enter(&mut editor);
        assert_eq!(editor.buffer().content(), "abc\n");
        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key(':'));
        assert_eq!(editor.buffer().content(), "xyz\n");

        // Back in first.txt, two edits must stay two undo steps.
        for c in ":bn".chars() {
            handle_key(&mut editor, key(c));
        }
        press_enter(&mut editor);
        assert_eq!(editor.buffer().content(), "abc\n");
        editor.cursor.col = 0;
        handle_key(&mut editor, key('x'));
        handle_key(&mut editor, key('x'));
        assert_eq!(editor.buffer().content(), "c\n");
        handle_key(&mut editor, key('u'));
        assert_eq!(editor.buffer().content(), "bc\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn macro_that_switches_buffers_leaves_no_undo_group_open() {
        let tmp = unique_temp_dir("nevi_macro_switches_buffers");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        std::fs::write(&first, "abc\n").expect("write first");
        std::fs::write(&second, "xyz\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first).expect("open first");
        editor.open_file(second).expect("open second");

        // Record qa:bn<CR>q (to first.txt), then play it from there (to second.txt).
        handle_key(&mut editor, key('q'));
        handle_key(&mut editor, key('a'));
        for c in ":bn".chars() {
            handle_key(&mut editor, key(c));
        }
        press_enter(&mut editor);
        handle_key(&mut editor, key('q'));
        assert_eq!(editor.buffer().content(), "abc\n");
        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key('a'));
        assert_eq!(editor.buffer().content(), "xyz\n");

        for c in ":bn".chars() {
            handle_key(&mut editor, key(c));
        }
        press_enter(&mut editor);
        assert_eq!(editor.buffer().content(), "abc\n");
        editor.cursor.col = 0;
        handle_key(&mut editor, key('x'));
        handle_key(&mut editor, key('x'));
        handle_key(&mut editor, key('u'));
        assert_eq!(editor.buffer().content(), "bc\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Record `qa x <C-w>w x q` in two windows on one buffer, play it
    /// `count` times, and return the text after one `u`.
    fn undo_after_window_macro(count: Option<char>) -> String {
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.replace_buffer_content("abcdefghij\n");
        editor.cursor.col = 0;
        for c in ":vs".chars() {
            handle_key(&mut editor, key(c));
        }
        press_enter(&mut editor);

        for k in [key('q'), key('a'), key('x'), ctrl_key('w'), key('w')] {
            handle_key(&mut editor, k);
        }
        handle_key(&mut editor, key('x'));
        handle_key(&mut editor, key('q'));
        assert_eq!(editor.buffer().content(), "cdefghij\n");

        if let Some(count) = count {
            handle_key(&mut editor, key(count));
        }
        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key('a'));
        handle_key(&mut editor, key('u'));
        editor.buffer().content()
    }

    // Switching windows keeps the buffer, so the playback stays one undo
    // step. Matches Neovim.
    #[test]
    fn macro_across_windows_on_one_buffer_is_one_undo_step() {
        assert_eq!(undo_after_window_macro(None), "cdefghij\n");
    }

    #[test]
    fn counted_macro_across_windows_on_one_buffer_is_one_undo_step() {
        assert_eq!(undo_after_window_macro(Some('2')), "cdefghij\n");
    }

    // Leaving a buffer ends its undo block even mid-macro, so a macro that
    // goes to another buffer and back is two steps here. Matches Neovim.
    #[test]
    fn macro_that_leaves_a_buffer_and_returns_undoes_in_steps() {
        let tmp = unique_temp_dir("nevi_macro_leaves_and_returns");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        std::fs::write(&first, "abc\n").expect("write first");
        std::fs::write(&second, "abcdefghij\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first).expect("open first");
        editor.open_file(second).expect("open second");
        editor.cursor.col = 0;

        handle_key(&mut editor, key('q'));
        handle_key(&mut editor, key('a'));
        handle_key(&mut editor, key('x'));
        for _ in 0..2 {
            for c in ":bn".chars() {
                handle_key(&mut editor, key(c));
            }
            press_enter(&mut editor);
        }
        handle_key(&mut editor, key('x'));
        handle_key(&mut editor, key('q'));
        assert_eq!(editor.buffer().content(), "cdefghij\n");

        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key('a'));
        assert_eq!(editor.buffer().content(), "efghij\n");
        handle_key(&mut editor, key('u'));
        assert_eq!(editor.buffer().content(), "defghij\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn insert_survives_an_edit_to_another_open_buffer() {
        let tmp = unique_temp_dir("nevi_insert_survives_other_buffer_edit");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let other = tmp.join("other.txt");
        let current = tmp.join("current.txt");
        std::fs::write(&other, "xyz\n").expect("write other");
        std::fs::write(&current, "abcdefghij\n").expect("write current");

        let mut editor = Editor::default();
        editor.open_file(other.clone()).expect("open other");
        editor.open_file(current).expect("open current");

        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('A'));
        handle_key(&mut editor, key('B'));
        // An LSP edit to the other buffer lands in the middle of the insert.
        let edit = crate::lsp::types::TextEdit {
            start_line: 0,
            start_col: 0,
            end_line: 0,
            end_col: 1,
            new_text: "Q".to_string(),
        };
        let outcome = editor.apply_workspace_edit(&[(crate::lsp::path_to_uri(&other), vec![edit])]);
        assert_eq!(outcome.files_changed, 1);
        handle_key(&mut editor, key('C'));
        handle_key(&mut editor, key('D'));
        handle_key(&mut editor, esc_key());
        assert_eq!(editor.buffer().content(), "ABCDabcdefghij\n");

        handle_key(&mut editor, key('u'));
        assert_eq!(editor.buffer().content(), "abcdefghij\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn shift_q_replays_the_last_recorded_macro_not_the_last_played() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abcd\n");

        // qa x q, then qb l q: b is recorded last.
        for k in [key('q'), key('a'), key('x'), key('q')] {
            handle_key(&mut editor, k);
        }
        for k in [key('q'), key('b'), key('l'), key('q')] {
            handle_key(&mut editor, k);
        }
        assert_eq!(editor.buffer().content(), "bcd\n");
        assert_eq!(editor.cursor.col, 1);

        // Playing a makes it the last played, but Q still replays b.
        handle_key(&mut editor, key('0'));
        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key('a'));
        assert_eq!(editor.buffer().content(), "cd\n");
        handle_key(&mut editor, shift_key('Q'));
        assert_eq!(editor.buffer().content(), "cd\n");
        assert_eq!(editor.cursor.col, 1);
    }

    #[test]
    fn counted_shift_q_replays_the_last_recorded_macro() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abcdef\n");

        for k in [key('q'), key('a'), key('x'), key('q')] {
            handle_key(&mut editor, k);
        }
        handle_key(&mut editor, key('3'));
        handle_key(&mut editor, shift_key('Q'));
        assert_eq!(editor.buffer().content(), "ef\n");
    }

    #[test]
    fn empty_recording_clears_the_macro_register() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abcdefgh\n");

        // qa x q records x; qa q records nothing, which empties a (#491).
        for k in [key('q'), key('a'), key('x'), key('q'), key('q'), key('a')] {
            handle_key(&mut editor, k);
        }
        handle_key(&mut editor, key('q'));
        assert_eq!(editor.macros.get_macro('a'), None);

        handle_key(&mut editor, key('@'));
        handle_key(&mut editor, key('a'));
        assert_eq!(editor.buffer().content(), "bcdefgh\n");
    }

    #[test]
    fn shift_q_with_nothing_recorded_reports_that() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abc\n");

        handle_key(&mut editor, shift_key('Q'));

        assert_eq!(editor.buffer().content(), "abc\n");
        assert_eq!(editor.status_message.as_deref(), Some("No macro recorded"));
    }

    #[test]
    fn normal_quote_hash_pastes_alternate_filename() {
        let tmp = unique_temp_dir("nevi_alternate_filename_register");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let first = tmp.join("first.txt");
        let second = tmp.join("second.txt");
        std::fs::write(&first, "first\n").expect("write first");
        std::fs::write(&second, "x\n").expect("write second");

        let mut editor = Editor::default();
        editor.open_file(first.clone()).expect("open first");
        editor.open_file(second).expect("open second");
        editor.cursor.line = 0;
        editor.cursor.col = 0;

        handle_key(&mut editor, key('"'));
        handle_key(&mut editor, key('#'));
        handle_key(&mut editor, key('p'));

        let expected = format!("x{}\n", first.to_string_lossy());
        assert_eq!(editor.buffer().content(), expected);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normal_quote_dot_pastes_last_inserted_text() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("x\n\n");

        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('n'));
        handle_key(&mut editor, key('e'));
        handle_key(&mut editor, key('v'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, esc_key());

        editor.cursor.line = 1;
        editor.cursor.col = 0;
        handle_key(&mut editor, key('"'));
        handle_key(&mut editor, key('.'));
        handle_key(&mut editor, key('p'));

        assert_eq!(editor.buffer().content(), "nevix\nnevi\n");
    }

    #[test]
    fn normal_expression_register_evaluates_expression_before_paste() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("x\n");

        handle_key(&mut editor, key('"'));
        handle_key(&mut editor, key('='));
        handle_key(&mut editor, key('1'));
        handle_key(&mut editor, key('+'));
        handle_key(&mut editor, key('2'));
        handle_key(&mut editor, key('*'));
        handle_key(&mut editor, key('3'));
        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        handle_key(&mut editor, key('p'));

        assert_eq!(editor.buffer().content(), "x7\n");
    }

    #[test]
    fn insert_ctrl_a_inserts_previously_inserted_text() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("x\n\n");

        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, key('n'));
        handle_key(&mut editor, key('e'));
        handle_key(&mut editor, key('v'));
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, esc_key());

        editor.cursor.line = 1;
        editor.cursor.col = 0;
        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, ctrl_key('a'));

        assert_eq!(editor.buffer().content(), "nevix\nnevi\n");
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));
    }

    #[test]
    fn insert_ctrl_r_inserts_named_register_text() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("x\n");
        editor
            .registers
            .yank(Some('a'), RegisterContent::Chars("nevi".to_string()));

        handle_key(&mut editor, shift_key('A'));
        handle_key(&mut editor, ctrl_key('r'));
        handle_key(&mut editor, key('a'));

        assert_eq!(editor.buffer().content(), "xnevi\n");
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 5));
    }

    #[test]
    fn insert_ctrl_r_equals_evaluates_expression_at_cursor() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("x\n");

        handle_key(&mut editor, shift_key('A'));
        handle_key(&mut editor, ctrl_key('r'));
        handle_key(&mut editor, key('='));
        handle_key(&mut editor, key('1'));
        handle_key(&mut editor, key('0'));
        handle_key(&mut editor, key('/'));
        handle_key(&mut editor, key('4'));
        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );

        assert_eq!(editor.buffer().content(), "x2.5\n");
        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 4));
    }

    #[test]
    fn insert_ctrl_o_runs_one_normal_command_then_returns_to_insert() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("abc\n");

        handle_key(&mut editor, shift_key('A'));
        handle_key(&mut editor, ctrl_key('o'));
        handle_key(&mut editor, key('0'));

        assert_eq!(editor.mode, Mode::Insert);
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));

        handle_key(&mut editor, shift_key('X'));

        assert_eq!(editor.buffer().content(), "Xabc\n");
        assert_eq!(editor.mode, Mode::Insert);
    }

    #[test]
    fn normal_gp_pastes_after_and_leaves_cursor_after_pasted_text() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("ab\n");
        editor
            .registers
            .yank(Some('a'), RegisterContent::Chars("xy".to_string()));

        handle_key(&mut editor, key('"'));
        handle_key(&mut editor, key('a'));
        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('p'));

        assert_eq!(editor.buffer().content(), "axyb\n");
        assert_eq!(editor.cursor.col, 3);
    }

    #[test]
    fn normal_g_shift_p_pastes_before_and_leaves_cursor_after_pasted_text() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("ab\n");
        editor.cursor.col = 1;
        editor
            .registers
            .yank(Some('a'), RegisterContent::Chars("xy".to_string()));

        handle_key(&mut editor, key('"'));
        handle_key(&mut editor, key('a'));
        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, shift_key('P'));

        assert_eq!(editor.buffer().content(), "axyb\n");
        assert_eq!(editor.cursor.col, 3);
    }

    #[test]
    fn normal_gp_linewise_paste_leaves_cursor_after_inserted_block() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("aa\nbb\ncc\n");
        editor.cursor.line = 1;
        editor
            .registers
            .yank(Some('a'), RegisterContent::Lines("xx\n".to_string()));

        handle_key(&mut editor, key('"'));
        handle_key(&mut editor, key('a'));
        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, key('p'));

        assert_eq!(editor.buffer().content(), "aa\nbb\nxx\ncc\n");
        assert_eq!((editor.cursor.line, editor.cursor.col), (3, 0));
    }

    #[test]
    fn normal_g_shift_p_linewise_paste_leaves_cursor_after_inserted_block() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("aa\nbb\ncc\n");
        editor.cursor.line = 1;
        editor
            .registers
            .yank(Some('a'), RegisterContent::Lines("xx\n".to_string()));

        handle_key(&mut editor, key('"'));
        handle_key(&mut editor, key('a'));
        handle_key(&mut editor, key('g'));
        handle_key(&mut editor, shift_key('P'));

        assert_eq!(editor.buffer().content(), "aa\nxx\nbb\ncc\n");
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 0));
    }

    #[test]
    fn normal_leader_popup_items_follow_current_prefix() {
        let mut editor = Editor::default();

        handle_key(&mut editor, key(' '));

        assert_eq!(editor.leader_sequence.as_deref(), Some(""));
        let root_items = editor.leader_popup_items();
        assert!(
            root_items
                .iter()
                .any(|item| item.key == "f" && item.has_children)
        );
        assert!(
            root_items
                .iter()
                .any(|item| item.key == "w" && item.description == "Save file")
        );

        handle_key(&mut editor, key('f'));

        assert_eq!(editor.leader_sequence.as_deref(), Some("f"));
        let file_items = editor.leader_popup_items();
        assert!(
            file_items
                .iter()
                .any(|item| item.key == "f" && item.sequence == "ff")
        );
        assert!(
            file_items
                .iter()
                .any(|item| item.key == "k" && item.description == "Search keymaps")
        );
    }

    #[test]
    fn normal_leader_popup_items_respect_config_toggle() {
        let mut editor = Editor::default();
        editor.settings.keymap.show_leader_popup = false;

        handle_key(&mut editor, key(' '));

        assert_eq!(editor.leader_sequence.as_deref(), Some(""));
        assert!(editor.leader_popup_items().is_empty());
    }

    #[test]
    fn leader_popup_items_are_hidden_while_finder_owns_ui() {
        let mut editor = Editor::default();
        editor.mode = Mode::Finder;
        editor.leader_sequence = Some("f".to_string());

        assert!(editor.leader_popup_items().is_empty());
    }

    #[test]
    fn normal_leader_mapping_clears_popup_state_when_opening_finder() {
        let mut editor = Editor::default();

        handle_key(&mut editor, key(' '));
        handle_key(&mut editor, key('f'));
        handle_key(&mut editor, key('f'));

        assert_eq!(editor.mode, Mode::Finder);
        assert_eq!(editor.finder.mode, FinderMode::Files);
        assert!(editor.leader_sequence.is_none());
        assert!(editor.leader_popup_items().is_empty());
    }

    /// The finder skips repainting the editor behind it, so its FIRST frame
    /// used to keep whatever the leader frame left: `<leader>f` stayed on the
    /// command line, and the which-key popup was erased to the terminal's
    /// default color instead of the editor background.
    #[test]
    fn opening_finder_from_leader_repaints_the_screen_behind_it() {
        use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor};
        crossterm::style::force_color_output(true);
        let (cols, rows) = (100u16, 30u16);

        for show_popup in [true, false] {
            let mut editor = Editor::default();
            editor.settings.keymap.show_leader_popup = show_popup;
            editor.set_size(cols, rows);
            let output = SharedOutput::default();
            let mut terminal = Terminal::new_for_test(Box::new(output.clone()));

            handle_key(&mut editor, key(' '));
            handle_key(&mut editor, key('f'));
            terminal.render(&editor).expect("leader frame");
            handle_key(&mut editor, key('f'));
            assert_eq!(editor.mode, Mode::Finder);
            terminal.render(&editor).expect("first finder frame");

            let dimensions = ReplayDimensions {
                rows: rows as usize,
                cols: cols as usize,
            };
            let mut replay =
                AlacrittyTerm::new(AlacrittyConfig::default(), &dimensions, VoidListener);
            let mut processor: VteProcessor = VteProcessor::new();
            processor.advance(&mut replay, output.into_string().as_bytes());
            let cell = |row: u16, col: u16| &replay.grid()[Line(row as i32)][Column(col as usize)];

            // The command line row uses the terminal default on purpose, so
            // only the rows above it must carry a painted background.
            let win = crate::finder::FloatingWindow::centered(cols, rows);
            let in_finder = |row: u16, col: u16| {
                (win.y..win.y + win.height).contains(&row)
                    && (win.x..win.x + win.width).contains(&col)
            };
            let unpainted: Vec<(u16, u16)> = (0..rows - 1)
                .flat_map(|row| (0..cols).map(move |col| (row, col)))
                .filter(|&(row, col)| !in_finder(row, col))
                .filter(|&(row, col)| cell(row, col).bg == AnsiColor::Named(NamedColor::Background))
                .collect();
            assert!(
                unpainted.is_empty(),
                "show_leader_popup={show_popup}: {} cells outside the finder kept the terminal \
                 default background, first at {:?}",
                unpainted.len(),
                unpainted.first()
            );

            let command_row: String = (0..cols).map(|col| cell(rows - 1, col).c).collect();
            assert!(
                !command_row.contains("<leader>"),
                "show_leader_popup={show_popup}: command line still shows the leader sequence: \
                 {command_row:?}"
            );
        }
    }

    #[test]
    fn executing_leader_action_clears_stale_popup_state() {
        let mut editor = Editor::default();
        editor.leader_sequence = Some("f".to_string());
        editor.leader_sequence_start = Some(std::time::Instant::now());
        editor.leader_pending_action = editor.keymap.get_leader_action("f").cloned();
        let action = editor.keymap.get_leader_action("ff").cloned().unwrap();

        execute_leader_action(&mut editor, &action);

        assert_eq!(editor.mode, Mode::Finder);
        assert_eq!(editor.finder.mode, FinderMode::Files);
        assert!(editor.leader_sequence.is_none());
        assert!(editor.leader_popup_items().is_empty());
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "floating terminal falls back to /bin/sh when SHELL is unset; see WINDOWS.md"
    )]
    fn leader_terminal_rename_prefills_active_session_command() {
        let mut editor = Editor::default();
        editor
            .floating_terminal
            .create_session(Some("server".to_string()))
            .unwrap();

        let action = editor.keymap.get_leader_action("tr").cloned().unwrap();
        execute_leader_action(&mut editor, &action);

        assert_eq!(editor.mode, Mode::Command);
        assert_eq!(editor.command_line.input, "termrename 1 server");
    }

    #[test]
    fn normal_counted_join_joins_that_many_lines() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("a\nb\nc\nd\n");

        handle_key(&mut editor, key('3'));
        handle_key(&mut editor, shift_key('J'));

        assert_eq!(editor.buffer().content(), "a b c\nd\n");
    }

    #[test]
    fn visual_paste_replaces_selection() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("hello world\n");
        editor
            .registers
            .yank(Some('a'), RegisterContent::Chars("nevi".to_string()));

        editor.enter_visual_mode();
        editor.apply_motion(Motion::WordEnd, 1);
        editor.input_state.selected_register = Some('a');
        handle_key(&mut editor, key('p'));

        assert_eq!(editor.buffer().content(), "nevi world\n");
        assert_eq!(editor.mode, Mode::Normal);
    }

    #[test]
    fn visual_surround_wraps_selection() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("hello\n");

        editor.enter_visual_mode();
        editor.apply_motion(Motion::WordEnd, 1);
        handle_key(&mut editor, shift_key('S'));
        handle_key(&mut editor, key('"'));

        assert_eq!(editor.buffer().content(), "\"hello\"\n");
        assert_eq!(editor.mode, Mode::Normal);
    }

    #[test]
    fn visual_uppercase_yank_handles_linewise_and_blockwise() {
        for enter in [key('v'), shift_key('V')] {
            let mut editor = Editor::default();
            editor.replace_buffer_content("alpha\nbeta\ngamma\n");
            editor.cursor.col = 2;

            handle_key(&mut editor, enter);
            handle_key(&mut editor, key('j'));
            handle_key(&mut editor, shift_key('Y'));

            assert_eq!(editor.mode, Mode::Normal);
            assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
            assert_eq!(editor.buffer().content(), "alpha\nbeta\ngamma\n");
            assert_eq!(
                editor.registers.get(None),
                Some(&RegisterContent::Lines("alpha\nbeta\n".to_string()))
            );
            assert_eq!(
                editor.registers.get(Some('0')),
                Some(&RegisterContent::Lines("alpha\nbeta\n".to_string()))
            );
        }

        // Ctrl-v + Y yanks blockwise (matching Neovim's visual block Y).
        let mut block = Editor::default();
        block.replace_buffer_content("alpha\nbeta\ngamma\n");
        block.cursor.col = 2;
        handle_key(&mut block, ctrl_key('v'));
        handle_key(&mut block, key('j'));
        handle_key(&mut block, shift_key('Y'));
        assert_eq!(block.mode, Mode::Normal);
        assert_eq!((block.cursor.line, block.cursor.col), (0, 2));
        assert_eq!(
            block.registers.get(None),
            Some(&RegisterContent::Chars("p\nt".to_string()))
        );
        assert_eq!(
            block.registers.get(Some('0')),
            Some(&RegisterContent::Chars("p\nt".to_string()))
        );

        // Terminals that send uppercase chars without SHIFT still trigger Y.
        let mut editor = Editor::default();
        editor.replace_buffer_content("first\nsecond\n");
        editor.cursor.col = 2;
        handle_key(&mut editor, key('v'));
        handle_key(&mut editor, key('Y'));
        assert_eq!(
            editor.registers.get(Some('0')),
            Some(&RegisterContent::Lines("first\n".to_string()))
        );
    }

    #[test]
    fn visual_uppercase_delete_keys_handle_linewise_blockwise_and_undo() {
        // v + D/X and V + D/X delete selected lines linewise, preserve column
        // (nostartofline), and undo cleanly.
        for (enter, op) in [
            (key('v'), shift_key('D')),
            (key('v'), shift_key('X')),
            (shift_key('V'), shift_key('D')),
            (shift_key('V'), shift_key('X')),
        ] {
            let mut editor = Editor::default();
            editor.replace_buffer_content("alpha\nbeta\ngamma\n");
            editor.cursor.col = 2;

            handle_key(&mut editor, enter);
            handle_key(&mut editor, key('j'));
            handle_key(&mut editor, op);

            assert_eq!(editor.mode, Mode::Normal);
            assert_eq!(editor.buffer().content(), "gamma\n");
            assert_eq!((editor.cursor.line, editor.cursor.col), (0, 2));
            assert_eq!(
                editor.registers.get(None),
                Some(&RegisterContent::Lines("alpha\nbeta\n".to_string()))
            );

            handle_key(&mut editor, key('u'));
            assert_eq!(editor.buffer().content(), "alpha\nbeta\ngamma\n");
            assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
        }

        for op in [shift_key('D'), shift_key('X')] {
            let mut editor = Editor::default();
            editor.replace_buffer_content("alpha\nbeta\ngamma\n");
            handle_key(&mut editor, shift_key('V'));
            handle_key(&mut editor, key('j'));
            handle_key(&mut editor, op);
            assert_eq!(editor.buffer().content(), "gamma\n");
            assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
        }

        // Ctrl-v + X deletes blockwise, whereas Ctrl-v + D deletes from the
        // block's left edge to the end of each selected line.
        let mut block_x = Editor::default();
        block_x.replace_buffer_content("alpha\nbeta\ngamma\n");
        block_x.cursor.col = 2;
        handle_key(&mut block_x, ctrl_key('v'));
        handle_key(&mut block_x, key('j'));
        handle_key(&mut block_x, shift_key('X'));
        assert_eq!(block_x.mode, Mode::Normal);
        assert_eq!(block_x.buffer().content(), "alha\nbea\ngamma\n");
        assert_eq!((block_x.cursor.line, block_x.cursor.col), (0, 2));
        assert_eq!(
            block_x.registers.get(None),
            Some(&RegisterContent::Chars("p\nt".to_string()))
        );
        handle_key(&mut block_x, key('u'));
        assert_eq!(block_x.buffer().content(), "alpha\nbeta\ngamma\n");

        let mut block_d = Editor::default();
        block_d.replace_buffer_content("alpha\nbeta\ngamma\n");
        block_d.cursor.col = 2;
        handle_key(&mut block_d, ctrl_key('v'));
        handle_key(&mut block_d, key('j'));
        handle_key(&mut block_d, key('l'));
        handle_key(&mut block_d, shift_key('D'));
        assert_eq!(block_d.mode, Mode::Normal);
        assert_eq!(block_d.buffer().content(), "al\nbe\ngamma\n");
        assert_eq!((block_d.cursor.line, block_d.cursor.col), (0, 1));
        assert_eq!(
            block_d.registers.get(None),
            Some(&RegisterContent::Chars("pha\nta".to_string()))
        );
        handle_key(&mut block_d, key('u'));
        assert_eq!(block_d.buffer().content(), "alpha\nbeta\ngamma\n");
        assert_eq!((block_d.cursor.line, block_d.cursor.col), (0, 2));
    }

    #[test]
    fn visual_uppercase_change_keys_handle_linewise_blockwise_and_undo() {
        // C in v/V and R in v/V/Ctrl-v change whole lines and undo in 1 step
        // back to the pre-operator cursor without leaving an extra blank line.
        for (enter, op) in [
            (key('v'), shift_key('C')),
            (shift_key('V'), shift_key('C')),
            (key('v'), shift_key('R')),
            (shift_key('V'), shift_key('R')),
            (ctrl_key('v'), shift_key('R')),
        ] {
            let mut editor = Editor::default();
            editor.replace_buffer_content("alpha\nbeta\ngamma\n");
            editor.cursor.col = 2;

            handle_key(&mut editor, enter);
            handle_key(&mut editor, key('j'));
            handle_key(&mut editor, op);

            assert_eq!(editor.mode, Mode::Insert);
            assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
            assert_eq!(
                editor.registers.get(None),
                Some(&RegisterContent::Lines("alpha\nbeta\n".to_string()))
            );

            handle_key(&mut editor, key('Z'));
            handle_key(&mut editor, esc_key());

            assert_eq!(editor.mode, Mode::Normal);
            assert_eq!(editor.buffer().content(), "Z\ngamma\n");

            handle_key(&mut editor, key('u'));
            assert_eq!(editor.buffer().content(), "alpha\nbeta\ngamma\n");
            assert_eq!((editor.cursor.line, editor.cursor.col), (1, 2));
        }

        // Linewise V starting at col 0 restores cursor to (1, 0) on undo.
        for op in [shift_key('C'), shift_key('R')] {
            let mut editor = Editor::default();
            editor.replace_buffer_content("alpha\nbeta\ngamma\n");
            handle_key(&mut editor, shift_key('V'));
            handle_key(&mut editor, key('j'));
            handle_key(&mut editor, op);
            handle_key(&mut editor, key('Z'));
            handle_key(&mut editor, esc_key());
            handle_key(&mut editor, key('u'));
            assert_eq!(editor.buffer().content(), "alpha\nbeta\ngamma\n");
            assert_eq!((editor.cursor.line, editor.cursor.col), (1, 0));
        }

        // Ctrl-v + C deletes from the left edge to EOL and replays typed
        // insert text onto every line of the block on Escape.
        let mut block_c = Editor::default();
        block_c.replace_buffer_content("alpha\nbravo\ncharlie\n");
        block_c.cursor.col = 1;

        handle_key(&mut block_c, ctrl_key('v'));
        handle_key(&mut block_c, key('j'));
        handle_key(&mut block_c, key('j'));
        handle_key(&mut block_c, key('l'));
        handle_key(&mut block_c, shift_key('C'));

        assert_eq!(block_c.mode, Mode::Insert);
        assert_eq!((block_c.cursor.line, block_c.cursor.col), (0, 1));
        assert_eq!(
            block_c.registers.get(None),
            Some(&RegisterContent::Chars("lpha\nravo\nharlie".to_string()))
        );

        handle_key(&mut block_c, key('X'));
        handle_key(&mut block_c, key('Y'));
        handle_key(&mut block_c, esc_key());

        assert_eq!(block_c.mode, Mode::Normal);
        assert_eq!(block_c.buffer().content(), "aXY\nbXY\ncXY\n");
        assert_eq!((block_c.cursor.line, block_c.cursor.col), (0, 2));

        handle_key(&mut block_c, key('u'));
        assert_eq!(block_c.buffer().content(), "alpha\nbravo\ncharlie\n");
        assert_eq!((block_c.cursor.line, block_c.cursor.col), (0, 1));
    }

    #[test]
    fn visual_block_change_skips_short_lines_and_supports_undo() {
        // Lines shorter than `left` (`x`) are skipped; lines ending right at
        // `left` (`ab`, len == 2) append at `left`, matching Neovim.
        for (op, initial, expected) in [
            (shift_key('C'), "abcdef\nx\nghijkl\n", "abXY\nx\nghXY\n"),
            (key('c'), "abcdef\nx\nghijkl\n", "abXYdef\nx\nghXYjkl\n"),
            (shift_key('C'), "abcdef\nab\nghijkl\n", "abXY\nabXY\nghXY\n"),
            (key('c'), "abcdef\nab\nghi\n", "abXYdef\nabXY\nghXY\n"),
        ] {
            let mut editor = Editor::default();
            editor.replace_buffer_content(initial);

            handle_key(&mut editor, key('l'));
            handle_key(&mut editor, key('l'));
            handle_key(&mut editor, ctrl_key('v'));
            handle_key(&mut editor, key('j'));
            handle_key(&mut editor, key('j'));
            handle_key(&mut editor, op);

            assert_eq!(editor.mode, Mode::Insert);
            assert_eq!((editor.cursor.line, editor.cursor.col), (0, 2));

            handle_key(&mut editor, key('X'));
            handle_key(&mut editor, key('Y'));
            handle_key(&mut editor, esc_key());

            assert_eq!(editor.mode, Mode::Normal);
            assert_eq!(editor.buffer().content(), expected);
            assert_eq!((editor.cursor.line, editor.cursor.col), (0, 3));

            handle_key(&mut editor, key('u'));
            assert_eq!(editor.buffer().content(), initial);
            assert_eq!((editor.cursor.line, editor.cursor.col), (0, 2));
        }
    }

    #[test]
    fn visual_uppercase_paste_preserves_unnamed_and_yank_registers_and_supports_undo() {
        // Charwise v + P keeps "" and "0 intact so subsequent P/p pastes the same yank.
        let mut charwise = Editor::default();
        charwise.replace_buffer_content("one two three\n");
        handle_key(&mut charwise, key('y'));
        handle_key(&mut charwise, key('i'));
        handle_key(&mut charwise, key('w'));
        handle_key(&mut charwise, key('w'));
        handle_key(&mut charwise, key('v'));
        handle_key(&mut charwise, key('e'));
        handle_key(&mut charwise, shift_key('P'));

        assert_eq!(charwise.mode, Mode::Normal);
        assert_eq!(charwise.buffer().content(), "one one three\n");
        assert_eq!((charwise.cursor.line, charwise.cursor.col), (0, 6));
        assert_eq!(
            charwise.registers.get(None),
            Some(&RegisterContent::Chars("one".to_string()))
        );
        assert_eq!(
            charwise.registers.get(Some('0')),
            Some(&RegisterContent::Chars("one".to_string()))
        );

        handle_key(&mut charwise, key('w'));
        handle_key(&mut charwise, key('v'));
        handle_key(&mut charwise, key('e'));
        handle_key(&mut charwise, shift_key('P'));
        assert_eq!(charwise.buffer().content(), "one one one\n");
        assert_eq!(
            charwise.registers.get(None),
            Some(&RegisterContent::Chars("one".to_string()))
        );

        handle_key(&mut charwise, key('u'));
        assert_eq!(charwise.buffer().content(), "one one three\n");
        assert_eq!((charwise.cursor.line, charwise.cursor.col), (0, 8));

        // Linewise V + P keeps "" intact and lands on the first non-blank.
        let mut linewise = Editor::default();
        linewise.replace_buffer_content("  alpha\n  beta\n  gamma\n");
        handle_key(&mut linewise, key('y'));
        handle_key(&mut linewise, key('y'));
        handle_key(&mut linewise, key('j'));
        handle_key(&mut linewise, shift_key('V'));
        handle_key(&mut linewise, shift_key('P'));

        assert_eq!(linewise.buffer().content(), "  alpha\n  alpha\n  gamma\n");
        assert_eq!((linewise.cursor.line, linewise.cursor.col), (1, 2));
        assert_eq!(
            linewise.registers.get(None),
            Some(&RegisterContent::Lines("  alpha\n".to_string()))
        );
        handle_key(&mut linewise, key('u'));
        assert_eq!(linewise.buffer().content(), "  alpha\n  beta\n  gamma\n");

        // Blockwise Ctrl-v + P replaces the block without overwriting "".
        let mut blockwise = Editor::default();
        blockwise.replace_buffer_content("aXc\naXd\n123\n456\n");
        handle_key(&mut blockwise, key('l'));
        handle_key(&mut blockwise, ctrl_key('v'));
        handle_key(&mut blockwise, key('j'));
        handle_key(&mut blockwise, key('y'));
        handle_key(&mut blockwise, key('j'));
        handle_key(&mut blockwise, key('j'));
        handle_key(&mut blockwise, ctrl_key('v'));
        handle_key(&mut blockwise, key('j'));
        handle_key(&mut blockwise, shift_key('P'));

        assert_eq!(blockwise.buffer().content(), "aXc\naXd\n1X3\n4X6\n");
        assert_eq!((blockwise.cursor.line, blockwise.cursor.col), (2, 1));
        assert_eq!(
            blockwise.registers.get(None),
            Some(&RegisterContent::Chars("X\nX".to_string()))
        );
        handle_key(&mut blockwise, key('u'));
        assert_eq!(blockwise.buffer().content(), "aXc\naXd\n123\n456\n");

        // Explicit named register P leaves unnamed, "0, named, and clipboard registers intact.
        let mut named = Editor::default();
        named.replace_buffer_content("hello world\n");
        named
            .registers
            .yank(None, RegisterContent::Chars("kept".to_string()));
        named
            .registers
            .set(Some('a'), RegisterContent::Chars("nevi".to_string()));
        named.enter_visual_mode();
        named.apply_motion(Motion::WordEnd, 1);
        named.input_state.selected_register = Some('a');
        handle_key(&mut named, shift_key('P'));
        assert_eq!(named.buffer().content(), "nevi world\n");
        assert_eq!(
            named.registers.get(None),
            Some(&RegisterContent::Chars("kept".to_string()))
        );
        assert_eq!(
            named.registers.get(Some('0')),
            Some(&RegisterContent::Chars("kept".to_string()))
        );
        assert_eq!(
            named.registers.get(Some('a')),
            Some(&RegisterContent::Chars("nevi".to_string()))
        );
        assert_eq!(
            named.registers.get_content(None),
            Some(RegisterContent::Chars("kept".to_string()))
        );
    }

    #[test]
    fn visual_count_follows_a_mapped_motion_but_expires_on_exit_or_command() {
        let mut settings = Settings::default();
        for (from, to) in [("q", "_"), ("0", "$"), ("t", ":set number<CR>")] {
            settings.keymap.visual.push(KeymapEntry {
                from: from.to_string(),
                to: to.to_string(),
            });
        }
        let mut editor = Editor::new(settings);
        editor.replace_buffer_content("a\n b\n  c\n");
        for ch in "v10q".chars() {
            handle_key(&mut editor, key(ch));
        }
        assert_eq!((editor.cursor.line, editor.cursor.col), (2, 2));
        handle_key(&mut editor, key('2'));
        handle_key(&mut editor, key('t'));
        assert_eq!(editor.input_state.count, None);
        handle_key(&mut editor, key('2'));
        editor.exit_visual_mode();
        assert_eq!(editor.input_state.count, None);
    }

    #[test]
    fn visual_keymap_can_override_change_with_paste() {
        let mut settings = Settings::default();
        settings.keymap.visual.push(KeymapEntry {
            from: "s".to_string(),
            to: "p".to_string(),
        });
        let mut editor = Editor::new(settings);
        editor.replace_buffer_content("hello world\n");
        editor
            .registers
            .yank(Some('a'), RegisterContent::Chars("nevi".to_string()));

        editor.enter_visual_mode();
        editor.apply_motion(Motion::WordEnd, 1);
        editor.input_state.selected_register = Some('a');
        handle_key(&mut editor, key('s'));

        assert_eq!(editor.buffer().content(), "nevi world\n");
        assert_eq!(editor.mode, Mode::Normal);
    }

    #[test]
    fn visual_keymap_can_override_change_with_surround() {
        let mut settings = Settings::default();
        settings.keymap.visual.push(KeymapEntry {
            from: "s".to_string(),
            to: "S".to_string(),
        });
        let mut editor = Editor::new(settings);
        editor.replace_buffer_content("hello\n");

        editor.enter_visual_mode();
        editor.apply_motion(Motion::WordEnd, 1);
        handle_key(&mut editor, key('s'));
        handle_key(&mut editor, key('"'));

        assert_eq!(editor.buffer().content(), "\"hello\"\n");
        assert_eq!(editor.mode, Mode::Normal);
    }

    #[test]
    fn ys_line_surrounds_current_line() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("hello\n");

        handle_key(&mut editor, key('y'));
        handle_key(&mut editor, key('s'));
        handle_key(&mut editor, key('s'));
        handle_key(&mut editor, key(')'));

        assert_eq!(editor.buffer().content(), "(hello)\n");
    }

    #[test]
    fn ys_motion_surrounds_motion_range() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("hello world\n");

        handle_key(&mut editor, key('y'));
        handle_key(&mut editor, key('s'));
        handle_key(&mut editor, shift_key('$'));
        handle_key(&mut editor, key('"'));

        assert_eq!(editor.buffer().content(), "\"hello world\"\n");
    }

    #[test]
    fn ds_and_cs_find_no_pair_in_an_empty_buffer() {
        // A new file, and a file emptied with `dG`.
        for (text, keys) in [
            ("", "ds("),
            ("", "cs(["),
            ("a\nb\n", "dGds("),
            ("a\nb\n", "dGcs(["),
        ] {
            let mut editor = Editor::default();
            editor.replace_buffer_content(text);
            for key in crate::input::key_notation::parse_key_sequence(keys).expect("keys") {
                handle_key(&mut editor, key);
            }
            assert_eq!(editor.buffer().content(), "", "{keys}");
            assert_eq!(
                editor.status_message.as_deref(),
                Some("No surrounding ( found"),
                "{keys}"
            );
        }
    }

    #[test]
    fn ds_and_cs_use_the_pair_ending_at_the_cursor() {
        for (text, keys, expected) in [
            ("(abc)\n", "$ds)", "abc\n"),
            ("a(b(c)d)e\n", "f)ds)", "a(bcd)e\n"),
            ("a(b(c)d)e\n", "f)cs)]", "a(b[c]d)e\n"),
            ("a(b(c\n)d)e\n", "j0cs)]", "a(b[c\n]d)e\n"),
            ("(a(b)c)\n", "$ds)", "a(b)c\n"),
            ("\\[Println]\n", "$ds]", "\\[Println]\n"),
            ("(x\\)\n", "$ds)", "(x\\)\n"),
            ("(x\\\\)\n", "$ds)", "x\\\\\n"),
            ("((x\\)y))\n", "f)cs)]", "([x\\)y])\n"),
            ("(a\\(\nb)\n", "G$ds)", "a\\(\nb\n"),
            ("(\")\")\n", "f)ds)", "\")\"\n"),
            ("(\")\")\n", "$ds)", "(\")\")\n"),
            ("(')')\n", "f)ds)", "')'\n"),
            ("('\"', \"x\\\")y\")\n", "f)ds)", "'\"', \"x\\\")y\"\n"),
            ("(a\"b)\n", "$ds)", "a\"b\n"),
        ] {
            let mut editor = Editor::default();
            editor.replace_buffer_content(text);
            for key in crate::input::key_notation::parse_key_sequence(keys).expect("keys") {
                handle_key(&mut editor, key);
            }
            assert_eq!(editor.buffer().content(), expected, "{text:?} {keys}");
        }
    }

    fn without_ansi(raw: &str) -> String {
        let mut plain = String::new();
        let mut it = raw.chars().peekable();
        while let Some(c) = it.next() {
            if c == '\u{1b}' {
                while let Some(&n) = it.peek() {
                    it.next();
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                plain.push(c);
            }
        }
        plain
    }

    #[test]
    fn counted_zt_keeps_relative_numbers_anchored_to_the_cursor() {
        // The renderer reads the pane's copy of the cursor for relative
        // numbers. A count jump that moved only the editor's cursor left
        // the mirror at line 1, so every gutter showed its raw line index
        // (49 next to "line 050") instead of a distance.
        let mut editor = Editor::default();
        let content: String = (1..=100).map(|i| format!("line {i:03}\n")).collect();
        editor.replace_buffer_content(&content);
        editor.settings.editor.relative_numbers = true;
        editor.set_size(80, 24);
        editor.update_pane_rects();
        for k in [key('g'), key('g'), key('5'), key('0'), key('z'), key('t')] {
            handle_key(&mut editor, k);
        }
        assert_eq!(editor.cursor.line, 49);
        assert_eq!(
            editor.panes()[editor.active_pane_idx()].cursor,
            editor.cursor
        );

        let plain = without_ansi(&render_editor_to_string(&editor));
        assert!(
            plain.contains(" 50 line 050"),
            "cursor row shows its absolute number"
        );
        assert!(plain.contains("  1 line 049"), "row above shows distance 1");
        assert!(plain.contains("  1 line 051"), "row below shows distance 1");
        assert!(!plain.contains(" 49 line 050"), "stale mirror symptom");
    }

    #[test]
    fn z_enter_moves_the_pane_cursor_column_too() {
        let mut editor = Editor::default();
        editor.replace_buffer_content("    a\n    b\n");
        handle_key(&mut editor, key('j'));
        handle_key(&mut editor, key('$'));
        handle_key(&mut editor, key('z'));
        handle_key(
            &mut editor,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!((editor.cursor.line, editor.cursor.col), (1, 4));
        assert_eq!(
            editor.panes()[editor.active_pane_idx()].cursor,
            editor.cursor
        );
    }

    // `:new`/`:touch` on a path that already exists must open it (Vim's
    // `:new file` opens the file in a split) rather than truncate it to
    // zero bytes on the way to opening it.
    #[test]
    fn new_file_command_opens_an_existing_file_instead_of_truncating_it() {
        let tmp = unique_temp_dir("nevi_new_existing");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("keep.txt");
        std::fs::write(&path, "keep me\n").expect("write keep");
        let mut editor = Editor::default();

        execute_command(&mut editor, Command::NewFile(path.clone()));

        assert_eq!(
            std::fs::read_to_string(&path).expect("read keep"),
            "keep me\n"
        );
        assert_eq!(editor.buffer().path.as_ref(), Some(&path));
        assert_eq!(editor.buffer().content(), "keep me\n");
        assert_eq!(
            editor.status_message.as_deref(),
            Some(format!("Opened existing: {}", path.display()).as_str())
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn new_file_command_creates_and_opens_a_missing_file() {
        let tmp = unique_temp_dir("nevi_new_missing");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("fresh.txt");
        let mut editor = Editor::default();

        execute_command(&mut editor, Command::NewFile(path.clone()));

        assert_eq!(std::fs::read_to_string(&path).expect("read fresh"), "");
        assert_eq!(editor.buffer().path.as_ref(), Some(&path));
        assert_eq!(editor.buffer().content(), "");
        assert_eq!(
            editor.status_message.as_deref(),
            Some(format!("Created: {}", path.display()).as_str())
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn new_file_command_creates_missing_parent_directories() {
        let tmp = unique_temp_dir("nevi_new_nested");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("sub").join("dir").join("deep.txt");
        let mut editor = Editor::default();

        execute_command(&mut editor, Command::NewFile(path.clone()));

        assert!(path.is_file());
        assert_eq!(editor.buffer().path.as_ref(), Some(&path));
        assert_eq!(
            editor.status_message.as_deref(),
            Some(format!("Created: {}", path.display()).as_str())
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // `:rename`/`:mv` onto a path that already exists must refuse, since
    // `fs::rename` replaces the destination silently on Unix.
    #[test]
    fn rename_file_command_refuses_to_overwrite_an_existing_file() {
        let tmp = unique_temp_dir("nevi_rename_existing");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let source = tmp.join("a.txt");
        let taken = tmp.join("b.txt");
        std::fs::write(&source, "a\n").expect("write a");
        std::fs::write(&taken, "b\n").expect("write b");
        let mut editor = Editor::default();
        editor.open_file(source.clone()).expect("open a");

        execute_command(&mut editor, Command::RenameFile(taken.clone()));

        assert_eq!(std::fs::read_to_string(&taken).expect("read b"), "b\n");
        assert_eq!(std::fs::read_to_string(&source).expect("read a"), "a\n");
        assert_eq!(editor.buffer().path.as_ref(), Some(&source));
        assert!(
            editor
                .status_message
                .as_deref()
                .unwrap_or_default()
                .contains("already exists")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // A case-only rename names the same inode on case-insensitive
    // filesystems (macOS), so it must not be mistaken for an overwrite.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "is_same_file compares paths, so a case-only rename looks like an overwrite; see WINDOWS.md"
    )]
    fn rename_file_command_allows_a_case_only_rename() {
        let tmp = unique_temp_dir("nevi_rename_case_only");
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let source = tmp.join("Notes.txt");
        let target = tmp.join("notes.txt");
        std::fs::write(&source, "notes\n").expect("write source");
        let mut editor = Editor::default();
        editor.open_file(source.clone()).expect("open source");

        execute_command(&mut editor, Command::RenameFile(target.clone()));

        assert_eq!(editor.buffer().path.as_ref(), Some(&target));
        assert_eq!(
            std::fs::read_to_string(&target).expect("read target"),
            "notes\n"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// An editor whose `.ts` files use `tab_width = 2` from languages.toml
    /// while the global `tab_width` stays 4.
    fn two_space_typescript_editor() -> Editor {
        use crate::config::{LanguageConfig, LanguagesConfig};
        let mut editor = Editor::default();
        editor.settings.editor.tab_width = 4;
        editor.languages_config = LanguagesConfig {
            languages: std::collections::HashMap::from([(
                "typescript".to_string(),
                LanguageConfig {
                    formatter: None,
                    tab_width: Some(2),
                },
            )]),
        };
        editor
    }

    #[test]
    fn language_tab_width_drives_insert_tab_and_shift_operators() {
        let mut editor = two_space_typescript_editor();
        editor.set_buffer_path(PathBuf::from("/tmp/nevi_lang_tab/main.ts"));
        editor.replace_buffer_content("x\n");

        handle_key(&mut editor, key('i'));
        handle_key(&mut editor, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        handle_key(&mut editor, esc_key());
        assert_eq!(editor.buffer().content(), "  x\n", "insert-mode Tab");

        handle_key(&mut editor, key('>'));
        handle_key(&mut editor, key('>'));
        assert_eq!(editor.buffer().content(), "    x\n", ">>");

        handle_key(&mut editor, key('<'));
        handle_key(&mut editor, key('<'));
        assert_eq!(editor.buffer().content(), "  x\n", "<<");
    }

    #[test]
    fn language_tab_width_drives_open_line_after_brace() {
        let mut editor = two_space_typescript_editor();
        editor.set_buffer_path(PathBuf::from("/tmp/nevi_lang_tab/main.ts"));
        editor.replace_buffer_content("if (x) {\n}\n");

        handle_key(&mut editor, key('o'));
        handle_key(&mut editor, key('y'));
        handle_key(&mut editor, esc_key());

        assert_eq!(editor.buffer().content(), "if (x) {\n  y\n}\n");
    }

    #[test]
    fn split_panes_draw_tabs_with_their_own_language_width() {
        for wrap in [false, true] {
            let tmp = unique_temp_dir("nevi_split_lang_tab");
            std::fs::create_dir_all(&tmp).expect("create temp dir");
            let ts = tmp.join("a.ts");
            let rs = tmp.join("b.rs");
            std::fs::write(&ts, "\tTSX\n").expect("write ts");
            std::fs::write(&rs, "\tRSX\n").expect("write rs");

            let mut editor = two_space_typescript_editor();
            editor.settings.editor.wrap = wrap;
            editor.set_size(80, 12);
            editor.open_file(ts).expect("open ts");
            editor.vsplit(Some(rs)).expect("vsplit rs");

            let rendered = render_editor_to_string(&editor);
            let row = (0..12)
                .map(|r| screen_row_text(&rendered, r))
                .find(|row| row.contains("TSX") && row.contains("RSX"))
                .unwrap_or_else(|| panic!("both panes on one row (wrap={wrap})"));
            let indent = |marker: &str| {
                let at = row.find(marker).unwrap();
                let before = &row[..at];
                before.len() - before.trim_end().len()
            };
            assert_eq!(
                indent("TSX"),
                2 + 1,
                "ts pane tab width (wrap={wrap}): {row:?}"
            );
            assert_eq!(
                indent("RSX"),
                4 + 1,
                "rs pane tab width (wrap={wrap}): {row:?}"
            );

            let _ = std::fs::remove_dir_all(&tmp);
        }
    }
}
