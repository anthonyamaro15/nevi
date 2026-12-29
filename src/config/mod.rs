//! Configuration system for nevi
//!
//! Loads settings from ~/.config/nevi/config.toml
//! Language-specific settings from ~/.config/nevi/languages.toml

pub mod keymap;
pub mod languages;

use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;

use crate::explorer::DEFAULT_EXPLORER_WIDTH;

pub use keymap::{CommandModeAction, ExplorerModeAction, KeymapLookup, LeaderAction, LeaderHint};
pub use languages::{FormatterConfig, LanguageConfig, LanguagesConfig, load_languages_config};

/// Main settings structure
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub editor: EditorSettings,
    pub theme: ThemeSettings,
    pub terminal: TerminalSettings,
    pub explorer: ExplorerSettings,
    pub keymap: KeymapSettings,
    pub finder: FinderSettings,
    pub lsp: LspSettings,
    pub copilot: CopilotSettings,
    pub ui: UiSettings,
    /// `[openers]`: file extension to the program that opens it when the file
    /// is picked in the explorer or the finder. Keys are normalized on load.
    #[serde(deserialize_with = "deserialize_openers")]
    pub openers: HashMap<String, String>,
}

fn deserialize_openers<'de, D>(deserializer: D) -> Result<HashMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    HashMap::<String, String>::deserialize(deserializer).map(crate::file_opener::normalize)
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            editor: EditorSettings::default(),
            theme: ThemeSettings::default(),
            terminal: TerminalSettings::default(),
            explorer: ExplorerSettings::default(),
            keymap: KeymapSettings::default(),
            finder: FinderSettings::default(),
            lsp: LspSettings::default(),
            copilot: CopilotSettings::default(),
            ui: UiSettings::default(),
            openers: HashMap::new(),
        }
    }
}

impl Settings {
    /// Resolve the UI chrome style. Unset `[ui] style` falls back to the
    /// legacy `editor.use_nerd_font_icons` flag so users who already opted
    /// out of Nerd Fonts keep a glyph-free UI without editing their config.
    pub fn resolved_ui_style(&self) -> UiStyle {
        self.ui.style.unwrap_or(if self.editor.use_nerd_font_icons {
            UiStyle::Rich
        } else {
            UiStyle::Minimal
        })
    }
}

/// UI chrome settings
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    /// "rich" (Nerd Font icons, powerline statusline segments) or "minimal"
    /// (plain ASCII, flat statusline). Default (unset) = rich.
    pub style: Option<UiStyle>,
}

/// UI chrome style — an enum rather than a bool so future styles can be
/// added without a second flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UiStyle {
    Rich,
    Minimal,
}

impl UiStyle {
    pub fn is_minimal(self) -> bool {
        self == UiStyle::Minimal
    }
}

/// Gutter sign column mode, the same three values as nvim's `signcolumn`.
/// The column is two cells: git marker then diagnostic glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignColumn {
    /// Only while the buffer has a git change or diagnostic to mark. Text
    /// shifts right by two cells when the first sign appears (nvim default).
    Auto,
    /// Always reserved, so text never shifts. Nevi's default because git
    /// signs and LSP are built in and nearly every edited file gets a sign.
    #[default]
    Yes,
    /// Never drawn; git and diagnostic markers are not shown in the gutter.
    No,
}

impl SignColumn {
    /// Parse a `:set signcolumn=<value>` argument.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "yes" => Some(Self::Yes),
            "no" => Some(Self::No),
            _ => None,
        }
    }

    /// The value as `:set signcolumn=<value>` takes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Yes => "yes",
            Self::No => "no",
        }
    }
}

/// Vim's `fillchars`, as `item:char` pairs separated by commas. Nevi only
/// draws `eob`, the filler on rows past the end of the buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(try_from = "String")]
pub struct FillChars {
    /// `None` keeps the UI style's filler: blank in rich, `~` in minimal.
    pub eob: Option<char>,
}

impl FillChars {
    /// Neovim's other items. They are accepted so a value copied from an
    /// nvim config still loads, but Nevi does not draw them.
    const IGNORED_ITEMS: [&'static str; 17] = [
        "stl",
        "stlnc",
        "wbr",
        "horiz",
        "horizup",
        "horizdown",
        "vert",
        "vertleft",
        "vertright",
        "verthoriz",
        "fold",
        "foldopen",
        "foldclose",
        "foldsep",
        "diff",
        "msgsep",
        "lastline",
    ];

    /// Parse a `fillchars` value such as `eob:~` or `eob: `. An empty value
    /// goes back to the style's filler. Like Vim, each character must take
    /// one cell, and it may itself be a comma (`eob:,`).
    pub fn parse(value: &str) -> Result<Self, String> {
        let mut fill = Self::default();
        let mut rest = value;
        while !rest.is_empty() {
            let (name, after) = rest
                .split_once(':')
                .ok_or_else(|| format!("fillchars: expected item:char, got {rest}"))?;
            if name != "eob" && !Self::IGNORED_ITEMS.contains(&name) {
                return Err(format!("fillchars: unknown item {name}"));
            }
            let mut chars = after.chars();
            let ch = chars
                .next()
                .filter(|&c| unicode_width::UnicodeWidthChar::width(c) == Some(1));
            rest = chars.as_str();
            // One character, then a comma before the next item or the end.
            let ch = match (ch, rest.strip_prefix(',')) {
                (Some(c), Some(next)) => {
                    rest = next;
                    c
                }
                (Some(c), None) if rest.is_empty() => c,
                _ => {
                    return Err(format!(
                        "fillchars: {name} needs one single-width character"
                    ));
                }
            };
            if name == "eob" {
                fill.eob = Some(ch);
            }
        }
        Ok(fill)
    }
}

impl TryFrom<String> for FillChars {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

/// Autosave mode configuration
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum AutosaveMode {
    /// Autosave disabled
    Off,
    /// Save after delay milliseconds of no edits
    AfterDelay,
    /// Save when editor loses focus (not yet implemented for terminal)
    OnFocusChange,
}

impl Default for AutosaveMode {
    fn default() -> Self {
        AutosaveMode::Off
    }
}

/// Editor behavior settings
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct EditorSettings {
    /// Number of spaces per tab (default: 4)
    pub tab_width: usize,
    /// Show line numbers (default: true)
    pub line_numbers: bool,
    /// Show the bufferline (default: false)
    pub bufferline: bool,
    /// Ignore case in search patterns, Vim's `ignorecase` (default: false)
    pub ignore_case: bool,
    /// With `ignore_case`, match case when the pattern has an uppercase
    /// letter, Vim's `smartcase` (default: false)
    pub smart_case: bool,
    /// Show relative line numbers (default: false)
    pub relative_numbers: bool,
    /// Gutter sign column: "auto", "yes", or "no" (default: yes)
    pub sign_column: SignColumn,
    /// Vim's `fillchars`; only `eob` is drawn (default: the UI style's filler)
    pub fillchars: FillChars,
    /// Highlight current line (default: false)
    pub cursor_line: bool,
    /// Lines to keep visible above/below cursor (default: 8)
    pub scroll_off: usize,
    /// Enable smart auto-indentation (default: true)
    pub auto_indent: bool,
    /// Enable soft word wrap (default: false)
    pub wrap: bool,
    /// Max column to wrap at; the pane edge wins if narrower (default: 80)
    pub wrap_width: usize,
    /// Enable auto-pairs (auto-close brackets/quotes) (default: true)
    pub auto_pairs: bool,
    /// Format explicit writes using the external formatter, otherwise LSP (default: false).
    /// Quit writes use external formatters only; save-as and autosave skip formatting.
    pub format_on_save: bool,
    /// Autosave mode (default: off)
    pub autosave: AutosaveMode,
    /// Autosave delay in milliseconds (default: 1000)
    pub autosave_delay_ms: u64,
    /// Use Nerd Font icons in explorer (default: true)
    /// Set to false to use Unicode fallback icons
    pub use_nerd_font_icons: bool,
    /// Capture the mouse: wheel scrolls the view, clicks move the cursor
    /// (default: true, matching nvim's `mouse=nvi`). When enabled,
    /// terminal-native text selection needs the terminal's bypass modifier
    /// (Option in iTerm2, Shift in most others). See ADR 0001.
    pub mouse: bool,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            tab_width: 4,
            line_numbers: true,
            bufferline: false,
            ignore_case: false,
            smart_case: false,
            relative_numbers: false,
            sign_column: SignColumn::Yes,
            fillchars: FillChars::default(),
            cursor_line: false,
            scroll_off: 8, // Neovim-like default
            auto_indent: true,
            wrap: false,
            wrap_width: 80,
            auto_pairs: true,
            format_on_save: false,
            autosave: AutosaveMode::Off,
            autosave_delay_ms: 1000,
            use_nerd_font_icons: true,
            mouse: true,
        }
    }
}

/// Theme settings
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ThemeSettings {
    /// Color scheme name (default: "onedark")
    pub colorscheme: String,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            colorscheme: "onedark".to_string(),
        }
    }
}

/// File explorer settings
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ExplorerSettings {
    /// Width of the file explorer sidebar in terminal columns.
    pub width: u16,
}

impl Default for ExplorerSettings {
    fn default() -> Self {
        Self {
            width: DEFAULT_EXPLORER_WIDTH,
        }
    }
}

/// Floating terminal settings
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct TerminalSettings {
    /// Floating terminal width as a ratio of the editor width (default: 0.9)
    pub popup_width_ratio: f32,
    /// Floating terminal height as a ratio of the editor height (default: 0.9)
    pub popup_height_ratio: f32,
    /// Floating terminal shortcut settings.
    pub shortcuts: TerminalShortcutSettings,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            popup_width_ratio: 0.9,
            popup_height_ratio: 0.9,
            shortcuts: TerminalShortcutSettings::default(),
        }
    }
}

/// Floating terminal focused shortcut settings.
///
/// Set any shortcut to "none" to disable it.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct TerminalShortcutSettings {
    /// Create a new terminal session while the floating terminal is focused.
    pub new_session: String,
    /// Switch to the next terminal session while the floating terminal is focused.
    pub next_session: String,
    /// Switch to the previous terminal session while the floating terminal is focused.
    pub previous_session: String,
    /// Close the current terminal session while the floating terminal is focused.
    pub close_session: String,
}

