#[cfg(test)]
mod highlight_budget_tests;
mod highlighter;
#[cfg(test)]
mod ruby_heredoc_tests;
mod scanner_guard;
mod theme;
mod timed_parse;

pub use highlighter::{HIGHLIGHT_QUERY_BUDGET, HighlightSpan};
pub use theme::{HighlightGroup, SyntaxStyle, Theme};

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::time::{Duration, Instant};
use tree_sitter::{Parser, Query, Tree};

use crate::editor::Buffer;

pub const MAX_HIGHLIGHT_LINES: usize = 200_000;
pub const MAX_HIGHLIGHT_CHARS: usize = 2_000_000;

/// Time all highlight queries of one drawn frame may take together. Lines
/// that each stay under the per-line budget can still add up to a frozen
/// screen. A screen of dense but ordinary 16 KB lines needs about 220 ms.
pub const HIGHLIGHT_FRAME_BUDGET: Duration = Duration::from_millis(250);

/// Budgets a new `SyntaxManager` starts with, as (per line, per frame).
#[cfg(not(test))]
const DEFAULT_HIGHLIGHT_BUDGETS: (Duration, Duration) =
    (HIGHLIGHT_QUERY_BUDGET, HIGHLIGHT_FRAME_BUDGET);
/// Tests run on loaded machines where a scheduler stall must not turn
/// highlighting off in the middle of an unrelated test. Tests of the budgets
/// set the real values themselves.
#[cfg(test)]
const DEFAULT_HIGHLIGHT_BUDGETS: (Duration, Duration) =
    (Duration::from_secs(30), Duration::from_secs(30));

/// Parse time limits a new `SyntaxManager` starts with, as (base, per byte).
#[cfg(not(test))]
const DEFAULT_PARSE_BUDGET: (Duration, Duration) = timed_parse::PARSE_BUDGET;
/// Like the highlight budgets, tests get a limit no machine will reach.
#[cfg(test)]
const DEFAULT_PARSE_BUDGET: (Duration, Duration) = (Duration::from_secs(30), Duration::ZERO);

/// Shown once per buffer when its parse or highlight query runs out of time.
pub const SLOW_HIGHLIGHT_MESSAGE: &str = "Syntax highlighting off: file too slow to highlight";

fn to_input_edit(edit: &crate::editor::BufferEdit) -> tree_sitter::InputEdit {
    tree_sitter::InputEdit {
        start_byte: edit.start_byte,
        old_end_byte: edit.old_end_byte,
        new_end_byte: edit.new_end_byte,
        start_position: tree_sitter::Point {
            row: edit.start_point.0,
            column: edit.start_point.1,
        },
        old_end_position: tree_sitter::Point {
            row: edit.old_end_point.0,
            column: edit.old_end_point.1,
        },
        new_end_position: tree_sitter::Point {
            row: edit.new_end_point.0,
            column: edit.new_end_point.1,
        },
    }
}

pub fn exceeds_highlight_limits(line_count: usize, char_count: usize) -> bool {
    line_count > MAX_HIGHLIGHT_LINES || char_count > MAX_HIGHLIGHT_CHARS
}

/// Manages syntax highlighting for a buffer
pub struct SyntaxManager {
    /// Tree-sitter parser
    parser: Parser,
    /// Parsed syntax tree
    tree: Option<Tree>,
    /// Highlight query for the current language
    query: Option<Query>,
    /// Current language name
    language: Option<String>,
    /// Color theme
    theme: Theme,
    /// Cached source text (for querying)
    source_cache: String,
    /// Line start byte offsets for source_cache
    line_start_bytes: Vec<usize>,
    /// Cached highlights per line
    highlight_cache: RefCell<Vec<Option<Vec<HighlightSpan>>>>,
    /// Version for which the cache is valid
    cache_version: Cell<u64>,
    /// Version of the buffer last parsed
    parse_version: u64,
    /// Sorted function boundaries for `]m`-family motions, computed lazily
    /// from the current tree (the collecting walk costs ~5ms on a 13k-line
    /// file, so keypresses after the first are a binary search). Cleared on
    /// every parse rather than version-keyed: parse_version mirrors
    /// buffer.version(), which can collide across buffer switches.
    method_boundaries: RefCell<Option<crate::method_motion::MethodBoundaries>>,
    /// (buffer id, language) the current tree was parsed from. Incremental
    /// reparse is only safe when both still match; anything else falls back
    /// to a full parse.
    incremental_identity: Option<(u64, String)>,
    /// Time each line's highlight query may take.
    highlight_budget: Duration,
    /// Time all queries of one frame may take together.
    frame_highlight_budget: Duration,
    /// Query time spent since `begin_highlight_frame` or the last parse.
    frame_highlight_spent: Cell<Duration>,
    /// Set when a query ran out of time or the frame's queries did. Every
    /// line then gets no highlighting without querying, so a slow tree costs
    /// one overrun per parse instead of one per visible line. Cleared on the
    /// next parse, so fixing the file brings the colours back.
    highlight_budget_hit: Cell<bool>,
    /// Buffer the slow-highlight message was last shown for, so editing a
    /// file that stays slow does not repeat it.
    slow_notice_buffer: Option<u64>,
    /// Time a parse may take, as (base, per byte of source).
    parse_budget: (Duration, Duration),
    /// Buffer whose last parse ran out of time. It has no tree, so
    /// `incremental_identity` cannot name it for the slow-highlight message.
    slow_parse_buffer: Option<u64>,
}

/// Kill switch: NEVI_INCREMENTAL_PARSE=0 forces full reparses, in case an
/// incremental corruption slips past the equivalence tests in the wild.
fn incremental_parse_disabled() -> bool {
    static DISABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DISABLED
        .get_or_init(|| std::env::var("NEVI_INCREMENTAL_PARSE").is_ok_and(|value| value == "0"))
}

impl SyntaxManager {
    /// Create a new syntax manager
    pub fn new() -> Self {
        Self {
            parser: Parser::new(),
            tree: None,
            query: None,
            language: None,
            theme: Theme::default(),
            source_cache: String::new(),
            line_start_bytes: Vec::new(),
            highlight_cache: RefCell::new(Vec::new()),
            cache_version: Cell::new(0),
            parse_version: 0,
            method_boundaries: RefCell::new(None),
            incremental_identity: None,
            highlight_budget: DEFAULT_HIGHLIGHT_BUDGETS.0,
            frame_highlight_budget: DEFAULT_HIGHLIGHT_BUDGETS.1,
            frame_highlight_spent: Cell::new(Duration::ZERO),
            highlight_budget_hit: Cell::new(false),
            slow_notice_buffer: None,
            parse_budget: DEFAULT_PARSE_BUDGET,
            slow_parse_buffer: None,
        }
    }

    /// Detect language from file path and set up parser
    pub fn set_language_from_path(&mut self, path: &Path) {
        self.set_language_from_path_and_first_line(path, None);
    }

