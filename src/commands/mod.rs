use std::collections::HashSet;
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;

use crate::editor::set_options::SetOption;

/// Parsed command from command line
#[derive(Debug, Clone)]
pub enum Command {
    /// :w [filename] - Write buffer to file
    Write(Option<PathBuf>),
    /// :w! [filename] - Force write buffer to file
    ForceWrite(Option<PathBuf>),
    /// :wa - Write all modified buffers
    WriteAll,
    /// :q - Quit (fails if unsaved changes)
    Quit,
    /// :q! - Force quit (discard changes)
    ForceQuit,
    /// :qa - Quit all (fails if any unsaved changes)
    QuitAll,
    /// :qa! - Force quit all (discard all changes)
    ForceQuitAll,
    /// :wq - Write and quit
    WriteQuit,
    /// :wqa - Write all and quit all
    WriteQuitAll,
    /// :x - Write if modified and quit
    WriteQuitIfModified,
    /// :xa - Write all if modified and quit all
    WriteQuitAllIfModified,
    /// :up[date] [filename] - Write buffer only if modified
    Update(Option<PathBuf>),
    /// :pw[d] - Show the current working directory
    Pwd,
    /// :sus[pend][!] / :st[op][!] - Suspend with job control
    Suspend,
    /// :e [filename] - Edit a file
    Edit(Option<PathBuf>),
    /// :e! - Reload current file (discard changes)
    Reload,
    /// :n or :next - Go to next buffer
    Next,
    /// :N or :prev - Go to previous buffer
    Prev,
    /// :bfirst or :brewind - Go to the first buffer
    BufferFirst,
    /// :blast - Go to the last buffer
    BufferLast,
    /// :bd or :bdelete - Close the current buffer
    BufferDelete(bool),
    /// :set with its arguments (`nu`, `nonu`, `ts=4 so=3`, `wrap?`)
    Set(String),
    /// :[number] - Go to line number
    GotoLine(usize),
    /// :LazyGit - Open lazygit
    LazyGit,
    /// :! command - Run shell command
    Shell(String),
    /// :vs [file] - Vertical split
    VSplit(Option<PathBuf>),
    /// :sp [file] - Horizontal split
    HSplit(Option<PathBuf>),
    /// :only - Close all other panes
    Only,
    /// :FindFiles - Open fuzzy finder for files
    FindFiles,
    /// :FindBuffers - Open fuzzy finder for buffers
    FindBuffers,
    /// :BufferSearch - Open fuzzy finder for lines in current buffer
    BufferSearch,
    /// :LiveGrep - Open fuzzy finder for live grep
    LiveGrep,
    /// :SearchWord - Live grep with word under cursor
    SearchWord,
    /// :FindDiagnostics - Open fuzzy finder for LSP diagnostics
    FindDiagnostics,
    /// :GitChanges - Open fuzzy finder for changed Git files
    GitChanges,
    /// :DiagnosticFloat - Show diagnostic floating popup at cursor line
    DiagnosticFloat,
    /// :MarkdownPreview - Open a rendered floating Markdown preview
    MarkdownPreview,
    /// :noh or :nohlsearch - Clear search highlights
    NoHighlight,
    /// :s/pattern/replacement/flags or :%s/pattern/replacement/flags - Search and replace
    Substitute {
        /// Range: None for current line, Some(true) for entire file (%)
        entire_file: bool,
        /// Search pattern
        pattern: String,
        /// Replacement string
        replacement: String,
        /// Global flag (replace all on line vs first only)
        global: bool,
    },
    /// :ProjectReplace/pattern/replacement/flags - Preview project-wide replace
    ProjectReplace {
        /// Search pattern
        pattern: String,
        /// Replacement string
        replacement: String,
        /// Global flag (replace all on line vs first only)
        global: bool,
    },
    /// :ProjectReplaceApply - Apply the last project-wide replace preview
    ProjectReplaceApply,
    /// :new or :touch - Create a new file
    NewFile(PathBuf),
    /// :delete or :rm - Delete current file (requires confirmation)
    DeleteFile,
    /// :delete! or :rm! - Delete current file (force, no confirmation)
    DeleteFileForce,
    /// :rename or :mv - Rename current file
    RenameFile(PathBuf),
    /// :mkdir - Create a directory
    MakeDir(PathBuf),
    /// :Explorer - Toggle file explorer
    ToggleExplorer,
    /// :Explore - Open file explorer
    OpenExplorer,
    /// :Format - Format document using languages.toml, then LSP
    Format,
    /// :codeaction - Show code actions (LSP)
    CodeAction,
    /// :rename <newname> - Rename symbol under cursor (LSP)
    Rename(String),
    /// :rename (no args) - Enter rename prompt mode (LSP)
    RenamePrompt,
    /// :HarpoonAdd - Add current file to harpoon
    HarpoonAdd,
    /// :HarpoonMenu - Toggle harpoon menu
    HarpoonMenu,
    /// :Harpoon1-4 - Jump to harpoon slot
    HarpoonJump(usize),
    /// :Terminal - Toggle floating terminal
    ToggleTerminal,
    /// :TerminalNew [name] - Create a new floating terminal session
    TerminalNew(Option<String>),
    /// :TerminalNext - Switch to next floating terminal session
    TerminalNext,
    /// :TerminalPrev - Switch to previous floating terminal session
    TerminalPrev,
    /// :TerminalList - List floating terminal sessions
    TerminalList,
    /// :Terminals - Open floating terminal session picker
    TerminalPicker,
    /// :TerminalSelect {index} - Select floating terminal session
    TerminalSelect(usize),
    /// :TerminalRename [index] {name} - Rename a floating terminal session
    TerminalRename(Option<usize>, String),
    /// :TerminalRename - Prompt to rename the active floating terminal session
    TerminalRenamePrompt,
    /// :TerminalKill - Kill the floating terminal process
    TerminalKill,
    /// :CopilotAuth - Initiate Copilot sign-in
    CopilotAuth,
    /// :CopilotSignOut - Sign out of Copilot
    CopilotSignOut,
    /// :CopilotStatus - Show Copilot status
    CopilotStatus,
    /// :CopilotToggle - Toggle Copilot on/off
    CopilotToggle,
    /// :Theme <name> - Switch to a theme
    Theme(String),
    /// :Themes - Open theme picker
    Themes,
    /// :Keymaps - Open searchable keybinding cheatsheet
    Keymaps,
    /// :checkhealth - Open the editor health report
    CheckHealth,
    /// :ToolInstall - Open missing tool install plan
    ToolInstall,
    /// :LspRestart - Restart the current file's language server
    LspRestart,
    /// :FlightRecorder - Open recent performance timing report
    FlightRecorder,
    /// :Jump - Start labeled jump navigation for visible text
    Jump,
    /// :ConfigOpen - Open the user config file
    ConfigOpen,
    /// :ConfigDefaults - Open the latest default config template
    ConfigDefaults,
    /// :Macros - Open recorded macros as readable notation
    Macros,
    /// :MacroEdit {register} - Edit a macro's notation in a scratch buffer
    MacroEdit(char),
    /// :marks - Show all marks
    Marks,
    /// :delmarks {marks} - Delete specified marks
    DeleteMarks(String),
    /// :delmarks! - Delete all lowercase marks in current buffer
    DeleteMarksAll,
    /// Unknown command
    Unknown(String),
}

/// Result of executing a command
#[derive(Debug)]
pub enum CommandResult {
    /// Command executed successfully
    Ok,
    /// Command executed with a message to display
    Message(String),
    /// Command failed with an error
    Error(String),
    /// Quit the editor
    Quit,
    /// Run an external process (requires terminal to handle)
    RunExternal(String),
    /// Request confirmation for delete (shows prompt, user must type :delete! to confirm)
    ConfirmDelete(PathBuf),
}

/// Where the command-line popup content is coming from
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CommandPopupMode {
    #[default]
    None,
    Completion,
    History,
}

/// One command candidate shown in completion/fuzzy search
#[derive(Debug, Clone, Copy)]
pub struct CommandSuggestion {
    /// Command inserted on completion accept
    pub command: &'static str,
    /// Human-friendly description shown in popup
    pub description: &'static str,
    /// Alias that matched the query (can differ from `command`)
    pub matched_alias: &'static str,
    /// Whether this command usually expects arguments
    pub takes_args: bool,
    /// Set when this is a `:set` option, not a command. `command` is then
    /// the option's name and `matched_alias` its short name if that matched.
    pub option: Option<SetOption>,
}

#[derive(Debug, Clone, Copy)]
struct CommandSpec {
    command: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
    takes_args: bool,
}