impl Default for TerminalShortcutSettings {
    fn default() -> Self {
        Self {
            new_session: "<C-S-t>".to_string(),
            next_session: "<C-Tab>".to_string(),
            previous_session: "<C-S-Tab>".to_string(),
            close_session: "<C-S-w>".to_string(),
        }
    }
}

/// Fuzzy finder settings
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct FinderSettings {
    /// Additional ignore patterns (beyond .gitignore)
    pub ignore_patterns: Vec<String>,
    /// Maximum files to scan (default: 10000)
    pub max_files: usize,
    /// Maximum grep results (default: 1000)
    pub max_grep_results: usize,
}

impl Default for FinderSettings {
    fn default() -> Self {
        Self {
            ignore_patterns: vec![
                ".git".to_string(),
                "node_modules".to_string(),
                "target".to_string(),
                "*.log".to_string(),
            ],
            max_files: 10000,
            max_grep_results: 1000,
        }
    }
}

/// Keymap customization settings
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct KeymapSettings {
    /// Leader key (default: "\")
    pub leader: String,
    /// Timeout in milliseconds for leader key sequences (default: 1000)
    /// When a sequence matches both an exact mapping AND is a prefix of longer mappings,
    /// wait this long before executing the shorter match.
    pub timeoutlen: u64,
    /// Show available leader-key continuations while a leader sequence is active.
    pub show_leader_popup: bool,
    /// Normal mode key remappings
    pub normal: Vec<KeymapEntry>,
    /// Visual mode key remappings
    pub visual: Vec<KeymapEntry>,
    /// Insert mode key remappings
    pub insert: Vec<KeymapEntry>,
    /// Command mode mappings for command-line UX actions
    pub command_mappings: Vec<CommandModeMapping>,
    /// Explorer mode mappings for file explorer actions
    pub explorer: Vec<ExplorerModeMapping>,
    /// Leader key mappings (e.g., <leader>w -> :w<CR>)
    pub leader_mappings: Vec<LeaderMapping>,
}

impl Default for KeymapSettings {
    fn default() -> Self {
        Self {
            leader: " ".to_string(), // Space as leader (common in Neovim)
            timeoutlen: 1000,        // 1 second (matches Vim default)
            show_leader_popup: true,
            normal: Vec::new(),
            visual: Vec::new(),
            insert: Vec::new(),
            command_mappings: vec![
                CommandModeMapping {
                    key: "<C-r>".to_string(),
                    action: "insert_register".to_string(),
                    desc: Some("Insert register contents".to_string()),
                },
                CommandModeMapping {
                    key: "<C-v>".to_string(),
                    action: "insert_literal".to_string(),
                    desc: Some("Insert next key literally".to_string()),
                },
                CommandModeMapping {
                    key: "<C-q>".to_string(),
                    action: "insert_literal".to_string(),
                    desc: Some("Insert next key literally".to_string()),
                },
                CommandModeMapping {
                    key: "<C-k>".to_string(),
                    action: "insert_digraph".to_string(),
                    desc: Some("Insert digraph".to_string()),
                },
                CommandModeMapping {
                    key: "<A-r>".to_string(),
                    action: "history_toggle".to_string(),
                    desc: Some("Toggle command history window".to_string()),
                },
                CommandModeMapping {
                    key: "<C-d>".to_string(),
                    action: "list_completions".to_string(),
                    desc: Some("List command-line completions".to_string()),
                },
                CommandModeMapping {
                    key: "<C-l>".to_string(),
                    action: "complete_longest_common_prefix".to_string(),
                    desc: Some("Complete longest common command prefix".to_string()),
                },
                CommandModeMapping {
                    key: "<C-a>".to_string(),
                    action: "insert_all_completions".to_string(),
                    desc: Some("Insert all matching command completions".to_string()),
                },
                CommandModeMapping {
                    key: "<C-f>".to_string(),
                    action: "open_command_line_window".to_string(),
                    desc: Some("Open command-line window".to_string()),
                },
                CommandModeMapping {
                    key: "<Tab>".to_string(),
                    action: "complete".to_string(),
                    desc: Some("Accept selected command completion".to_string()),
                },
                CommandModeMapping {
                    key: "<BackTab>".to_string(),
                    action: "complete_prev".to_string(),
                    desc: Some("Select previous completion and accept".to_string()),
                },
                CommandModeMapping {
                    key: "<C-n>".to_string(),
                    action: "popup_next".to_string(),
                    desc: Some("Select next popup item".to_string()),
                },
                CommandModeMapping {
                    key: "<C-p>".to_string(),
                    action: "popup_prev".to_string(),
                    desc: Some("Select previous popup item".to_string()),
                },
            ],
            explorer: default_explorer_mappings(),
            leader_mappings: vec![
                // LSP actions
                LeaderMapping {
                    key: "ca".to_string(),
                    action: ":codeaction".to_string(),
                    desc: Some("Code actions".to_string()),
                },
                LeaderMapping {
                    key: "rn".to_string(),
                    action: ":rn".to_string(),
                    desc: Some("Rename symbol".to_string()),
                },
                // File operations
                LeaderMapping {
                    key: "w".to_string(),
                    action: ":w".to_string(),
                    desc: Some("Save file".to_string()),
                },
                LeaderMapping {
                    key: "q".to_string(),
                    action: ":q".to_string(),
                    desc: Some("Quit".to_string()),
                },
                // Finder
                LeaderMapping {
                    key: "ff".to_string(),
                    action: ":FindFiles".to_string(),
                    desc: Some("Find files".to_string()),
                },
                LeaderMapping {
                    key: "fg".to_string(),
                    action: ":LiveGrep".to_string(),
                    desc: Some("Live grep".to_string()),
                },
                LeaderMapping {
                    key: "fl".to_string(),
                    action: ":BufferSearch".to_string(),
                    desc: Some("Find lines in current buffer".to_string()),
                },
                LeaderMapping {
                    key: "sw".to_string(),
                    action: ":SearchWord".to_string(),
                    desc: Some("Search word under cursor".to_string()),
                },
                LeaderMapping {
                    key: "j".to_string(),
                    action: ":Jump".to_string(),
                    desc: Some("Labeled jump".to_string()),
                },
                LeaderMapping {
                    key: "fb".to_string(),
                    action: ":FindBuffers".to_string(),
                    desc: Some("Find buffers".to_string()),
                },
                LeaderMapping {
                    key: "d".to_string(),
                    action: ":FindDiagnostics".to_string(),
                    desc: Some("Find diagnostics".to_string()),
                },
                LeaderMapping {
                    key: "D".to_string(),
                    action: ":DiagnosticFloat".to_string(),
                    desc: Some("Show line diagnostic".to_string()),
                },
                // Explorer
                LeaderMapping {
                    key: "e".to_string(),
                    action: ":Explorer".to_string(),
                    desc: Some("Toggle explorer".to_string()),
                },
                // Git
                LeaderMapping {
                    key: "gg".to_string(),
                    action: ":LazyGit".to_string(),
                    desc: Some("Open lazygit".to_string()),
                },
                LeaderMapping {
                    key: "gc".to_string(),
                    action: ":GitChanges".to_string(),
                    desc: Some("Git changes picker".to_string()),
                },
                // Harpoon
                LeaderMapping {
                    key: "m".to_string(),
                    action: ":HarpoonAdd".to_string(),
                    desc: Some("Add to harpoon".to_string()),
                },
                LeaderMapping {
                    key: "h".to_string(),
                    action: ":HarpoonMenu".to_string(),
                    desc: Some("Harpoon menu".to_string()),
                },
                LeaderMapping {
                    key: "1".to_string(),
                    action: ":Harpoon1".to_string(),
                    desc: Some("Harpoon file 1".to_string()),
                },
                LeaderMapping {
                    key: "2".to_string(),
                    action: ":Harpoon2".to_string(),
                    desc: Some("Harpoon file 2".to_string()),
                },
                LeaderMapping {
                    key: "3".to_string(),
                    action: ":Harpoon3".to_string(),
                    desc: Some("Harpoon file 3".to_string()),
                },
                LeaderMapping {
                    key: "4".to_string(),
                    action: ":Harpoon4".to_string(),
                    desc: Some("Harpoon file 4".to_string()),
                },
                // Theme
                LeaderMapping {
                    key: "ft".to_string(),
                    action: ":Themes".to_string(),
                    desc: Some("Open theme picker".to_string()),
                },
                // Terminal
                LeaderMapping {
                    key: "tt".to_string(),
                    action: ":Terminals".to_string(),
                    desc: Some("Open terminal picker".to_string()),
                },
                LeaderMapping {
                    key: "tn".to_string(),
                    action: ":TerminalNew".to_string(),
                    desc: Some("New terminal session".to_string()),
                },
                LeaderMapping {
                    key: "tj".to_string(),
                    action: ":TerminalNext".to_string(),
                    desc: Some("Next terminal session".to_string()),
                },
                LeaderMapping {
                    key: "tk".to_string(),
                    action: ":TerminalPrev".to_string(),
                    desc: Some("Previous terminal session".to_string()),
                },
                LeaderMapping {
                    key: "tr".to_string(),
                    action: ":TerminalRename".to_string(),
                    desc: Some("Rename terminal session".to_string()),
                },
                LeaderMapping {
                    key: "tx".to_string(),
                    action: ":TerminalKill".to_string(),
                    desc: Some("Kill terminal session".to_string()),
                },
                LeaderMapping {
                    key: "t1".to_string(),
                    action: ":TerminalSelect 1".to_string(),
                    desc: Some("Terminal session 1".to_string()),
                },
                LeaderMapping {
                    key: "t2".to_string(),
                    action: ":TerminalSelect 2".to_string(),
                    desc: Some("Terminal session 2".to_string()),
                },
                LeaderMapping {
                    key: "t3".to_string(),
                    action: ":TerminalSelect 3".to_string(),
                    desc: Some("Terminal session 3".to_string()),
                },
                LeaderMapping {
                    key: "t4".to_string(),
                    action: ":TerminalSelect 4".to_string(),
                    desc: Some("Terminal session 4".to_string()),
                },
                // Keymap cheatsheet
                LeaderMapping {
                    key: "fk".to_string(),
                    action: ":Keymaps".to_string(),
                    desc: Some("Search keymaps".to_string()),
                },
            ],
        }
    }
}

/// A single keymap entry
#[derive(Debug, Clone, Deserialize)]
pub struct KeymapEntry {
    /// Key notation to remap from (e.g., "H", "<C-s>", ";")
    pub from: String,
    /// Key notation to remap to (e.g., "^", ":w<CR>", ":")
    pub to: String,
}