    /// Detect language from path, then the first line (shebang) if the path is unknown.
    pub fn set_language_from_path_and_first_line(&mut self, path: &Path, first_line: Option<&str>) {
        let extension = path.extension().and_then(|e| e.to_str());

        if is_ruby_path(path, extension) {
            self.set_ruby_language();
            return;
        }

        if is_shell_path(path) {
            self.set_shell_language();
            return;
        }

        match extension {
            Some("rs") => self.set_rust_language(),
            Some("js") | Some("mjs") | Some("cjs") => self.set_javascript_language(),
            Some("jsx") => self.set_javascript_language(), // JSX uses same parser
            Some("ts") | Some("mts") | Some("cts") => self.set_typescript_language(),
            Some("tsx") => self.set_tsx_language(),
            Some("css") => self.set_css_language(),
            Some("scss") | Some("sass") => self.set_scss_language(),
            Some("json") | Some("jsonc") => self.set_json_language(),
            Some("md") | Some("markdown") => self.set_markdown_language(),
            Some("toml") => self.set_toml_language(),
            Some("yaml") | Some("yml") => self.set_yaml_language(),
            Some("html") | Some("htm") => self.set_html_language(),
            Some("py") | Some("pyi") | Some("pyw") => self.set_python_language(),
            Some("php") => self.set_php_language(),
            Some("go") => self.set_go_language(),
            Some("swift") => self.set_swift_language(),
            Some("typ") => self.set_typst_language(),
            _ => {
                if first_line.is_some_and(shebang_is_shell) {
                    self.set_shell_language();
                    return;
                }
                self.clear_language();
            }
        }
    }

    /// Detect language from optional file path
    pub fn set_language_from_path_option(&mut self, path: Option<&std::path::PathBuf>) {
        self.set_language_from_path_option_and_first_line(path, None);
    }

    pub fn set_language_from_path_option_and_first_line(
        &mut self,
        path: Option<&std::path::PathBuf>,
        first_line: Option<&str>,
    ) {
        if let Some(p) = path {
            self.set_language_from_path_and_first_line(p, first_line);
        } else if first_line.is_some_and(shebang_is_shell) {
            self.set_shell_language();
        } else {
            self.clear_language();
        }
    }

    fn clear_language(&mut self) {
        self.language = None;
        self.query = None;
        self.tree = None;
        self.incremental_identity = None;
        self.source_cache.clear();
        self.line_start_bytes.clear();
        self.highlight_cache.borrow_mut().clear();
        self.cache_version.set(0);
        self.parse_version = 0;
    }

    /// Set up Rust language parser
    fn set_rust_language(&mut self) {
        let language = tree_sitter_rust::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("rust".to_string());

                // Create the highlight query
                let query_source = highlighter::rust_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        // Query failed - store error for debugging
                        self.language = Some(format!("rust (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("rust (lang error: {:?})", e));
            }
        }
    }