const COMMAND_SPECS: &[CommandSpec] = &[
    CommandSpec {
        command: "w",
        aliases: &["write"],
        description: "Write current buffer unless it changed on disk",
        takes_args: false,
    },
    CommandSpec {
        command: "w!",
        aliases: &["write!"],
        description: "Force write current buffer and overwrite disk changes",
        takes_args: false,
    },
    CommandSpec {
        command: "wa",
        aliases: &["wall"],
        description: "Write all modified buffers",
        takes_args: false,
    },
    CommandSpec {
        command: "q",
        aliases: &["quit"],
        description: "Quit current pane/editor",
        takes_args: false,
    },
    CommandSpec {
        command: "q!",
        aliases: &["quit!"],
        description: "Force quit (discard changes)",
        takes_args: false,
    },
    CommandSpec {
        command: "qa",
        aliases: &["qall"],
        description: "Quit all (checks unsaved changes)",
        takes_args: false,
    },
    CommandSpec {
        command: "qa!",
        aliases: &["qall!"],
        description: "Force quit all (discard changes)",
        takes_args: false,
    },
    CommandSpec {
        command: "wq",
        aliases: &[],
        description: "Write and quit",
        takes_args: false,
    },
    CommandSpec {
        command: "wqa",
        aliases: &["wqall", "xall"],
        description: "Write all and quit all",
        takes_args: false,
    },
    CommandSpec {
        command: "x",
        aliases: &["exit"],
        description: "Write if modified and quit",
        takes_args: false,
    },
    CommandSpec {
        command: "xa",
        aliases: &[],
        description: "Write all if modified and quit all",
        takes_args: false,
    },
    CommandSpec {
        command: "update",
        aliases: &["up"],
        description: "Write current buffer only if modified",
        takes_args: true,
    },
    CommandSpec {
        command: "pwd",
        aliases: &["pw"],
        description: "Show the current working directory",
        takes_args: false,
    },
    CommandSpec {
        command: "suspend",
        aliases: &["sus", "stop", "st"],
        description: "Suspend Nevi, resume with fg",
        takes_args: false,
    },
    CommandSpec {
        command: "e",
        aliases: &["edit"],
        description: "Edit a file or reload current",
        takes_args: false,
    },
    CommandSpec {
        command: "e!",
        aliases: &["edit!"],
        description: "Reload current file (discard changes)",
        takes_args: false,
    },
    CommandSpec {
        command: "n",
        aliases: &["next", "bn", "bnext"],
        description: "Go to next buffer",
        takes_args: false,
    },
    CommandSpec {
        command: "bfirst",
        aliases: &["bf", "brewind", "br"],
        description: "Go to first buffer",
        takes_args: false,
    },
    CommandSpec {
        command: "blast",
        aliases: &[],
        description: "Go to last buffer",
        takes_args: false,
    },
    CommandSpec {
        command: "N",
        aliases: &["prev", "previous", "bp", "bprev", "bprevious"],
        description: "Go to previous buffer",
        takes_args: false,
    },
    CommandSpec {
        command: "bd",
        aliases: &["bdelete"],
        description: "Delete current buffer",
        takes_args: false,
    },
    CommandSpec {
        command: "bd!",
        aliases: &["bdelete!"],
        description: "Force delete current buffer",
        takes_args: false,
    },
    CommandSpec {
        command: "set",
        aliases: &[],
        description: "Set an editor option",
        takes_args: true,
    },
    CommandSpec {
        command: "!",
        aliases: &[],
        description: "Run shell command",
        takes_args: true,
    },
    CommandSpec {
        command: "vs",
        aliases: &["vsplit"],
        description: "Open vertical split",
        takes_args: false,
    },
    CommandSpec {
        command: "sp",
        aliases: &["split"],
        description: "Open horizontal split",
        takes_args: false,
    },
    CommandSpec {
        command: "only",
        aliases: &["on"],
        description: "Close all other panes",
        takes_args: false,
    },
    CommandSpec {
        command: "FindFiles",
        aliases: &["findfiles", "ff", "files"],
        description: "Open file finder",
        takes_args: false,
    },
    CommandSpec {
        command: "FindBuffers",
        aliases: &["findbuffers", "fb", "buffers"],
        description: "Open buffer finder",
        takes_args: false,
    },
    CommandSpec {
        command: "BufferSearch",
        aliases: &["buffersearch", "findlines", "lines", "bl"],
        description: "Find lines in current buffer",
        takes_args: false,
    },
    CommandSpec {
        command: "LiveGrep",
        aliases: &["livegrep", "grep", "rg"],
        description: "Search text in project",
        takes_args: false,
    },
    CommandSpec {
        command: "SearchWord",
        aliases: &["searchword", "sw"],
        description: "Search word under cursor",
        takes_args: false,
    },
    CommandSpec {
        command: "FindDiagnostics",
        aliases: &["finddiagnostics", "diagnostics", "diag", "fd"],
        description: "Open diagnostics finder",
        takes_args: false,
    },
    CommandSpec {
        command: "GitChanges",
        aliases: &["gitchanges", "changes", "gc"],
        description: "Open Git changes finder",
        takes_args: false,
    },
    CommandSpec {
        command: "DiagnosticFloat",
        aliases: &["diagnosticfloat", "df", "linediag"],
        description: "Show diagnostics at cursor line",
        takes_args: false,
    },
    CommandSpec {
        command: "MarkdownPreview",
        aliases: &["markdownpreview", "mdpreview", "mdp"],
        description: "Open rendered Markdown preview",
        takes_args: false,
    },
    CommandSpec {
        command: "noh",
        aliases: &["nohlsearch"],
        description: "Clear search highlights",
        takes_args: false,
    },
    CommandSpec {
        command: "s",
        aliases: &[],
        description: "Substitute on current line",
        takes_args: true,
    },
    CommandSpec {
        command: "%s",
        aliases: &[],
        description: "Substitute in entire file",
        takes_args: true,
    },
    CommandSpec {
        command: "ProjectReplace",
        aliases: &["projectreplace", "PReplace", "preplace"],
        description: "Preview project-wide replace",
        takes_args: true,
    },
    CommandSpec {
        command: "ProjectReplaceApply",
        aliases: &["projectreplaceapply", "PReplaceApply", "preplaceapply"],
        description: "Apply last project replace preview",
        takes_args: false,
    },
    CommandSpec {
        command: "new",
        aliases: &["touch"],
        description: "Create new file",
        takes_args: true,
    },
    CommandSpec {
        command: "delete",
        aliases: &["rm"],
        description: "Delete current file (confirm)",
        takes_args: false,
    },
    CommandSpec {
        command: "delete!",
        aliases: &["rm!"],
        description: "Delete current file (force)",
        takes_args: false,
    },
    CommandSpec {
        command: "rename",
        aliases: &["mv"],
        description: "Rename current file",
        takes_args: true,
    },
    CommandSpec {
        command: "mkdir",
        aliases: &[],
        description: "Create directory",
        takes_args: true,
    },
    CommandSpec {
        command: "Explorer",
        aliases: &["explorer", "ex"],
        description: "Toggle file explorer",
        takes_args: false,
    },
    CommandSpec {
        command: "Explore",
        aliases: &["explore", "Ex"],
        description: "Open file explorer",
        takes_args: false,
    },
    CommandSpec {
        command: "Format",
        aliases: &["format"],
        description: "Format current document",
        takes_args: false,
    },
    CommandSpec {
        command: "codeaction",
        aliases: &["CodeAction", "ca"],
        description: "Show LSP code actions",
        takes_args: false,
    },
    CommandSpec {
        command: "rn",
        aliases: &["lsprename", "LspRename"],
        description: "LSP rename symbol",
        takes_args: false,
    },
    CommandSpec {
        command: "HarpoonAdd",
        aliases: &["harpoonadd"],
        description: "Add file to harpoon",
        takes_args: false,
    },
    CommandSpec {
        command: "HarpoonMenu",
        aliases: &["harpoonmenu"],
        description: "Open harpoon menu",
        takes_args: false,
    },
    CommandSpec {
        command: "Harpoon1",
        aliases: &["harpoon1"],
        description: "Jump to harpoon slot 1",
        takes_args: false,
    },
    CommandSpec {
        command: "Harpoon2",
        aliases: &["harpoon2"],
        description: "Jump to harpoon slot 2",
        takes_args: false,
    },
    CommandSpec {
        command: "Harpoon3",
        aliases: &["harpoon3"],
        description: "Jump to harpoon slot 3",
        takes_args: false,
    },
    CommandSpec {
        command: "Harpoon4",
        aliases: &["harpoon4"],
        description: "Jump to harpoon slot 4",
        takes_args: false,
    },
    CommandSpec {
        command: "Terminal",
        aliases: &["terminal", "term"],
        description: "Toggle floating terminal",
        takes_args: false,
    },
    CommandSpec {
        command: "TerminalNew",
        aliases: &["terminalnew", "termnew"],
        description: "Create floating terminal session",
        takes_args: true,
    },
    CommandSpec {
        command: "TerminalNext",
        aliases: &["terminalnext", "termnext"],
        description: "Switch to next floating terminal session",
        takes_args: false,
    },
    CommandSpec {
        command: "TerminalPrev",
        aliases: &["terminalprev", "termprev"],
        description: "Switch to previous floating terminal session",
        takes_args: false,
    },
    CommandSpec {
        command: "TerminalList",
        aliases: &["terminallist", "termlist", "termls"],
        description: "List floating terminal sessions",
        takes_args: false,
    },
    CommandSpec {
        command: "Terminals",
        aliases: &[
            "terminals",
            "terminalmenu",
            "termmenu",
            "terminalpicker",
            "termpicker",
        ],
        description: "Open floating terminal session picker",
        takes_args: false,
    },
    CommandSpec {
        command: "TerminalSelect",
        aliases: &["terminalselect", "termsel", "termselect"],
        description: "Select floating terminal session",
        takes_args: true,
    },
    CommandSpec {
        command: "TerminalRename",
        aliases: &["terminalrename", "termrename"],
        description: "Rename floating terminal session",
        takes_args: true,
    },
    CommandSpec {
        command: "TerminalKill",
        aliases: &["terminalkill", "termkill"],
        description: "Kill floating terminal",
        takes_args: false,
    },
    CommandSpec {
        command: "CopilotAuth",
        aliases: &["copilotauth", "Copilot", "copilot"],
        description: "Sign in to Copilot",
        takes_args: false,
    },
    CommandSpec {
        command: "CopilotSignOut",
        aliases: &["copilotsignout"],
        description: "Sign out of Copilot",
        takes_args: false,
    },
    CommandSpec {
        command: "CopilotStatus",
        aliases: &["copilotstatus"],
        description: "Show Copilot status",
        takes_args: false,
    },
    CommandSpec {
        command: "CopilotToggle",
        aliases: &["copilottoggle"],
        description: "Toggle Copilot on/off",
        takes_args: false,
    },
    CommandSpec {
        command: "Theme",
        aliases: &["theme", "colorscheme"],
        description: "Switch theme",
        takes_args: false,
    },
    CommandSpec {
        command: "Themes",
        aliases: &["themes"],
        description: "Open theme picker",
        takes_args: false,
    },
    CommandSpec {
        command: "Keymaps",
        aliases: &["keymaps", "keys"],
        description: "Open searchable keybinding cheatsheet",
        takes_args: false,
    },
    CommandSpec {
        command: "checkhealth",
        aliases: &["CheckHealth", "Health", "health"],
        description: "Open editor health report",
        takes_args: false,
    },
    CommandSpec {
        command: "ToolInstall",
        aliases: &[
            "toolinstall",
            "toolsinstall",
            "ToolsInstall",
            "LspInstall",
            "lspinstall",
        ],
        description: "Open missing LSP/tool install plan",
        takes_args: false,
    },
    CommandSpec {
        command: "LspRestart",
        aliases: &["lsprestart"],
        description: "Restart the current file's language server",
        takes_args: false,
    },
    CommandSpec {
        command: "FlightRecorder",
        aliases: &["flightrecorder", "flight", "WhySlow", "whyslow"],
        description: "Open recent performance timing report",
        takes_args: false,
    },
    CommandSpec {
        command: "Jump",
        aliases: &["jump"],
        description: "Jump to visible text with labels",
        takes_args: false,
    },
    CommandSpec {
        command: "ConfigOpen",
        aliases: &["configopen", "config", "ConfigEdit", "configedit"],
        description: "Open user config file",
        takes_args: false,
    },
    CommandSpec {
        command: "ConfigDefaults",
        aliases: &["configdefaults", "defaults"],
        description: "Open latest default config in read-only buffer",
        takes_args: false,
    },
    CommandSpec {
        command: "Macros",
        aliases: &["macros"],
        description: "Open recorded macros as readable notation",
        takes_args: false,
    },
    CommandSpec {
        command: "MacroEdit",
        aliases: &["macroedit"],
        description: "Edit a macro register's notation (:MacroEdit a)",
        takes_args: true,
    },
    CommandSpec {
        command: "marks",
        aliases: &[],
        description: "Show all marks",
        takes_args: false,
    },
    CommandSpec {
        command: "delmarks",
        aliases: &["delm"],
        description: "Delete specified marks",
        takes_args: true,
    },
    CommandSpec {
        command: "delmarks!",
        aliases: &["delm!"],
        description: "Delete all local lowercase marks",
        takes_args: false,
    },
];