/// A leader key mapping
#[derive(Debug, Clone, Deserialize)]
pub struct LeaderMapping {
    /// Key sequence after leader (e.g., "w", "wa", "q")
    pub key: String,
    /// Action to execute (e.g., ":w<CR>", ":wa<CR>", ":q<CR>")
    pub action: String,
    /// Optional description for which-key style display
    #[serde(default)]
    pub desc: Option<String>,
}

/// A command-mode mapping for command-line UX actions
#[derive(Debug, Clone, Deserialize)]
pub struct CommandModeMapping {
    /// Key notation (e.g., "<C-r>", "<A-r>", "<Tab>", "<BackTab>")
    pub key: String,
    /// Action name (insert_register, insert_literal, insert_digraph, history_toggle, list_completions, complete_longest_common_prefix, insert_all_completions, open_command_line_window, complete, complete_prev, popup_next, popup_prev)
    pub action: String,
    /// Optional description for docs/which-key style UIs
    #[serde(default)]
    pub desc: Option<String>,
}

/// An explorer-mode mapping for file explorer actions
#[derive(Debug, Clone, Deserialize)]
pub struct ExplorerModeMapping {
    /// Key notation (e.g., "j", "<Down>", "gg", "?")
    pub key: String,
    /// Action name (move_down, refresh, create, widen_sidebar, etc.)
    pub action: String,
    /// Optional description for docs/which-key style UIs
    #[serde(default)]
    pub desc: Option<String>,
}

fn default_explorer_mappings() -> Vec<ExplorerModeMapping> {
    let mappings = [
        ("<Esc>", "close", "Close explorer"),
        ("<C-[>", "close", "Close explorer"),
        ("q", "close", "Close explorer"),
        ("j", "move_down", "Move down"),
        ("<Down>", "move_down", "Move down"),
        ("k", "move_up", "Move up"),
        ("<Up>", "move_up", "Move up"),
        ("gg", "move_to_top", "Move to top"),
        ("G", "move_to_bottom", "Move to bottom"),
        ("<C-d>", "half_page_down", "Move half page down"),
        ("<C-u>", "half_page_up", "Move half page up"),
        ("<C-f>", "page_down", "Move page down"),
        ("<C-b>", "page_up", "Move page up"),
        ("<CR>", "toggle_or_open", "Toggle directory or open file"),
        ("l", "expand_or_open", "Expand directory or open file"),
        ("<Right>", "expand_or_open", "Expand directory or open file"),
        (
            "h",
            "collapse_or_parent",
            "Collapse directory or go to parent",
        ),
        (
            "<Left>",
            "collapse_or_parent",
            "Collapse directory or go to parent",
        ),
        ("<Tab>", "toggle_expand", "Toggle expand/collapse"),
        ("W", "collapse_all", "Collapse all directories"),
        ("R", "refresh", "Refresh explorer and git status"),
        ("?", "show_explorer_keymaps", "Show explorer keymaps"),
        ("-", "go_to_parent", "Go to parent directory"),
        (
            "<C-l>",
            "focus_editor",
            "Focus editor and keep explorer open",
        ),
        (">", "widen_sidebar", "Widen explorer sidebar"),
        ("<", "narrow_sidebar", "Narrow explorer sidebar"),
        ("=", "reset_sidebar_width", "Reset explorer sidebar width"),
        ("a", "create", "Create file or directory"),
        ("r", "rename", "Rename selected item"),
        ("d", "delete", "Delete selected item"),
        ("c", "copy", "Copy selected item"),
        ("x", "cut", "Cut selected item"),
        ("p", "paste", "Paste copied/cut item"),
        ("/", "search", "Search explorer"),
        ("n", "next_match", "Next search match"),
        ("N", "previous_match", "Previous search match"),
    ];

    mappings
        .into_iter()
        .map(|(key, action, desc)| ExplorerModeMapping {
            key: key.to_string(),
            action: action.to_string(),
            desc: Some(desc.to_string()),
        })
        .collect()
}

/// LSP (Language Server Protocol) settings
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LspSettings {
    /// Enable LSP support (default: true)
    pub enabled: bool,
    /// Delay before showing hover (milliseconds)
    pub hover_delay_ms: u64,
    /// Language server configurations
    pub servers: LspServers,
}

impl Default for LspSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            hover_delay_ms: 500,
            servers: LspServers::default(),
        }
    }
}

/// Per-language server configurations
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LspServers {
    pub rust: LspServerConfig,
    pub typescript: LspServerConfig,
    pub javascript: LspServerConfig,
    pub css: LspServerConfig,
    pub json: LspServerConfig,
    pub toml: LspServerConfig,
    pub markdown: LspServerConfig,
    pub html: LspServerConfig,
    pub python: LspServerConfig,
    pub php: LspServerConfig,
    pub go: LspServerConfig,
    pub ruby: LspServerConfig,
    pub shell: LspServerConfig,
    pub swift: LspServerConfig,
    pub typst: LspServerConfig,
}

impl Default for LspServers {
    fn default() -> Self {
        Self {
            rust: LspServerConfig {
                enabled: true,
                preset: None,
                command: "rust-analyzer".to_string(),
                args: Vec::new(),
                fallback: None,
                root_patterns: vec!["Cargo.toml".to_string(), "rust-project.json".to_string()],
                file_extensions: vec!["rs".to_string()],
            },
            typescript: LspServerConfig {
                enabled: true,
                preset: None,
                command: "typescript-language-server".to_string(),
                args: vec!["--stdio".to_string()],
                fallback: None,
                root_patterns: vec!["tsconfig.json".to_string(), "package.json".to_string()],
                file_extensions: vec![
                    "ts".to_string(),
                    "tsx".to_string(),
                    "mts".to_string(),
                    "cts".to_string(),
                ],
            },
            javascript: LspServerConfig {
                enabled: true,
                preset: None,
                command: "typescript-language-server".to_string(),
                args: vec!["--stdio".to_string()],
                fallback: None,
                root_patterns: vec!["jsconfig.json".to_string(), "package.json".to_string()],
                file_extensions: vec![
                    "js".to_string(),
                    "jsx".to_string(),
                    "mjs".to_string(),
                    "cjs".to_string(),
                ],
            },
            css: LspServerConfig {
                enabled: true,
                preset: None,
                command: "vscode-css-language-server".to_string(),
                args: vec!["--stdio".to_string()],
                fallback: None,
                root_patterns: vec!["package.json".to_string()],
                file_extensions: vec![
                    "css".to_string(),
                    "scss".to_string(),
                    "sass".to_string(),
                    "less".to_string(),
                ],
            },
            json: LspServerConfig {
                enabled: true,
                preset: None,
                command: "vscode-json-language-server".to_string(),
                args: vec!["--stdio".to_string()],
                fallback: None,
                root_patterns: vec!["package.json".to_string()],
                file_extensions: vec!["json".to_string(), "jsonc".to_string()],
            },
            toml: LspServerConfig {
                enabled: true,
                preset: None,
                command: "tombi".to_string(),
                // `-q` because tombi logs to stderr on every edit, and each
                // line would cost a status update and a redraw.
                args: vec!["lsp".to_string(), "-q".to_string()],
                // The default before tombi; keeps TOML working after an upgrade.
                fallback: Some(LspPreset::Taplo),
                root_patterns: vec!["Cargo.toml".to_string(), "pyproject.toml".to_string()],
                file_extensions: vec!["toml".to_string()],
            },
            markdown: LspServerConfig {
                enabled: false, // Disabled by default - marksman has limited LSP support
                preset: None,
                command: "marksman".to_string(),
                args: vec!["server".to_string()],
                fallback: None,
                root_patterns: vec![".marksman.toml".to_string()],
                file_extensions: vec!["md".to_string(), "markdown".to_string()],
            },
            html: LspServerConfig {
                enabled: true,
                preset: None,
                command: "vscode-html-language-server".to_string(),
                args: vec!["--stdio".to_string()],
                fallback: None,
                root_patterns: vec!["package.json".to_string()],
                file_extensions: vec!["html".to_string(), "htm".to_string()],
            },
            python: LspServerConfig {
                enabled: true,
                preset: None,
                command: "pyright-langserver".to_string(),
                args: vec!["--stdio".to_string()],
                fallback: None,
                root_patterns: vec![
                    "pyproject.toml".to_string(),
                    "setup.py".to_string(),
                    "setup.cfg".to_string(),
                    "requirements.txt".to_string(),
                    "pyrightconfig.json".to_string(),
                ],
                file_extensions: vec!["py".to_string(), "pyi".to_string(), "pyw".to_string()],
            },
            php: LspServerConfig {
                enabled: true,
                preset: None,
                command: "phpactor".to_string(),
                args: vec!["language-server".to_string()],
                fallback: None,
                root_patterns: vec![
                    "composer.json".to_string(),
                    ".phpactor.json".to_string(),
                    ".phpactor.yml".to_string(),
                ],
                file_extensions: vec!["php".to_string()],
            },
            go: LspServerConfig {
                enabled: true,
                preset: None,
                command: "gopls".to_string(),
                args: Vec::new(),
                fallback: None,
                root_patterns: vec!["go.work".to_string(), "go.mod".to_string()],
                file_extensions: vec!["go".to_string()],
            },
            ruby: LspServerConfig {
                enabled: true,
                preset: None,
                command: "ruby-lsp".to_string(),
                args: Vec::new(),
                fallback: None,
                root_patterns: vec![
                    "Gemfile".to_string(),
                    ".ruby-version".to_string(),
                    ".ruby-gemset".to_string(),
                    ".rubocop.yml".to_string(),
                ],
                file_extensions: vec![
                    "rb".to_string(),
                    "rake".to_string(),
                    "gemspec".to_string(),
                    "ru".to_string(),
                    "podspec".to_string(),
                ],
            },
            shell: LspServerConfig {
                enabled: true,
                preset: None,
                command: "bash-language-server".to_string(),
                args: vec!["start".to_string()],
                fallback: None,
                root_patterns: Vec::new(),
                file_extensions: vec![
                    "sh".to_string(),
                    "bash".to_string(),
                    "zsh".to_string(),
                    "ksh".to_string(),
                    "bats".to_string(),
                    "ebuild".to_string(),
                    "eclass".to_string(),
                ],
            },
            swift: LspServerConfig {
                enabled: true,
                preset: None,
                command: "sourcekit-lsp".to_string(),
                args: Vec::new(),
                fallback: None,
                root_patterns: vec!["Package.swift".to_string()],
                file_extensions: vec!["swift".to_string()],
            },
            typst: LspServerConfig {
                enabled: true,
                preset: None,
                command: "tinymist".to_string(),
                args: Vec::new(),
                fallback: None,
                root_patterns: vec!["typst.toml".to_string()],
                file_extensions: vec!["typst".to_string(), "typ".to_string()],
            },
        }
    }
}