    /// Set up JavaScript language parser
    fn set_javascript_language(&mut self) {
        let language = tree_sitter_javascript::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("javascript".to_string());

                let query_source = highlighter::javascript_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("javascript (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("javascript (lang error: {:?})", e));
            }
        }
    }

    /// Set up TypeScript language parser
    fn set_typescript_language(&mut self) {
        let language = tree_sitter_typescript::LANGUAGE_TYPESCRIPT;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("typescript".to_string());

                let query_source = highlighter::typescript_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("typescript (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("typescript (lang error: {:?})", e));
            }
        }
    }

    /// Set up TSX (TypeScript + JSX) language parser
    fn set_tsx_language(&mut self) {
        let language = tree_sitter_typescript::LANGUAGE_TSX;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("tsx".to_string());

                let query_source = highlighter::tsx_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("tsx (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("tsx (lang error: {:?})", e));
            }
        }
    }

    /// Set up CSS language parser
    fn set_css_language(&mut self) {
        let language = tree_sitter_css::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("css".to_string());

                let query_source = highlighter::css_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("css (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("css (lang error: {:?})", e));
            }
        }
    }

    /// Set up SCSS/Sass highlighting.
    ///
    /// This currently reuses the CSS grammar and SCSS query path. It preserves
    /// the filetype name so language-aware behavior does not collapse SCSS into
    /// plain CSS.
    fn set_scss_language(&mut self) {
        let language = tree_sitter_css::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("scss".to_string());

                let query_source = highlighter::scss_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("scss (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("scss (lang error: {:?})", e));
            }
        }
    }

    /// Set up JSON language parser
    fn set_json_language(&mut self) {
        let language = tree_sitter_json::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("json".to_string());

                let query_source = highlighter::json_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("json (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("json (lang error: {:?})", e));
            }
        }
    }

    /// Set up Markdown language parser
    fn set_markdown_language(&mut self) {
        let language = tree_sitter_md::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("markdown".to_string());

                let query_source = highlighter::markdown_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("markdown (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("markdown (lang error: {:?})", e));
            }
        }
    }

    /// Set up TOML language parser
    fn set_toml_language(&mut self) {
        let language = tree_sitter_toml_ng::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("toml".to_string());

                let query_source = highlighter::toml_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("toml (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("toml (lang error: {:?})", e));
            }
        }
    }

    /// Set up YAML language highlighting.
    /// Uses lightweight tokenization instead of tree-sitter grammar.
    fn set_yaml_language(&mut self) {
        self.language = Some("yaml".to_string());
        self.query = None;
        self.tree = None;
    }

    /// Set up HTML language parser
    fn set_html_language(&mut self) {
        let language = tree_sitter_html::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("html".to_string());

                let query_source = highlighter::html_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("html (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("html (lang error: {:?})", e));
            }
        }
    }

    /// Set up Python language parser
    fn set_python_language(&mut self) {
        let language = tree_sitter_python::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("python".to_string());

                let query_source = highlighter::python_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("python (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("python (lang error: {:?})", e));
            }
        }
    }

    /// Set up PHP language parser
    fn set_php_language(&mut self) {
        let language = tree_sitter_php::LANGUAGE_PHP;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("php".to_string());

                let query_source = highlighter::php_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("php (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("php (lang error: {:?})", e));
            }
        }
    }

    /// Set up Go language parser
    fn set_go_language(&mut self) {
        let language = tree_sitter_go::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("go".to_string());

                let query_source = highlighter::go_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("go (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("go (lang error: {:?})", e));
            }
        }
    }

    /// Set up Ruby language parser
    fn set_ruby_language(&mut self) {
        let language = tree_sitter_ruby::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("ruby".to_string());

                let query_source = highlighter::ruby_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("ruby (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("ruby (lang error: {:?})", e));
            }
        }
    }

    /// Set up Bash / POSIX shell language parser
    fn set_shell_language(&mut self) {
        let language = tree_sitter_bash::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("shell".to_string());

                let query_source = highlighter::shell_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("shell (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("shell (lang error: {:?})", e));
            }
        }
    }

    fn set_swift_language(&mut self) {
        let language = tree_sitter_swift::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("swift".to_string());

                let query_source = highlighter::swift_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("swift (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("swift (lang error: {:?})", e));
            }
        }
    }

    fn set_typst_language(&mut self) {
        let language = codebook_tree_sitter_typst::LANGUAGE;
        match self.parser.set_language(&language.into()) {
            Ok(()) => {
                self.language = Some("typst".to_string());

                let query_source = highlighter::typst_highlight_query();
                match Query::new(&language.into(), query_source) {
                    Ok(query) => {
                        self.query = Some(query);
                    }
                    Err(e) => {
                        self.language = Some(format!("typst (query error: {:?})", e));
                        self.query = None;
                    }
                }
            }
            Err(e) => {
                self.language = Some(format!("typst (lang error: {:?})", e));
            }
        }
    }

    /// Parse the buffer. Reuses the previous tree via tree-sitter's
    /// incremental parsing when the buffer's recorded edits exactly cover
    /// the span since the last parse; otherwise falls back to a full parse.
    pub fn parse(&mut self, buffer: &mut Buffer) {
        self.reset_highlight_budget();
        if self.language.is_none() {
            // No language means no tree; keep the buffer's edit queue from
            // growing without bound.
            buffer.reset_edit_history();
            return;
        }
        self.method_boundaries.replace(None);

        if self.language.as_deref() == Some("yaml") {
            self.source_cache = buffer.content();
            self.line_start_bytes.clear();
            self.line_start_bytes.push(0);
            for (idx, b) in self.source_cache.bytes().enumerate() {
                if b == b'\n' {
                    self.line_start_bytes.push(idx + 1);
                }
            }
            self.tree = None;
            self.query = None;
            self.incremental_identity = None;
            buffer.reset_edit_history();
            self.parse_version = buffer.version();
            self.cache_version.set(self.parse_version);
            self.highlight_cache
                .replace(vec![None; self.line_start_bytes.len()]);
            return;
        }

        if exceeds_highlight_limits(buffer.len_lines(), buffer.len_chars()) {
            self.skip_parse(buffer);
            return;
        }

        // Convert buffer to string for parsing
        self.source_cache = buffer.content();
        // Checked on every reparse, since an edit can add nesting too.
        if self.scanner_would_overflow(&self.source_cache) {
            self.skip_parse(buffer);
            return;
        }
        self.line_start_bytes.clear();
        self.line_start_bytes.push(0);
        for (idx, b) in self.source_cache.bytes().enumerate() {
            if b == b'\n' {
                self.line_start_bytes.push(idx + 1);
            }
        }
        // Reuse the old tree when it belongs to this exact buffer and
        // language AND the buffer's edit queue covers precisely the span
        // since the last parse. tree.edit() maps the old tree onto the new
        // byte layout; tree-sitter then re-lexes only around the changes.
        let identity = (buffer.id(), self.language.clone().unwrap_or_default());
        let mut old_tree = None;
        // The Bash grammar can produce different trees for batched heredoc
        // edits even with correct InputEdit coordinates. Keep shell files on
        // full parsing until that grammar's incremental behavior is reliable.
        if self.language.as_deref() != Some("shell")
            && !incremental_parse_disabled()
            && self.incremental_identity.as_ref() == Some(&identity)
            // Avoid doing both parses on every edit while an error persists.
            && self.tree.as_ref().is_some_and(|tree| !tree.root_node().has_error())
        {
            if let (Some(mut tree), Some(edits)) = (
                self.tree.take(),
                buffer.take_edits_since(self.parse_version),
            ) {
                for edit in &edits {
                    tree.edit(&to_input_edit(edit));
                }
                old_tree = Some(tree);
            }
        }
        if old_tree.is_none() {
            buffer.reset_edit_history();
        }
        // Both parses below share one time limit.
        let deadline =
            Instant::now() + timed_parse::parse_budget(self.parse_budget, self.source_cache.len());
        let mut parsed = timed_parse::parse_before(
            &mut self.parser,
            &self.source_cache,
            old_tree.as_ref(),
            deadline,
        );
        // Error recovery can choose a different tree when it reuses nodes
        // (for example a JS function expression vs declaration). Preserve
        // full-parse behavior while the user is typing incomplete syntax.
        if old_tree.is_some() && matches!(&parsed, Ok(Some(tree)) if tree.root_node().has_error()) {
            parsed =
                timed_parse::parse_before(&mut self.parser, &self.source_cache, None, deadline);
        }
        let Ok(tree) = parsed else {
            // Drawn as plain text; the next parse tries again from scratch.
            self.skip_parse(buffer);
            self.slow_parse_buffer = Some(buffer.id());
            return;
        };
        self.tree = tree;
        self.incremental_identity = self.tree.is_some().then_some(identity);
        self.parse_version = buffer.version();
        self.cache_version.set(self.parse_version);
        self.highlight_cache
            .replace(vec![None; self.line_start_bytes.len()]);
    }

    /// Leave the buffer without a tree, so it shows without highlighting,
    /// the same way a file over the large-file limits does.
    fn skip_parse(&mut self, buffer: &mut Buffer) {
        self.clear_tree();
        buffer.reset_edit_history();
        self.parse_version = buffer.version();
    }

    fn clear_tree(&mut self) {
        self.tree = None;
        self.incremental_identity = None;
        self.source_cache.clear();
        self.line_start_bytes.clear();
        self.highlight_cache.borrow_mut().clear();
        self.cache_version.set(0);
    }

    /// Whether `source` is Markdown nested too deeply to hand to the parser
    /// (see `scanner_guard`).
    fn scanner_would_overflow(&self, source: &str) -> bool {
        self.language
            .as_deref()
            .is_some_and(|language| scanner_guard::too_deep_to_parse(language, source))
    }

    /// Parse string content directly (for preview panels, etc.)
    /// Designed for small content like finder preview (~150 lines max)
    pub fn parse_string(&mut self, content: &str) {
        self.reset_highlight_budget();
        if self.language.is_none() {
            return;
        }
        self.method_boundaries.replace(None);

        if self.language.as_deref() == Some("yaml") {
            self.source_cache = content.to_string();
            self.line_start_bytes.clear();
            self.line_start_bytes.push(0);
            for (idx, b) in self.source_cache.bytes().enumerate() {
                if b == b'\n' {
                    self.line_start_bytes.push(idx + 1);
                }
            }
            self.tree = None;
            self.query = None;
            self.parse_version = self.parse_version.wrapping_add(1);
            self.cache_version.set(self.parse_version);
            self.highlight_cache
                .replace(vec![None; self.line_start_bytes.len()]);
            return;
        }

        // Safety limits - preview content is already capped at ~150 lines
        // These are just failsafes in case of unexpected input
        const MAX_HIGHLIGHT_LINES: usize = 200;
        const MAX_HIGHLIGHT_CHARS: usize = 20_000;

        let line_count = content.lines().count();
        let char_count = content.chars().count();

        if line_count > MAX_HIGHLIGHT_LINES
            || char_count > MAX_HIGHLIGHT_CHARS
            || self.scanner_would_overflow(content)
        {
            self.clear_tree();
            return;
        }

        self.source_cache = content.to_string();
        self.line_start_bytes.clear();
        self.line_start_bytes.push(0);
        for (idx, b) in self.source_cache.bytes().enumerate() {
            if b == b'\n' {
                self.line_start_bytes.push(idx + 1);
            }
        }
        let deadline =
            Instant::now() + timed_parse::parse_budget(self.parse_budget, self.source_cache.len());
        let Ok(tree) =
            timed_parse::parse_before(&mut self.parser, &self.source_cache, None, deadline)
        else {
            self.clear_tree();
            return;
        };
        self.tree = tree;
        self.incremental_identity = None;
        self.parse_version = self.parse_version.wrapping_add(1);
        self.cache_version.set(self.parse_version);
        self.highlight_cache
            .replace(vec![None; self.line_start_bytes.len()]);
    }

    /// Check if syntax highlighting is available
    pub fn has_highlighting(&self) -> bool {
        self.language.as_deref() == Some("yaml") || (self.tree.is_some() && self.query.is_some())
    }

    /// Get highlights for a specific line
    pub fn get_line_highlights(&self, line: usize) -> Vec<HighlightSpan> {
        if self.language.as_deref() == Some("yaml") {
            if self.cache_version.get() != self.parse_version {
                self.highlight_cache
                    .replace(vec![None; self.line_start_bytes.len()]);
                self.cache_version.set(self.parse_version);
            } else if self.highlight_cache.borrow().len() != self.line_start_bytes.len() {
                self.highlight_cache
                    .replace(vec![None; self.line_start_bytes.len()]);
                self.cache_version.set(self.parse_version);
            }

            if let Some(cached) = self
                .highlight_cache
                .borrow()
                .get(line)
                .and_then(|entry| entry.as_ref())
            {
                return cached.clone();
            }

            let spans = highlighter::get_line_highlights_yaml(
                &self.source_cache,
                &self.line_start_bytes,
                line,
                &self.theme,
            );
            if let Some(entry) = self.highlight_cache.borrow_mut().get_mut(line) {
                *entry = Some(spans.clone());
            }
            return spans;
        }

        match (&self.tree, &self.query) {
            (Some(tree), Some(query)) => {
                if self.cache_version.get() != self.parse_version {
                    self.highlight_cache
                        .replace(vec![None; self.line_start_bytes.len()]);
                    self.cache_version.set(self.parse_version);
                } else if self.highlight_cache.borrow().len() != self.line_start_bytes.len() {
                    self.highlight_cache
                        .replace(vec![None; self.line_start_bytes.len()]);
                    self.cache_version.set(self.parse_version);
                }

                if let Some(cached) = self
                    .highlight_cache
                    .borrow()
                    .get(line)
                    .and_then(|entry| entry.as_ref())
                {
                    return cached.clone();
                }
                if self.highlight_budget_hit.get() {
                    return Vec::new();
                }

                // One budget covers both limits: the line's own, cut short
                // by whatever this frame has already spent.
                let frame_left = self
                    .frame_highlight_budget
                    .saturating_sub(self.frame_highlight_spent.get());
                let started = Instant::now();
                let result = highlighter::get_line_highlights(
                    tree,
                    query,
                    &self.source_cache,
                    &self.line_start_bytes,
                    line,
                    &self.theme,
                    self.highlight_budget.min(frame_left),
                );
                let spent = self.frame_highlight_spent.get() + started.elapsed();
                self.frame_highlight_spent.set(spent);
                match result {
                    Ok(spans) if spent < self.frame_highlight_budget => {
                        if let Some(entry) = self.highlight_cache.borrow_mut().get_mut(line) {
                            *entry = Some(spans.clone());
                        }
                        spans
                    }
                    _ => {
                        self.trip_highlight_breaker();
                        Vec::new()
                    }
                }
            }
            _ => Vec::new(),
        }
    }

    /// True once per buffer when its highlighting was turned off because the
    /// parse or the query ran out of time. Only buffers count, so the finder
    /// preview and hover never report it.
    pub fn take_slow_highlight_notice(&mut self) -> bool {
        let buffer = match self.slow_parse_buffer {
            Some(id) => Some(id),
            None if self.highlight_budget_hit.get() => {
                self.incremental_identity.as_ref().map(|(id, _)| *id)
            }
            None => None,
        };
        if buffer.is_none() || self.slow_notice_buffer == buffer {
            return false;
        }
        self.slow_notice_buffer = buffer;
        true
    }

    /// Start counting query time for a new frame. Lines already cached
    /// cost nothing, so only lines first drawn in this frame count.
    pub fn begin_highlight_frame(&self) {
        self.frame_highlight_spent.set(Duration::ZERO);
    }

    fn reset_highlight_budget(&mut self) {
        self.slow_parse_buffer = None;
        self.highlight_budget_hit.set(false);
        self.frame_highlight_spent.set(Duration::ZERO);
    }

    /// Turn highlighting off until the next parse. Spans cached before the
    /// trip are dropped too, so the whole file looks plain, as the message
    /// says, instead of coloured above the slow line and plain below it.
    fn trip_highlight_breaker(&self) {
        self.highlight_budget_hit.set(true);
        self.highlight_cache
            .replace(vec![None; self.line_start_bytes.len()]);
    }

    /// Whether the last parse was of this buffer and ran out of time.
    pub fn parse_timed_out(&self, buffer_id: u64) -> bool {
        self.slow_parse_buffer == Some(buffer_id)
    }

    /// Set the parse time limit as (base, per byte of source).
    #[cfg(test)]
    pub(crate) fn set_parse_budget(&mut self, budget: (Duration, Duration)) {
        self.parse_budget = budget;
    }

    #[cfg(test)]
    pub(crate) fn set_highlight_budgets(&mut self, line: Duration, frame: Duration) {
        self.highlight_budget = line;
        self.frame_highlight_budget = frame;
    }

    /// Get the current language name
    pub fn language_name(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// Set a new theme
    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    /// Resolve a `]m`-family target in the current tree's snapshot.
    ///
    /// The boundary list is computed on first use after each parse and then
    /// answered by binary search, so repeated presses cost microseconds.
    pub fn method_motion_target(
        &self,
        cursor_byte: usize,
        boundary: crate::method_motion::MethodBoundary,
        count: usize,
    ) -> Option<(usize, usize)> {
        let (tree, source) = self.get_tree_and_source()?;
        let language = self.language.as_deref()?;
        let mut cache = self.method_boundaries.borrow_mut();
        cache
            .get_or_insert_with(|| {
                crate::method_motion::MethodBoundaries::collect(tree, source, language)
            })
            .find(boundary, cursor_byte, count)
    }

    /// Get the syntax tree and source for indent calculation.
    ///
    /// Returns a reference to the parsed tree and the cached source text.
    pub fn get_tree_and_source(&self) -> Option<(&Tree, &str)> {
        self.tree.as_ref().map(|t| (t, self.source_cache.as_str()))
    }

    /// Convert a (line, col) position to a byte offset in the source.
    ///
    /// # Arguments
    /// * `line` - Zero-based line number
    /// * `col` - Zero-based column number (in characters, not bytes)
    ///
    /// # Returns
    /// The byte offset, or None if the position is invalid
    pub fn position_to_byte(&self, line: usize, col: usize) -> Option<usize> {
        if line >= self.line_start_bytes.len() {
            return None;
        }

        let line_start = self.line_start_bytes[line];

        // Get the line content and convert character offset to byte offset
        let line_end = self
            .line_start_bytes
            .get(line + 1)
            .copied()
            .unwrap_or(self.source_cache.len());

        let line_content = &self.source_cache[line_start..line_end];

        // Convert character column to byte offset within the line
        let mut byte_offset = 0;
        for (char_idx, ch) in line_content.chars().enumerate() {
            if char_idx >= col {
                break;
            }
            byte_offset += ch.len_utf8();
        }

        Some(line_start + byte_offset)
    }

    /// Sync theme from the UI theme system
    pub fn sync_theme(&mut self, ui_theme: &crate::theme::Theme) {
        self.theme = Theme::from_ui_theme(ui_theme);
        // Invalidate cache since colors changed
        self.highlight_cache.borrow_mut().clear();
        self.cache_version.set(0);
    }
}