const MAX_COMMAND_SUGGESTIONS: usize = 12;
const MAX_HISTORY_ITEMS: usize = 20;
const MAX_HISTORY_ENTRIES: usize = 500;

/// What the completion popup is completing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompletionKind {
    /// The command name, the first word of the input.
    Command,
    /// An option name after `:set`.
    SetOption,
}

/// Build fuzzy suggestions for the current command-line input: command names,
/// or option names once the command is `:set`.
pub fn command_suggestions(input: &str, limit: usize) -> Vec<CommandSuggestion> {
    let (kind, _, token, _) = completion_segments(input);
    suggestions_for(kind, token, limit)
}

fn suggestions_for(kind: CompletionKind, token: &str, limit: usize) -> Vec<CommandSuggestion> {
    match kind {
        CompletionKind::Command => command_suggestions_for_token(token, limit),
        CompletionKind::SetOption => option_suggestions(token, limit),
    }
}

/// `:set` options matching `name`, best match first. An empty name lists
/// them all in their usual order.
fn option_suggestions(name: &str, limit: usize) -> Vec<CommandSuggestion> {
    let query = name.to_lowercase();
    let mut scored: Vec<(i32, CommandSuggestion)> = Vec::new();

    for option in SetOption::ALL {
        let mut best = None::<(i32, &'static str)>;
        for alias in std::iter::once(option.name()).chain(option.short_name()) {
            if let Some(score) = alias_match_score(&query, alias) {
                if best.is_none_or(|(best_score, _)| score > best_score) {
                    best = Some((score, alias));
                }
            }
        }
        if let Some((score, alias)) = best {
            scored.push((
                score,
                CommandSuggestion {
                    command: option.name(),
                    description: "",
                    matched_alias: alias,
                    takes_args: option.takes_value(),
                    option: Some(option),
                },
            ));
        }
    }

    // Stable, so equal scores keep the options' usual order.
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored
        .into_iter()
        .take(limit.max(1))
        .map(|(_, suggestion)| suggestion)
        .collect()
}

fn command_suggestions_for_token(token: &str, limit: usize) -> Vec<CommandSuggestion> {
    let limit = limit.max(1);
    let token = token.trim();

    if token.is_empty() {
        return COMMAND_SPECS
            .iter()
            .take(limit)
            .map(|spec| CommandSuggestion {
                command: spec.command,
                description: spec.description,
                matched_alias: spec.command,
                takes_args: spec.takes_args,
                option: None,
            })
            .collect();
    }

    let token_lower = token.to_lowercase();

    let mut scored: Vec<(i32, CommandSuggestion)> = Vec::new();
    for spec in COMMAND_SPECS {
        let mut best_score = None::<i32>;
        let mut best_alias = spec.command;

        for alias in std::iter::once(&spec.command).chain(spec.aliases.iter()) {
            if let Some(score) = alias_match_score(&token_lower, alias) {
                if best_score.map(|v| score > v).unwrap_or(true) {
                    best_score = Some(score);
                    best_alias = alias;
                }
            }
        }

        if let Some(score) = best_score {
            let canonical_bonus = if best_alias.eq_ignore_ascii_case(spec.command) {
                8
            } else {
                0
            };
            scored.push((
                score + canonical_bonus,
                CommandSuggestion {
                    command: spec.command,
                    description: spec.description,
                    matched_alias: best_alias,
                    takes_args: spec.takes_args,
                    option: None,
                },
            ));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.command.cmp(b.1.command)));

    scored
        .into_iter()
        .take(limit)
        .map(|(_, suggestion)| suggestion)
        .collect()
}

fn alias_match_score(query_lower: &str, alias: &str) -> Option<i32> {
    if query_lower.is_empty() {
        return Some(0);
    }

    let alias_lower = alias.to_lowercase();

    if alias_lower == query_lower {
        return Some(1200);
    }

    if alias_lower.starts_with(query_lower) {
        let tail_penalty = alias_lower.len().saturating_sub(query_lower.len()) as i32;
        return Some(1000 - tail_penalty);
    }

    if let Some(pos) = alias_lower.find(query_lower) {
        return Some(780 - (pos as i32 * 12));
    }

    fuzzy_subsequence_score(query_lower, &alias_lower).map(|score| 520 + score)
}

fn fuzzy_subsequence_score(query_lower: &str, candidate_lower: &str) -> Option<i32> {
    if query_lower.is_empty() {
        return Some(0);
    }

    let query: Vec<char> = query_lower.chars().collect();
    let candidate: Vec<char> = candidate_lower.chars().collect();

    let mut query_idx = 0;
    let mut score = 0i32;
    let mut last_match_idx: Option<usize> = None;

    for (idx, ch) in candidate.iter().enumerate() {
        if query_idx >= query.len() {
            break;
        }

        if *ch == query[query_idx] {
            score += 12;

            if let Some(prev) = last_match_idx {
                if idx == prev + 1 {
                    score += 7;
                } else {
                    score -= (idx.saturating_sub(prev + 1) as i32).min(5);
                }
            } else {
                score += (candidate.len().saturating_sub(idx) as i32).min(12);
            }

            last_match_idx = Some(idx);
            query_idx += 1;
        }
    }

    if query_idx == query.len() {
        Some(score - candidate.len().saturating_sub(query.len()) as i32)
    } else {
        None
    }
}

fn split_input_segments(input: &str) -> (&str, &str, &str) {
    let mut start = input.len();
    for (idx, ch) in input.char_indices() {
        if !ch.is_whitespace() {
            start = idx;
            break;
        }
    }

    if start == input.len() {
        return (input, "", "");
    }

    let mut end = input.len();
    for (offset, ch) in input[start..].char_indices() {
        if ch.is_whitespace() {
            end = start + offset;
            break;
        }
    }

    (&input[..start], &input[start..end], &input[end..])
}

/// Split the input around the word being completed: what comes before it,
/// the word, and what follows.
///
/// Normally that word is the command name. After `:set` it is the option
/// name in the last argument, without a `no`/`inv` prefix or a `=value`, `?`
/// or `!` tail, so accepting a completion keeps those.
fn completion_segments(input: &str) -> (CompletionKind, &str, &str, &str) {
    let (prefix, token, suffix) = split_input_segments(input);
    if token != "set" || !suffix.starts_with(char::is_whitespace) {
        return (CompletionKind::Command, prefix, token, suffix);
    }

    // The last argument. It is empty when the input ends in a space, but
    // not in a backslash-escaped one, which belongs to the value.
    let mut word_start = 0;
    let mut escaped = false;
    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch.is_whitespace() {
            word_start = idx + ch.len_utf8();
        }
    }
    let word = &input[word_start..];
    // No option name starts with `no` or `inv`, so these are always prefixes.
    let name_start = word_start
        + ["inv", "no"]
            .iter()
            .find(|prefix| word.starts_with(**prefix))
            .map_or(0, |prefix| prefix.len());
    let rest = &input[name_start..];
    let name_end = name_start + rest.find(['=', '?', '!']).unwrap_or(rest.len());

    (
        CompletionKind::SetOption,
        &input[..name_start],
        &input[name_start..name_end],
        &input[name_end..],
    )
}

fn common_prefix_preserving_left_case(left: &str, right: &str) -> String {
    let mut end_byte = 0;

    for ((left_idx, left_ch), right_ch) in left.char_indices().zip(right.chars()) {
        if left_ch.eq_ignore_ascii_case(&right_ch) {
            end_byte = left_idx + left_ch.len_utf8();
        } else {
            break;
        }
    }

    left[..end_byte].to_string()
}

fn longest_common_command_prefix(suggestions: &[CommandSuggestion]) -> String {
    let Some(first) = suggestions.first() else {
        return String::new();
    };

    let mut prefix = first.command.to_string();
    for suggestion in suggestions.iter().skip(1) {
        prefix = common_prefix_preserving_left_case(&prefix, suggestion.command);
        if prefix.is_empty() {
            break;
        }
    }

    prefix
}

/// Read path for command history (XDG state dir, with a fallback to the
/// legacy pre-0.4.0 location). Saves go through `command_history_save_path`
/// so the data migrates to the XDG home on its next write.
fn command_history_path() -> PathBuf {
    crate::shada::state_file("command_history.txt")
}

fn command_history_save_path() -> PathBuf {
    crate::shada::state_dir().join("command_history.txt")
}

/// Parse a command string into a Command
/// Rows for the keymap cheatsheet: `(":CommandName", description)` for every
/// registered command. Sourced from the live `COMMAND_SPECS` registry, so this
/// can never drift from the commands the editor actually accepts.
pub fn command_cheatsheet_rows() -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = COMMAND_SPECS
        .iter()
        .map(|spec| (format!(":{}", spec.command), spec.description.to_string()))
        .collect();
    // `:{number}` (go to line) is parser-only — not a named spec. (`:q!`/`:qa!`
    // are already in COMMAND_SPECS, so they must not be re-added here.)
    rows.push((":{number}".to_string(), "Go to line number".to_string()));
    rows
}

/// `:sus[pend][!]` and `:st[op][!]` with every abbreviation Vim accepts. The
/// `!` only skips 'autowrite', which Nevi doesn't have, so both forms match.
fn is_suspend_command(name: &str) -> bool {
    let name = name.strip_suffix('!').unwrap_or(name);
    (name.len() >= 3 && "suspend".starts_with(name))
        || (name.len() >= 2 && "stop".starts_with(name))
}