/// Built-in LSP server presets
/// These provide convenient shortcuts for common language servers
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum LspPreset {
    /// typescript-language-server --stdio (default for TS/JS)
    Typescript,
    /// biome lsp-proxy (fast Rust-native alternative)
    Biome,
    /// deno lsp (for Deno projects)
    Deno,
    /// vscode-eslint-language-server --stdio
    Eslint,
    /// rust-analyzer (default for Rust)
    #[serde(alias = "rust_analyzer")]
    RustAnalyzer,
    /// pyright-langserver --stdio (default for Python)
    Pyright,
    /// pylsp (alternative Python LSP)
    Pylsp,
    /// sourcekit-lsp
    Swift,
    /// tinymist
    Typst,
    /// tombi lsp -q (default for TOML)
    Tombi,
    /// taplo lsp stdio (alternative TOML LSP)
    Taplo,
    /// Custom - use explicit command/args
    Custom,
}

impl LspPreset {
    /// Get the command and args for this preset
    pub fn resolve(&self) -> Option<(&'static str, &'static [&'static str])> {
        const STDIO: &[&str] = &["--stdio"];
        const NONE: &[&str] = &[];

        match self {
            Self::Biome => Some(("biome", &["lsp-proxy"])),
            Self::Deno => Some(("deno", &["lsp"])),
            Self::Eslint => Some(("vscode-eslint-language-server", STDIO)),
            Self::Pylsp => Some(("pylsp", NONE)),
            Self::Pyright => Some(("pyright-langserver", STDIO)),
            Self::RustAnalyzer => Some(("rust-analyzer", NONE)),
            Self::Swift => Some(("sourcekit-lsp", NONE)),
            Self::Taplo => Some(("taplo", &["lsp", "stdio"])),
            Self::Tombi => Some(("tombi", &["lsp", "-q"])),
            Self::Typescript => Some(("typescript-language-server", STDIO)),
            Self::Typst => Some(("tinymist", NONE)),
            Self::Custom => None,
        }
    }
}

/// Configuration for a single language server
#[derive(Debug, Clone, Deserialize)]
pub struct LspServerConfig {
    /// Enable this language server (default: true)
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Preset to use (optional - provides command and args automatically)
    /// If set to a known preset, command/args are auto-configured
    /// Use "custom" with explicit command/args for custom servers
    #[serde(default)]
    pub preset: Option<LspPreset>,
    /// Command to run the server (overrides preset if set)
    #[serde(default)]
    pub command: String,
    /// Arguments to pass to the server (overrides preset if set)
    #[serde(default)]
    pub args: Vec<String>,
    /// Server to start when the built-in default is not installed. Set only in
    /// the built-in defaults, never read from the config file.
    #[serde(skip)]
    pub fallback: Option<LspPreset>,
    /// Files that indicate the project root
    #[serde(default)]
    pub root_patterns: Vec<String>,
    /// File extensions this server handles
    #[serde(default)]
    pub file_extensions: Vec<String>,
}

impl LspServerConfig {
    /// Get the effective command for this server
    /// Resolves presets if set, otherwise uses explicit command
    pub fn effective_command(&self) -> &str {
        // Explicit command takes priority
        if !self.command.is_empty() {
            return &self.command;
        }

        self.preset
            .as_ref()
            .and_then(|p| p.resolve())
            .map(|(cmd, _)| cmd)
            .unwrap_or(&self.command)
    }

    /// Get the effective args for this server
    /// Resolves presets if set, otherwise uses explicit args
    pub fn effective_args(&self) -> Vec<String> {
        // Explicit args take priority (if command is also set)
        if !self.command.is_empty() {
            return self.args.clone();
        }

        if let Some((_, args)) = self.preset.as_ref().and_then(|p| p.resolve()) {
            return args.iter().map(|s| s.to_string()).collect();
        }
        self.args.clone()
    }

    /// Command and args of the fallback, when it is what Nevi starts: the
    /// server's own command is not installed and the fallback's is.
    pub fn fallback_in_use(
        &self,
        is_command_available: impl Fn(&str) -> bool,
    ) -> Option<(&'static str, &'static [&'static str])> {
        if !self.enabled {
            return None;
        }
        let (command, args) = self.fallback.as_ref()?.resolve()?;
        (!is_command_available(self.effective_command()) && is_command_available(command))
            .then_some((command, args))
    }
}

fn default_true() -> bool {
    true
}

/// GitHub Copilot settings
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CopilotSettings {
    /// Enable Copilot (default: true)
    pub enabled: bool,
    /// Path to the Copilot language server (auto-detected if empty)
    pub server_path: String,
    /// Path to Node.js executable (auto-detected if empty)
    pub node_path: String,
    /// Debounce delay in milliseconds before requesting completions (default: 150)
    pub debounce_ms: u64,
    /// Automatically trigger completions in insert mode (default: true)
    pub auto_trigger: bool,
    /// Hide ghost text when LSP completion popup is visible (default: true)
    pub hide_during_completion: bool,
    /// Languages where Copilot is disabled (default: empty)
    pub disabled_languages: Vec<String>,
    /// The config file itself says `enabled = true`. Not a config key:
    /// `load_config` fills it in, because `enabled` alone can't tell the
    /// user's choice from the default.
    #[serde(skip)]
    pub enabled_in_config: bool,
}

impl CopilotSettings {
    /// Whether the config asks for Copilot, as opposed to getting it from the
    /// default. Copilot being absent from the machine is only worth an error
    /// at startup when it does.
    pub fn requested_by_user(&self) -> bool {
        self.enabled_in_config || !self.server_path.is_empty() || !self.node_path.is_empty()
    }
}

/// Whether the config text sets `enabled = true` under `[copilot]`.
fn copilot_enabled_in_config(content: &str) -> bool {
    content
        .parse::<toml::Table>()
        .ok()
        .and_then(|config| config.get("copilot")?.get("enabled")?.as_bool())
        .unwrap_or(false)
}

impl Default for CopilotSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            server_path: String::new(),
            node_path: String::new(),
            debounce_ms: 150,
            auto_trigger: true,
            hide_during_completion: true,
            disabled_languages: Vec::new(),
            enabled_in_config: false,
        }
    }
}

/// Get the path to the config file
/// Always uses ~/.config/nevi/config.toml (XDG-style) for consistency across platforms
pub fn config_path() -> Option<PathBuf> {
    // Always prefer XDG-style path (~/.config/nevi/config.toml)
    // This is more discoverable and consistent with other CLI tools
    dirs::home_dir().map(|home| home.join(".config/nevi/config.toml"))
}

/// Template config file with comments explaining all options
/// This is generated when no config file exists
fn default_config_template() -> &'static str {
    r##"# Nevi Configuration
# This file is for overriding default settings.
# All vim/neovim keybindings work out of the box - you don't need to configure them here.
# Only add settings you want to change from the defaults.

# ============================================================================
# EDITOR SETTINGS
# ============================================================================
# [editor]
# tab_width = 4              # Spaces per tab
# line_numbers = true        # Show line numbers
# relative_numbers = false   # Show relative line numbers
# sign_column = "yes"        # Git/diagnostic gutter: "auto" (only when a sign exists, like nvim), "yes", "no"
# fillchars = "eob:~"        # Filler on rows past the end of the file (default: blank in rich, ~ in minimal)
# cursor_line = false        # Highlight current line
# scroll_off = 8             # Lines to keep visible above/below cursor
# ignore_case = false        # Ignore case in / and ? searches, like Vim's ignorecase
# smart_case = false         # With ignore_case, an uppercase letter in the pattern matches case
# auto_indent = true         # Smart indentation on new lines
# wrap = false               # Soft word wrap
# wrap_width = 80            # Max column to wrap at; the pane edge wins if narrower
# auto_pairs = true          # Auto-close brackets and quotes
# format_on_save = false     # External formatter, otherwise LSP; quit writes: external only
#                            # Save-as and autosave skip formatting
# autosave = "off"           # Options: "off", "after_delay", "on_focus_change"
# autosave_delay_ms = 1000   # Delay for after_delay mode
# use_nerd_font_icons = true # Use Nerd Font icons in explorer (set false for Unicode fallback)

# ============================================================================
# THEME
# ============================================================================
# [theme]
# colorscheme = "onedark"    # Color scheme name

# ============================================================================
# UI CHROME
# ============================================================================
# [ui]
# style = "rich"             # "rich" = icons + powerline statusline (default);
#                            # "minimal" = plain ASCII UI (no Nerd Font required)

# ============================================================================
# FLOATING TERMINAL
# ============================================================================
# [terminal]
# popup_width_ratio = 0.9     # Width as a fraction of the screen (0.2 to 1.0)
# popup_height_ratio = 0.9    # Height as a fraction of the screen (0.2 to 1.0)
#
# [terminal.shortcuts]
# new_session = "<C-S-t>"       # Set to "none" to disable
# next_session = "<C-Tab>"
# previous_session = "<C-S-Tab>"
# close_session = "<C-S-w>"

# ============================================================================
# FINDER (Fuzzy file picker, grep)
# ============================================================================
# [finder]
# max_files = 10000          # Max files to scan
# max_grep_results = 1000    # Max grep results
#
# Finder keybinds (when finder is open):
#   Ctrl+t         - Toggle preview panel (insert mode)
#   p              - Toggle preview panel (normal mode)
#   Ctrl+j/n       - Navigate down results (insert mode)
#   Ctrl+k/p       - Navigate up results (insert mode)
#   j/k            - Navigate results (normal mode)
#   Esc            - Switch to normal mode / close finder
#   Ctrl+c         - Close finder
#   Enter          - Open selected file
#
# Add extra ignore patterns (these are ADDED to defaults, not replacing):
# ignore_patterns = ["my-folder", "*.generated.ts"]
#
# Default patterns already ignored:
#   Version control:  .git, .svn, .hg
#   Dependencies:     node_modules, vendor
#   Build outputs:    target, build, dist, out, .next, .nuxt, .output, *-build
#   Cache:            .cache, __pycache__, .pytest_cache, .mypy_cache
#   IDE/Editor:       .idea, .vscode
#   Coverage:         coverage, .nyc_output
#   File patterns:    *.log, *.tmp, *.bak
#
# Pattern syntax:
#   "build"     - exact match
#   "*.log"     - ends with .log
#   "*-build"   - ends with -build (matches aws-build, my-build, etc.)
#   "tmp*"      - starts with tmp
#   "*test*"    - contains test