impl Default for SyntaxManager {
    fn default() -> Self {
        Self::new()
    }
}

fn is_ruby_path(path: &Path, extension: Option<&str>) -> bool {
    if matches!(
        extension,
        Some("rb" | "rake" | "gemspec" | "ru" | "podspec")
    ) {
        return true;
    }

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

/// True when the path is a shell script by extension or a common rc/profile filename.
pub fn is_shell_path(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str());
    if matches!(
        extension,
        Some("sh" | "bash" | "zsh" | "ksh" | "bats" | "ebuild" | "eclass")
    ) {
        return true;
    }

    is_shell_filename(path)
}

fn is_shell_filename(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some(
            ".bashrc"
                | "bashrc"
                | "bash.bashrc"
                | ".bashrc.local"
                | ".bash_profile"
                | ".bashprofile"
                | "bash_profile"
                | ".bash_login"
                | ".bash_logout"
                | ".bash_aliases"
                | ".bash_functions"
                | ".profile"
                | "profile"
                | ".zshrc"
                | "zshrc"
                | ".zshrc.local"
                | ".zshenv"
                | "zshenv"
                | ".zprofile"
                | "zprofile"
                | ".zlogin"
                | "zlogin"
                | ".zlogout"
                | "zlogout"
                | ".zaliases"
                | ".zsh_aliases"
                | ".kshrc"
                | ".mkshrc"
                | ".envrc"
                | "PKGBUILD"
                | "APKBUILD"
        )
    )
}