/// History entries, one per line. Trimmed like a typed command, so an
/// entry such as `set fcs=eob:\ ` keeps its escaped space after a restart.
fn parse_history(contents: &str) -> Vec<String> {
    contents
        .lines()
        .map(trim_command)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Trim a command line like `str::trim`, but keep a trailing space that a
/// backslash escapes, as in `:set fillchars=eob:\ `. An even run of
/// backslashes escapes itself, so the space after it is still trimmed.
fn trim_command(input: &str) -> &str {
    let input = input.trim_start();
    let trimmed = input.trim_end();
    let backslashes = trimmed.chars().rev().take_while(|&c| c == '\\').count();
    if backslashes % 2 == 1 && trimmed.len() < input.len() {
        let space = input[trimmed.len()..]
            .chars()
            .next()
            .map_or(0, char::len_utf8);
        &input[..trimmed.len() + space]
    } else {
        trimmed
    }
}

pub fn parse_command(input: &str) -> Command {
    let input = trim_command(input);

    // Handle empty input
    if input.is_empty() {
        return Command::Unknown(String::new());
    }

    // Handle shell command :!command
    if input.starts_with('!') {
        let shell_cmd = input[1..].trim().to_string();
        return Command::Shell(shell_cmd);
    }

    // Handle line number
    if let Ok(line_num) = input.parse::<usize>() {
        return Command::GotoLine(line_num);
    }

    // Handle substitute command: %s/pattern/replacement/flags or s/pattern/replacement/flags
    if let Some(sub_cmd) = parse_substitute_command(input) {
        return sub_cmd;
    }

    // Handle project replace command: ProjectReplace/pattern/replacement/flags
    if let Some(replace_cmd) = parse_project_replace_command(input) {
        return replace_cmd;
    }

    // Split into command and arguments
    let mut parts = input.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let args = parts.next().map(trim_command);

    match cmd {
        // Write commands
        "w" | "write" => Command::Write(args.filter(|s| !s.is_empty()).map(PathBuf::from)),
        "w!" | "write!" => Command::ForceWrite(args.filter(|s| !s.is_empty()).map(PathBuf::from)),
        "wa" | "wall" => Command::WriteAll,

        // Quit commands
        "q" | "quit" => Command::Quit,
        "q!" | "quit!" => Command::ForceQuit,
        "qa" | "qall" => Command::QuitAll,
        "qa!" | "qall!" => Command::ForceQuitAll,

        // Write and quit
        "wq" => Command::WriteQuit,
        "wqa" | "wqall" | "xall" => Command::WriteQuitAll,
        "x" | "exit" => Command::WriteQuitIfModified,
        "xa" => Command::WriteQuitAllIfModified,
        // :up[date], with every abbreviation Vim accepts
        name if name.len() >= 2 && "update".starts_with(name) => {
            Command::Update(args.filter(|s| !s.is_empty()).map(PathBuf::from))
        }
        "pw" | "pwd" => Command::Pwd,

        name if is_suspend_command(name) => Command::Suspend,

        // Edit commands
        "e" | "edit" => {
            if args.map(|s| s.is_empty()).unwrap_or(true) {
                Command::Edit(None)
            } else {
                Command::Edit(args.map(PathBuf::from))
            }
        }
        "e!" | "edit!" => Command::Reload,

        // Buffer navigation
        "n" | "next" | "bn" | "bnext" => Command::Next,
        "N" | "prev" | "previous" | "bp" | "bprev" | "bprevious" => Command::Prev,
        // `:bl` stays :BufferSearch, so only the long form is the last-buffer command.
        "bf" | "bfirst" | "br" | "brewind" => Command::BufferFirst,
        "blast" => Command::BufferLast,
        "bd" | "bdelete" => Command::BufferDelete(false),
        "bd!" | "bdelete!" => Command::BufferDelete(true),

        // Set options
        "set" => match args {
            Some(arg) => Command::Set(arg.to_string()),
            None => Command::Unknown("set: missing option".to_string()),
        },

        // External tools
        "LazyGit" | "lazygit" | "lg" => Command::LazyGit,

        // Split commands
        "vs" | "vsplit" => Command::VSplit(args.filter(|s| !s.is_empty()).map(PathBuf::from)),
        "sp" | "split" => Command::HSplit(args.filter(|s| !s.is_empty()).map(PathBuf::from)),
        "only" | "on" => Command::Only,

        // Fuzzy finder commands
        "FindFiles" | "findfiles" | "ff" | "files" => Command::FindFiles,
        "FindBuffers" | "findbuffers" | "fb" | "buffers" => Command::FindBuffers,
        "BufferSearch" | "buffersearch" | "FindLines" | "findlines" | "Lines" | "lines" | "bl" => {
            Command::BufferSearch
        }
        "LiveGrep" | "livegrep" | "grep" | "rg" => Command::LiveGrep,
        "SearchWord" | "searchword" | "sw" => Command::SearchWord,
        "FindDiagnostics" | "finddiagnostics" | "diagnostics" | "diag" | "fd" => {
            Command::FindDiagnostics
        }
        "GitChanges" | "gitchanges" | "changes" | "gc" => Command::GitChanges,
        "DiagnosticFloat" | "diagnosticfloat" | "df" | "linediag" => Command::DiagnosticFloat,
        "MarkdownPreview" | "markdownpreview" | "mdpreview" | "mdp" => Command::MarkdownPreview,

        // Clear search highlight
        "noh" | "nohlsearch" => Command::NoHighlight,

        // Project-wide replace
        "ProjectReplaceApply" | "projectreplaceapply" | "PReplaceApply" | "preplaceapply" => {
            Command::ProjectReplaceApply
        }

        // File management commands
        "new" | "touch" => {
            if let Some(path) = args.filter(|s| !s.is_empty()) {
                Command::NewFile(PathBuf::from(path))
            } else {
                Command::Unknown("new: missing file path".to_string())
            }
        }
        "delete" | "rm" => Command::DeleteFile,
        "delete!" | "rm!" => Command::DeleteFileForce,
        "rename" | "mv" => {
            if let Some(path) = args.filter(|s| !s.is_empty()) {
                Command::RenameFile(PathBuf::from(path))
            } else {
                Command::Unknown("rename: missing new name".to_string())
            }
        }
        "mkdir" => {
            if let Some(path) = args.filter(|s| !s.is_empty()) {
                Command::MakeDir(PathBuf::from(path))
            } else {
                Command::Unknown("mkdir: missing directory path".to_string())
            }
        }

        // File explorer commands
        "Explorer" | "explorer" | "ex" => Command::ToggleExplorer,
        "Explore" | "explore" | "Ex" => Command::OpenExplorer,

        // LSP commands
        "Format" | "format" => Command::Format,
        "codeaction" | "CodeAction" | "ca" => Command::CodeAction,
        "lsprename" | "LspRename" | "rn" => {
            if let Some(new_name) = args.filter(|s| !s.is_empty()) {
                Command::Rename(new_name.to_string())
            } else {
                // No args - enter rename prompt mode
                Command::RenamePrompt
            }
        }

        // Harpoon commands
        "HarpoonAdd" | "harpoonadd" => Command::HarpoonAdd,
        "HarpoonMenu" | "harpoonmenu" => Command::HarpoonMenu,
        "Harpoon1" | "harpoon1" => Command::HarpoonJump(1),
        "Harpoon2" | "harpoon2" => Command::HarpoonJump(2),
        "Harpoon3" | "harpoon3" => Command::HarpoonJump(3),
        "Harpoon4" | "harpoon4" => Command::HarpoonJump(4),

        // Terminal command
        "Terminal" | "terminal" | "term" => Command::ToggleTerminal,
        "TerminalNew" | "terminalnew" | "TermNew" | "termnew" => {
            Command::TerminalNew(args.map(|value| value.to_string()))
        }
        "TerminalNext" | "terminalnext" | "TermNext" | "termnext" => Command::TerminalNext,
        "TerminalPrev" | "terminalprev" | "TermPrev" | "termprev" => Command::TerminalPrev,
        "TerminalList" | "terminallist" | "TermList" | "termlist" | "termls" => {
            Command::TerminalList
        }
        "Terminals" | "terminals" | "TerminalMenu" | "terminalmenu" | "TermMenu" | "termmenu"
        | "TerminalPicker" | "terminalpicker" | "TermPicker" | "termpicker" => {
            Command::TerminalPicker
        }
        "TerminalSelect" | "terminalselect" | "TermSelect" | "termselect" | "termsel" => {
            if let Some(index) = args.and_then(|value| value.parse::<usize>().ok()) {
                Command::TerminalSelect(index)
            } else {
                Command::Unknown("termselect: missing session number".to_string())
            }
        }
        "TerminalRename" | "terminalrename" | "TermRename" | "termrename" => {
            parse_terminal_rename_args(args)
        }
        "TerminalKill" | "terminalkill" | "TermKill" | "termkill" => Command::TerminalKill,

        // Copilot commands
        "CopilotAuth" | "copilotauth" | "Copilot" | "copilot" => Command::CopilotAuth,
        "CopilotSignOut" | "copilotsignout" => Command::CopilotSignOut,
        "CopilotStatus" | "copilotstatus" => Command::CopilotStatus,
        "CopilotToggle" | "copilottoggle" => Command::CopilotToggle,

        // Theme commands
        "Theme" | "theme" | "colorscheme" => {
            if let Some(name) = args.filter(|s| !s.is_empty()) {
                Command::Theme(name.to_string())
            } else {
                Command::Themes // No args opens the picker
            }
        }
        "Themes" | "themes" => Command::Themes,
        "Keymaps" | "keymaps" | "keys" => Command::Keymaps,
        "checkhealth" | "CheckHealth" | "Health" | "health" => Command::CheckHealth,
        "ToolInstall" | "toolinstall" | "ToolsInstall" | "toolsinstall" | "LspInstall"
        | "lspinstall" => Command::ToolInstall,
        "LspRestart" | "lsprestart" => {
            if args.is_some() {
                Command::Unknown("LspRestart: no arguments expected".to_string())
            } else {
                Command::LspRestart
            }
        }
        "FlightRecorder" | "flightrecorder" | "flight" | "WhySlow" | "whyslow" => {
            Command::FlightRecorder
        }
        "Jump" | "jump" => Command::Jump,
        "ConfigOpen" | "configopen" | "config" | "ConfigEdit" | "configedit" => Command::ConfigOpen,
        "ConfigDefaults" | "configdefaults" | "defaults" => Command::ConfigDefaults,

        // Macro lens commands
        "Macros" | "macros" => Command::Macros,
        "MacroEdit" | "macroedit" => {
            if let Some(arg) = args.filter(|s| !s.is_empty()) {
                let mut chars = arg.chars();
                match (chars.next(), chars.next()) {
                    (Some(register), None) => Command::MacroEdit(register),
                    _ => Command::Unknown("MacroEdit: register must be one letter a-z".to_string()),
                }
            } else {
                Command::Unknown("MacroEdit: missing register (a-z)".to_string())
            }
        }

        // Marks commands
        "marks" => Command::Marks,
        "delmarks" | "delm" => {
            if let Some(arg) = args.filter(|s| !s.is_empty()) {
                Command::DeleteMarks(arg.to_string())
            } else {
                Command::Unknown("delmarks: missing mark argument".to_string())
            }
        }
        "delmarks!" | "delm!" => Command::DeleteMarksAll,

        // Unknown command
        _ => Command::Unknown(cmd.to_string()),
    }
}

fn parse_terminal_rename_args(args: Option<&str>) -> Command {
    let Some(args) = args.map(str::trim).filter(|value| !value.is_empty()) else {
        return Command::TerminalRenamePrompt;
    };

    let mut parts = args.splitn(2, char::is_whitespace);
    let first = parts.next().unwrap_or("");
    let rest = parts
        .next()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    if let (Ok(position), Some(name)) = (first.parse::<usize>(), rest) {
        Command::TerminalRename(Some(position), name.to_string())
    } else {
        Command::TerminalRename(None, args.to_string())
    }
}

/// Parse a substitute command: %s/pattern/replacement/flags or s/pattern/replacement/flags
fn parse_substitute_command(input: &str) -> Option<Command> {
    // Check for %s or s prefix
    let (entire_file, rest) = if input.starts_with("%s") {
        (true, &input[2..])
    } else if input.starts_with('s')
        && input.len() > 1
        && !input.chars().nth(1).unwrap().is_alphanumeric()
    {
        (false, &input[1..])
    } else {
        return None;
    };

    // Must have a delimiter after s or %s
    if rest.is_empty() {
        return None;
    }

    // The delimiter is the first character (usually /)
    let delimiter = rest.chars().next()?;
    let rest = &rest[delimiter.len_utf8()..];

    // Split by delimiter, handling escaped delimiters
    let parts = split_by_delimiter(rest, delimiter);
    if parts.len() < 2 {
        return None;
    }

    let pattern = unescape_delimiter(&parts[0], delimiter);
    let replacement = unescape_delimiter(&parts[1], delimiter);
    let flags = if parts.len() > 2 { &parts[2] } else { "" };

    let global = flags.contains('g');

    Some(Command::Substitute {
        entire_file,
        pattern,
        replacement,
        global,
    })
}

/// Parse a project replace command: ProjectReplace/pattern/replacement/flags
fn parse_project_replace_command(input: &str) -> Option<Command> {
    let rest = ["ProjectReplace", "projectreplace", "PReplace", "preplace"]
        .iter()
        .find_map(|prefix| input.strip_prefix(prefix))?
        .trim_start();

    if rest.is_empty() {
        return None;
    }

    let delimiter = rest.chars().next()?;
    let rest = &rest[delimiter.len_utf8()..];
    let parts = split_by_delimiter(rest, delimiter);
    if parts.len() < 2 {
        return None;
    }

    let pattern = unescape_delimiter(&parts[0], delimiter);
    let replacement = unescape_delimiter(&parts[1], delimiter);
    let flags = if parts.len() > 2 { &parts[2] } else { "" };

    Some(Command::ProjectReplace {
        pattern,
        replacement,
        global: flags.contains('g'),
    })
}

/// Split a string by delimiter, respecting escaped delimiters
fn split_by_delimiter(s: &str, delimiter: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\\' {
            // Check if next char is the delimiter (escaped)
            if chars.peek() == Some(&delimiter) {
                current.push('\\');
                current.push(chars.next().unwrap());
            } else {
                current.push(c);
            }
        } else if c == delimiter {
            parts.push(current);
            current = String::new();
        } else {
            current.push(c);
        }
    }
    parts.push(current);
    parts
}