# ============================================================================
# FILE EXPLORER
# ============================================================================
# [explorer]
# width = 35                  # Sidebar width in terminal columns
#

# ============================================================================
# OPENERS (Files picked in the explorer or finder)
# ============================================================================
# Open these extensions with a program instead of as text. The file's path is
# the only argument; no shell is used.
# [openers]
# pdf = "zathura"
# mp4 = "mpv"

# ============================================================================
# KEYMAP CUSTOMIZATION
# ============================================================================
# All standard vim keybindings work by default.
# Below is a comprehensive reference of implemented keybinds.
# To override any keybind, uncomment and modify the examples at the end.
#
# Leader key is Space by default.
# [keymap]
# leader = " "
# timeoutlen = 1000          # Timeout in ms for leader key sequences (default: 1000)
#                            # When a sequence matches both an exact mapping AND is a prefix
#                            # of longer mappings (e.g., <leader>e and <leader>ee), wait this
#                            # long before executing the shorter match. Set to 0 for immediate
#                            # execution (disables overlapping mapping support).
# show_leader_popup = true   # Show available <leader> continuations while typing a leader mapping
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Movement
# ----------------------------------------------------------------------------
# h/j/k/l          - Move cursor left/down/up/right
# w/W              - Move to start of next word/WORD
# b/B              - Move to start of previous word/WORD
# e/E              - Move to end of word/WORD
# ge/gE            - Move to end of previous word/WORD
# 0                - Move to start of line
# ^                - Move to first non-blank character
# $                - Move to end of line
# +/-              - Move to first non-blank of next/previous line
# gg               - Move to start of file
# G                - Move to end of file (or line N with count)
# {/}              - Move to previous/next paragraph
# ( and )          - Move to previous/next sentence
# %                - Jump to matching bracket
# H/M/L            - Move to top/middle/bottom of screen
# gj/gk            - Move down/up by display line when wrapping
# g0/g$/g^         - Start/end/first non-blank of display line
# f{char}/F{char}  - Find character forward/backward
# t{char}/T{char}  - Move till character forward/backward
# ;/,              - Repeat last f/F/t/T / in reverse
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Scrolling
# ----------------------------------------------------------------------------
# Ctrl+f/Ctrl+b    - Page down/up
# Ctrl+d/Ctrl+u    - Half page down/up
# zz/zt/zb         - Center cursor / cursor to top / cursor to bottom
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Jump List
# ----------------------------------------------------------------------------
# Ctrl+o           - Jump to older position in jump list
# Ctrl+i           - Jump to newer position in jump list
# ''/``            - Jump to line/exact position before last jump
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Change List
# ----------------------------------------------------------------------------
# g;               - Jump to older change position (where you edited)
# g,               - Jump to newer change position
# '. and `.        - Jump to line/exact position of last change
# '^ and `^        - Jump to line/exact position of last insert
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Editing
# ----------------------------------------------------------------------------
# d{motion}/dd/D   - Delete with motion / line / to end
# c{motion}/cc/C   - Change with motion / line / to end
# y{motion}/yy/Y   - Yank with motion / line / line
# p/P              - Paste after/before cursor (supports count)
# gp/gP            - Paste after/before and leave cursor after pasted text
# x/X              - Delete char under/before cursor (supports count)
# r{char}          - Replace character (supports count)
# J                - Join lines with space (supports count)
# gJ               - Join lines without space (supports count)
# .                - Repeat last change
# u/Ctrl+r         - Undo/redo
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Indent
# ----------------------------------------------------------------------------
# >>               - Indent current line
# <<               - Dedent current line
# >{motion}        - Indent with motion
# <{motion}        - Dedent with motion
# ==/={motion}     - Auto-indent current line / motion range
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Case
# ----------------------------------------------------------------------------
# ~                - Swap case of character (supports count)
# gu{motion}/guu   - Lowercase with motion / line
# gU{motion}/gUU   - Uppercase with motion / line
# g~{motion}/g~~   - Toggle case with motion / line
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Marks
# ----------------------------------------------------------------------------
# m{a-zA-Z}        - Set mark (a-z local, A-Z global)
# '{a-zA-Z}        - Jump to line of mark
# `{a-zA-Z}        - Jump to exact position of mark
# ''               - Jump to position before last jump (toggles)
# :marks           - Show all marks in interactive picker
# :delmarks {m}    - Delete marks (e.g., :delmarks a, :delmarks a-d)
# :delmarks!       - Delete all lowercase marks in buffer
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Macros
# ----------------------------------------------------------------------------
# q{a-z}           - Start recording macro into register
# q{A-Z}           - Record and append to the macro in the lowercase register
# q                - Stop recording (when recording)
# @{a-z}           - Play macro from register
# @@               - Replay last executed macro
# @:               - Repeat the last Ex command
# {n}@:            - Repeat the last Ex command n times
# Q                - Replay the last recorded macro
# {n}Q             - Replay the last recorded macro n times
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Search
# ----------------------------------------------------------------------------
# /                - Search forward
# ?                - Search backward
# n/N              - Next/previous search match
# *                - Search word under cursor forward
# #                - Search word under cursor backward
# gn/gN            - Select next/previous search match
#
# ----------------------------------------------------------------------------
# NORMAL MODE - LSP
# ----------------------------------------------------------------------------
# gd               - Go to definition
# gD               - Go to declaration
# gI               - Go to implementation
# gf               - Open file under cursor
# gx               - Open URL under cursor
# gr               - Find references
# K                - Show hover documentation
# gl               - Show diagnostic in float
# ]d/[d            - Next/previous diagnostic
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Surround (vim-surround style)
# ----------------------------------------------------------------------------
# ds{char}         - Delete surrounding pair
# cs{old}{new}     - Change surrounding pair
# ys{motion}{char} - Add surrounding pair
# yss{char}        - Add surrounding pair around current line
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Comment
# ----------------------------------------------------------------------------
# gcc              - Toggle comment on line
# gc{motion}       - Toggle comment with motion
#
# ----------------------------------------------------------------------------
# NORMAL MODE - gv (Visual Reselect)
# ----------------------------------------------------------------------------
# gv               - Reselect last visual selection
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Mode Switching
# ----------------------------------------------------------------------------
# i/a              - Insert before/after cursor
# I/A              - Insert at line start/end
# o/O              - Open line below/above
# gi               - Go to last insert position and enter insert mode
# v/V/Ctrl+v       - Visual / Visual line / Visual block
# R                - Replace mode
# :                - Command mode
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Window Management
# ----------------------------------------------------------------------------
# Ctrl+w v         - Split vertical
# Ctrl+w s         - Split horizontal
# Ctrl+w q         - Close window
# Ctrl+w o         - Close other windows
# Ctrl+w w/W       - Next/previous window
# Ctrl+w h/j/k/l   - Move to window left/down/up/right
# Ctrl+h/j/k/l     - Move directly to window left/down/up/right
# Ctrl+w =         - Make all windows equal size
# Ctrl+w +/-       - Increase/decrease current split height
# Ctrl+w >/<       - Increase/decrease current split width
# Ctrl+w _/|       - Maximize current split height/width
# Ctrl+w r/R       - Rotate windows down-right / up-left
# Ctrl+w x         - Exchange current window with next
# Ctrl+w H/J/K/L   - Move current window far left/bottom/top/far right
#
# ----------------------------------------------------------------------------
# NORMAL MODE - Harpoon
# ----------------------------------------------------------------------------
# ]h/[h            - Next/previous harpoon file
#
# ----------------------------------------------------------------------------
# INSERT MODE
# ----------------------------------------------------------------------------
# Esc/Ctrl+[       - Exit insert mode
# Backspace        - Delete character before
# Enter            - Insert new line
# Tab              - Insert tab/spaces
# Ctrl+w           - Delete word before cursor
# Ctrl+u           - Delete to start of line
# Ctrl+t/Ctrl+d    - Increase/decrease indent of current line
# Ctrl+a           - Insert previously inserted text
# Ctrl+r {reg}     - Insert contents of register
# Ctrl+o           - Execute one normal-mode command, then return to insert
# Ctrl+l           - Accept Copilot suggestion
# Alt+]/Alt+[      - Next/previous Copilot suggestion
#
# ----------------------------------------------------------------------------
# VISUAL MODE
# ----------------------------------------------------------------------------
# Esc              - Exit visual mode
# d/c/y            - Delete/change/yank selection
# p                - Paste over selection
# o                - Swap selection end
# O                - Swap to other corner in visual block mode
# I/A              - Insert/append across selected visual block lines
# >/<              - Indent/dedent selection
# gc               - Toggle comment
# S{char}          - Surround selection
#
# ----------------------------------------------------------------------------
# TEXT OBJECTS (use with d, c, y, etc.)
# ----------------------------------------------------------------------------
# iw/aw            - Inner/around word
# iW/aW            - Inner/around WORD
# i"/a"            - Inner/around double quotes
# i'/a'            - Inner/around single quotes
# i`/a`            - Inner/around backticks
# i(/a( or ib/ab   - Inner/around parentheses
# i{/a{ or iB/aB   - Inner/around braces
# i[/a[            - Inner/around brackets
# i</a<            - Inner/around angle brackets
# ip/ap            - Inner/around paragraph
# is/as            - Inner/around sentence
# it/at            - Inner/around HTML/XML tag
#
# ----------------------------------------------------------------------------
# REGISTERS (prefix with ")
# ----------------------------------------------------------------------------
# "{a-z}           - Use named register
# "{A-Z}           - Append to named register
# "+               - System clipboard
# "*               - Selection clipboard
# "_               - Black hole (discard)
# "0               - Last yank
# ".               - Last inserted text
# "%               - Current filename
# ":               - Last command
# "#               - Alternate filename
# "=               - Expression register
#
# ----------------------------------------------------------------------------
# LEADER MAPPINGS (default: Space)
# ----------------------------------------------------------------------------
# <leader>w        - Save file
# <leader>q        - Quit
# <leader>e        - Toggle file explorer
# <leader>ff       - Find files
# <leader>fg       - Live grep
# <leader>fl       - Find lines in current buffer
# <leader>sw       - Search word under cursor (grep)
# <leader>j        - Labeled jump to visible text
# <leader>fb       - Find buffers
# <leader>ft       - Theme picker
# <leader>tt       - Terminal picker
# <leader>tn       - New terminal session
# <leader>tj       - Next terminal session
# <leader>tk       - Previous terminal session
# <leader>tr       - Rename terminal session
# <leader>tx       - Kill terminal session
# <leader>t1..t4   - Jump to terminal session 1..4
# <leader>fk       - Search keymaps
#
# Floating terminal:
# Ctrl+\           - Toggle active terminal
# Ctrl+Shift+T     - New terminal session
# Ctrl+Tab         - Next terminal session
# Ctrl+Shift+Tab   - Previous terminal session
# Ctrl+Shift+W     - Close current terminal session
# Mouse wheel      - Scroll terminal scrollback
# Mouse drag       - Select visible terminal text
# Ctrl+F/Ctrl+Shift+F - Search terminal scrollback
# Cmd+F            - Search terminal scrollback if your terminal forwards the key
# Enter            - Next terminal search match
# Shift+Enter      - Previous terminal search match
# y                - Copy terminal selection
# Ctrl+Shift+C     - Copy terminal selection
# Cmd+C            - Copy terminal selection if your terminal forwards the key
# Esc/Ctrl+[       - Clear terminal selection/search
# Cmd+V/Ctrl+Shift+V - Paste via your terminal app; bracketed paste is used when supported
#
# <leader>ca       - Code actions
# <leader>rn       - Rename symbol
# <leader>d        - Search diagnostics
# <leader>D        - Show line diagnostic
# <leader>gg       - Open lazygit
# <leader>gc       - Git changes picker
# <leader>m        - Add to harpoon
# <leader>h        - Harpoon menu
# <leader>1-4      - Jump to harpoon slot 1-4
#
# ----------------------------------------------------------------------------
# COMMAND MODE (while typing `:`)
# ----------------------------------------------------------------------------
# Ctrl+b           - Move to beginning of command line
# Ctrl+e           - Move to end of command line
# Ctrl+w           - Delete word before cursor
# Ctrl+u           - Delete from cursor to beginning of command line
# Ctrl+r {reg}     - Insert register contents
# Ctrl+v / Ctrl+q  - Insert next key literally
# Ctrl+k {c1}{c2}  - Insert Vim-compatible digraph (example: a: -> ä)
# Ctrl+d           - List command-line completions
# Ctrl+l           - Complete longest common command prefix
# Ctrl+a           - Insert all matching command completions
# Ctrl+f           - Open command-line window
# Alt+r            - Toggle command history window
# Tab              - Accept selected command completion
# Shift+Tab        - Accept previous completion
# Ctrl+n / Ctrl+p  - Next / previous popup item
#
# Search prompt mode (while typing `/` or `?`):
# Ctrl+b           - Move to beginning of search input
# Ctrl+e           - Move to end of search input
# Ctrl+w           - Delete word before cursor
# Ctrl+u           - Delete from cursor to beginning of search input
# Ctrl+r {reg}     - Insert register contents
# Up/Down          - Navigate search history
#
# ============================================================================
# CUSTOM KEYBIND EXAMPLES
# ============================================================================
# To remap keys in normal mode:
# [[keymap.normal]]
# from = "H"
# to = "^"
#
# [[keymap.normal]]
# from = "L"
# to = "$"
#
# To remap keys in visual mode:
# [[keymap.visual]]
# from = "s"
# to = "S"
#
# To add/override leader mappings:
# [[keymap.leader_mappings]]
# key = "w"
# action = ":w"
# desc = "Save file"
#
# Example: open the Markdown preview with <leader>md
# [[keymap.leader_mappings]]
# key = "md"
# action = ":MarkdownPreview"
# desc = "Open Markdown preview"
#
# Example: move labeled jump from <leader>j to <leader>s
# [[keymap.leader_mappings]]
# key = "s"
# action = ":Jump"
# desc = "Labeled jump"
#
# Example: use plain `s` for labeled jump.
# This overrides Vim's default `s` substitute behavior.
# [[keymap.normal]]
# from = "s"
# to = ":Jump<CR>"
#
# To override command-mode command-line UX bindings:
# [[keymap.command_mappings]]
# key = "<A-r>"
# action = "history_toggle"
# desc = "Open command history with Alt+r"
#
# [[keymap.command_mappings]]
# key = "<C-v>"
# action = "insert_literal"
# desc = "Insert next key literally"
#
# [[keymap.command_mappings]]
# key = "<C-k>"
# action = "insert_digraph"
# desc = "Insert digraph"
#
# [[keymap.command_mappings]]
# key = "<C-j>"
# action = "popup_next"
#
# To override file explorer mode bindings:
# [[keymap.explorer]]
# key = "o"
# action = "toggle_or_open"
# desc = "Toggle directory or open file"
#
# [[keymap.explorer]]
# key = "<C-r>"
# action = "refresh"
# desc = "Refresh explorer"
#
# Explorer action names:
# close, move_down, move_up, move_to_top, move_to_bottom, half_page_down,
# half_page_up, page_down, page_up, toggle_or_open, expand_or_open,
# collapse_or_parent, toggle_expand, collapse_all, refresh,
# show_explorer_keymaps, go_to_parent, focus_editor, widen_sidebar,
# narrow_sidebar, reset_sidebar_width, create, rename, delete, copy, cut,
# paste, search, next_match, previous_match