/// True when the first line is a POSIX/bash/zsh shebang (`#!/bin/bash`, `#!/usr/bin/env bash`).
pub fn shebang_is_shell(first_line: &str) -> bool {
    matches!(
        shebang_interpreter(first_line),
        Some("sh" | "bash" | "dash" | "ash" | "ksh" | "mksh" | "zsh")
    )
}

fn shebang_interpreter(first_line: &str) -> Option<&str> {
    let line = first_line.trim_end_matches(['\r', '\n']);
    let rest = line.strip_prefix("#!")?.trim();
    let mut parts = rest.split_whitespace();
    let command = parts.next()?;
    let name = Path::new(command).file_name()?.to_str()?;
    if name.eq_ignore_ascii_case("env") {
        for arg in parts {
            if arg.starts_with('-') {
                continue;
            }
            return Path::new(arg).file_name()?.to_str();
        }
        return None;
    }
    Some(name)
}

/// Get the line comment string for a language
/// Returns the comment prefix (e.g., "// " for Rust/JS, "# " for Python)
pub fn get_comment_string(language: Option<&str>) -> &'static str {
    match language {
        Some("rust") => "// ",
        Some("javascript") | Some("typescript") | Some("tsx") => "// ",
        Some("css") | Some("scss") => "/* ", // CSS only has block comments, but we use line-style
        Some("json") => "// ", // JSON doesn't support comments, but some tools allow //
        Some("markdown") => "<!-- ", // HTML-style for markdown
        Some("python") => "# ",
        Some("bash") | Some("shell") => "# ",
        Some("lua") => "-- ",
        Some("yaml") | Some("toml") => "# ",
        Some("php") | Some("go") | Some("c") | Some("cpp") | Some("java") | Some("swift") => "// ",
        Some("ruby") | Some("perl") => "# ",
        Some("typst") => "// ",
        Some("html") | Some("xml") => "<!-- ",
        _ => "// ", // Default fallback
    }
}

/// Get the closing comment string for block-style comments (if any)
/// Returns None for line-style comments like //
pub fn get_comment_end(language: Option<&str>) -> Option<&'static str> {
    match language {
        Some("css") | Some("scss") => Some(" */"),
        Some("markdown") | Some("html") | Some("xml") => Some(" -->"),
        _ => None,
    }
}