/// Remove escape sequences for the delimiter
fn unescape_delimiter(s: &str, delimiter: char) -> String {
    let escaped = format!("\\{}", delimiter);
    s.replace(&escaped, &delimiter.to_string())
}

/// Command line state
#[derive(Debug, Clone, Default)]
pub struct CommandLine {
    /// The current input buffer
    pub input: String,
    /// Cursor position in the input
    pub cursor: usize,
    /// Command history
    pub history: Vec<String>,
    /// Last command run this session, for `@:`. Not saved with the history,
    /// so a fresh start has none, like Vim.
    pub last_executed: Option<String>,
    /// Current position in history (for up/down navigation)
    pub history_index: Option<usize>,
    /// Saved input when browsing history
    pub saved_input: Option<String>,
    /// Current popup mode (completion/history)
    pub popup_mode: CommandPopupMode,
    /// Fuzzy command suggestions for current input
    pub suggestions: Vec<CommandSuggestion>,
    /// Selected item in the suggestions popup
    pub suggestion_index: usize,
    /// Filtered history entries shown when history window is open
    pub history_popup_items: Vec<String>,
    /// Selected item in history popup
    pub history_popup_index: usize,
    /// Waiting for a register name after command-line Ctrl+r
    pub pending_register: bool,
    /// Waiting to insert the next key literally after command-line Ctrl+v/Ctrl+q
    pub pending_literal: bool,
    /// Waiting for one or two digraph characters after command-line Ctrl+k
    pub pending_digraph: PendingDigraph,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PendingDigraph {
    #[default]
    None,
    First,
    Second(char),
}

impl CommandLine {
    pub fn new() -> Self {
        let mut state = Self::default();
        state.load_history();
        state
    }

    /// Prepare a fresh command prompt state when entering `:` mode.
    pub fn begin_prompt(&mut self) {
        self.clear();
        self.refresh_command_suggestions();
    }

    /// Prepare command mode with prefilled input.
    pub fn begin_prompt_with_input(&mut self, input: impl Into<String>) {
        self.clear();
        self.input = input.into();
        self.cursor = self.char_count();
        self.refresh_command_suggestions();
    }

    /// Clear the command line
    pub fn clear(&mut self) {
        self.input.clear();
        self.cursor = 0;
        self.history_index = None;
        self.saved_input = None;
        self.popup_mode = CommandPopupMode::None;
        self.suggestions.clear();
        self.suggestion_index = 0;
        self.history_popup_items.clear();
        self.history_popup_index = 0;
        self.pending_register = false;
        self.pending_literal = false;
        self.pending_digraph = PendingDigraph::None;
    }

    /// Convert char index to byte index
    fn char_to_byte_index(&self, char_idx: usize) -> usize {
        self.input
            .char_indices()
            .nth(char_idx)
            .map(|(byte_idx, _)| byte_idx)
            .unwrap_or(self.input.len())
    }

    /// Get the number of characters in the input
    fn char_count(&self) -> usize {
        self.input.chars().count()
    }

    /// Insert a character at the cursor position (cursor is char index)
    pub fn insert_char(&mut self, ch: char) {
        let byte_idx = self.char_to_byte_index(self.cursor);
        self.input.insert(byte_idx, ch);
        self.cursor += 1;
        self.on_input_edited();
    }

    /// Insert text at the command-line cursor.
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }

        let byte_idx = self.char_to_byte_index(self.cursor);
        self.input.insert_str(byte_idx, text);
        self.cursor += text.chars().count();
        self.on_input_edited();
    }

    /// Delete character before cursor (backspace)
    pub fn delete_char_before(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            let byte_idx = self.char_to_byte_index(self.cursor);
            self.input.remove(byte_idx);
            self.on_input_edited();
        }
    }

    /// Delete character at cursor (delete key)
    pub fn delete_char_at(&mut self) {
        if self.cursor < self.char_count() {
            let byte_idx = self.char_to_byte_index(self.cursor);
            self.input.remove(byte_idx);
            self.on_input_edited();
        }
    }

    /// Delete the word before the cursor, matching Vim command-line Ctrl+w.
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

    /// Delete from the cursor back to the start of the command line.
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
        if self.cursor < self.char_count() {
            self.cursor += 1;
        }
    }

    /// Move cursor to start
    pub fn move_to_start(&mut self) {
        self.cursor = 0;
    }

    /// Move cursor to end
    pub fn move_to_end(&mut self) {
        self.cursor = self.char_count();
    }

    /// Navigate to previous history entry
    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }

        match self.history_index {
            None => {
                // Save current input and go to most recent history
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
        self.popup_mode = CommandPopupMode::None;
        self.refresh_command_suggestions();
    }

    /// Navigate to next history entry
    pub fn history_next(&mut self) {
        match self.history_index {
            Some(idx) => {
                if idx + 1 < self.history.len() {
                    self.history_index = Some(idx + 1);
                    self.input = self.history[idx + 1].clone();
                } else {
                    // Restore saved input
                    self.history_index = None;
                    if let Some(saved) = self.saved_input.take() {
                        self.input = saved;
                    }
                }
                self.cursor = self.char_count();
            }
            None => {}
        }
        self.popup_mode = CommandPopupMode::None;
        self.refresh_command_suggestions();
    }

    /// Toggle the command history popup window.
    pub fn toggle_history_popup(&mut self) {
        if self.popup_mode == CommandPopupMode::History {
            self.popup_mode = if self.suggestions.is_empty() {
                CommandPopupMode::None
            } else {
                CommandPopupMode::Completion
            };
            self.history_popup_items.clear();
            self.history_popup_index = 0;
            return;
        }

        self.popup_mode = CommandPopupMode::History;
        self.refresh_history_popup();
    }

    /// Open the command-line history window.
    pub fn open_command_line_window(&mut self) {
        self.popup_mode = CommandPopupMode::History;
        self.refresh_history_popup();
    }

    /// Show available command-line completions without accepting one.
    pub fn list_completions(&mut self) -> bool {
        self.refresh_command_suggestions();
        self.history_popup_items.clear();
        self.history_popup_index = 0;

        if self.suggestions.is_empty() {
            self.popup_mode = CommandPopupMode::None;
            false
        } else {
            self.popup_mode = CommandPopupMode::Completion;
            true
        }
    }

    /// Complete to the longest common command prefix across current matches.
    pub fn complete_longest_common_prefix(&mut self) -> bool {
        self.refresh_command_suggestions();
        self.history_popup_items.clear();
        self.history_popup_index = 0;

        if self.suggestions.is_empty() {
            self.popup_mode = CommandPopupMode::None;
            return false;
        }

        self.popup_mode = CommandPopupMode::Completion;
        let (kind, prefix, token, suffix) = completion_segments(&self.input);
        if token.is_empty() {
            return false;
        }

        let matches = suggestions_for(kind, token, COMMAND_SPECS.len());
        let common_prefix = longest_common_command_prefix(&matches);
        if common_prefix.is_empty() || common_prefix == token {
            return false;
        }

        let prefix = prefix.to_string();
        let suffix = suffix.to_string();
        self.input = format!("{prefix}{common_prefix}{suffix}");
        self.cursor = prefix.chars().count() + common_prefix.chars().count();
        self.refresh_command_suggestions();
        if self.suggestions.is_empty() {
            self.popup_mode = CommandPopupMode::None;
        } else {
            self.popup_mode = CommandPopupMode::Completion;
        }
        true
    }

    /// Insert every matching command completion into the command line.
    pub fn insert_all_matching_completions(&mut self) -> bool {
        self.history_popup_items.clear();
        self.history_popup_index = 0;

        let (kind, prefix, token, suffix) = completion_segments(&self.input);
        let matches = suggestions_for(kind, token, COMMAND_SPECS.len());
        if matches.is_empty() {
            self.suggestions.clear();
            self.popup_mode = CommandPopupMode::None;
            return false;
        }

        let inserted = matches
            .iter()
            .map(|suggestion| suggestion.command)
            .collect::<Vec<_>>()
            .join(" ");
        let prefix = prefix.to_string();
        let suffix = suffix.to_string();
        self.input = format!("{prefix}{inserted}{suffix}");
        self.cursor = prefix.chars().count() + inserted.chars().count();
        self.suggestions.clear();
        self.popup_mode = CommandPopupMode::None;
        true
    }

    /// Move selection down in current popup.
    pub fn popup_next(&mut self) {
        match self.popup_mode {
            CommandPopupMode::History => {
                if self.history_popup_items.is_empty() {
                    return;
                }
                self.history_popup_index =
                    (self.history_popup_index + 1) % self.history_popup_items.len();
            }
            CommandPopupMode::Completion => {
                if self.suggestions.is_empty() {
                    return;
                }
                self.suggestion_index = (self.suggestion_index + 1) % self.suggestions.len();
            }
            CommandPopupMode::None => {}
        }
    }

    /// Move selection up in current popup.
    pub fn popup_prev(&mut self) {
        match self.popup_mode {
            CommandPopupMode::History => {
                if self.history_popup_items.is_empty() {
                    return;
                }
                self.history_popup_index = if self.history_popup_index == 0 {
                    self.history_popup_items.len() - 1
                } else {
                    self.history_popup_index - 1
                };
            }
            CommandPopupMode::Completion => {
                if self.suggestions.is_empty() {
                    return;
                }
                self.suggestion_index = if self.suggestion_index == 0 {
                    self.suggestions.len() - 1
                } else {
                    self.suggestion_index - 1
                };
            }
            CommandPopupMode::None => {}
        }
    }

    /// Accept the selected popup item.
    /// Returns true when the command line input changed.
    pub fn accept_popup_selection(&mut self) -> bool {
        match self.popup_mode {
            CommandPopupMode::History => self.accept_history_popup_selection(),
            CommandPopupMode::Completion => self.accept_completion_selection(),
            CommandPopupMode::None => false,
        }
    }

    /// Accept the selected completion suggestion.
    pub fn accept_completion_selection(&mut self) -> bool {
        if self.suggestions.is_empty() {
            self.refresh_command_suggestions();
        }

        let Some(suggestion) = self.suggestions.get(self.suggestion_index).copied() else {
            return false;
        };

        let (kind, prefix, _token, suffix) = completion_segments(&self.input);
        let prefix = prefix.to_string();
        let suffix = suffix.to_string();

        let mut new_input = String::with_capacity(self.input.len() + suggestion.command.len() + 4);
        new_input.push_str(&prefix);
        new_input.push_str(suggestion.command);
        if suffix.trim().is_empty() && suggestion.takes_args {
            // Ready for what comes next: a command's arguments, or the
            // value of a `:set` option.
            new_input.push(match kind {
                CompletionKind::Command => ' ',
                CompletionKind::SetOption => '=',
            });
        } else {
            new_input.push_str(&suffix);
        }

        self.input = new_input;
        self.cursor = self.char_count();
        self.popup_mode = CommandPopupMode::Completion;
        self.refresh_command_suggestions();
        true
    }

    /// Accept the selected history item.
    pub fn accept_history_popup_selection(&mut self) -> bool {
        let Some(selected) = self
            .history_popup_items
            .get(self.history_popup_index)
            .cloned()
        else {
            return false;
        };

        self.input = selected;
        self.cursor = self.char_count();
        self.popup_mode = if self.suggestions.is_empty() {
            CommandPopupMode::None
        } else {
            CommandPopupMode::Completion
        };
        self.history_popup_items.clear();
        self.history_popup_index = 0;
        self.refresh_command_suggestions();
        true
    }

    /// Add current input to history and execute
    pub fn execute(&mut self) -> Command {
        let input = trim_command(&self.input).to_string();

        // Add to history if non-empty, keeping it deduplicated and bounded.
        if !input.is_empty() {
            if let Some(existing_idx) = self.history.iter().position(|s| s == &input) {
                self.history.remove(existing_idx);
            }
            self.history.push(input.clone());
            if self.history.len() > MAX_HISTORY_ENTRIES {
                let extra = self.history.len().saturating_sub(MAX_HISTORY_ENTRIES);
                self.history.drain(0..extra);
            }
            self.save_history();
            self.last_executed = Some(input.clone());
        }

        let cmd = parse_command(&input);
        self.clear();
        cmd
    }

    /// Get display string (with ':' prefix)
    pub fn display(&self) -> String {
        format!(":{}", display_command_text(&self.input))
    }

    /// Get the display cursor column for the command-line row.
    pub fn display_cursor_col(&self) -> usize {
        let prefix = self
            .input
            .chars()
            .take(self.cursor.min(self.char_count()))
            .collect::<String>();
        1 + display_command_text(&prefix).chars().count()
    }

    fn on_input_edited(&mut self) {
        self.history_index = None;
        self.saved_input = None;
        self.refresh_command_suggestions();
        if self.popup_mode == CommandPopupMode::History {
            self.refresh_history_popup();
        }
    }

    fn refresh_command_suggestions(&mut self) {
        self.suggestions = command_suggestions(&self.input, MAX_COMMAND_SUGGESTIONS);
        if self.suggestions.is_empty() {
            self.suggestion_index = 0;
            if self.popup_mode == CommandPopupMode::Completion {
                self.popup_mode = CommandPopupMode::None;
            }
        } else {
            if self.suggestion_index >= self.suggestions.len() {
                self.suggestion_index = self.suggestions.len() - 1;
            }
            if self.popup_mode != CommandPopupMode::History {
                self.popup_mode = CommandPopupMode::Completion;
            }
        }
    }

    fn refresh_history_popup(&mut self) {
        let query = self.input.trim();
        let query_lower = query.to_lowercase();
        let mut seen = HashSet::new();

        if query_lower.is_empty() {
            self.history_popup_items = self
                .history
                .iter()
                .rev()
                .filter(|entry| !entry.trim().is_empty())
                .filter(|entry| seen.insert((*entry).clone()))
                .take(MAX_HISTORY_ITEMS)
                .cloned()
                .collect();
        } else {
            let mut scored: Vec<(i32, usize, String)> = Vec::new();
            for (recency_idx, entry) in self.history.iter().rev().enumerate() {
                if entry.trim().is_empty() {
                    continue;
                }
                if !seen.insert(entry.clone()) {
                    continue;
                }
                if let Some(score) = alias_match_score(&query_lower, entry) {
                    let recency_bonus = 140i32.saturating_sub((recency_idx as i32) * 4);
                    scored.push((score + recency_bonus, recency_idx, entry.clone()));
                }
            }
            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            self.history_popup_items = scored
                .into_iter()
                .take(MAX_HISTORY_ITEMS)
                .map(|(_, _, entry)| entry)
                .collect();
        }

        if self.history_popup_items.is_empty() {
            self.history_popup_index = 0;
        } else if self.history_popup_index >= self.history_popup_items.len() {
            self.history_popup_index = self.history_popup_items.len() - 1;
        }
    }

    fn load_history(&mut self) {
        let path = command_history_path();
        let Ok(contents) = fs::read_to_string(path) else {
            return;
        };

        self.history = parse_history(&contents);

        if self.history.len() > MAX_HISTORY_ENTRIES {
            let extra = self.history.len() - MAX_HISTORY_ENTRIES;
            self.history.drain(0..extra);
        }
    }

    fn save_history(&self) {
        if self.history.is_empty() {
            return;
        }

        let mut contents = self.history.join("\n");
        contents.push('\n');
        let _ = crate::shada::open_private(&command_history_save_path())
            .and_then(|mut f| f.write_all(contents.as_bytes()));
    }
}

fn display_command_text(input: &str) -> String {
    input.chars().map(display_command_char).collect()
}