# ============================================================================
# LSP (Language Server Protocol)
# ============================================================================
# LSP servers are auto-detected and enabled by default.
# Supported: rust-analyzer, typescript-language-server, vscode-css-language-server,
# vscode-json-language-server, tombi, vscode-html-language-server, pyright-langserver,
# phpactor, gopls, ruby-lsp, bash-language-server, swift, typst
# Optional: marksman for Markdown (disabled by default)
#
# To disable LSP entirely:
# [lsp]
# enabled = false
#
# ----------------------------------------------------------------------------
# LSP Presets
# ----------------------------------------------------------------------------
# Use presets for quick configuration of alternative LSP servers.
# Available presets: typescript, biome, deno, eslint, rust_analyzer, pyright, pylsp,
# swift, typst, tombi, taplo
#
# Example: Use Biome LSP instead of typescript-language-server for faster linting
# [lsp.servers.typescript]
# preset = "biome"
#
# Example: Use Deno LSP for Deno projects
# [lsp.servers.typescript]
# preset = "deno"
#
# Example: Use taplo instead of tombi for TOML
# (without this, taplo is used only when tombi is not installed)
# [lsp.servers.toml]
# preset = "taplo"
#
# ----------------------------------------------------------------------------
# Custom LSP Configuration
# ----------------------------------------------------------------------------
# For full control, specify command and args directly (overrides preset):
# [lsp.servers.rust]
# enabled = true
# command = "rust-analyzer"
# args = []
#
# [lsp.servers.typescript]
# enabled = true
# command = "typescript-language-server"
# args = ["--stdio"]
#
# You can also combine preset with custom root_patterns:
# [lsp.servers.typescript]
# preset = "biome"
# root_patterns = ["biome.json", "package.json"]

# ============================================================================
# COPILOT
# ============================================================================
# [copilot]
# enabled = true             # Enable GitHub Copilot
# debounce_ms = 150          # Delay before requesting completions
# auto_trigger = true        # Auto-trigger in insert mode
# hide_during_completion = true  # Hide when LSP popup visible
# disabled_languages = []    # Languages where Copilot is disabled
"##
}

/// Latest generated config template text.
pub fn default_config_template_text() -> &'static str {
    default_config_template()
}

/// Ensure config directory and template file exist, returning the config path.
pub fn ensure_config_file_exists() -> Result<PathBuf, String> {
    let Some(path) = config_path() else {
        return Err("Could not determine config path".to_string());
    };

    // Create config directory if it doesn't exist
    if let Some(parent) = path.parent() {
        if !parent.exists() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create config directory: {}", e))?;
        }
    }

    // Create template config if it doesn't exist
    if !path.exists() {
        std::fs::write(&path, default_config_template())
            .map_err(|e| format!("Failed to create config file: {}", e))?;
    }

    Ok(path)
}

/// Ensure config directory and template file exist.
fn ensure_config_exists() {
    let _ = ensure_config_file_exists();
}

/// Load settings from the config file
/// Returns default settings if the file doesn't exist or can't be parsed
/// User settings are merged with defaults - user values take precedence,
/// but default leader mappings are preserved unless explicitly overridden.
pub fn load_config() -> Settings {
    // Ensure config file exists (creates template if not)
    ensure_config_exists();

    let Some(path) = config_path() else {
        return Settings::default();
    };

    if !path.exists() {
        return Settings::default();
    }

    match std::fs::read_to_string(&path) {
        Ok(content) => match toml::from_str::<Settings>(&content) {
            Ok(mut user_settings) => {
                // Merge leader mappings: defaults + user overrides
                user_settings.keymap.leader_mappings =
                    merge_leader_mappings(&user_settings.keymap.leader_mappings);
                // Merge command mode mappings: defaults + user overrides by action
                user_settings.keymap.command_mappings =
                    merge_command_mappings(&user_settings.keymap.command_mappings);
                // Merge explorer mode mappings: defaults + user overrides by action
                user_settings.keymap.explorer =
                    merge_explorer_mappings(&user_settings.keymap.explorer);
                // Merge LSP server configs so partial per-server overrides keep defaults.
                user_settings.lsp.servers =
                    merge_lsp_servers_with_defaults(user_settings.lsp.servers);
                user_settings.copilot.enabled_in_config = copilot_enabled_in_config(&content);
                user_settings
            }
            Err(e) => {
                eprintln!("Warning: Failed to parse config file: {}", e);
                Settings::default()
            }
        },
        Err(e) => {
            eprintln!("Warning: Failed to read config file: {}", e);
            Settings::default()
        }
    }
}