/// Test guard for incremental parsing: the reused tree must be
/// indistinguishable from a from-scratch parse of the buffer's text.
/// to_sexp() omits positions, so every node's byte range and (row, column)
/// points are compared too; those are what method motions and the indent
/// engine actually read. Compare cached highlights with an uncached query
/// of the fresh tree as well, so visible changes are covered.
#[cfg(test)]
pub(crate) fn assert_tree_matches_fresh_parse(syntax: &SyntaxManager, buffer: &Buffer) {
    let (tree, source) = syntax.get_tree_and_source().expect("tree after parse");
    assert_eq!(
        source,
        buffer.content(),
        "syntax source is not the buffer's text"
    );
    let mut fresh_parser = Parser::new();
    fresh_parser
        .set_language(&tree.language())
        .expect("grammar");
    let fresh = fresh_parser.parse(source, None).expect("fresh parse");
    assert_eq!(
        tree.root_node().to_sexp(),
        fresh.root_node().to_sexp(),
        "incremental tree diverged from full parse\nsource:\n{source}"
    );
    if let Some(query) = &syntax.query {
        let spans = |highlights: Vec<HighlightSpan>| {
            highlights
                .into_iter()
                .map(|span| (span.start_col, span.end_col, span.fg, span.style))
                .collect::<Vec<_>>()
        };
        for line in 0..syntax.line_start_bytes.len() {
            assert_eq!(
                spans(syntax.get_line_highlights(line)),
                spans(
                    highlighter::get_line_highlights(
                        &fresh,
                        query,
                        source,
                        &syntax.line_start_bytes,
                        line,
                        &syntax.theme,
                        syntax.highlight_budget,
                    )
                    .expect("test source fits the highlight budget")
                ),
                "highlights diverged from full parse on line {line}"
            );
        }
    }
    let (mut ours, mut theirs) = (tree.walk(), fresh.walk());
    loop {
        let (a, b) = (ours.node(), theirs.node());
        assert_eq!(
            (
                a.kind(),
                a.byte_range(),
                a.start_position(),
                a.end_position(),
                a.is_missing()
            ),
            (
                b.kind(),
                b.byte_range(),
                b.start_position(),
                b.end_position(),
                b.is_missing()
            ),
            "node position diverged from full parse\nsource:\n{source}"
        );
        if ours.goto_first_child() {
            assert!(theirs.goto_first_child());
            continue;
        }
        while !ours.goto_next_sibling() {
            if !ours.goto_parent() {
                return;
            }
            assert!(theirs.goto_parent());
        }
        assert!(theirs.goto_next_sibling());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn parser_source_is_the_exact_buffer_text() {
        // Long enough to span several rope chunks, with multi-byte
        // characters falling on arbitrary chunk boundaries.
        let long = "a: \"é🙂漢\"\r\n\tb: 1\n\n".repeat(400);
        let cases = [
            "",
            "\n",
            "let a = 1;",
            "let a = 1;\nlet b = 2;",
            "let a = 1;\nlet b = 2;\n",
            "let a = 1;\r\nlet b = 2;\r\n",
            "let a = 1;\rlet b = 2;\r",
            "let é = \"🙂\";\u{2028}// 漢字\u{85}\n\u{b}e\u{301}",
            long.as_str(),
        ];
        // YAML is highlighted without a tree and copies the text separately.
        for path in ["main.rs", "config.yaml"] {
            for text in cases {
                let mut syntax = SyntaxManager::new();
                syntax.set_language_from_path(Path::new(path));
                // Inserting skips the final newline that set_content adds.
                let mut buffer = Buffer::new();
                buffer.insert_str(0, 0, text);
                syntax.parse(&mut buffer);
                assert_eq!(syntax.source_cache, text, "{path}");
            }
        }
    }

    #[test]
    fn jsonc_extension_uses_json_highlighting() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(Path::new("settings.jsonc"));

        let mut buffer = Buffer::new();
        buffer.set_content("{\"enabled\": true}\n");
        syntax.parse(&mut buffer);

        assert_eq!(syntax.language_name(), Some("json"));
        assert!(syntax.has_highlighting());
        assert!(
            !syntax.get_line_highlights(0).is_empty(),
            "jsonc should reuse JSON syntax highlighting"
        );
    }

    #[test]
    fn scss_extension_keeps_scss_language_name_and_highlights() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(Path::new("styles.scss"));

        let mut buffer = Buffer::new();
        buffer.set_content("$accent: #ff00aa;\n.button { color: $accent; }\n");
        syntax.parse(&mut buffer);

        assert_eq!(syntax.language_name(), Some("scss"));
        assert!(syntax.has_highlighting());
        assert!(
            !syntax.get_line_highlights(1).is_empty(),
            "scss should use the SCSS highlight path instead of plain text"
        );
    }

    #[test]
    fn go_extension_uses_go_highlighting() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(Path::new("main.go"));

        let mut buffer = Buffer::new();
        buffer.set_content("package main\n\nfunc main() {\n\tprintln(\"hello\")\n}\n");
        syntax.parse(&mut buffer);

        assert_eq!(syntax.language_name(), Some("go"));
        assert!(syntax.has_highlighting());
        assert!(
            !syntax.get_line_highlights(0).is_empty(),
            "go files should use Go syntax highlighting"
        );
    }

    #[test]
    fn ruby_extension_uses_ruby_highlighting() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(Path::new("example.rb"));

        let mut buffer = Buffer::new();
        buffer.set_content(
            "class Greeter\n  def hello(name)\n    puts \"hello #{name}\"\n  end\nend\n",
        );
        syntax.parse(&mut buffer);

        assert_eq!(syntax.language_name(), Some("ruby"));
        assert!(syntax.has_highlighting());
        assert!(
            !syntax.get_line_highlights(0).is_empty(),
            "ruby files should use Ruby syntax highlighting"
        );
    }

    #[test]
    fn ruby_known_filenames_use_ruby_highlighting() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(Path::new("Gemfile"));

        let mut buffer = Buffer::new();
        buffer.set_content("source \"https://rubygems.org\"\ngem \"rails\"\n");
        syntax.parse(&mut buffer);

        assert_eq!(syntax.language_name(), Some("ruby"));
        assert!(syntax.has_highlighting());
        assert!(
            !syntax.get_line_highlights(1).is_empty(),
            "common Ruby filenames should use Ruby syntax highlighting"
        );
    }

    #[test]
    fn php_extension_uses_php_highlighting() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(Path::new("index.php"));

        let mut buffer = Buffer::new();
        buffer.set_content(
            "<?php\nfunction greet(string $name): void {\n    echo \"Hello $name\";\n}\n",
        );
        syntax.parse(&mut buffer);

        assert_eq!(syntax.language_name(), Some("php"));
        assert!(syntax.has_highlighting());
        assert!(
            !syntax.get_line_highlights(1).is_empty(),
            "php files should use PHP syntax highlighting"
        );
    }

    #[test]
    fn swift_known_filenames_use_swift_highlighting() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(Path::new("Package.swift"));

        let mut buffer = Buffer::new();
        buffer.set_content("// swift-tools-version:5.3\n");
        syntax.parse(&mut buffer);

        assert_eq!(syntax.language_name(), Some("swift"));
        assert!(syntax.has_highlighting());
        assert!(
            !syntax.get_line_highlights(0).is_empty(),
            "common Swift filenames should use Swift syntax highlighting"
        );
    }

    #[test]
    fn swift_extension_uses_swift_highlighting() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(Path::new("User.swift"));

        let mut buffer = Buffer::new();
        buffer.set_content("struct User {}\n");
        syntax.parse(&mut buffer);

        assert_eq!(syntax.language_name(), Some("swift"));
        assert!(syntax.has_highlighting());
        assert!(
            !syntax.get_line_highlights(0).is_empty(),
            "swift files should use Swift syntax highlighting"
        );
    }

    #[test]
    fn typst_extension_uses_typst_highlighting() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(Path::new("paper.typ"));

        let mut buffer = Buffer::new();
        buffer.set_content("= Introduction\n#let x = 1\n");
        syntax.parse(&mut buffer);

        assert_eq!(syntax.language_name(), Some("typst"));
        assert!(syntax.has_highlighting());
        assert!(
            !syntax.get_line_highlights(0).is_empty(),
            "typ files should use Typst syntax highlighting"
        );

        // Later captures win in nevi, so the heading marker must keep the
        // keyword colour rather than the heading's title colour.
        let theme = Theme::default();
        let marker = syntax
            .get_line_highlights(0)
            .into_iter()
            .find(|span| span.start_col == 0)
            .expect("heading marker should be highlighted");
        assert_eq!(Some(marker.fg), theme.get_color_for_capture("keyword"));
        assert_ne!(
            theme.get_color_for_capture("keyword"),
            theme.get_color_for_capture("type")
        );
    }

    #[test]
    fn php_uses_slash_slash_line_comments() {
        assert_eq!(get_comment_string(Some("php")), "// ");
        assert_eq!(get_comment_end(Some("php")), None);
    }

    fn parse_shell_snippet(syntax: &mut SyntaxManager) {
        let mut buffer = Buffer::new();
        buffer.set_content("if true; then\n  echo hello\nfi\n");
        syntax.parse(&mut buffer);
        assert_eq!(syntax.language_name(), Some("shell"));
        assert!(syntax.has_highlighting());
        assert!(
            !syntax.get_line_highlights(0).is_empty(),
            "shell files should use Bash syntax highlighting"
        );
    }

    #[test]
    fn sh_extension_uses_shell_highlighting() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(Path::new("bin/setup.sh"));
        parse_shell_snippet(&mut syntax);
    }

    #[test]
    fn bash_and_zsh_extensions_use_shell_highlighting() {
        for path in ["script.bash", "script.zsh"] {
            let mut syntax = SyntaxManager::new();
            syntax.set_language_from_path(Path::new(path));
            parse_shell_snippet(&mut syntax);
        }
    }

    #[test]
    fn common_shell_rc_filenames_use_shell_highlighting() {
        for path in [
            ".bashrc",
            ".bash_profile",
            ".bashprofile",
            ".zshrc",
            ".zshenv",
            ".profile",
            "PKGBUILD",
            ".envrc",
        ] {
            let mut syntax = SyntaxManager::new();
            syntax.set_language_from_path(Path::new(path));
            parse_shell_snippet(&mut syntax);
        }
    }

    #[test]
    fn extensionless_shebang_uses_shell_highlighting() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path_and_first_line(
            Path::new("bin/deploy"),
            Some("#!/usr/bin/env bash\n"),
        );
        parse_shell_snippet(&mut syntax);
    }

    #[test]
    fn env_dash_s_shebang_uses_shell_highlighting() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path_and_first_line(
            Path::new("bin/deploy"),
            Some("#!/usr/bin/env -S bash -eu\n"),
        );
        parse_shell_snippet(&mut syntax);
    }

    #[test]
    fn fish_and_python_shebangs_do_not_use_shell_highlighting() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path_and_first_line(
            Path::new("bin/deploy"),
            Some("#!/usr/bin/env fish\n"),
        );
        assert_eq!(syntax.language_name(), None);

        syntax.set_language_from_path_and_first_line(
            Path::new("bin/deploy"),
            Some("#!/usr/bin/env python3\n"),
        );
        assert_eq!(syntax.language_name(), None);
    }

    #[test]
    fn path_wins_over_mismatched_shebang() {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path_and_first_line(
            Path::new("main.py"),
            Some("#!/usr/bin/env bash\n"),
        );
        assert_eq!(syntax.language_name(), Some("python"));
    }

    #[test]
    fn shebang_is_shell_recognizes_common_interpreters() {
        assert!(shebang_is_shell("#!/bin/bash"));
        assert!(shebang_is_shell("#!/bin/sh\n"));
        assert!(shebang_is_shell("#!/usr/bin/env zsh"));
        assert!(!shebang_is_shell("#!/usr/bin/env fish"));
        assert!(!shebang_is_shell("echo hi"));
    }

    use crate::editor::Buffer;

    fn syntax_and_buffer(path: &str, content: &str) -> (SyntaxManager, Buffer) {
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(Path::new(path));
        let mut buffer = Buffer::new();
        buffer.insert_str(0, 0, content);
        syntax.parse(&mut buffer);
        (syntax, buffer)
    }

    fn rust_syntax_and_buffer(content: &str) -> (SyntaxManager, Buffer) {
        syntax_and_buffer("fuzz.rs", content)
    }

    #[test]
    fn incremental_parse_reuses_unchanged_nodes_in_other_languages() {
        fn node_ids(tree: &Tree) -> std::collections::HashSet<usize> {
            let mut ids = std::collections::HashSet::new();
            let mut cursor = tree.walk();
            loop {
                ids.insert(cursor.node().id());
                if cursor.goto_first_child() {
                    continue;
                }
                while !cursor.goto_next_sibling() {
                    if !cursor.goto_parent() {
                        return ids;
                    }
                }
            }
        }

        for (path, source) in [
            (
                "reuse.rs",
                (0..32)
                    .map(|i| format!("fn f{i}() {{ let x = {i}; }}\n"))
                    .collect::<String>(),
            ),
            (
                "reuse.js",
                (0..32)
                    .map(|i| format!("function f{i}() {{ return {i}; }}\n"))
                    .collect::<String>(),
            ),
            (
                "reuse.py",
                (0..32)
                    .map(|i| format!("def f{i}():\n    return {i}\n"))
                    .collect::<String>(),
            ),
        ] {
            let (mut syntax, mut buffer) = syntax_and_buffer(path, &source);
            for after_error in [false, true] {
                if after_error {
                    buffer.insert_str(0, 0, ")");
                    syntax.parse(&mut buffer);
                    assert!(
                        syntax
                            .tree
                            .as_ref()
                            .expect("error tree")
                            .root_node()
                            .has_error()
                    );
                    assert_tree_matches_fresh_parse(&syntax, &buffer);
                    buffer.delete_char(0, 0);
                    syntax.parse(&mut buffer);
                    assert_tree_matches_fresh_parse(&syntax, &buffer);
                    assert!(
                        !syntax
                            .tree
                            .as_ref()
                            .expect("recovered tree")
                            .root_node()
                            .has_error()
                    );
                }
                // Keep the old allocation alive: a full parse cannot accidentally
                // receive the same node ID from a recycled allocation.
                let before = syntax.tree.as_ref().expect("initial tree").clone();
                assert_eq!(before.root_node().named_child_count(), 32);
                let old_ids = node_ids(&before);
                let name_col = source
                    .lines()
                    .next()
                    .expect("first line")
                    .find("f0")
                    .expect("function name");
                buffer.insert_str(0, name_col + 1, "x");
                syntax.parse(&mut buffer);
                assert_tree_matches_fresh_parse(&syntax, &buffer);
                // Grammars choose different reuse boundaries, so check that
                // actual nodes survive without requiring one particular parent.
                let new_ids = node_ids(syntax.tree.as_ref().expect("edited tree"));
                let disabled =
                    std::env::var("NEVI_INCREMENTAL_PARSE").is_ok_and(|value| value == "0");
                assert_eq!(
                    !old_ids.is_disjoint(&new_ids),
                    !disabled,
                    "unexpected tree reuse for {path}"
                );
            }
        }
    }

    #[test]
    fn shell_heredoc_batched_edits_match_fresh_parse() {
        for delimiter in ["EOF", "'EOF'", "\"EOF\"", "-EOF"] {
            for newline in ["\n", "\r\n"] {
                let source = format!(
                    "first() {{\n cat <<{delimiter}\nhello\nEOF\n}}\nsecond() {{ echo 2; }}\n"
                )
                .replace('\n', newline);
                let mut buffer = Buffer::new();
                buffer.insert_str(0, 0, &source);
                let mut syntax = SyntaxManager::new();
                syntax.set_language_from_path(Path::new("heredoc.sh"));
                syntax.parse(&mut buffer);
                assert_tree_matches_fresh_parse(&syntax, &buffer);

                // Both edits arrive before the next debounce. With Bash tree
                // reuse, the final quote can lose its string/command node.
                buffer.insert_str(2, 4, "\"");
                buffer.insert_str(6, 0, "\"");
                syntax.parse(&mut buffer);
                assert_tree_matches_fresh_parse(&syntax, &buffer);

                // Undo and redo the same edit batch without a bulk reset.
                buffer.apply_change(6, 0, "\"", "");
                buffer.apply_change(2, 4, "\"", "");
                syntax.parse(&mut buffer);
                assert_eq!(buffer.content(), source);
                assert_tree_matches_fresh_parse(&syntax, &buffer);
                buffer.apply_change(2, 4, "", "\"");
                buffer.apply_change(6, 0, "", "\"");
                syntax.parse(&mut buffer);
                assert_tree_matches_fresh_parse(&syntax, &buffer);
            }
        }
    }

    #[test]
    fn shell_heredoc_delimiter_edits_match_fresh_parse() {
        let mut buffer = Buffer::new();
        buffer.insert_str(0, 0, "cat <<EOF\nhello\nEOF\necho done\n");
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(Path::new("heredoc.sh"));
        syntax.parse(&mut buffer);

        // Rename each delimiter separately, passing through an unfinished
        // heredoc, then delete and restore its closing delimiter.
        for (line, old, new) in [
            (0, "EOF", "END"),
            (2, "EOF", "END"),
            (2, "END", ""),
            (2, "", "END"),
        ] {
            buffer.apply_change(line, if line == 0 { 6 } else { 0 }, old, new);
            syntax.parse(&mut buffer);
            assert_tree_matches_fresh_parse(&syntax, &buffer);
        }
        assert_eq!(buffer.content(), "cat <<END\nhello\nEND\necho done\n");
    }

    #[test]
    fn incremental_parse_survives_targeted_edits() {
        let (mut syntax, mut buffer) = rust_syntax_and_buffer("fn main() {\n    let x = 1;\n}\n");

        // Insert a newline mid-line, splitting a statement.
        buffer.insert_char(1, 7, '\n');
        syntax.parse(&mut buffer);
        assert_tree_matches_fresh_parse(&syntax, &buffer);

        // Multibyte insert before existing code.
        buffer.insert_str(0, 3, "h\u{e9}llo_\u{2713}");
        syntax.parse(&mut buffer);
        assert_tree_matches_fresh_parse(&syntax, &buffer);

        // Delete a range spanning lines.
        buffer.delete_range(0, 2, 2, 1);
        syntax.parse(&mut buffer);
        assert_tree_matches_fresh_parse(&syntax, &buffer);

        // replace_line and the undo-shaped apply_change.
        buffer.replace_line(0, "fn other() { let y = 2; }");
        syntax.parse(&mut buffer);
        assert_tree_matches_fresh_parse(&syntax, &buffer);

        buffer.apply_change(0, 3, "other", "renamed");
        syntax.parse(&mut buffer);
        assert_tree_matches_fresh_parse(&syntax, &buffer);
    }

    #[test]
    fn incremental_parse_matches_full_parse_under_random_edits() {
        for (path, source) in [
            (
                "fuzz.rs",
                "fn main() {\n let x = \"héllo\"; // comment\n}\nfn other() {}\n",
            ),
            (
                "fuzz.js",
                "function first() {\n let x = `hello ${1}`; // comment\n}\nfunction other() {}\n",
            ),
            (
                "fuzz.ts",
                "function first<T>(x: T): T {\n return x; // comment\n}\n",
            ),
            (
                "fuzz.tsx",
                "function First() {\n return <div title=\"hello\">text</div>;\n}\n",
            ),
            (
                "fuzz.py",
                "def first():\n    x = '''multi\nline'''\n    return x # comment\n",
            ),
            (
                "fuzz.go",
                "package main\nfunc first() {\n x := `multi\nline`; println(x)\n}\n",
            ),
            (
                "fuzz.rb",
                "def first\n  x = <<~TEXT\n    hello\n  TEXT\n  x\nend\n",
            ),
            (
                "fuzz.sh",
                "first() {\n cat <<EOF\nhello\nEOF\n}\nsecond() { echo 2; }\n",
            ),
            (
                "fuzz.md",
                "# Title\n\n~~~rust\nfn main() {}\n~~~\n\n- item\n",
            ),
            (
                "fuzz.html",
                "<html>\n<body><script>let x=1;</script>\n<p>hello</p></body></html>\n",
            ),
            (
                "fuzz.php",
                "<?php\nfunction first() {\n $x = <<<'TEXT'\nhello\nTEXT;\n return $x;\n}\n",
            ),
            ("fuzz.css", "/* comment */\nbody {\n color: red;\n}\n"),
            (
                "fuzz.scss",
                "$color: red;\nbody {\n color: $color;\n &:hover { color: blue; }\n}\n",
            ),
            (
                "fuzz.json",
                "{\n \"key\": [1, 2, {\"emoji\": \"🙂\"}],\n \"other\": true\n}\n",
            ),
            (
                "fuzz.toml",
                "[first]\nvalue = \"\"\"multi\nline\"\"\"\n[second]\nvalue = 2\n",
            ),
        ] {
            let (mut syntax, mut buffer) = syntax_and_buffer(path, source);
            assert_tree_matches_fresh_parse(&syntax, &buffer);

            // Deterministic xorshift so failures reproduce.
            let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
            let mut rand = move || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };
            let snippets = [
                "let y = 2;",
                "fn f() {}",
                "\u{e9}\u{2713}",
                "\"s\"",
                "}",
                "{",
                "// note \u{f8}\n",
                // Line breaks Ropey counts but tree-sitter does not.
                "\r",
                "\u{c}",
                "\u{2028}",
            ];

            for round in 0..150 {
                // Keep exercising language constructs instead of eventually
                // reducing every fixture to the same small malformed fragment.
                if round > 0 && round % 30 == 0 {
                    buffer.set_content(source);
                    syntax.parse(&mut buffer);
                }
                // 1-4 edits per parse, like a debounced typing burst.
                for _ in 0..(1 + rand() % 4) {
                    let line_count = buffer.addressable_line_count().max(1);
                    let line = (rand() as usize) % line_count;
                    let col = (rand() as usize) % (buffer.line_len(line) + 1);
                    match rand() % 4 {
                        0 => {
                            let s = snippets[(rand() as usize) % snippets.len()];
                            buffer.insert_str(line, col, s);
                        }
                        1 => {
                            let ch = ['a', '\u{e9}', '\n', '}'][(rand() as usize) % 4];
                            buffer.insert_char(line, col, ch);
                        }
                        2 => buffer.delete_char(line, col),
                        _ => {
                            let end_line = (line + (rand() as usize) % 2)
                                .min(buffer.addressable_line_count().saturating_sub(1));
                            let end_col = (rand() as usize) % (buffer.line_len(end_line) + 1);
                            buffer.delete_range(line, col, end_line, end_col);
                        }
                    }
                }
                syntax.parse(&mut buffer);
                assert_tree_matches_fresh_parse(&syntax, &buffer);
            }
        }
    }

    #[test]
    fn bulk_replace_and_buffer_switch_fall_back_to_full_parse() {
        let (mut syntax, mut buffer) = rust_syntax_and_buffer("fn a() {}\n");

        // set_content breaks the edit history; the next parse must be full
        // and still correct.
        buffer.set_content("fn b() { let z = 3; }\n");
        syntax.parse(&mut buffer);
        assert_tree_matches_fresh_parse(&syntax, &buffer);

        // A different buffer must never reuse this buffer's tree.
        let mut other = Buffer::new();
        other.insert_str(0, 0, "fn c() {}\n");
        syntax.parse(&mut other);
        assert_tree_matches_fresh_parse(&syntax, &other);
    }

    /// A lone CR (and VT, FF, NEL, LS, PS) used to end a Ropey line while
    /// tree-sitter counts rows by LF only, so edits after one carried points
    /// tree-sitter disagreed with (#297). Both count LF only now; edits
    /// around these characters must still keep the tree equivalent.
    #[test]
    fn edits_around_non_lf_separators_keep_the_tree_equivalent() {
        for sep in ['\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}'] {
            let text = format!("fn a() {{}}{sep}fn b() {{\n    let x = 1;\n}}\nfn c() {{}}\n");
            let (mut syntax, mut buffer) = rust_syntax_and_buffer(&text);
            buffer.insert_str(2, 4, "let y = 2;\n    ");
            buffer.insert_char(1, 3, 'x');
            syntax.parse(&mut buffer);
            assert_tree_matches_fresh_parse(&syntax, &buffer);

            buffer.delete_range(1, 0, 3, 0);
            syntax.parse(&mut buffer);
            assert_tree_matches_fresh_parse(&syntax, &buffer);
        }
    }

    #[test]
    fn reload_from_disk_falls_back_to_full_parse() {
        let dir = std::env::temp_dir().join(format!("nevi_syntax_reload_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("reload.rs");
        std::fs::write(&path, "fn a() {}\n").expect("write");
        let mut syntax = SyntaxManager::new();
        syntax.set_language_from_path(&path);
        let mut buffer = Buffer::from_file(path.clone()).expect("open");
        syntax.parse(&mut buffer);
        buffer.insert_str(0, 0, "// local edit\n");

        // Autoread replaces the text wholesale; the recorded edits no longer
        // describe the span since the last parse.
        std::fs::write(&path, "fn b() { let z = 3; }\nfn c() {}\n").expect("rewrite");
        buffer.reload().expect("reload");
        syntax.parse(&mut buffer);
        assert_tree_matches_fresh_parse(&syntax, &buffer);

        // Editing after the reload is incremental again and stays right.
        buffer.insert_char(1, 3, 'x');
        syntax.parse(&mut buffer);
        assert_tree_matches_fresh_parse(&syntax, &buffer);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn language_switch_falls_back_to_full_parse() {
        let (mut syntax, mut buffer) = rust_syntax_and_buffer("fn a() {}\n");
        buffer.insert_str(0, 0, "x = 1\n");
        syntax.set_language_from_path(Path::new("same.py"));
        syntax.parse(&mut buffer);
        assert_eq!(syntax.language_name(), Some("python"));
        assert_tree_matches_fresh_parse(&syntax, &buffer);

        buffer.insert_char(0, 5, '0');
        syntax.parse(&mut buffer);
        assert_tree_matches_fresh_parse(&syntax, &buffer);
    }
}