fn display_command_char(ch: char) -> String {
    let code = ch as u32;
    if code == 0x7f {
        "^?".to_string()
    } else if code <= 0x1f {
        let visible = char::from_u32(code + 0x40).unwrap_or('?');
        format!("^{visible}")
    } else {
        ch.to_string()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn write_command_bang_and_alias_parsing_is_unchanged() {
        use super::{Command, parse_command};
        for text in ["wa!", "wall!", "wq!", "wqa!", "wqall!"] {
            assert!(matches!(parse_command(text), Command::Unknown(_)));
        }
        for text in ["w", "write"] {
            assert!(matches!(parse_command(text), Command::Write(None)));
        }
        for text in ["w!", "write!"] {
            assert!(matches!(parse_command(text), Command::ForceWrite(None)));
        }
        for text in ["wa", "wall"] {
            assert!(matches!(parse_command(text), Command::WriteAll));
        }
        for text in ["wqa", "wqall", "xall"] {
            assert!(matches!(parse_command(text), Command::WriteQuitAll));
        }
        for text in ["x", "exit"] {
            assert!(matches!(parse_command(text), Command::WriteQuitIfModified));
        }
        assert!(matches!(
            parse_command("xa"),
            Command::WriteQuitAllIfModified
        ));
        assert!(matches!(parse_command("wq"), Command::WriteQuit));
        for text in ["up", "upd", "upda", "updat", "update"] {
            assert!(
                matches!(parse_command(text), Command::Update(None)),
                ":{text}"
            );
        }
        for text in ["u", "updates"] {
            assert!(
                !matches!(parse_command(text), Command::Update(_)),
                ":{text}"
            );
        }
        assert!(matches!(
            parse_command("up other.txt"),
            Command::Update(Some(path)) if path == PathBuf::from("other.txt")
        ));
        for text in ["pw", "pwd"] {
            assert!(matches!(parse_command(text), Command::Pwd), ":{text}");
        }
        for text in ["p", "pwds"] {
            assert!(!matches!(parse_command(text), Command::Pwd), ":{text}");
        }
        assert!(matches!(parse_command("q!"), Command::ForceQuit));
        assert!(matches!(parse_command("qa!"), Command::ForceQuitAll));
    }
    use super::*;

    #[test]
    fn command_suggestions_match_aliases() {
        let suggestions = command_suggestions("ff", 5);
        assert!(
            suggestions
                .iter()
                .any(|item| item.command == "FindFiles" || item.matched_alias == "ff"),
            "expected FindFiles to match alias 'ff'"
        );
    }

    #[test]
    fn git_changes_command_suggestions_match_aliases() {
        let suggestions = command_suggestions_for_token("gc", 10);

        assert!(
            suggestions
                .iter()
                .any(|item| item.command == "GitChanges" && item.matched_alias == "gc"),
            "expected GitChanges to match alias 'gc'"
        );

        assert!(matches!(parse_command("GitChanges"), Command::GitChanges));
        assert!(matches!(parse_command("changes"), Command::GitChanges));
        assert!(matches!(parse_command("gc"), Command::GitChanges));
    }

    #[test]
    fn parses_macro_lens_commands() {
        assert!(matches!(parse_command("Macros"), Command::Macros));
        assert!(matches!(parse_command("macros"), Command::Macros));
        assert!(matches!(
            parse_command("MacroEdit a"),
            Command::MacroEdit('a')
        ));
        assert!(matches!(
            parse_command("macroedit q"),
            Command::MacroEdit('q')
        ));
        assert!(matches!(parse_command("MacroEdit"), Command::Unknown(_)));
        assert!(matches!(parse_command("MacroEdit ab"), Command::Unknown(_)));
    }

    #[test]
    fn new_and_touch_parse_to_new_file_with_the_path() {
        assert!(matches!(
            parse_command("new src/lib.rs"),
            Command::NewFile(ref p) if p == std::path::Path::new("src/lib.rs")
        ));
        assert!(matches!(
            parse_command("touch notes.md"),
            Command::NewFile(ref p) if p == std::path::Path::new("notes.md")
        ));
        assert!(matches!(parse_command("new"), Command::Unknown(_)));
        assert!(matches!(parse_command("touch"), Command::Unknown(_)));
    }

    #[test]
    fn a_trailing_escaped_space_survives_the_command_line() {
        let set_args = |command: Command| match command {
            Command::Set(args) => args,
            _ => panic!("expected :set"),
        };
        assert_eq!(set_args(parse_command(r"  set fcs=eob:\  ")), r"fcs=eob:\ ");
        // Two backslashes escape each other, so the space is trimmed.
        assert_eq!(set_args(parse_command(r"set fcs=eob:\\ ")), r"fcs=eob:\\");
        assert_eq!(set_args(parse_command("set nu  ")), "nu");

        // `execute` trims the same way. History saved with the space reads
        // back with it, so recalling the command after a restart still works.
        assert_eq!(
            parse_history("set fcs=eob:\\ \n  w  \n\n"),
            [r"set fcs=eob:\ ", "w"]
        );
    }

    #[test]
    fn an_escaped_space_in_a_set_value_is_not_a_new_argument() {
        let (kind, _, token, suffix) = completion_segments(r"set fcs=eob:\ ");
        assert_eq!(kind, CompletionKind::SetOption);
        assert_eq!((token, suffix), ("fcs", r"=eob:\ "));
        let (_, _, token, _) = completion_segments(r"set fcs=eob:\\ nu");
        assert_eq!(
            token, "nu",
            "an escaped backslash leaves the space a separator"
        );
    }

    #[test]
    fn parses_keymaps_command() {
        assert!(matches!(parse_command("Keymaps"), Command::Keymaps));
        assert!(matches!(parse_command("keymaps"), Command::Keymaps));
        assert!(matches!(parse_command("keys"), Command::Keymaps));
    }

    #[test]
    fn suspend_and_stop_accept_only_vim_abbreviations() {
        for name in [
            "sus", "suspe", "suspend", "sus!", "st", "sto", "stop", "stop!",
        ] {
            assert!(
                matches!(parse_command(name), Command::Suspend),
                ":{name} should suspend"
            );
        }
        // Same prefix, other commands in Vim: :su is :substitute, :sta is
        // :stag, :star is :startinsert, and :stopi is :stopinsert.
        for name in [
            "s", "su", "su!", "sta", "star", "stopi", "stopp", "suspendx",
        ] {
            assert!(
                !matches!(parse_command(name), Command::Suspend),
                ":{name} should not suspend"
            );
        }
    }

    #[test]
    fn buffer_search_command_is_parseable() {
        assert!(matches!(
            parse_command("BufferSearch"),
            Command::BufferSearch
        ));
        assert!(matches!(parse_command("FindLines"), Command::BufferSearch));
        assert!(matches!(parse_command("Lines"), Command::BufferSearch));
        assert!(matches!(parse_command("bl"), Command::BufferSearch));
    }

    #[test]
    fn project_replace_commands_are_parseable_and_listed() {
        match parse_command("ProjectReplace/foo/bar/g") {
            Command::ProjectReplace {
                pattern,
                replacement,
                global,
            } => {
                assert_eq!(pattern, "foo");
                assert_eq!(replacement, "bar");
                assert!(global);
            }
            other => panic!("expected ProjectReplace command, got {other:?}"),
        }

        match parse_command("PReplace#/api/v1#/api/v2#g") {
            Command::ProjectReplace {
                pattern,
                replacement,
                global,
            } => {
                assert_eq!(pattern, "/api/v1");
                assert_eq!(replacement, "/api/v2");
                assert!(global);
            }
            other => panic!("expected ProjectReplace command, got {other:?}"),
        }

        assert!(matches!(
            parse_command("ProjectReplaceApply"),
            Command::ProjectReplaceApply
        ));

        let rows = command_cheatsheet_rows();
        assert!(
            rows.iter().any(|(name, _)| name == ":ProjectReplace"),
            "expected :ProjectReplace in command cheatsheet rows"
        );
        assert!(
            rows.iter().any(|(name, _)| name == ":ProjectReplaceApply"),
            "expected :ProjectReplaceApply in command cheatsheet rows"
        );
    }

    #[test]
    fn checkhealth_command_is_parseable_and_suggested() {
        assert!(matches!(parse_command("checkhealth"), Command::CheckHealth));
        assert!(matches!(parse_command("CheckHealth"), Command::CheckHealth));
        assert!(matches!(parse_command("Health"), Command::CheckHealth));

        let suggestions = command_suggestions("health", 8);
        assert!(
            suggestions.iter().any(|item| item.command == "checkhealth"),
            "expected checkhealth to match health query"
        );

        let rows = command_cheatsheet_rows();
        assert!(
            rows.iter().any(|(name, _)| name == ":checkhealth"),
            "expected :checkhealth in command cheatsheet rows"
        );
    }

    #[test]
    fn lsp_restart_is_parseable_and_suggested() {
        assert!(matches!(parse_command("LspRestart"), Command::LspRestart));
        assert!(matches!(parse_command("lsprestart"), Command::LspRestart));
        assert!(matches!(
            parse_command("LspRestart rust"),
            Command::Unknown(_)
        ));
        assert!(
            command_suggestions("lspres", 12)
                .iter()
                .any(|item| item.command == "LspRestart")
        );
    }

    #[test]
    fn tool_install_commands_are_parseable_and_listed() {
        assert!(matches!(parse_command("ToolInstall"), Command::ToolInstall));
        assert!(matches!(parse_command("toolinstall"), Command::ToolInstall));
        assert!(matches!(parse_command("LspInstall"), Command::ToolInstall));
        assert!(matches!(parse_command("lspinstall"), Command::ToolInstall));

        let suggestions = command_suggestions("install", 12);
        assert!(
            suggestions.iter().any(|item| item.command == "ToolInstall"),
            "expected ToolInstall to match install query"
        );

        let rows = command_cheatsheet_rows();
        assert!(
            rows.iter().any(|(name, _)| name == ":ToolInstall"),
            "expected :ToolInstall in command cheatsheet rows"
        );
    }

    #[test]
    fn flight_recorder_commands_are_parseable_and_listed() {
        assert!(matches!(
            parse_command("FlightRecorder"),
            Command::FlightRecorder
        ));
        assert!(matches!(parse_command("flight"), Command::FlightRecorder));
        assert!(matches!(parse_command("WhySlow"), Command::FlightRecorder));
        assert!(matches!(parse_command("whyslow"), Command::FlightRecorder));

        let rows = command_cheatsheet_rows();
        assert!(
            rows.iter().any(|(name, _)| name == ":FlightRecorder"),
            "expected :FlightRecorder in command cheatsheet rows"
        );
    }

    #[test]
    fn jump_command_is_parseable_and_listed() {
        assert_eq!(format!("{:?}", parse_command("Jump")), "Jump");
        assert_eq!(format!("{:?}", parse_command("jump")), "Jump");

        let suggestions = command_suggestions("jump", 8);
        assert!(
            suggestions.iter().any(|item| item.command == "Jump"),
            "expected Jump to match jump query"
        );

        let rows = command_cheatsheet_rows();
        assert!(
            rows.iter().any(|(name, _)| name == ":Jump"),
            "expected :Jump in command cheatsheet rows"
        );
    }

    #[test]
    fn config_commands_are_parseable_and_suggested() {
        assert!(matches!(parse_command("ConfigOpen"), Command::ConfigOpen));
        assert!(matches!(parse_command("configopen"), Command::ConfigOpen));
        assert!(matches!(parse_command("config"), Command::ConfigOpen));
        assert!(matches!(
            parse_command("ConfigDefaults"),
            Command::ConfigDefaults
        ));
        assert!(matches!(
            parse_command("configdefaults"),
            Command::ConfigDefaults
        ));

        let suggestions = command_suggestions("config", 8);
        assert!(
            suggestions.iter().any(|item| item.command == "ConfigOpen"),
            "expected ConfigOpen to match config query"
        );
        assert!(
            suggestions
                .iter()
                .any(|item| item.command == "ConfigDefaults"),
            "expected ConfigDefaults to match config query"
        );

        let rows = command_cheatsheet_rows();
        assert!(
            rows.iter().any(|(name, _)| name == ":ConfigOpen"),
            "expected :ConfigOpen in command cheatsheet rows"
        );
        assert!(
            rows.iter().any(|(name, _)| name == ":ConfigDefaults"),
            "expected :ConfigDefaults in command cheatsheet rows"
        );
    }

    #[test]
    fn parses_buffer_delete_commands() {
        assert!(matches!(parse_command("bd"), Command::BufferDelete(false)));
        assert!(matches!(
            parse_command("bdelete"),
            Command::BufferDelete(false)
        ));
        assert!(matches!(parse_command("bd!"), Command::BufferDelete(true)));
        assert!(matches!(
            parse_command("bdelete!"),
            Command::BufferDelete(true)
        ));
    }

    #[test]
    fn command_cheatsheet_includes_all_registered_commands() {
        let rows = command_cheatsheet_rows();
        assert!(
            rows.iter().any(|(name, _)| name == ":GitChanges"),
            "registry-sourced rows should include :GitChanges"
        );
        assert!(
            rows.iter().any(|(name, _)| name == ":{number}"),
            "parser-only commands like :{{number}} should be documented"
        );
        assert_eq!(
            rows.iter().filter(|(name, _)| name == ":q!").count(),
            1,
            ":q! should appear once (from COMMAND_SPECS, not duplicated)"
        );
        assert!(
            rows.iter().all(|(_, desc)| !desc.is_empty()),
            "every command row should have a description"
        );
    }

    #[test]
    fn command_suggestions_match_fuzzy_queries() {
        let suggestions = command_suggestions("dgflt", 8);
        assert!(
            suggestions
                .iter()
                .any(|item| item.command == "DiagnosticFloat"),
            "expected DiagnosticFloat to match fuzzy query"
        );
    }

    #[test]
    fn markdown_preview_command_is_parseable_and_suggested() {
        assert!(matches!(
            parse_command("MarkdownPreview"),
            Command::MarkdownPreview
        ));
        assert!(matches!(
            parse_command("mdpreview"),
            Command::MarkdownPreview
        ));

        let suggestions = command_suggestions("mdp", 8);
        assert!(
            suggestions
                .iter()
                .any(|item| item.command == "MarkdownPreview"),
            "expected MarkdownPreview to match fuzzy query"
        );
    }

    #[test]
    fn executed_commands_never_reach_another_command_line() {
        let mut first = CommandLine::new();
        first.input = "set rnu".to_string();
        first.execute();
        assert_eq!(first.history, vec!["set rnu".to_string()]);

        assert!(CommandLine::new().history.is_empty());
    }

    #[test]
    fn completion_accept_replaces_token_and_keeps_args() {
        let mut line = CommandLine::default();
        line.input = "mk src/components".to_string();
        line.cursor = line.input.chars().count();
        line.refresh_command_suggestions();
        line.suggestion_index = line
            .suggestions
            .iter()
            .position(|item| item.command == "mkdir")
            .unwrap();

        let changed = line.accept_completion_selection();
        assert!(changed);
        assert_eq!(line.input, "mkdir src/components");
    }

    #[test]
    fn buffer_first_and_last_commands_parse() {
        for name in ["bf", "bfirst", "br", "brewind"] {
            assert!(
                matches!(parse_command(name), Command::BufferFirst),
                ":{name} goes to the first buffer"
            );
        }
        assert!(matches!(parse_command("blast"), Command::BufferLast));
        // `:bl` stays :BufferSearch.
        assert!(matches!(parse_command("bl"), Command::BufferSearch));
    }

    #[test]
    fn terminal_session_commands_parse_arguments() {
        assert!(matches!(
            parse_command("termnew server"),
            Command::TerminalNew(Some(name)) if name == "server"
        ));
        assert!(matches!(
            parse_command("termsel 2"),
            Command::TerminalSelect(2)
        ));
        assert!(matches!(parse_command("termnext"), Command::TerminalNext));
        assert!(matches!(parse_command("termprev"), Command::TerminalPrev));
        assert!(matches!(parse_command("termls"), Command::TerminalList));
        assert!(matches!(parse_command("termmenu"), Command::TerminalPicker));
        assert!(matches!(
            parse_command("termrename server"),
            Command::TerminalRename(None, name) if name == "server"
        ));
        assert!(matches!(
            parse_command("termrename"),
            Command::TerminalRenamePrompt
        ));
        assert!(matches!(
            parse_command("termrename 2 test runner"),
            Command::TerminalRename(Some(2), name) if name == "test runner"
        ));
    }

    #[test]
    fn force_write_commands_parse_arguments() {
        assert!(matches!(parse_command("w!"), Command::ForceWrite(None)));
        assert!(matches!(parse_command("write!"), Command::ForceWrite(None)));
        assert!(matches!(
            parse_command("w! /tmp/nevi-force-save.txt"),
            Command::ForceWrite(Some(path)) if path == PathBuf::from("/tmp/nevi-force-save.txt")
        ));
    }

    #[test]
    fn history_popup_filters_by_query() {
        let mut line = CommandLine::default();
        line.history = vec![
            "FindBuffers".to_string(),
            "Format".to_string(),
            "FindFiles".to_string(),
        ];
        line.input = "ff".to_string();
        line.popup_mode = CommandPopupMode::History;
        line.refresh_history_popup();

        assert!(!line.history_popup_items.is_empty());
        assert!(
            line.history_popup_items
                .iter()
                .any(|item| item == "FindFiles")
        );
        assert!(
            line.history_popup_items
                .iter()
                .any(|item| item == "FindBuffers")
        );
        assert!(!line.history_popup_items.iter().any(|item| item == "Format"));
    }

    fn line_with(input: &str) -> CommandLine {
        let mut line = CommandLine::default();
        line.input = input.to_string();
        line.cursor = line.input.chars().count();
        line.refresh_command_suggestions();
        line
    }

    fn suggested(input: &str) -> Vec<&'static str> {
        command_suggestions(input, MAX_COMMAND_SUGGESTIONS)
            .iter()
            .map(|suggestion| suggestion.command)
            .collect()
    }

    #[test]
    fn set_arguments_complete_option_names_not_commands() {
        // Every option, in its usual order, once the command is `:set`.
        assert_eq!(
            suggested("set "),
            SetOption::ALL.map(SetOption::name).to_vec()
        );
        assert!(
            command_suggestions("set ", MAX_COMMAND_SUGGESTIONS)
                .iter()
                .all(|suggestion| suggestion.option.is_some())
        );

        // Still the command name until the space is typed.
        assert_eq!(suggested("set").first(), Some(&"set"));
        assert!(
            command_suggestions("set", MAX_COMMAND_SUGGESTIONS)
                .iter()
                .all(|suggestion| suggestion.option.is_none())
        );
        // Other commands keep completing their own name.
        assert_eq!(suggested("mk src").first(), Some(&"mkdir"));
    }

    #[test]
    fn set_option_suggestions_follow_what_is_typed() {
        assert_eq!(suggested("set rel").first(), Some(&"relativenumber"));
        assert_eq!(suggested("set cur").first(), Some(&"cursorline"));
        // The last argument is the one being completed.
        assert_eq!(suggested("set nu wr").first(), Some(&"wrap"));
        // `no` and `inv` are prefixes, not part of the name.
        assert_eq!(suggested("set nowr").first(), Some(&"wrap"));
        assert_eq!(suggested("set invcu").first(), Some(&"cursorline"));
        assert_eq!(suggested("set no").len(), SetOption::ALL.len());
        // A value, `?` or `!` after the name does not hide the option.
        assert_eq!(suggested("set tabstop=8").first(), Some(&"tabstop"));
        assert_eq!(suggested("set so?").first(), Some(&"scrolloff"));
        assert!(suggested("set zzz").is_empty());

        let short = command_suggestions("set nu", MAX_COMMAND_SUGGESTIONS);
        assert_eq!(short[0].command, "number");
        assert_eq!(short[0].matched_alias, "nu");
    }

    #[test]
    fn accepting_a_set_option_keeps_its_prefix_and_tail() {
        for (input, expected) in [
            ("set rel", "set relativenumber"),
            ("set norel", "set norelativenumber"),
            ("set invcu", "set invcursorline"),
            ("set nu wr", "set nu wrap"),
            ("set cul!", "set cursorline!"),
            ("set so?", "set scrolloff?"),
            ("set ts=8", "set tabstop=8"),
            // An option that takes a value is left ready for it.
            ("set ts", "set tabstop="),
            ("set sig", "set signcolumn="),
        ] {
            let mut line = line_with(input);
            assert!(line.accept_completion_selection(), "{input}");
            assert_eq!(line.input, expected, "{input}");
            assert_eq!(line.cursor, expected.chars().count(), "{input}");
        }
    }

    #[test]
    fn accepting_the_set_command_moves_on_to_its_options() {
        let mut line = line_with("se");
        line.suggestion_index = line
            .suggestions
            .iter()
            .position(|item| item.command == "set")
            .unwrap();

        assert!(line.accept_completion_selection());

        assert_eq!(line.input, "set ");
        assert_eq!(line.suggestions[0].command, "number");
        assert!(line.suggestions[0].option.is_some());
    }

    #[test]
    fn no_set_option_name_starts_with_a_negation_prefix() {
        // Completion treats a leading `no` or `inv` as a prefix.
        for option in SetOption::ALL {
            for name in std::iter::once(option.name()).chain(option.short_name()) {
                assert!(
                    !name.starts_with("no") && !name.starts_with("inv"),
                    "{name}"
                );
            }
        }
    }
}