pub(crate) fn merge_lsp_servers_with_defaults(user: LspServers) -> LspServers {
    let defaults = LspServers::default();

    LspServers {
        rust: merge_lsp_server_config(defaults.rust, user.rust),
        typescript: merge_lsp_server_config(defaults.typescript, user.typescript),
        javascript: merge_lsp_server_config(defaults.javascript, user.javascript),
        css: merge_lsp_server_config(defaults.css, user.css),
        json: merge_lsp_server_config(defaults.json, user.json),
        toml: merge_lsp_server_config(defaults.toml, user.toml),
        markdown: merge_lsp_server_config(defaults.markdown, user.markdown),
        html: merge_lsp_server_config(defaults.html, user.html),
        python: merge_lsp_server_config(defaults.python, user.python),
        php: merge_lsp_server_config(defaults.php, user.php),
        go: merge_lsp_server_config(defaults.go, user.go),
        ruby: merge_lsp_server_config(defaults.ruby, user.ruby),
        shell: merge_lsp_server_config(defaults.shell, user.shell),
        swift: merge_lsp_server_config(defaults.swift, user.swift),
        typst: merge_lsp_server_config(defaults.typst, user.typst),
    }
}

fn merge_lsp_server_config(default: LspServerConfig, user: LspServerConfig) -> LspServerConfig {
    let user_has_preset = user.preset.is_some();
    let user_has_command = !user.command.is_empty();

    LspServerConfig {
        enabled: user.enabled,
        preset: user.preset.or(default.preset),
        command: if user_has_command || user_has_preset {
            user.command
        } else {
            default.command
        },
        args: if user.args.is_empty() && !user_has_command && !user_has_preset {
            default.args
        } else {
            user.args
        },
        // A section from the config file never has a fallback of its own, so
        // this drops it when the user picked a server. A section the user did
        // not write is a copy of the defaults and keeps it.
        fallback: if user_has_command || user_has_preset {
            user.fallback
        } else {
            default.fallback
        },
        root_patterns: if user.root_patterns.is_empty() {
            default.root_patterns
        } else {
            user.root_patterns
        },
        file_extensions: if user.file_extensions.is_empty() {
            default.file_extensions
        } else {
            user.file_extensions
        },
    }
}

/// Merge user leader mappings with defaults.
/// User mappings take precedence for the same key.
fn merge_leader_mappings(user_mappings: &[LeaderMapping]) -> Vec<LeaderMapping> {
    let defaults = KeymapSettings::default().leader_mappings;

    // Collect user-defined keys for quick lookup
    let user_keys: std::collections::HashSet<&str> =
        user_mappings.iter().map(|m| m.key.as_str()).collect();

    // Start with defaults that aren't overridden by user
    let mut merged: Vec<LeaderMapping> = defaults
        .into_iter()
        .filter(|m| !user_keys.contains(m.key.as_str()))
        .collect();

    // Add all user mappings
    merged.extend(user_mappings.iter().cloned());

    merged
}

/// Merge user command-mode mappings with defaults.
/// User mappings take precedence for the same action.
fn merge_command_mappings(user_mappings: &[CommandModeMapping]) -> Vec<CommandModeMapping> {
    let defaults = KeymapSettings::default().command_mappings;

    // Collect user-defined action ids for quick lookup
    let user_actions: std::collections::HashSet<&str> =
        user_mappings.iter().map(|m| m.action.as_str()).collect();

    // Start with defaults that aren't overridden by user action
    let mut merged: Vec<CommandModeMapping> = defaults
        .into_iter()
        .filter(|m| !user_actions.contains(m.action.as_str()))
        .collect();

    // Add all user mappings
    merged.extend(user_mappings.iter().cloned());

    merged
}

