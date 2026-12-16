pub mod bufferline;
pub(crate) mod command_resolver;
pub mod commands;
pub mod config;
pub mod copilot;
pub mod dashboard;
pub mod dot_repeat;
pub mod editor;
pub mod explorer;
pub mod file_diff;
pub mod file_opener;
pub mod finder;
pub mod floating_terminal;
pub mod formatter;
pub mod frecency;
#[cfg(test)]
mod fuzz;
pub mod git;
pub mod harpoon;
pub mod health;
pub mod hover;
pub mod indent;
pub mod input;
#[cfg(test)]
mod keybind_coverage;
pub mod labeled_jump;
pub mod lsp;
pub mod macro_lens;
pub mod markdown_preview;
pub mod method_motion;
pub mod mouse;
#[cfg(test)]
mod opt_in_gates;
#[cfg(test)]
mod parity_report;
pub mod paths;
pub mod perf;
pub mod project_replace;
pub mod recent_files;
mod remap;
pub mod render_damage;
mod replay;
pub mod shada;
pub mod shell;
pub mod statusline;
pub mod syntax;
pub mod terminal;
pub mod theme;
pub mod tool_installer;
pub mod ui_glyphs;
pub(crate) mod url_open;
#[cfg(test)]
mod vim_oracle;

pub use config::{
    AutosaveMode, CopilotSettings, KeymapLookup, LeaderAction, Settings, load_config,
};
pub use config::{FormatterConfig, LanguagesConfig, load_languages_config};
pub use copilot::types::CopilotNotification;
pub use copilot::{CopilotManager, CopilotStatus, GhostTextState};
pub use editor::{
    Buffer, CopilotAction, CopilotGhostText, Cursor, Editor, LspAction, Mode, ThemePicker,
};
pub use explorer::FileExplorer;
pub use finder::{FinderMode, FloatingWindow, FuzzyFinder};
pub use floating_terminal::FloatingTerminal;
pub use frecency::FrecencyDb;
pub use harpoon::Harpoon;
pub use lsp::{LanguageId, LspManager, LspNotification, LspStatus, MultiLspManager};
pub use markdown_preview::{
    MarkdownPreview, MarkdownPreviewState, PreviewLine, PreviewLineKind, PreviewSpan,
    PreviewSpanStyle, render_markdown,
};
pub use render_damage::RenderDamage;
pub use terminal::Terminal;
pub use theme::{Theme, ThemeManager};