/// Merge user explorer-mode mappings with defaults.
/// User mappings take precedence for the same action.
fn merge_explorer_mappings(user_mappings: &[ExplorerModeMapping]) -> Vec<ExplorerModeMapping> {
    let defaults = KeymapSettings::default().explorer;

    // Collect user-defined action ids for quick lookup
    let user_actions: std::collections::HashSet<&str> =
        user_mappings.iter().map(|m| m.action.as_str()).collect();

    // Start with defaults that aren't overridden by user action
    let mut merged: Vec<ExplorerModeMapping> = defaults
        .into_iter()
        .filter(|m| !user_actions.contains(m.action.as_str()))
        .collect();

    // Add all user mappings
    merged.extend(user_mappings.iter().cloned());

    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openers_default_empty_and_parse_with_normalized_keys() {
        let s: Settings = toml::from_str("").expect("parse empty");
        assert!(s.openers.is_empty());
        assert!(Settings::default().openers.is_empty());

        let s: Settings = toml::from_str(
            "[openers]\nPDF = \"zathura\"\n\".Mp4\" = \"mpv\"\npng = \"  \"\njpg = \"\"\n",
        )
        .expect("parse [openers]");
        let expected: HashMap<String, String> = [("pdf", "zathura"), ("mp4", "mpv")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(s.openers, expected);
    }

    #[test]
    fn mouse_defaults_on_and_toml_can_disable() {
        assert!(EditorSettings::default().mouse);
        let s: Settings = toml::from_str("[editor]\nmouse = false\n").expect("parse [editor]");
        assert!(!s.editor.mouse);
        let s: Settings = toml::from_str("").expect("parse empty");
        assert!(s.editor.mouse);
    }

    #[test]
    fn search_case_options_default_off_and_parse_true() {
        let defaults = EditorSettings::default();
        assert!(!defaults.ignore_case && !defaults.smart_case);
        let settings: Settings =
            toml::from_str("[editor]\nignore_case = true\nsmart_case = true\n")
                .expect("parse search case options");
        assert!(settings.editor.ignore_case && settings.editor.smart_case);
        let settings: Settings = toml::from_str("").expect("parse empty");
        assert!(!settings.editor.ignore_case && !settings.editor.smart_case);
    }

    #[test]
    fn bufferline_defaults_off_and_parses_true() {
        assert!(!EditorSettings::default().bufferline);
        let settings: Settings =
            toml::from_str("[editor]\nbufferline = true\n").expect("parse bufferline");
        assert!(settings.editor.bufferline);
        let settings: Settings = toml::from_str("").expect("parse empty");
        assert!(!settings.editor.bufferline);
    }

    #[test]
    fn fillchars_parses_from_the_config_file() {
        let s: Settings = toml::from_str("").expect("empty config");
        assert_eq!(
            s.editor.fillchars.eob, None,
            "unset keeps the style's filler"
        );
        let s: Settings =
            toml::from_str("[editor]\nfillchars = \"eob:~\"\n").expect("parse fillchars");
        assert_eq!(s.editor.fillchars.eob, Some('~'));
        let s: Settings =
            toml::from_str("[editor]\nfillchars = \"eob: \"\n").expect("parse blank eob");
        assert_eq!(s.editor.fillchars.eob, Some(' '));
        // A value copied from an nvim config loads; the other items are ignored.
        let s: Settings = toml::from_str("[editor]\nfillchars = \"vert:|,eob: ,fold:-\"\n")
            .expect("parse nvim fillchars");
        assert_eq!(s.editor.fillchars.eob, Some(' '));
        assert!(toml::from_str::<Settings>("[editor]\nfillchars = \"bogus:x\"\n").is_err());
    }

    #[test]
    fn sign_column_defaults_to_yes_and_parses_all_modes() {
        assert_eq!(EditorSettings::default().sign_column, SignColumn::Yes);
        let s: Settings = toml::from_str("").expect("parse empty");
        assert_eq!(s.editor.sign_column, SignColumn::Yes);
        for (text, expected) in [
            ("auto", SignColumn::Auto),
            ("yes", SignColumn::Yes),
            ("no", SignColumn::No),
        ] {
            let toml_text = format!("[editor]\nsign_column = \"{text}\"\n");
            let s: Settings = toml::from_str(&toml_text).expect("parse sign_column");
            assert_eq!(s.editor.sign_column, expected, "{text}");
            assert_eq!(SignColumn::parse(text), Some(expected));
        }
        assert!(toml::from_str::<Settings>("[editor]\nsign_column = \"maybe\"\n").is_err());
        assert_eq!(SignColumn::parse("maybe"), None);
    }

    #[test]
    fn copilot_counts_as_requested_only_when_the_config_asks_for_it() {
        assert!(!copilot_enabled_in_config(""));
        assert!(!copilot_enabled_in_config("[copilot]\ndebounce_ms = 100\n"));
        assert!(!copilot_enabled_in_config("[copilot]\nenabled = false\n"));
        assert!(!copilot_enabled_in_config("[copilot\nenabled = true\n"));
        assert!(copilot_enabled_in_config("[copilot]\nenabled = true\n"));

        // Parsing alone can't tell the default from the user's choice.
        let parsed: Settings = toml::from_str("[copilot]\nenabled = true\n").expect("parse");
        assert!(parsed.copilot.enabled && !parsed.copilot.requested_by_user());

        let with_server: Settings =
            toml::from_str("[copilot]\nserver_path = \"/x/language-server.js\"\n").expect("parse");
        assert!(with_server.copilot.requested_by_user());
    }

    #[test]
    fn ui_style_resolution_combinations() {
        let mut s = Settings::default();
        // nothing set → rich
        assert_eq!(s.resolved_ui_style(), UiStyle::Rich);
        // legacy nerd-font opt-out implies minimal
        s.editor.use_nerd_font_icons = false;
        assert_eq!(s.resolved_ui_style(), UiStyle::Minimal);
        // explicit [ui] style wins over legacy flag
        s.ui.style = Some(UiStyle::Rich);
        assert_eq!(s.resolved_ui_style(), UiStyle::Rich);
        s.ui.style = Some(UiStyle::Minimal);
        s.editor.use_nerd_font_icons = true;
        assert_eq!(s.resolved_ui_style(), UiStyle::Minimal);
    }

    #[test]
    fn ui_section_parses_and_is_optional() {
        let s: Settings = toml::from_str("[ui]\nstyle = \"minimal\"\n").expect("parse [ui]");
        assert_eq!(s.ui.style, Some(UiStyle::Minimal));
        let s: Settings = toml::from_str("[ui]\nstyle = \"rich\"\n").expect("parse [ui]");
        assert_eq!(s.ui.style, Some(UiStyle::Rich));
        let s: Settings = toml::from_str("").expect("parse empty config");
        assert_eq!(s.ui.style, None);
    }

    #[test]
    fn lsp_server_partial_config_keeps_default_command_and_args() {
        let mut settings: Settings = toml::from_str(
            r#"
            [lsp.servers.typescript]
            root_patterns = ["pnpm-workspace.yaml", "package.json"]
            "#,
        )
        .expect("parse settings");

        settings.lsp.servers = merge_lsp_servers_with_defaults(settings.lsp.servers);

        assert_eq!(
            settings.lsp.servers.typescript.effective_command(),
            "typescript-language-server"
        );
        assert_eq!(
            settings.lsp.servers.typescript.effective_args(),
            vec!["--stdio".to_string()]
        );
        assert_eq!(
            settings.lsp.servers.typescript.root_patterns,
            vec![
                "pnpm-workspace.yaml".to_string(),
                "package.json".to_string()
            ]
        );
    }

    #[test]
    fn lsp_preset_can_be_configured_with_documented_rust_analyzer_name() {
        let settings: Settings = toml::from_str(
            r#"
            [lsp.servers.rust]
            preset = "rust_analyzer"
            "#,
        )
        .expect("parse settings");

        assert_eq!(
            settings.lsp.servers.rust.preset,
            Some(LspPreset::RustAnalyzer)
        );
    }

    #[test]
    fn toml_lsp_defaults_use_tombi() {
        let settings = Settings::default();

        assert_eq!(settings.lsp.servers.toml.effective_command(), "tombi");
        assert_eq!(
            settings.lsp.servers.toml.effective_args(),
            vec!["lsp".to_string(), "-q".to_string()]
        );
        assert_eq!(
            settings.lsp.servers.toml.root_patterns,
            vec!["Cargo.toml".to_string(), "pyproject.toml".to_string()]
        );
        assert_eq!(
            settings.lsp.servers.toml.file_extensions,
            vec!["toml".to_string()]
        );
    }

    #[test]
    fn taplo_preset_replaces_the_default_toml_server() {
        let mut settings: Settings = toml::from_str(
            r#"
            [lsp.servers.toml]
            preset = "taplo"
            "#,
        )
        .expect("parse settings");

        settings.lsp.servers = merge_lsp_servers_with_defaults(settings.lsp.servers);

        assert_eq!(settings.lsp.servers.toml.effective_command(), "taplo");
        assert_eq!(
            settings.lsp.servers.toml.effective_args(),
            vec!["lsp".to_string(), "stdio".to_string()]
        );
        assert_eq!(
            settings.lsp.servers.toml.root_patterns,
            vec!["Cargo.toml".to_string(), "pyproject.toml".to_string()]
        );
        assert_eq!(
            settings.lsp.servers.toml.file_extensions,
            vec!["toml".to_string()]
        );
    }

    #[test]
    fn tombi_preset_resolves_to_tombi_lsp() {
        let mut settings: Settings = toml::from_str(
            r#"
            [lsp.servers.toml]
            preset = "tombi"
            "#,
        )
        .expect("parse settings");

        settings.lsp.servers = merge_lsp_servers_with_defaults(settings.lsp.servers);

        // No explicit command after the merge, so the values come from the preset.
        assert!(settings.lsp.servers.toml.command.is_empty());
        assert_eq!(settings.lsp.servers.toml.effective_command(), "tombi");
        assert_eq!(
            settings.lsp.servers.toml.effective_args(),
            vec!["lsp".to_string(), "-q".to_string()]
        );
    }

    #[test]
    fn toml_fallback_lasts_until_the_user_picks_a_server() {
        let fallback = |config: &str| {
            let settings: Settings = toml::from_str(config).expect("parse settings");
            merge_lsp_servers_with_defaults(settings.lsp.servers)
                .toml
                .fallback
        };

        for untouched in [
            "",
            "[lsp.servers.rust]\ncommand = \"ra-multiplex\"",
            "[lsp.servers.toml]\nroot_patterns = [\"tombi.toml\"]",
        ] {
            assert_eq!(fallback(untouched), Some(LspPreset::Taplo), "{untouched}");
        }
        for picked in [
            "preset = \"taplo\"",
            "preset = \"tombi\"",
            "command = \"tombi\"",
            "command = \"taplo\"",
        ] {
            let config = format!("[lsp.servers.toml]\n{picked}");
            assert_eq!(fallback(&config), None, "{picked}");
        }
    }

    #[test]
    fn explicit_taplo_command_is_kept() {
        let mut settings: Settings = toml::from_str(
            r#"
            [lsp.servers.toml]
            command = "taplo"
            args = ["lsp", "stdio"]
            "#,
        )
        .expect("parse settings");

        settings.lsp.servers = merge_lsp_servers_with_defaults(settings.lsp.servers);

        assert_eq!(settings.lsp.servers.toml.effective_command(), "taplo");
        assert_eq!(
            settings.lsp.servers.toml.effective_args(),
            vec!["lsp".to_string(), "stdio".to_string()]
        );
    }

    #[test]
    fn go_lsp_defaults_use_gopls() {
        let settings = Settings::default();

        assert_eq!(settings.lsp.servers.go.effective_command(), "gopls");
        assert_eq!(
            settings.lsp.servers.go.effective_args(),
            Vec::<String>::new()
        );
        assert_eq!(
            settings.lsp.servers.go.root_patterns,
            vec!["go.work".to_string(), "go.mod".to_string()]
        );
        assert_eq!(
            settings.lsp.servers.go.file_extensions,
            vec!["go".to_string()]
        );
    }

    #[test]
    fn ruby_lsp_defaults_use_ruby_lsp() {
        let settings = Settings::default();

        assert_eq!(settings.lsp.servers.ruby.effective_command(), "ruby-lsp");
        assert_eq!(
            settings.lsp.servers.ruby.effective_args(),
            Vec::<String>::new()
        );
        assert_eq!(
            settings.lsp.servers.ruby.root_patterns,
            vec![
                "Gemfile".to_string(),
                ".ruby-version".to_string(),
                ".ruby-gemset".to_string(),
                ".rubocop.yml".to_string()
            ]
        );
        assert_eq!(
            settings.lsp.servers.ruby.file_extensions,
            vec![
                "rb".to_string(),
                "rake".to_string(),
                "gemspec".to_string(),
                "ru".to_string(),
                "podspec".to_string()
            ]
        );
    }

    #[test]
    fn swift_lsp_defaults_use_swift_lsp() {
        let settings = Settings::default();

        assert_eq!(
            settings.lsp.servers.swift.effective_command(),
            "sourcekit-lsp"
        );
        assert_eq!(
            settings.lsp.servers.swift.effective_args(),
            Vec::<String>::new()
        );
        assert_eq!(
            settings.lsp.servers.swift.root_patterns,
            vec!["Package.swift".to_string(),]
        );
        assert_eq!(
            settings.lsp.servers.swift.file_extensions,
            vec!["swift".to_string(),]
        );
    }

    #[test]
    fn typst_lsp_defaults_use_tinymist() {
        let settings = Settings::default();

        assert_eq!(settings.lsp.servers.typst.effective_command(), "tinymist");
        assert_eq!(
            settings.lsp.servers.typst.effective_args(),
            Vec::<String>::new()
        );
        assert_eq!(
            settings.lsp.servers.typst.root_patterns,
            vec!["typst.toml".to_string()]
        );
        assert!(
            settings
                .lsp
                .servers
                .typst
                .file_extensions
                .contains(&"typ".to_string())
        );
    }

    #[test]
    fn shell_lsp_defaults_use_bash_language_server() {
        let settings = Settings::default();

        assert_eq!(
            settings.lsp.servers.shell.effective_command(),
            "bash-language-server"
        );
        assert_eq!(
            settings.lsp.servers.shell.effective_args(),
            vec!["start".to_string()]
        );
        assert!(settings.lsp.servers.shell.root_patterns.is_empty());
        assert_eq!(
            settings.lsp.servers.shell.file_extensions,
            vec![
                "sh".to_string(),
                "bash".to_string(),
                "zsh".to_string(),
                "ksh".to_string(),
                "bats".to_string(),
                "ebuild".to_string(),
                "eclass".to_string()
            ]
        );
    }

    #[test]
    fn php_lsp_defaults_use_phpactor() {
        let settings = Settings::default();

        assert_eq!(settings.lsp.servers.php.effective_command(), "phpactor");
        assert_eq!(
            settings.lsp.servers.php.effective_args(),
            vec!["language-server".to_string()]
        );
        assert_eq!(
            settings.lsp.servers.php.root_patterns,
            vec![
                "composer.json".to_string(),
                ".phpactor.json".to_string(),
                ".phpactor.yml".to_string()
            ]
        );
        assert_eq!(
            settings.lsp.servers.php.file_extensions,
            vec!["php".to_string()]
        );
    }

    #[test]
    fn keymap_leader_popup_is_enabled_by_default_and_configurable() {
        assert!(KeymapSettings::default().show_leader_popup);

        let settings: Settings = toml::from_str(
            r#"
            [keymap]
            show_leader_popup = false
            "#,
        )
        .expect("parse settings");

        assert!(!settings.keymap.show_leader_popup);
    }

    #[test]
    fn terminal_shortcuts_have_defaults_and_are_partially_configurable() {
        let settings = Settings::default();

        assert_eq!(settings.terminal.shortcuts.new_session, "<C-S-t>");
        assert_eq!(settings.terminal.shortcuts.next_session, "<C-Tab>");
        assert_eq!(settings.terminal.shortcuts.previous_session, "<C-S-Tab>");
        assert_eq!(settings.terminal.shortcuts.close_session, "<C-S-w>");

        let settings: Settings = toml::from_str(
            r#"
            [terminal.shortcuts]
            next_session = "<F6>"
            close_session = "none"
            "#,
        )
        .expect("parse settings");

        assert_eq!(settings.terminal.shortcuts.new_session, "<C-S-t>");
        assert_eq!(settings.terminal.shortcuts.next_session, "<F6>");
        assert_eq!(settings.terminal.shortcuts.previous_session, "<C-S-Tab>");
        assert_eq!(settings.terminal.shortcuts.close_session, "none");
    }
}

/// Save the theme setting to config.toml
/// Uses toml_edit to preserve formatting and comments
pub fn save_theme(theme_name: &str) -> Result<(), String> {
    let Some(path) = config_path() else {
        return Err("Could not determine config path".to_string());
    };

    // Ensure config exists
    ensure_config_exists();

    // Read existing config
    let content =
        std::fs::read_to_string(&path).map_err(|e| format!("Failed to read config: {}", e))?;

    // Parse as editable TOML document
    let mut doc = content
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| format!("Failed to parse config: {}", e))?;

    // Ensure [theme] table exists
    if doc.get("theme").is_none() {
        doc["theme"] = toml_edit::Item::Table(toml_edit::Table::new());
    }

    // Set colorscheme
    doc["theme"]["colorscheme"] = toml_edit::value(theme_name);

    // Write back
    std::fs::write(&path, doc.to_string()).map_err(|e| format!("Failed to write config: {}", e))?;

    Ok(())
}
