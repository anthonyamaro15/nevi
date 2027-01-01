pub mod key_notation;
pub mod motion;

pub use motion::{Motion, apply_motion};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Type of find char command (f, F, t, T)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindCharType {
    Forward,      // f - find forward, land on char
    Backward,     // F - find backward, land on char
    TillForward,  // t - find forward, land before char
    TillBackward, // T - find backward, land after char
}

/// Input state machine for handling vim-style commands
#[derive(Debug, Clone, Default)]
pub struct InputState {
    /// Accumulated count (e.g., "23" in "23j")
    pub count: Option<usize>,
    /// Count saved when operator was set (for multiplication with motion count)
    /// e.g., in "2d3w", operator_count = 2, count = 3, final = 6
    operator_count: Option<usize>,
    /// Pending operator (e.g., 'd' waiting for motion in "dw")
    pub pending_operator: Option<Operator>,
    /// Partial key sequence (e.g., 'g' waiting for second key in "gg")
    pub partial_key: Option<char>,
    /// Pending text object modifier (i or a, waiting for object type)
    pub pending_text_object: Option<TextObjectModifier>,
    /// Pending find char type (f, F, t, T waiting for target char)
    pub pending_find_char: Option<FindCharType>,
    /// Last find char command for repeating with ; and ,
    pub last_find_char: Option<(FindCharType, char)>,
    /// Pending register selection (e.g., "a in "ayy")
    /// True means waiting for register name after pressing "
    pub pending_register_select: bool,
    /// Selected register for the next operation
    pub selected_register: Option<char>,
    /// Pending replace char (r waiting for replacement char)
    pub pending_replace: bool,
    /// Pending window command (Ctrl-w waiting for second key)
    pub pending_window_cmd: bool,
    /// Pending surround delete (ds waiting for char)
    pub pending_surround_delete: bool,
    /// Pending surround change (cs waiting for old char, then new char)
    /// None = waiting for old, Some(old) = waiting for new
    pub pending_surround_change: Option<Option<char>>,
    /// Pending surround add (ys waiting for motion/text object, then char)
    pub pending_surround_add: bool,
    /// Text object for surround add operation
    pub surround_add_object: Option<TextObject>,
    /// Motion for surround add operation
    pub surround_add_motion: Option<(Motion, usize)>,
    /// Line target for surround add operation (yss)
    pub surround_add_line: bool,
    /// Pending visual surround (S waiting for char)
    pub pending_visual_surround: bool,
    /// Pending visual replace (r waiting for the replacement char)
    pub pending_visual_replace: bool,
    /// Pending comment toggle (gc waiting for motion or second c)
    pub pending_comment: bool,
    /// Pending case operator (gu, gU, g~ waiting for motion)
    pub pending_case_operator: Option<CaseOperator>,
    /// Pending set mark (m waiting for mark name)
    pub pending_set_mark: bool,
    /// Pending goto mark line (' waiting for mark name)
    pub pending_goto_mark_line: bool,
    /// Pending goto mark exact (` waiting for mark name)
    pub pending_goto_mark_exact: bool,
    /// Pending record macro (q waiting for register name)
    pub pending_record_macro: bool,
    /// Pending play macro (@ waiting for register name)
    pub pending_play_macro: bool,
}

/// Operators that can be combined with motions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    Delete,     // d
    Change,     // c
    Yank,       // y
    Indent,     // >
    Dedent,     // <
    AutoIndent, // =
}

/// Case transformation operators
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseOperator {
    Lowercase,  // gu
    Uppercase,  // gU
    ToggleCase, // g~
}

/// Text object modifier (inner vs around)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextObjectModifier {
    Inner,  // i - inside, excluding delimiters
    Around, // a - around, including delimiters/whitespace
}

/// Text object types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextObjectType {
    Word,         // w
    BigWord,      // W
    DoubleQuote,  // "
    SingleQuote,  // '
    BackTick,     // `
    Paren,        // ( ) b
    Brace,        // { } B
    Bracket,      // [ ]
    AngleBracket, // < >
    Paragraph,    // p
    Sentence,     // s
    Tag,          // t
}

/// A complete text object specification
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextObject {
    pub modifier: TextObjectModifier,
    pub object_type: TextObjectType,
}

/// Result of processing a key in normal mode
#[derive(Debug, Clone)]
pub enum KeyAction {
    /// No action (key was consumed but needs more input)
    Pending,
    /// Execute a motion
    Motion(Motion, usize),
    /// Execute a page motion while preserving whether a count was explicit.
    PageMotion(Motion, Option<usize>),
    /// Execute an operator on a motion range
    OperatorMotion(Operator, Motion, usize),
    /// Execute an operator on the current line (dd, yy, cc)
    OperatorLine(Operator, usize),
    /// Execute an operator on a text object (diw, ca", etc.)
    OperatorTextObject(Operator, TextObject, usize),
    /// Select a text object in visual mode
    SelectTextObject(TextObject),
    /// Enter insert mode with the normal-mode numeric prefix.
    EnterInsert(InsertPosition, usize),
    /// Delete character at cursor
    DeleteChar(usize),
    /// Delete character before cursor (X)
    DeleteCharBefore(usize),
    /// Substitute character(s) under cursor and enter insert mode
    SubstituteChars(usize),
    /// Replace character at cursor with given char (r)
    ReplaceChar(char, usize),
    /// Toggle case of count chars starting at cursor (~)
    ToggleCaseChars(usize),
    /// Join current line with next (J)
    JoinLines(usize),
    /// Join lines without space (gJ)
    JoinLinesNoSpace(usize),
    /// &: repeat the last `:s` on the cursor line, count lines, no flags
    RepeatSubstitute(usize),
    /// g&: repeat the last `:s` on every line with its flags
    RepeatSubstituteAll,
    /// Scroll cursor line to the center (zz, z.). The count first goes to
    /// that line; the flag also moves to the first non-blank (z.).
    ScrollCenter(Option<usize>, bool),
    /// Scroll cursor line to the top (zt, z<CR>), same fields as ScrollCenter
    ScrollTop(Option<usize>, bool),
    /// Scroll cursor line to the bottom (zb, z-), same fields as ScrollCenter
    ScrollBottom(Option<usize>, bool),
    /// Scroll the view sideways by count columns, negative = left (zh, zl)
    ScrollColumns(isize),
    /// Scroll the view sideways by count half screens, negative = left (zH, zL)
    ScrollHalfScreenColumns(isize),
    /// Scroll so the cursor column is the left edge of the screen (zs)
    ScrollCursorToScreenStart,
    /// Scroll so the cursor column is the right edge of the screen (ze)
    ScrollCursorToScreenEnd,
    /// Scroll viewport down count lines without moving the cursor (<C-e>)
    ScrollLineDown(usize),
    /// Scroll viewport up count lines without moving the cursor (<C-y>)
    ScrollLineUp(usize),
    /// Add the signed amount to the number at or after the cursor
    /// (<C-a> is +count, <C-x> is -count)
    AddToNumber(i64),
    /// Quit without saving, like `:q!` (ZQ)
    ForceQuit,
    /// Edit the alternate buffer, like `:e #` (<C-^>)
    AlternateBuffer,
    /// Suspend with job control, like `:stop` (<C-z>)
    Suspend,
    /// Show the file name, modified state and line count (<C-g>)
    ShowFileInfo,
    /// Show the cursor position in columns, lines, words and bytes (g<C-g>)
    ShowCursorPositionInfo,
    /// Repeat last change (.). Carries the typed count, if any: Vim treats
    /// an explicit count (even `1.`) as replacing the change's own count.
    RepeatLastChange(Option<usize>),
    /// Paste after cursor
    PasteAfter(usize),
    /// Paste before cursor
    PasteBefore(usize),
    /// Paste after cursor and leave cursor after pasted text
    PasteAfterMove(usize),
    /// Paste before cursor and leave cursor after pasted text
    PasteBeforeMove(usize),
    /// Undo
    Undo,
    /// Redo
    Redo,
    /// Enter command mode
    EnterCommand,
    /// Enter search mode (forward)
    EnterSearchForward,
    /// Enter search mode (backward)
    EnterSearchBackward,
    /// Search next (n), repeated count times
    SearchNext(usize),
    /// Search previous (N), repeated count times
    SearchPrev(usize),
    /// Search word under cursor forward (*)
    SearchWordForward,
    /// g*: like * but without word boundaries
    SearchWordForwardAnywhere,
    /// g#: like # but without word boundaries
    SearchWordBackwardAnywhere,
    /// [<Space>: add count blank lines above the cursor line
    BlankLinesAbove(usize),
    /// ]<Space>: add count blank lines below the cursor line
    BlankLinesBelow(usize),
    /// [b: go back count buffers
    BufferPrev(usize),
    /// ]b: go forward count buffers
    BufferNext(usize),
    /// `[B`: first buffer or the buffer at the given 1-based position.
    BufferFirst(Option<usize>),
    /// `]B`: last buffer or the buffer at the given 1-based position.
    BufferLast(Option<usize>),
    /// ]p: paste after, matching the indent of the current line
    PasteAfterAdjustIndent(usize),
    /// [p, [P, ]P: paste before, matching the indent of the current line
    PasteBeforeAdjustIndent(usize),
    /// Search word under cursor backward (#)
    SearchWordBackward,
    /// Search forward and select the match (gn)
    SearchSelectNext(usize),
    /// Search backward and select the match (gN)
    SearchSelectPrev(usize),
    /// Enter visual mode
    EnterVisual,
    /// Enter visual line mode
    EnterVisualLine,
    /// Enter visual block mode
    EnterVisualBlock,
    /// Enter replace mode with the normal-mode numeric prefix.
    EnterReplace(usize),
    /// Cancel pending Normal-mode input, or show exit guidance when idle.
    Interrupt {
        show_exit_hint: bool,
    },
    /// Save
    Save,
    /// Write if modified and quit
    WriteQuitIfModified,
    /// Window/pane operations
    WindowSplitVertical,
    WindowSplitHorizontal,
    WindowClose,
    /// `Ctrl-w c`: like `WindowClose`, but never quits on the last window
    WindowCloseKeepLast,
    WindowCloseOthers,
    /// `Ctrl-w n`: split and edit a new empty buffer
    WindowNew,
    WindowNext,
    WindowPrev,
    /// `Ctrl-w p`: the previously accessed window
    WindowLastAccessed,
    WindowTopLeft,
    WindowBottomRight,
    WindowLeft,
    WindowRight,
    WindowUp,
    WindowDown,
    WindowEqualize,
    WindowRotateDownRight,
    WindowRotateUpLeft,
    WindowExchangeNext,
    WindowMoveFarLeft,
    WindowMoveFarRight,
    WindowMoveTop,
    WindowMoveBottom,
    WindowIncreaseHeight,
    WindowDecreaseHeight,
    WindowIncreaseWidth,
    WindowDecreaseWidth,
    WindowMaximizeHeight,
    WindowMaximizeWidth,
    /// Go to definition (gd)
    GotoDefinition,
    /// Go to declaration (gD)
    GotoDeclaration,
    /// Go to implementation (gI)
    GotoImplementation,
    /// Open file under cursor (gf)
    GotoFile,
    /// Open URL under cursor (gx)
    OpenUrl,
    /// Show hover documentation (K)
    Hover,
    /// Jump back in jump list (Ctrl+o), count times
    JumpBack(usize),
    /// Jump forward in jump list (Ctrl+i), count times
    JumpForward(usize),
    /// Jump to position before last jump ('')
    JumpToPreviousPosition,
    /// Jump to exact position before last jump (``)
    JumpToPreviousPositionExact,
    /// Jump to line of last change ('.)
    JumpToLastChange,
    /// Jump to exact position of last change (`.)
    JumpToLastChangeExact,
    /// Jump to line of last insert ('^)
    JumpToLastInsert,
    /// Jump to exact position of last insert (`^)
    JumpToLastInsertExact,
    /// Jump to a special mark: `[` `]` (last change or yank) or `<` `>`
    /// (last Visual selection); the flag picks the exact column over the
    /// line's first non-blank
    JumpToSpecialMark(char, bool),
    /// Go to older change position (g;)
    ChangeListOlder,
    /// Go to newer change position (g,)
    ChangeListNewer,
    /// Go to next diagnostic (]d)
    NextDiagnostic,
    /// Go to previous diagnostic ([d)
    PrevDiagnostic,
    /// Go to the first diagnostic in the buffer ([D)
    FirstDiagnostic,
    /// Go to the last diagnostic in the buffer (]D)
    LastDiagnostic,
    /// Show diagnostic floating popup (<leader>d)
    ShowDiagnosticFloat,
    /// Find references (gr)
    FindReferences,
    /// Show code actions (ga)
    CodeActions,
    /// Rename symbol (leader+rn or F2)
    RenameSymbol,
    /// Delete surrounding (ds)
    DeleteSurround(char),
    /// Change surrounding (cs)
    ChangeSurround(char, char),
    /// Add surrounding to text object (ys)
    AddSurround(TextObject, char),
    /// Add surrounding to motion range (ys{motion})
    AddSurroundMotion(Motion, usize, char),
    /// Add surrounding to current line (yss)
    AddSurroundLine(char),
    /// Toggle comment on current line (gcc)
    ToggleCommentLine,
    /// Toggle comment with motion (gc{motion})
    ToggleCommentMotion(Motion, usize),
    /// Toggle comment on visual selection
    ToggleCommentVisual,
    /// Case transformation with motion (gu{motion}, gU{motion}, g~{motion})
    CaseMotion(CaseOperator, Motion, usize),
    /// Case transformation on current line (guu, gUU, g~~)
    CaseLine(CaseOperator, usize),
    /// Case transformation on text object (guiw, gUaw, etc.)
    CaseTextObject(CaseOperator, TextObject),
    /// Harpoon: add current file to marks (<leader>m)
    HarpoonAdd,
    /// Harpoon: toggle menu (<leader>h)
    HarpoonMenu,
    /// Harpoon: jump to slot 1-4 (<leader>1-4)
    HarpoonJump(usize),
    /// Harpoon: next file (]h)
    HarpoonNext,
    /// Harpoon: previous file ([h)
    HarpoonPrev,
    /// Copilot: accept ghost text completion (Tab in insert mode)
    CopilotAccept,
    /// Copilot: cycle to next completion (Alt+])
    CopilotNextCompletion,
    /// Copilot: cycle to previous completion (Alt+[)
    CopilotPrevCompletion,
    /// Copilot: dismiss ghost text (Esc, handled specially)
    CopilotDismiss,
    /// Set a mark at cursor position (m{a-z} or m{A-Z})
    SetMark(char),
    /// Jump to mark line ('{a-z} or '{A-Z})
    GotoMarkLine(char),
    /// Jump to mark exact position (`{a-z} or `{A-Z})
    GotoMarkExact(char),
    /// Reselect last visual selection (gv)
    ReselectVisual,
    /// Go to last insert position and enter insert mode (gi)
    GotoLastInsert,
    /// Start recording a macro to register (q{a-z})
    StartRecordMacro(char),
    /// Stop recording a macro (q while recording)
    StopRecordMacro,
    /// Play a macro from register (@{a-z})
    PlayMacro(char, usize),
    /// Replay last executed macro (@@)
    ReplayLastMacro(usize),
    /// @: repeat the last Ex command. @@ repeats it again after that.
    RepeatLastExCommand(usize),
    /// Replay the last recorded macro (Q)
    ReplayLastRecordedMacro(usize),
    /// Unknown/unhandled key
    Unknown,
}

/// Where to position cursor when entering insert mode
#[derive(Debug, Clone, Copy)]
pub enum InsertPosition {
    AtCursor,     // i
    AfterCursor,  // a
    LineStart,    // I
    LineEnd,      // A
    NewLineBelow, // o
    NewLineAbove, // O
}

impl InputState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns true when the input parser is waiting for more keys to finish a command.
    pub fn has_pending_sequence(&self) -> bool {
        self.count.is_some()
            || self.pending_operator.is_some()
            || self.partial_key.is_some()
            || self.pending_text_object.is_some()
            || self.pending_find_char.is_some()
            || self.pending_register_select
            || self.selected_register.is_some()
            || self.pending_replace
            || self.pending_window_cmd
            || self.pending_surround_delete
            || self.pending_surround_change.is_some()
            || self.pending_surround_add
            || self.surround_add_object.is_some()
            || self.surround_add_motion.is_some()
            || self.surround_add_line
            || self.pending_visual_surround
            || self.pending_visual_replace
            || self.pending_comment
            || self.pending_case_operator.is_some()
            || self.pending_set_mark
            || self.pending_goto_mark_line
            || self.pending_goto_mark_exact
            || self.pending_record_macro
            || self.pending_play_macro
    }

    /// Reset input state (preserves last_find_char for ; and , repeats)
    pub fn reset(&mut self) {
        self.count = None;
        self.operator_count = None;
        self.pending_operator = None;
        self.partial_key = None;
        self.pending_text_object = None;
        self.pending_find_char = None;
        self.pending_register_select = false;
        self.selected_register = None;
        self.pending_replace = false;
        self.pending_window_cmd = false;
        self.pending_surround_delete = false;
        self.pending_surround_change = None;
        self.pending_surround_add = false;
        self.surround_add_object = None;
        self.surround_add_motion = None;
        self.surround_add_line = false;
        self.pending_visual_surround = false;
        self.pending_visual_replace = false;
        self.pending_comment = false;
        self.pending_case_operator = None;
        self.pending_set_mark = false;
        self.pending_goto_mark_line = false;
        self.pending_goto_mark_exact = false;
        self.pending_record_macro = false;
        self.pending_play_macro = false;
        // Note: last_find_char is NOT reset - it persists for ; and , repeats
    }

    /// Take the selected register and clear it
    pub fn take_register(&mut self) -> Option<char> {
        self.selected_register.take()
    }

    /// Get the effective count (1 if not specified)
    pub fn effective_count(&self) -> usize {
        self.count.unwrap_or(1)
    }

    /// Get the combined count (operator_count * motion_count)
    /// For "2d3w", returns 2 * 3 = 6
    fn combined_count(&self) -> usize {
        let op_count = self.operator_count.unwrap_or(1);
        let motion_count = self.count.unwrap_or(1);
        op_count * motion_count
    }

    /// The target line for `G`/`gg` when a count was typed on either side of
    /// an operator. `2dG` names line 2 like `d2G`, and `2d3G` goes to line 6.
    fn line_count(&self) -> Option<usize> {
        (self.count.is_some() || self.operator_count.is_some()).then(|| self.combined_count())
    }

    /// Set a pending operator, saving current count for later multiplication
    fn set_operator(&mut self, op: Operator) {
        self.operator_count = self.count;
        self.count = None;
        self.pending_operator = Some(op);
    }

    /// Process a digit for count accumulation
    pub(crate) fn accumulate_count(&mut self, digit: char) {
        let d = digit.to_digit(10).unwrap() as usize;
        self.count = Some(self.count.unwrap_or(0).saturating_mul(10).saturating_add(d));
    }

    /// Process a key in normal mode
    pub fn process_normal_key(&mut self, key: KeyEvent) -> KeyAction {
        // Interrupt before pending commands can take Ctrl-C as their character
        // (notably r{char}, f{char}, and register selection).
        if matches!(
            (key.modifiers, key.code),
            (KeyModifiers::CONTROL, KeyCode::Char('c'))
        ) {
            let show_exit_hint = !self.has_pending_sequence();
            self.reset();
            return KeyAction::Interrupt { show_exit_hint };
        }

        let count = self.effective_count();

        // Handle partial sequences first (like "gg")
        if let Some(partial) = self.partial_key.take() {
            // gUgU works like gUU. A different case operator cancels the first.
            if let ('g', Some(case_op), KeyCode::Char('u' | 'U' | '~')) =
                (partial, self.pending_case_operator, key.code)
            {
                if self.pending_operator.is_none() && !self.pending_comment {
                    return self.handle_case_motion(case_op, key, count);
                }
            }
            return self.handle_partial_sequence(partial, key, count);
        }

        // Handle register selection after "
        if self.pending_register_select {
            self.pending_register_select = false;
            if let Some(c) = argument_char(key) {
                // Valid register names: a-z, A-Z, 0-9, ", -, +, *, _, /, %, :, #, ., =
                if c.is_ascii_alphabetic()
                    || c.is_ascii_digit()
                    || c == '"'
                    || c == '-'
                    || c == '+'
                    || c == '*'
                    || c == '_'
                    || c == '/'
                    || c == '%'
                    || c == ':'
                    || c == '#'
                    || c == '.'
                    || c == '='
                {
                    self.selected_register = Some(c);
                    return KeyAction::Pending;
                }
            }
            // Invalid register name - reset and ignore
            self.reset();
            return KeyAction::Unknown;
        }

        // Handle find char target after f/F/t/T
        if let Some(find_type) = self.pending_find_char.take() {
            return self.handle_find_char_target(find_type, key, count);
        }

        // Handle replace char target after 'r'
        if self.pending_replace {
            self.pending_replace = false;
            if let Some(c) = argument_char(key) {
                self.reset();
                return match c {
                    // <C-m> is <CR>, which splits the line like <C-j>.
                    '\r' => KeyAction::ReplaceChar('\n', count),
                    // Vim copies the character below or above for <C-e> and
                    // <C-y>, and quotes the next key after <C-q> and <C-v>.
                    // Nevi does neither here, so they cancel.
                    '\x05' | '\x19' | '\x11' | '\x16' => KeyAction::Unknown,
                    _ => KeyAction::ReplaceChar(c, count),
                };
            } else if key.code == KeyCode::Enter {
                self.reset();
                return KeyAction::ReplaceChar('\n', count);
            } else if key.code == KeyCode::Esc {
                self.reset();
                return KeyAction::Pending;
            }
            self.reset();
            return KeyAction::Unknown;
        }

        // Handle window command after Ctrl-w
        if self.pending_window_cmd {
            self.pending_window_cmd = false;
            return self.handle_window_command(key);
        }

        // Handle surround delete (ds waiting for char)
        if self.pending_surround_delete {
            self.pending_surround_delete = false;
            if let Some(surround_char) = Self::surround_char(key) {
                self.reset();
                return KeyAction::DeleteSurround(surround_char);
            }
            self.reset();
            return KeyAction::Unknown;
        }

        // Handle surround change (cs waiting for old char, then new char)
        if let Some(old_char_opt) = self.pending_surround_change.take() {
            if let Some(c) = Self::surround_char(key) {
                match old_char_opt {
                    None => {
                        // Waiting for old char
                        self.pending_surround_change = Some(Some(c));
                        return KeyAction::Pending;
                    }
                    Some(old) => {
                        // Waiting for new char
                        self.reset();
                        return KeyAction::ChangeSurround(old, c);
                    }
                }
            }
            self.reset();
            return KeyAction::Unknown;
        }

        // Handle surround add (ys waiting for text object, then char)
        if self.pending_surround_add {
            // First, check if we have a text object already
            if let Some(text_object) = self.surround_add_object.take() {
                // We have the text object, now get the surround char
                if let Some(surround_char) = Self::surround_char(key) {
                    self.pending_surround_add = false;
                    self.reset();
                    return KeyAction::AddSurround(text_object, surround_char);
                }
                self.reset();
                return KeyAction::Unknown;
            }

            if let Some((motion, motion_count)) = self.surround_add_motion.take() {
                if let Some(surround_char) = Self::surround_char(key) {
                    self.pending_surround_add = false;
                    self.reset();
                    return KeyAction::AddSurroundMotion(motion, motion_count, surround_char);
                }
                self.reset();
                return KeyAction::Unknown;
            }

            if self.surround_add_line {
                if let Some(surround_char) = Self::surround_char(key) {
                    self.pending_surround_add = false;
                    self.surround_add_line = false;
                    self.reset();
                    return KeyAction::AddSurroundLine(surround_char);
                }
                self.reset();
                return KeyAction::Unknown;
            }

            // Need to get text object (i/a modifier or direct object)
            match argument_char(key) {
                Some(c @ '1'..='9') => {
                    self.accumulate_count(c);
                    return KeyAction::Pending;
                }
                Some('0') if self.count.is_some() => {
                    self.accumulate_count('0');
                    return KeyAction::Pending;
                }
                Some('i') => {
                    self.pending_text_object = Some(TextObjectModifier::Inner);
                    // Keep pending_surround_add true
                    return KeyAction::Pending;
                }
                Some('a') => {
                    self.pending_text_object = Some(TextObjectModifier::Around);
                    // Keep pending_surround_add true
                    return KeyAction::Pending;
                }
                // Direct text object shortcuts
                Some('w') => {
                    self.surround_add_object = Some(TextObject {
                        modifier: TextObjectModifier::Inner,
                        object_type: TextObjectType::Word,
                    });
                    return KeyAction::Pending;
                }
                Some('W') => {
                    self.surround_add_object = Some(TextObject {
                        modifier: TextObjectModifier::Inner,
                        object_type: TextObjectType::BigWord,
                    });
                    return KeyAction::Pending;
                }
                Some('s') => {
                    self.surround_add_line = true;
                    return KeyAction::Pending;
                }
                _ => {
                    if let Some((motion, motion_count)) = self.key_to_surround_motion(key) {
                        self.surround_add_motion = Some((motion, motion_count));
                        return KeyAction::Pending;
                    }
                    self.reset();
                    return KeyAction::Unknown;
                }
            }
        }

        // Handle text object type after i/a modifier
        if let Some(modifier) = self.pending_text_object.take() {
            // Check if this is part of a surround add operation
            if self.pending_surround_add {
                if let Some(obj_type) = Self::char_to_text_object_type(key.code) {
                    self.surround_add_object = Some(TextObject {
                        modifier,
                        object_type: obj_type,
                    });
                    return KeyAction::Pending;
                }
                self.reset();
                return KeyAction::Unknown;
            }
            return self.handle_text_object_type(modifier, key);
        }

        // Handle pending comment toggle (gc waiting for motion or 'c')
        if self.pending_comment {
            return self.handle_comment_motion(key, count);
        }

        // Handle pending case operator (gu, gU, g~ waiting for motion)
        if let Some(case_op) = self.pending_case_operator {
            // Let the normal find handlers finish the case motion. A stacked
            // operator (dgUt;) would take precedence in motion_or_operator.
            let find_motion = matches!(
                (key.modifiers, key.code),
                (KeyModifiers::NONE, KeyCode::Char('f' | 't'))
                    | (KeyModifiers::SHIFT, KeyCode::Char('F' | 'T'))
                    | (_, KeyCode::Char(';' | ','))
            );
            if self.pending_operator.is_some() || !find_motion {
                return self.handle_case_motion(case_op, key, count);
            }
        }

        // Handle pending mark operations
        if self.pending_set_mark {
            if let Some(c) = argument_char(key) {
                if c.is_ascii_alphabetic() {
                    self.reset();
                    return KeyAction::SetMark(c);
                }
            }
            self.reset();
            return KeyAction::Unknown;
        }

        if self.pending_goto_mark_line {
            if let Some(c) = argument_char(key) {
                if c == '\'' {
                    // '' - jump to position before last jump
                    self.reset();
                    return KeyAction::JumpToPreviousPosition;
                }
                if c == '.' {
                    // '. - jump to line of last change
                    self.reset();
                    return KeyAction::JumpToLastChange;
                }
                if c == '^' {
                    // '^ - jump to line of last insert
                    self.reset();
                    return KeyAction::JumpToLastInsert;
                }
                if matches!(c, '[' | ']' | '<' | '>') {
                    self.reset();
                    return KeyAction::JumpToSpecialMark(c, false);
                }
                if c.is_ascii_alphabetic() {
                    self.reset();
                    return KeyAction::GotoMarkLine(c);
                }
            }
            self.reset();
            return KeyAction::Unknown;
        }

        if self.pending_goto_mark_exact {
            if let Some(c) = argument_char(key) {
                if c == '`' {
                    // `` - jump to exact position before last jump
                    self.reset();
                    return KeyAction::JumpToPreviousPositionExact;
                }
                if c == '.' {
                    // `. - jump to exact position of last change
                    self.reset();
                    return KeyAction::JumpToLastChangeExact;
                }
                if c == '^' {
                    // `^ - jump to exact position of last insert
                    self.reset();
                    return KeyAction::JumpToLastInsertExact;
                }
                if matches!(c, '[' | ']' | '<' | '>') {
                    self.reset();
                    return KeyAction::JumpToSpecialMark(c, true);
                }
                if c.is_ascii_alphabetic() {
                    self.reset();
                    return KeyAction::GotoMarkExact(c);
                }
            }
            self.reset();
            return KeyAction::Unknown;
        }

        // Handle pending record macro (q waiting for register)
        if self.pending_record_macro {
            if let Some(c) = argument_char(key) {
                // qA appends to macro a (`:h q`).
                if c.is_ascii_alphabetic() {
                    self.reset();
                    return KeyAction::StartRecordMacro(c);
                }
            }
            self.reset();
            return KeyAction::Unknown;
        }

        // Handle pending play macro (@ waiting for register or @)
        if self.pending_play_macro {
            if let Some(c) = argument_char(key) {
                if c.is_ascii_lowercase() {
                    self.reset();
                    return KeyAction::PlayMacro(c, count);
                } else if c == '@' {
                    // @@ - replay the last @, a macro or @:
                    self.reset();
                    return KeyAction::ReplayLastMacro(count);
                } else if c == ':' {
                    // @: - repeat the last Ex command
                    self.reset();
                    return KeyAction::RepeatLastExCommand(count);
                }
            }
            self.reset();
            return KeyAction::Unknown;
        }

        match (key.modifiers, key.code) {
            // Digits for count (but '0' is line start if no count started)
            (KeyModifiers::NONE, KeyCode::Char(c @ '1'..='9')) => {
                self.accumulate_count(c);
                KeyAction::Pending
            }
            (KeyModifiers::NONE, KeyCode::Char('0')) if self.count.is_some() => {
                self.accumulate_count('0');
                KeyAction::Pending
            }
            // Del while typing a count removes its last digit, like Vim
            (KeyModifiers::NONE, KeyCode::Delete) if self.count.is_some() => {
                self.count = self.count.map(|n| n / 10).filter(|&n| n > 0);
                KeyAction::Pending
            }

            // Register selection with "
            (KeyModifiers::SHIFT, KeyCode::Char('"'))
            | (KeyModifiers::NONE, KeyCode::Char('"')) => {
                self.pending_register_select = true;
                KeyAction::Pending
            }

            // Operators
            (KeyModifiers::NONE, KeyCode::Char('d')) => {
                if self.pending_operator == Some(Operator::Delete) {
                    // dd - delete line (use combined count for 2d2d = 4 lines)
                    let final_count = self.combined_count();
                    self.reset();
                    KeyAction::OperatorLine(Operator::Delete, final_count)
                } else {
                    self.set_operator(Operator::Delete);
                    KeyAction::Pending
                }
            }
            (KeyModifiers::NONE, KeyCode::Char('c')) => {
                if self.pending_operator == Some(Operator::Change) {
                    // cc - change line
                    let final_count = self.combined_count();
                    self.reset();
                    KeyAction::OperatorLine(Operator::Change, final_count)
                } else {
                    self.set_operator(Operator::Change);
                    KeyAction::Pending
                }
            }
            (KeyModifiers::NONE, KeyCode::Char('y')) => {
                if self.pending_operator == Some(Operator::Yank) {
                    // yy - yank line
                    let final_count = self.combined_count();
                    self.reset();
                    KeyAction::OperatorLine(Operator::Yank, final_count)
                } else {
                    self.set_operator(Operator::Yank);
                    KeyAction::Pending
                }
            }

            // Surround operations (ds, cs, ys)
            (KeyModifiers::NONE, KeyCode::Char('s')) if self.pending_operator.is_some() => {
                match self.pending_operator {
                    Some(Operator::Delete) => {
                        // ds - delete surrounding
                        self.pending_operator = None;
                        self.pending_surround_delete = true;
                        KeyAction::Pending
                    }
                    Some(Operator::Change) => {
                        // cs - change surrounding
                        self.pending_operator = None;
                        self.pending_surround_change = Some(None); // waiting for old char
                        KeyAction::Pending
                    }
                    Some(Operator::Yank) => {
                        // ys - add surrounding
                        self.pending_operator = None;
                        self.pending_surround_add = true;
                        KeyAction::Pending
                    }
                    _ => {
                        self.reset();
                        KeyAction::Unknown
                    }
                }
            }

            // Indent operator
            (KeyModifiers::SHIFT, KeyCode::Char('>'))
            | (KeyModifiers::NONE, KeyCode::Char('>')) => {
                if self.pending_operator == Some(Operator::Indent) {
                    // >> - indent line
                    let final_count = self.combined_count();
                    self.reset();
                    KeyAction::OperatorLine(Operator::Indent, final_count)
                } else {
                    self.set_operator(Operator::Indent);
                    KeyAction::Pending
                }
            }
            // Dedent operator
            (KeyModifiers::SHIFT, KeyCode::Char('<'))
            | (KeyModifiers::NONE, KeyCode::Char('<')) => {
                if self.pending_operator == Some(Operator::Dedent) {
                    // << - dedent line
                    let final_count = self.combined_count();
                    self.reset();
                    KeyAction::OperatorLine(Operator::Dedent, final_count)
                } else {
                    self.set_operator(Operator::Dedent);
                    KeyAction::Pending
                }
            }
            // Auto-indent operator
            (KeyModifiers::NONE, KeyCode::Char('=')) => {
                if self.pending_operator == Some(Operator::AutoIndent) {
                    // == - auto-indent line
                    let final_count = self.combined_count();
                    self.reset();
                    KeyAction::OperatorLine(Operator::AutoIndent, final_count)
                } else {
                    self.set_operator(Operator::AutoIndent);
                    KeyAction::Pending
                }
            }

            // Marks
            (KeyModifiers::NONE, KeyCode::Char('m')) => {
                self.pending_set_mark = true;
                KeyAction::Pending
            }
            (KeyModifiers::NONE, KeyCode::Char('\''))
            | (KeyModifiers::SHIFT, KeyCode::Char('\'')) => {
                self.pending_goto_mark_line = true;
                KeyAction::Pending
            }
            (KeyModifiers::NONE, KeyCode::Char('`'))
            | (KeyModifiers::SHIFT, KeyCode::Char('`')) => {
                self.pending_goto_mark_exact = true;
                KeyAction::Pending
            }

            // Macros
            (KeyModifiers::NONE, KeyCode::Char('q')) => {
                // 'q' starts recording (waiting for register name)
                // Note: stopping recording (q while recording) is handled in terminal/mod.rs
                self.pending_record_macro = true;
                KeyAction::Pending
            }
            (KeyModifiers::SHIFT, KeyCode::Char('@'))
            | (KeyModifiers::NONE, KeyCode::Char('@')) => {
                // '@' plays a macro (waiting for register name or another @)
                self.pending_play_macro = true;
                KeyAction::Pending
            }
            (KeyModifiers::SHIFT, KeyCode::Char('Q')) => {
                // Q - replay the last recorded macro (Neovim default)
                self.reset();
                KeyAction::ReplayLastRecordedMacro(count)
            }

            // Motions
            (KeyModifiers::NONE, KeyCode::Char('h')) | (_, KeyCode::Left) => {
                self.motion_or_operator(Motion::Left, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('j')) | (_, KeyCode::Down) => {
                self.motion_or_operator(Motion::Down, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('k')) | (_, KeyCode::Up) => {
                self.motion_or_operator(Motion::Up, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('l')) | (_, KeyCode::Right) => {
                self.motion_or_operator(Motion::Right, count)
            }

            // Word motions
            (KeyModifiers::NONE, KeyCode::Char('w')) => {
                self.motion_or_operator(Motion::WordForward, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('W')) => {
                self.motion_or_operator(Motion::BigWordForward, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('b')) => {
                self.motion_or_operator(Motion::WordBackward, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('B')) => {
                self.motion_or_operator(Motion::BigWordBackward, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('e')) => {
                self.motion_or_operator(Motion::WordEnd, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('E')) => {
                self.motion_or_operator(Motion::BigWordEnd, count)
            }

            // <C-^> - alternate buffer. Legacy terminals send byte 0x1e, which
            // crossterm reports as Ctrl+6; the kitty protocol reports Ctrl+^
            // with Shift also held. Must sit before the `^` motion arm below,
            // which accepts any modifier.
            (modifiers, KeyCode::Char('^' | '6')) if modifiers.contains(KeyModifiers::CONTROL) => {
                self.reset();
                KeyAction::AlternateBuffer
            }

            // Line motions
            (KeyModifiers::NONE, KeyCode::Char('0')) | (KeyModifiers::NONE, KeyCode::Home) => {
                self.motion_or_operator(Motion::LineStart, count)
            }
            (_, KeyCode::Char('^')) => self.motion_or_operator(Motion::FirstNonBlank, count),
            (_, KeyCode::Char('_')) => {
                self.motion_or_operator(Motion::LinewiseFirstNonBlank, count)
            }
            (_, KeyCode::Char('$')) | (KeyModifiers::NONE, KeyCode::End) => {
                self.motion_or_operator(Motion::LineEnd, count)
            }
            (_, KeyCode::Char('|')) => self.motion_or_operator(Motion::ToColumn, count),
            (_, KeyCode::Char('+')) | (KeyModifiers::NONE, KeyCode::Enter) => {
                self.motion_or_operator(Motion::NextLineFirstNonBlank, count)
            }
            (_, KeyCode::Char('-')) => {
                self.motion_or_operator(Motion::PrevLineFirstNonBlank, count)
            }

            // Paragraph motions
            (_, KeyCode::Char('}')) => self.motion_or_operator(Motion::ParagraphForward, count),
            (_, KeyCode::Char('{')) => self.motion_or_operator(Motion::ParagraphBackward, count),

            // Sentence motions
            (_, KeyCode::Char(')')) => self.motion_or_operator(Motion::SentenceForward, count),
            (_, KeyCode::Char('(')) => self.motion_or_operator(Motion::SentenceBackward, count),

            // Bracket matching
            (_, KeyCode::Char('%')) => self.motion_or_operator(Motion::MatchingBracket, count),

            // Find char motions (f, F, t, T)
            (KeyModifiers::NONE, KeyCode::Char('f')) => {
                self.pending_find_char = Some(FindCharType::Forward);
                KeyAction::Pending
            }
            (KeyModifiers::SHIFT, KeyCode::Char('F')) => {
                self.pending_find_char = Some(FindCharType::Backward);
                KeyAction::Pending
            }
            (KeyModifiers::NONE, KeyCode::Char('t')) => {
                self.pending_find_char = Some(FindCharType::TillForward);
                KeyAction::Pending
            }
            (KeyModifiers::SHIFT, KeyCode::Char('T')) => {
                self.pending_find_char = Some(FindCharType::TillBackward);
                KeyAction::Pending
            }

            // Repeat find char (; and ,)
            (_, KeyCode::Char(';')) => {
                if let Some((find_type, target)) = self.last_find_char {
                    let motion = self.repeat_find_motion(find_type, target);
                    self.motion_or_operator(motion, count)
                } else {
                    self.reset();
                    KeyAction::Unknown
                }
            }
            (_, KeyCode::Char(',')) => {
                if let Some((find_type, target)) = self.last_find_char {
                    // Reverse the direction
                    let reversed = match find_type {
                        FindCharType::Forward => FindCharType::Backward,
                        FindCharType::Backward => FindCharType::Forward,
                        FindCharType::TillForward => FindCharType::TillBackward,
                        FindCharType::TillBackward => FindCharType::TillForward,
                    };
                    let motion = self.repeat_find_motion(reversed, target);
                    self.motion_or_operator(motion, count)
                } else {
                    self.reset();
                    KeyAction::Unknown
                }
            }

            // File motions
            (KeyModifiers::NONE, KeyCode::Char('g')) => {
                self.partial_key = Some('g');
                KeyAction::Pending
            }
            (KeyModifiers::SHIFT, KeyCode::Char('G')) => {
                let motion = self.line_count().map_or(Motion::FileEnd, Motion::GotoLine);
                self.motion_or_operator(motion, 1)
            }

            // Screen motions (H, M, L)
            (KeyModifiers::SHIFT, KeyCode::Char('H')) => {
                self.motion_or_operator(Motion::ScreenTop, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('M')) => {
                self.motion_or_operator(Motion::ScreenMiddle, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('L')) => {
                self.motion_or_operator(Motion::ScreenBottom, count)
            }

            // Page motions
            (KeyModifiers::CONTROL, KeyCode::Char('d')) => {
                self.page_motion_or_operator(Motion::HalfPageDown)
            }
            (KeyModifiers::CONTROL, KeyCode::Char('u')) => {
                self.page_motion_or_operator(Motion::HalfPageUp)
            }
            (KeyModifiers::CONTROL, KeyCode::Char('f'))
            | (KeyModifiers::NONE, KeyCode::PageDown) => {
                self.page_motion_or_operator(Motion::PageDown)
            }
            (KeyModifiers::CONTROL, KeyCode::Char('b')) | (KeyModifiers::NONE, KeyCode::PageUp) => {
                self.page_motion_or_operator(Motion::PageUp)
            }

            // <C-e>/<C-y> - scroll the view without moving the cursor
            (KeyModifiers::CONTROL, KeyCode::Char('e')) => {
                self.reset();
                KeyAction::ScrollLineDown(count)
            }
            (KeyModifiers::CONTROL, KeyCode::Char('y')) => {
                self.reset();
                KeyAction::ScrollLineUp(count)
            }

            // <C-a>/<C-x> - add to / subtract from the number under the cursor
            (KeyModifiers::CONTROL, KeyCode::Char('a')) => {
                self.reset();
                KeyAction::AddToNumber(count as i64)
            }
            (KeyModifiers::CONTROL, KeyCode::Char('x')) => {
                self.reset();
                KeyAction::AddToNumber(-(count as i64))
            }

            // <C-z> - suspend like :stop. A pending operator or count is
            // dropped first, as Vim's nv_suspend does; r, f, and the other
            // keys waiting for a character take it before it gets here.
            (KeyModifiers::CONTROL, KeyCode::Char('z')) => {
                self.reset();
                KeyAction::Suspend
            }

            // <C-g> - show file info; the count is ignored
            (KeyModifiers::CONTROL, KeyCode::Char('g')) => {
                self.reset();
                KeyAction::ShowFileInfo
            }

            // Insert mode entry (or text object modifier if operator pending)
            (KeyModifiers::NONE, KeyCode::Char('i')) => {
                if self.pending_operator.is_some() {
                    // 'i' after operator means "inner" text object
                    self.pending_text_object = Some(TextObjectModifier::Inner);
                    KeyAction::Pending
                } else {
                    self.reset();
                    KeyAction::EnterInsert(InsertPosition::AtCursor, count)
                }
            }
            (KeyModifiers::SHIFT, KeyCode::Char('I')) => {
                self.reset();
                KeyAction::EnterInsert(InsertPosition::LineStart, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('a')) => {
                if self.pending_operator.is_some() {
                    // 'a' after operator means "around" text object
                    self.pending_text_object = Some(TextObjectModifier::Around);
                    KeyAction::Pending
                } else {
                    self.reset();
                    KeyAction::EnterInsert(InsertPosition::AfterCursor, count)
                }
            }
            (KeyModifiers::SHIFT, KeyCode::Char('A')) => {
                self.reset();
                KeyAction::EnterInsert(InsertPosition::LineEnd, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('o')) => {
                self.reset();
                KeyAction::EnterInsert(InsertPosition::NewLineBelow, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('O')) => {
                self.reset();
                KeyAction::EnterInsert(InsertPosition::NewLineAbove, count)
            }

            // Simple operations
            (KeyModifiers::NONE, KeyCode::Char('x')) | (KeyModifiers::NONE, KeyCode::Delete) => {
                self.reset();
                KeyAction::DeleteChar(count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('X')) => {
                self.reset();
                KeyAction::DeleteCharBefore(count)
            }
            (KeyModifiers::NONE, KeyCode::Char('s')) => {
                self.reset();
                KeyAction::SubstituteChars(count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('S')) => {
                self.reset();
                KeyAction::OperatorLine(Operator::Change, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('r')) => {
                // r - replace character (wait for replacement char)
                self.pending_replace = true;
                KeyAction::Pending
            }
            (KeyModifiers::SHIFT, KeyCode::Char('R'))
            | (KeyModifiers::NONE, KeyCode::Char('R')) => {
                // R - enter replace mode
                self.reset();
                KeyAction::EnterReplace(count)
            }
            // J, ~ and & are not motions, so they cancel a pending operator.
            (_, KeyCode::Char('J' | '~' | '&')) if self.pending_operator.is_some() => {
                self.reset();
                KeyAction::Unknown
            }
            (KeyModifiers::SHIFT, KeyCode::Char('J')) => {
                // J - join lines
                self.reset();
                KeyAction::JoinLines(count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('K')) => {
                // K - show hover documentation (LSP)
                self.reset();
                KeyAction::Hover
            }
            (KeyModifiers::NONE, KeyCode::Char('.')) => {
                // . - repeat last change (count captured before reset clears it)
                let typed_count = self.count;
                self.reset();
                KeyAction::RepeatLastChange(typed_count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('~'))
            | (KeyModifiers::NONE, KeyCode::Char('~')) => {
                self.reset();
                KeyAction::ToggleCaseChars(count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('&'))
            | (KeyModifiers::NONE, KeyCode::Char('&')) => {
                self.reset();
                KeyAction::RepeatSubstitute(count)
            }
            (KeyModifiers::NONE, KeyCode::Char('z')) => {
                // z prefix for scroll commands (zz, zt, zb)
                self.partial_key = Some('z');
                KeyAction::Pending
            }
            (KeyModifiers::SHIFT, KeyCode::Char('Z')) => {
                self.partial_key = Some('Z');
                KeyAction::Pending
            }
            (KeyModifiers::NONE, KeyCode::Char(']')) => {
                // ] prefix for forward navigation (]d = next diagnostic)
                self.partial_key = Some(']');
                KeyAction::Pending
            }
            (KeyModifiers::NONE, KeyCode::Char('[')) => {
                // [ prefix for backward navigation ([d = prev diagnostic)
                self.partial_key = Some('[');
                KeyAction::Pending
            }
            (KeyModifiers::NONE, KeyCode::Char('p')) => {
                self.reset();
                KeyAction::PasteAfter(count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('P')) => {
                self.reset();
                KeyAction::PasteBefore(count)
            }

            // D = d$ (delete to end of line)
            (KeyModifiers::SHIFT, KeyCode::Char('D')) => {
                self.reset();
                KeyAction::OperatorMotion(Operator::Delete, Motion::LineEnd, count)
            }
            // C = c$ (change to end of line)
            (KeyModifiers::SHIFT, KeyCode::Char('C')) => {
                self.reset();
                KeyAction::OperatorMotion(Operator::Change, Motion::LineEnd, count)
            }
            // Neovim defaults Y to y$ (characterwise yank through line end).
            (KeyModifiers::SHIFT, KeyCode::Char('Y')) => {
                self.reset();
                KeyAction::OperatorMotion(Operator::Yank, Motion::LineEnd, count)
            }

            // Undo/Redo
            (KeyModifiers::NONE, KeyCode::Char('u')) => {
                self.reset();
                KeyAction::Undo
            }
            (KeyModifiers::CONTROL, KeyCode::Char('r')) => {
                self.reset();
                KeyAction::Redo
            }

            // Command mode
            (_, KeyCode::Char(':')) => {
                self.reset();
                KeyAction::EnterCommand
            }

            // Search
            (_, KeyCode::Char('/')) => {
                self.reset();
                KeyAction::EnterSearchForward
            }
            (_, KeyCode::Char('?')) => {
                self.reset();
                KeyAction::EnterSearchBackward
            }
            (KeyModifiers::NONE, KeyCode::Char('n')) => {
                let count = self.effective_count();
                self.reset();
                KeyAction::SearchNext(count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('N')) => {
                let count = self.effective_count();
                self.reset();
                KeyAction::SearchPrev(count)
            }
            // Star search (* and #)
            (_, KeyCode::Char('*')) => {
                self.reset();
                KeyAction::SearchWordForward
            }
            (_, KeyCode::Char('#')) => {
                self.reset();
                KeyAction::SearchWordBackward
            }

            // Visual mode
            (KeyModifiers::NONE, KeyCode::Char('v')) => {
                self.reset();
                KeyAction::EnterVisual
            }
            (KeyModifiers::SHIFT, KeyCode::Char('V')) => {
                self.reset();
                KeyAction::EnterVisualLine
            }
            (KeyModifiers::CONTROL, KeyCode::Char('v')) => {
                self.reset();
                KeyAction::EnterVisualBlock
            }

            // Save (temporary)
            (KeyModifiers::CONTROL, KeyCode::Char('s')) => {
                self.reset();
                KeyAction::Save
            }

            // Window/pane commands (Ctrl-w prefix)
            (KeyModifiers::CONTROL, KeyCode::Char('w')) => {
                self.pending_window_cmd = true;
                KeyAction::Pending
            }

            // Direct pane navigation (Ctrl+h/j/k/l) - alternative to Ctrl-w h/j/k/l
            (KeyModifiers::CONTROL, KeyCode::Char('h')) => {
                self.reset();
                KeyAction::WindowLeft
            }
            (KeyModifiers::CONTROL, KeyCode::Char('j')) => {
                self.reset();
                KeyAction::WindowDown
            }
            (KeyModifiers::CONTROL, KeyCode::Char('k')) => {
                self.reset();
                KeyAction::WindowUp
            }
            (KeyModifiers::CONTROL, KeyCode::Char('l')) => {
                self.reset();
                KeyAction::WindowRight
            }

            // Jump list navigation (:h CTRL-O, :h CTRL-I)
            (KeyModifiers::CONTROL, KeyCode::Char('o')) => {
                let count = self.effective_count();
                self.reset();
                KeyAction::JumpBack(count)
            }
            (KeyModifiers::CONTROL, KeyCode::Char('i')) => {
                let count = self.effective_count();
                self.reset();
                KeyAction::JumpForward(count)
            }

            // Escape cancels pending operations
            (KeyModifiers::NONE, KeyCode::Esc) => {
                self.reset();
                KeyAction::Pending
            }

            _ => {
                self.reset();
                KeyAction::Unknown
            }
        }
    }

    /// Handle partial key sequences (like "gg", "zz")
    fn handle_partial_sequence(&mut self, partial: char, key: KeyEvent, count: usize) -> KeyAction {
        match (partial, key.modifiers, key.code) {
            // gg - go to start
            ('g', KeyModifiers::NONE, KeyCode::Char('g')) => {
                let motion = self
                    .line_count()
                    .map_or(Motion::FileStart, Motion::GotoLine);
                self.motion_or_operator(motion, 1)
            }
            // gd - go to definition (LSP)
            ('g', KeyModifiers::NONE, KeyCode::Char('d')) => {
                self.reset();
                KeyAction::GotoDefinition
            }
            // gD - go to declaration (LSP)
            ('g', KeyModifiers::SHIFT, KeyCode::Char('D')) => {
                self.reset();
                KeyAction::GotoDeclaration
            }
            // gI - go to implementation (LSP)
            ('g', KeyModifiers::SHIFT, KeyCode::Char('I')) => {
                self.reset();
                KeyAction::GotoImplementation
            }
            // gf - open file under cursor
            ('g', KeyModifiers::NONE, KeyCode::Char('f')) => {
                self.reset();
                KeyAction::GotoFile
            }
            // gx - open URL under cursor
            ('g', KeyModifiers::NONE, KeyCode::Char('x')) => {
                self.reset();
                KeyAction::OpenUrl
            }
            // gj - move down one display line
            ('g', KeyModifiers::NONE, KeyCode::Char('j')) => {
                let action = self.motion_or_operator(Motion::DisplayLineDown, count);
                self.reset();
                action
            }
            // gk - move up one display line
            ('g', KeyModifiers::NONE, KeyCode::Char('k')) => {
                let action = self.motion_or_operator(Motion::DisplayLineUp, count);
                self.reset();
                action
            }
            // g0 - move to start of current display line
            ('g', KeyModifiers::NONE, KeyCode::Char('0')) => {
                let action = self.motion_or_operator(Motion::DisplayLineStart, count);
                self.reset();
                action
            }
            // g$ - move to end of current display line
            ('g', KeyModifiers::NONE, KeyCode::Char('$')) => {
                let action = self.motion_or_operator(Motion::DisplayLineEnd, count);
                self.reset();
                action
            }
            // g^ - move to first non-blank of current display line
            // g* / g# - word search without the word boundaries
            ('g', _, KeyCode::Char('*')) => {
                self.reset();
                KeyAction::SearchWordForwardAnywhere
            }
            ('g', _, KeyCode::Char('#')) => {
                self.reset();
                KeyAction::SearchWordBackwardAnywhere
            }
            ('g', KeyModifiers::NONE, KeyCode::Char('^')) => {
                let action = self.motion_or_operator(Motion::DisplayLineFirstNonBlank, count);
                self.reset();
                action
            }
            // gm - move to middle of the screen line
            ('g', KeyModifiers::NONE, KeyCode::Char('m')) => {
                let action = self.motion_or_operator(Motion::DisplayLineMiddle, count);
                self.reset();
                action
            }
            // go - go to [count] byte of the buffer
            ('g', KeyModifiers::NONE, KeyCode::Char('o')) => {
                let action = self.motion_or_operator(Motion::GoToByte, count);
                self.reset();
                action
            }
            // gn - search forward and select match
            ('g', KeyModifiers::NONE, KeyCode::Char('n')) => {
                self.reset();
                KeyAction::SearchSelectNext(count)
            }
            // gN - search backward and select match
            ('g', KeyModifiers::SHIFT, KeyCode::Char('N')) => {
                self.reset();
                KeyAction::SearchSelectPrev(count)
            }
            // gp - paste after and leave cursor after pasted text
            ('g', KeyModifiers::NONE, KeyCode::Char('p')) => {
                self.reset();
                KeyAction::PasteAfterMove(count)
            }
            // gP - paste before and leave cursor after pasted text
            ('g', KeyModifiers::SHIFT, KeyCode::Char('P')) => {
                self.reset();
                KeyAction::PasteBeforeMove(count)
            }
            // gr - find references (LSP)
            ('g', KeyModifiers::NONE, KeyCode::Char('r')) => {
                self.reset();
                KeyAction::FindReferences
            }
            // g<C-g> - show the cursor position in words and bytes
            ('g', KeyModifiers::CONTROL, KeyCode::Char('g')) => {
                self.reset();
                KeyAction::ShowCursorPositionInfo
            }
            // gl - show line diagnostic floating popup
            ('g', KeyModifiers::NONE, KeyCode::Char('l')) => {
                self.reset();
                KeyAction::ShowDiagnosticFloat
            }
            // gc - comment toggle (waits for motion or 'c' for line)
            ('g', KeyModifiers::NONE, KeyCode::Char('c')) => {
                self.pending_comment = true;
                KeyAction::Pending
            }
            // gu - lowercase (waits for motion)
            ('g', KeyModifiers::NONE, KeyCode::Char('u')) => {
                self.pending_case_operator = Some(CaseOperator::Lowercase);
                KeyAction::Pending
            }
            // gU - uppercase (waits for motion)
            ('g', KeyModifiers::SHIFT, KeyCode::Char('U')) => {
                self.pending_case_operator = Some(CaseOperator::Uppercase);
                KeyAction::Pending
            }
            // g~ - toggle case (waits for motion)
            ('g', KeyModifiers::SHIFT, KeyCode::Char('~'))
            | ('g', KeyModifiers::NONE, KeyCode::Char('~')) => {
                self.pending_case_operator = Some(CaseOperator::ToggleCase);
                KeyAction::Pending
            }
            // gv - reselect last visual selection
            ('g', KeyModifiers::NONE, KeyCode::Char('v')) => {
                self.reset();
                KeyAction::ReselectVisual
            }
            // gi - go to last insert position and enter insert mode
            ('g', KeyModifiers::NONE, KeyCode::Char('i')) => {
                self.reset();
                KeyAction::GotoLastInsert
            }
            // ge - move to end of previous word
            ('g', KeyModifiers::NONE, KeyCode::Char('e')) => {
                let action = self.motion_or_operator(Motion::WordEndBackward, count);
                self.reset();
                action
            }
            // gE - move to end of previous WORD
            ('g', KeyModifiers::SHIFT, KeyCode::Char('E')) => {
                let action = self.motion_or_operator(Motion::BigWordEndBackward, count);
                self.reset();
                action
            }
            // g_ - move to last non-blank character of the line
            ('g', KeyModifiers::NONE, KeyCode::Char('_'))
            | ('g', KeyModifiers::SHIFT, KeyCode::Char('_')) => {
                let action = self.motion_or_operator(Motion::LastNonBlank, count);
                self.reset();
                action
            }
            // gM - move to middle of the line's text
            ('g', KeyModifiers::SHIFT, KeyCode::Char('M')) => {
                let action = self.motion_or_operator(Motion::MiddleOfLine, count);
                self.reset();
                action
            }
            // gJ and g& are not motions either.
            ('g', _, KeyCode::Char('J' | '&')) if self.pending_operator.is_some() => {
                self.reset();
                KeyAction::Unknown
            }
            // gJ - join lines without space
            ('g', KeyModifiers::SHIFT, KeyCode::Char('J')) => {
                self.reset();
                KeyAction::JoinLinesNoSpace(count)
            }
            ('g', KeyModifiers::SHIFT, KeyCode::Char('&'))
            | ('g', KeyModifiers::NONE, KeyCode::Char('&')) => {
                self.reset();
                KeyAction::RepeatSubstituteAll
            }
            // g; - go to older change position
            ('g', KeyModifiers::NONE, KeyCode::Char(';')) => {
                self.reset();
                KeyAction::ChangeListOlder
            }
            // g, - go to newer change position
            ('g', KeyModifiers::NONE, KeyCode::Char(',')) => {
                self.reset();
                KeyAction::ChangeListNewer
            }
            // zz / zt / zb keep the column; z. / z<CR> / z- also go to the
            // first non-blank. A count typed before z first jumps to that
            // line (nvim nv_zet), so "5zt" puts line 5 at the top.
            ('z', KeyModifiers::NONE, KeyCode::Char('z')) => {
                let line = self.count;
                self.reset();
                KeyAction::ScrollCenter(line, false)
            }
            ('z', KeyModifiers::NONE, KeyCode::Char('.')) => {
                let line = self.count;
                self.reset();
                KeyAction::ScrollCenter(line, true)
            }
            ('z', KeyModifiers::NONE, KeyCode::Char('t')) => {
                let line = self.count;
                self.reset();
                KeyAction::ScrollTop(line, false)
            }
            ('z', KeyModifiers::NONE, KeyCode::Enter) => {
                let line = self.count;
                self.reset();
                KeyAction::ScrollTop(line, true)
            }
            ('z', KeyModifiers::NONE, KeyCode::Char('b')) => {
                let line = self.count;
                self.reset();
                KeyAction::ScrollBottom(line, false)
            }
            ('z', KeyModifiers::NONE, KeyCode::Char('-')) => {
                let line = self.count;
                self.reset();
                KeyAction::ScrollBottom(line, true)
            }
            // Horizontal view scrolling; the editor ignores it with 'wrap' on.
            ('z', KeyModifiers::NONE, KeyCode::Char('h')) => {
                self.reset();
                KeyAction::ScrollColumns(-(count as isize))
            }
            ('z', KeyModifiers::NONE, KeyCode::Char('l')) => {
                self.reset();
                KeyAction::ScrollColumns(count as isize)
            }
            ('z', KeyModifiers::SHIFT, KeyCode::Char('H')) => {
                self.reset();
                KeyAction::ScrollHalfScreenColumns(-(count as isize))
            }
            ('z', KeyModifiers::SHIFT, KeyCode::Char('L')) => {
                self.reset();
                KeyAction::ScrollHalfScreenColumns(count as isize)
            }
            ('z', KeyModifiers::NONE, KeyCode::Char('s')) => {
                self.reset();
                KeyAction::ScrollCursorToScreenStart
            }
            ('z', KeyModifiers::NONE, KeyCode::Char('e')) => {
                self.reset();
                KeyAction::ScrollCursorToScreenEnd
            }
            // ZZ - write if modified and quit
            ('Z', KeyModifiers::SHIFT, KeyCode::Char('Z')) => {
                self.reset();
                KeyAction::WriteQuitIfModified
            }
            // ZQ - quit without saving
            ('Z', KeyModifiers::SHIFT, KeyCode::Char('Q')) => {
                self.reset();
                KeyAction::ForceQuit
            }
            // ]d - go to next diagnostic
            (']', KeyModifiers::NONE, KeyCode::Char('d')) => {
                self.reset();
                KeyAction::NextDiagnostic
            }
            // [d - go to previous diagnostic
            // Neovim defaults: [<Space> / ]<Space> blank lines, [b / ]b buffers
            ('[', _, KeyCode::Char(' ')) => {
                self.reset();
                KeyAction::BlankLinesAbove(count)
            }
            (']', _, KeyCode::Char(' ')) => {
                self.reset();
                KeyAction::BlankLinesBelow(count)
            }
            ('[', KeyModifiers::NONE, KeyCode::Char('b')) => {
                self.reset();
                KeyAction::BufferPrev(count)
            }
            (']', KeyModifiers::NONE, KeyCode::Char('b')) => {
                self.reset();
                KeyAction::BufferNext(count)
            }
            ('[', KeyModifiers::SHIFT, KeyCode::Char('B')) => {
                let explicit_count = self.count;
                self.reset();
                KeyAction::BufferFirst(explicit_count)
            }
            (']', KeyModifiers::SHIFT, KeyCode::Char('B')) => {
                let explicit_count = self.count;
                self.reset();
                KeyAction::BufferLast(explicit_count)
            }
            // Paste with the indent adjusted to the current line. Only "]p"
            // pastes below; [p, [P and ]P all paste above (nvim nv_put_opt).
            (']', KeyModifiers::NONE, KeyCode::Char('p')) => {
                self.reset();
                KeyAction::PasteAfterAdjustIndent(count)
            }
            ('[', KeyModifiers::NONE, KeyCode::Char('p'))
            | ('[', KeyModifiers::SHIFT, KeyCode::Char('P'))
            | (']', KeyModifiers::SHIFT, KeyCode::Char('P')) => {
                self.reset();
                KeyAction::PasteBeforeAdjustIndent(count)
            }
            ('[', KeyModifiers::NONE, KeyCode::Char('d')) => {
                self.reset();
                KeyAction::PrevDiagnostic
            }
            // Neovim defaults: [D / ]D go to the first / last diagnostic
            ('[', KeyModifiers::SHIFT, KeyCode::Char('D')) => {
                self.reset();
                KeyAction::FirstDiagnostic
            }
            (']', KeyModifiers::SHIFT, KeyCode::Char('D')) => {
                self.reset();
                KeyAction::LastDiagnostic
            }
            // ]] - go to next section start
            (']', KeyModifiers::NONE, KeyCode::Char(']')) => {
                let action = self.motion_or_operator(Motion::SectionForward, count);
                self.reset();
                action
            }
            // [[ - go to previous section start
            ('[', KeyModifiers::NONE, KeyCode::Char('[')) => {
                let action = self.motion_or_operator(Motion::SectionBackward, count);
                self.reset();
                action
            }
            // ][ - go to next section end
            (']', KeyModifiers::NONE, KeyCode::Char('[')) => {
                let action = self.motion_or_operator(Motion::SectionEndForward, count);
                self.reset();
                action
            }
            // [] - go to previous section end
            ('[', KeyModifiers::NONE, KeyCode::Char(']')) => {
                let action = self.motion_or_operator(Motion::SectionEndBackward, count);
                self.reset();
                action
            }
            // [{ - go to previous unmatched { (modifier is `_`: shifted char)
            ('[', _, KeyCode::Char('{')) => {
                let action = self.motion_or_operator(Motion::UnmatchedOpenBrace, count);
                self.reset();
                action
            }
            // ]} - go to next unmatched }
            (']', _, KeyCode::Char('}')) => {
                let action = self.motion_or_operator(Motion::UnmatchedCloseBrace, count);
                self.reset();
                action
            }
            // [( - go to previous unmatched (
            ('[', _, KeyCode::Char('(')) => {
                let action = self.motion_or_operator(Motion::UnmatchedOpenParen, count);
                self.reset();
                action
            }
            // ]) - go to next unmatched )
            (']', _, KeyCode::Char(')')) => {
                let action = self.motion_or_operator(Motion::UnmatchedCloseParen, count);
                self.reset();
                action
            }
            // ]m - go to next method/function start (tree-sitter)
            (']', KeyModifiers::NONE, KeyCode::Char('m')) => {
                let action = self.motion_or_operator(
                    Motion::Method(crate::method_motion::MethodBoundary::NextStart),
                    count,
                );
                self.reset();
                action
            }
            // [m - go to previous method/function start
            ('[', KeyModifiers::NONE, KeyCode::Char('m')) => {
                let action = self.motion_or_operator(
                    Motion::Method(crate::method_motion::MethodBoundary::PrevStart),
                    count,
                );
                self.reset();
                action
            }
            // ]M - go to next method/function end (modifier is `_`: shifted char)
            (']', _, KeyCode::Char('M')) => {
                let action = self.motion_or_operator(
                    Motion::Method(crate::method_motion::MethodBoundary::NextEnd),
                    count,
                );
                self.reset();
                action
            }
            // [M - go to previous method/function end
            ('[', _, KeyCode::Char('M')) => {
                let action = self.motion_or_operator(
                    Motion::Method(crate::method_motion::MethodBoundary::PrevEnd),
                    count,
                );
                self.reset();
                action
            }
            // ]h - go to next harpoon file
            (']', KeyModifiers::NONE, KeyCode::Char('h')) => {
                self.reset();
                KeyAction::HarpoonNext
            }
            // [h - go to previous harpoon file
            ('[', KeyModifiers::NONE, KeyCode::Char('h')) => {
                self.reset();
                KeyAction::HarpoonPrev
            }
            // Other prefixed commands can be added here
            _ => {
                self.reset();
                KeyAction::Unknown
            }
        }
    }

    /// Return a motion action, or operator+motion if operator is pending
    fn motion_or_operator(&mut self, motion: Motion, count: usize) -> KeyAction {
        let action = if let Some(op) = self.pending_operator.take() {
            // Use combined count for operator+motion (e.g., 2d3w = 6 words)
            KeyAction::OperatorMotion(op, motion, self.combined_count())
        } else if let Some(case_op) = self.pending_case_operator {
            KeyAction::CaseMotion(case_op, motion, count)
        } else if self.pending_comment {
            KeyAction::ToggleCommentMotion(motion, count)
        } else {
            KeyAction::Motion(motion, count)
        };
        self.reset();
        action
    }

    fn page_motion_or_operator(&mut self, motion: Motion) -> KeyAction {
        if self.pending_operator.is_some() {
            return self.motion_or_operator(motion, self.effective_count());
        }

        let explicit_count = self.count;
        self.reset();
        KeyAction::PageMotion(motion, explicit_count)
    }

    /// Handle text object type key after i/a modifier
    fn handle_text_object_type(
        &mut self,
        modifier: TextObjectModifier,
        key: KeyEvent,
    ) -> KeyAction {
        let object_type = match (key.modifiers, key.code) {
            // Ctrl+[ is Escape, not a bracket
            _ if printable_char(key).is_none() => None,
            // Word objects
            (KeyModifiers::NONE, KeyCode::Char('w')) => Some(TextObjectType::Word),
            (KeyModifiers::SHIFT, KeyCode::Char('W')) => Some(TextObjectType::BigWord),
            // Quote objects
            (_, KeyCode::Char('"')) => Some(TextObjectType::DoubleQuote),
            (_, KeyCode::Char('\'')) => Some(TextObjectType::SingleQuote),
            (_, KeyCode::Char('`')) => Some(TextObjectType::BackTick),
            // Bracket objects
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

            if let Some(op) = self.pending_operator.take() {
                let count = self.combined_count();
                self.reset();
                KeyAction::OperatorTextObject(op, text_object, count)
            } else if let Some(case_op) = self.pending_case_operator.take() {
                self.reset();
                KeyAction::CaseTextObject(case_op, text_object)
            } else {
                // In visual mode, just select the text object
                self.reset();
                KeyAction::SelectTextObject(text_object)
            }
        } else {
            self.reset();
            KeyAction::Unknown
        }
    }

    /// The surround character a key names (b is an alias for ( and B for {)
    fn surround_char(key: KeyEvent) -> Option<char> {
        match printable_char(key)? {
            'b' => Some('('),
            'B' => Some('{'),
            'r' => Some('['),
            'a' => Some('<'),
            c => Some(c),
        }
    }

    /// Convert key code to text object type for surround add
    fn char_to_text_object_type(code: KeyCode) -> Option<TextObjectType> {
        match code {
            KeyCode::Char('w') => Some(TextObjectType::Word),
            KeyCode::Char('W') => Some(TextObjectType::BigWord),
            KeyCode::Char('"') => Some(TextObjectType::DoubleQuote),
            KeyCode::Char('\'') => Some(TextObjectType::SingleQuote),
            KeyCode::Char('`') => Some(TextObjectType::BackTick),
            KeyCode::Char('(') | KeyCode::Char(')') | KeyCode::Char('b') => {
                Some(TextObjectType::Paren)
            }
            KeyCode::Char('{') | KeyCode::Char('}') | KeyCode::Char('B') => {
                Some(TextObjectType::Brace)
            }
            KeyCode::Char('[') | KeyCode::Char(']') | KeyCode::Char('r') => {
                Some(TextObjectType::Bracket)
            }
            KeyCode::Char('<') | KeyCode::Char('>') | KeyCode::Char('a') => {
                Some(TextObjectType::AngleBracket)
            }
            KeyCode::Char('p') => Some(TextObjectType::Paragraph),
            KeyCode::Char('s') => Some(TextObjectType::Sentence),
            KeyCode::Char('t') => Some(TextObjectType::Tag),
            _ => None,
        }
    }

    fn key_to_surround_motion(&self, key: KeyEvent) -> Option<(Motion, usize)> {
        let count = self.effective_count();
        let motion = match (key.modifiers, key.code) {
            (KeyModifiers::NONE, KeyCode::Char('h')) | (_, KeyCode::Left) => Motion::Left,
            (KeyModifiers::NONE, KeyCode::Char('j')) | (_, KeyCode::Down) => Motion::Down,
            (KeyModifiers::NONE, KeyCode::Char('k')) | (_, KeyCode::Up) => Motion::Up,
            (KeyModifiers::NONE, KeyCode::Char('l')) | (_, KeyCode::Right) => Motion::Right,
            (KeyModifiers::NONE, KeyCode::Char('b')) => Motion::WordBackward,
            (KeyModifiers::SHIFT, KeyCode::Char('B')) => Motion::BigWordBackward,
            (KeyModifiers::NONE, KeyCode::Char('e')) => Motion::WordEnd,
            (KeyModifiers::SHIFT, KeyCode::Char('E')) => Motion::BigWordEnd,
            (KeyModifiers::NONE, KeyCode::Char('0')) => Motion::LineStart,
            (_, KeyCode::Char('^')) => Motion::FirstNonBlank,
            (_, KeyCode::Char('_')) => Motion::LinewiseFirstNonBlank,
            (_, KeyCode::Char('$')) => Motion::LineEnd,
            (_, KeyCode::Char('+')) | (KeyModifiers::NONE, KeyCode::Enter) => {
                Motion::NextLineFirstNonBlank
            }
            (_, KeyCode::Char('-')) => Motion::PrevLineFirstNonBlank,
            (_, KeyCode::Char('}')) => Motion::ParagraphForward,
            (_, KeyCode::Char('{')) => Motion::ParagraphBackward,
            (_, KeyCode::Char(')')) => Motion::SentenceForward,
            (_, KeyCode::Char('(')) => Motion::SentenceBackward,
            (_, KeyCode::Char('%')) => Motion::MatchingBracket,
            (KeyModifiers::SHIFT, KeyCode::Char('G')) => {
                if self.count.is_some() {
                    return Some((Motion::GotoLine(count), 1));
                }
                Motion::FileEnd
            }
            _ => return None,
        };

        Some((motion, count))
    }

    /// Handle the target character after f/F/t/T
    fn handle_find_char_target(
        &mut self,
        find_type: FindCharType,
        key: KeyEvent,
        count: usize,
    ) -> KeyAction {
        // Only accept keys that stand for a character
        if let Some(target) = argument_char(key) {
            // Store for repeat with ; and ,
            self.last_find_char = Some((find_type, target));

            let motion = self.find_type_to_motion(find_type, target);
            self.motion_or_operator(motion, count)
        } else {
            // Escape or other key cancels
            self.reset();
            KeyAction::Unknown
        }
    }

    /// Convert FindCharType + target char to a Motion
    fn find_type_to_motion(&self, find_type: FindCharType, target: char) -> Motion {
        match find_type {
            FindCharType::Forward => Motion::FindChar(target),
            FindCharType::Backward => Motion::FindCharBack(target),
            FindCharType::TillForward => Motion::TillChar(target),
            FindCharType::TillBackward => Motion::TillCharBack(target),
        }
    }

    /// Like `find_type_to_motion`, for ; and ,
    fn repeat_find_motion(&self, find_type: FindCharType, target: char) -> Motion {
        match find_type {
            FindCharType::TillForward => Motion::RepeatTillChar(target),
            FindCharType::TillBackward => Motion::RepeatTillCharBack(target),
            _ => self.find_type_to_motion(find_type, target),
        }
    }

    /// Handle window command after Ctrl-w
    fn handle_window_command(&mut self, key: KeyEvent) -> KeyAction {
        self.reset();
        match (key.modifiers, key.code) {
            // Navigation
            (KeyModifiers::NONE, KeyCode::Char('h')) | (_, KeyCode::Left) => KeyAction::WindowLeft,
            (KeyModifiers::NONE, KeyCode::Char('j')) | (_, KeyCode::Down) => KeyAction::WindowDown,
            (KeyModifiers::NONE, KeyCode::Char('k')) | (_, KeyCode::Up) => KeyAction::WindowUp,
            (KeyModifiers::NONE, KeyCode::Char('l')) | (_, KeyCode::Right) => {
                KeyAction::WindowRight
            }
            // Cycle through windows
            (KeyModifiers::NONE, KeyCode::Char('w')) => KeyAction::WindowNext,
            (KeyModifiers::SHIFT, KeyCode::Char('W' | 'w'))
            | (KeyModifiers::NONE, KeyCode::Char('W')) => KeyAction::WindowPrev,
            (KeyModifiers::NONE, KeyCode::Char('p')) => KeyAction::WindowLastAccessed,
            (KeyModifiers::NONE, KeyCode::Char('t')) => KeyAction::WindowTopLeft,
            (KeyModifiers::NONE, KeyCode::Char('b')) => KeyAction::WindowBottomRight,
            // Splits
            (KeyModifiers::NONE, KeyCode::Char('v')) => KeyAction::WindowSplitVertical,
            (KeyModifiers::NONE, KeyCode::Char('s')) => KeyAction::WindowSplitHorizontal,
            (KeyModifiers::NONE, KeyCode::Char('n')) => KeyAction::WindowNew,
            // Close
            (KeyModifiers::NONE, KeyCode::Char('q')) => KeyAction::WindowClose,
            (KeyModifiers::NONE, KeyCode::Char('c')) => KeyAction::WindowCloseKeepLast,
            (KeyModifiers::NONE, KeyCode::Char('o')) => KeyAction::WindowCloseOthers,
            // Neovim default: CTRL-W d and CTRL-W CTRL-D show the diagnostics
            // under the cursor in a float, the same as `gl`
            (KeyModifiers::NONE | KeyModifiers::CONTROL, KeyCode::Char('d')) => {
                KeyAction::ShowDiagnosticFloat
            }
            // Equalize
            (KeyModifiers::NONE, KeyCode::Char('=')) => KeyAction::WindowEqualize,
            // Resize/maximize
            (_, KeyCode::Char('+')) => KeyAction::WindowIncreaseHeight,
            (_, KeyCode::Char('-')) => KeyAction::WindowDecreaseHeight,
            (_, KeyCode::Char('>')) => KeyAction::WindowIncreaseWidth,
            (_, KeyCode::Char('<')) => KeyAction::WindowDecreaseWidth,
            (_, KeyCode::Char('_')) => KeyAction::WindowMaximizeHeight,
            (_, KeyCode::Char('|')) => KeyAction::WindowMaximizeWidth,
            // Rotate
            (KeyModifiers::NONE, KeyCode::Char('r')) => KeyAction::WindowRotateDownRight,
            (KeyModifiers::SHIFT, KeyCode::Char('R' | 'r'))
            | (KeyModifiers::NONE, KeyCode::Char('R')) => KeyAction::WindowRotateUpLeft,
            // Exchange
            (KeyModifiers::NONE, KeyCode::Char('x')) => KeyAction::WindowExchangeNext,
            // Move current window to an edge
            (KeyModifiers::SHIFT, KeyCode::Char('H' | 'h'))
            | (KeyModifiers::NONE, KeyCode::Char('H')) => KeyAction::WindowMoveFarLeft,
            (KeyModifiers::SHIFT, KeyCode::Char('J' | 'j'))
            | (KeyModifiers::NONE, KeyCode::Char('J')) => KeyAction::WindowMoveBottom,
            (KeyModifiers::SHIFT, KeyCode::Char('K' | 'k'))
            | (KeyModifiers::NONE, KeyCode::Char('K')) => KeyAction::WindowMoveTop,
            (KeyModifiers::SHIFT, KeyCode::Char('L' | 'l'))
            | (KeyModifiers::NONE, KeyCode::Char('L')) => KeyAction::WindowMoveFarRight,
            // Escape cancels
            (_, KeyCode::Esc) => KeyAction::Pending,
            _ => KeyAction::Unknown,
        }
    }

    /// Handle motion after gc (comment toggle)
    fn handle_comment_motion(&mut self, key: KeyEvent, count: usize) -> KeyAction {
        match (key.modifiers, key.code) {
            // gcc - toggle comment on current line
            (KeyModifiers::NONE, KeyCode::Char('c')) => {
                self.reset();
                KeyAction::ToggleCommentLine
            }
            // Escape cancels
            (_, KeyCode::Esc) => {
                self.reset();
                KeyAction::Pending
            }
            // Line motions
            (KeyModifiers::NONE, KeyCode::Char('j')) | (_, KeyCode::Down) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::Down, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('k')) | (_, KeyCode::Up) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::Up, count)
            }
            // Word motions
            (KeyModifiers::NONE, KeyCode::Char('w')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::WordForward, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('W')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::BigWordForward, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('b')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::WordBackward, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('B')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::BigWordBackward, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('e')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::WordEnd, count)
            }
            // Line position motions
            (KeyModifiers::NONE, KeyCode::Char('0')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::LineStart, count)
            }
            (_, KeyCode::Char('$')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::LineEnd, count)
            }
            (_, KeyCode::Char('^')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::FirstNonBlank, count)
            }
            (_, KeyCode::Char('_')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::LinewiseFirstNonBlank, count)
            }
            (_, KeyCode::Char('+')) | (KeyModifiers::NONE, KeyCode::Enter) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::NextLineFirstNonBlank, count)
            }
            (_, KeyCode::Char('-')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::PrevLineFirstNonBlank, count)
            }
            // Paragraph motions
            (_, KeyCode::Char('}')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::ParagraphForward, count)
            }
            (_, KeyCode::Char('{')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::ParagraphBackward, count)
            }
            // Sentence motions
            (_, KeyCode::Char(')')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::SentenceForward, count)
            }
            (_, KeyCode::Char('(')) => {
                self.reset();
                KeyAction::ToggleCommentMotion(Motion::SentenceBackward, count)
            }
            // File motions
            (KeyModifiers::SHIFT, KeyCode::Char('G')) => {
                let motion = self.line_count().map_or(Motion::FileEnd, Motion::GotoLine);
                self.reset();
                KeyAction::ToggleCommentMotion(motion, 1)
            }
            // g-prefixed motions (gcgg, gcg_): the partial-key handler hands
            // the motion to motion_or_operator, which sees pending_comment.
            (KeyModifiers::NONE, KeyCode::Char('g')) => {
                self.partial_key = Some('g');
                KeyAction::Pending
            }
            // Text object support (gcip, gciw, etc.)
            (KeyModifiers::NONE, KeyCode::Char('i')) => {
                self.pending_text_object = Some(TextObjectModifier::Inner);
                KeyAction::Pending
            }
            (KeyModifiers::NONE, KeyCode::Char('a')) => {
                self.pending_text_object = Some(TextObjectModifier::Around);
                KeyAction::Pending
            }
            _ => {
                self.reset();
                KeyAction::Unknown
            }
        }
    }

    /// Handle motion after gu/gU/g~ (case transformation)
    fn handle_case_motion(
        &mut self,
        case_op: CaseOperator,
        key: KeyEvent,
        count: usize,
    ) -> KeyAction {
        match (key.modifiers, key.code) {
            // guu, gUU, g~~ - operate on current line
            (KeyModifiers::NONE, KeyCode::Char('u')) if case_op == CaseOperator::Lowercase => {
                self.reset();
                KeyAction::CaseLine(case_op, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('U')) if case_op == CaseOperator::Uppercase => {
                self.reset();
                KeyAction::CaseLine(case_op, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('~'))
            | (KeyModifiers::NONE, KeyCode::Char('~'))
                if case_op == CaseOperator::ToggleCase =>
            {
                self.reset();
                KeyAction::CaseLine(case_op, count)
            }
            // Escape cancels
            (_, KeyCode::Esc) => {
                self.reset();
                KeyAction::Pending
            }
            // Line motions
            (KeyModifiers::NONE, KeyCode::Char('j')) | (_, KeyCode::Down) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::Down, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('k')) | (_, KeyCode::Up) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::Up, count)
            }
            // Word motions
            (KeyModifiers::NONE, KeyCode::Char('w')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::WordForward, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('W')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::BigWordForward, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('b')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::WordBackward, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('B')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::BigWordBackward, count)
            }
            (KeyModifiers::NONE, KeyCode::Char('e')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::WordEnd, count)
            }
            (KeyModifiers::SHIFT, KeyCode::Char('E')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::BigWordEnd, count)
            }
            // Line position motions
            (KeyModifiers::NONE, KeyCode::Char('0')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::LineStart, count)
            }
            (_, KeyCode::Char('$')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::LineEnd, count)
            }
            (_, KeyCode::Char('^')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::FirstNonBlank, count)
            }
            (_, KeyCode::Char('_')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::LinewiseFirstNonBlank, count)
            }
            (_, KeyCode::Char('+')) | (KeyModifiers::NONE, KeyCode::Enter) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::NextLineFirstNonBlank, count)
            }
            (_, KeyCode::Char('-')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::PrevLineFirstNonBlank, count)
            }
            // Paragraph motions
            (_, KeyCode::Char('}')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::ParagraphForward, count)
            }
            (_, KeyCode::Char('{')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::ParagraphBackward, count)
            }
            // Sentence motions
            (_, KeyCode::Char(')')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::SentenceForward, count)
            }
            (_, KeyCode::Char('(')) => {
                self.reset();
                KeyAction::CaseMotion(case_op, Motion::SentenceBackward, count)
            }
            // File motions
            (KeyModifiers::SHIFT, KeyCode::Char('G')) => {
                let motion = self.line_count().map_or(Motion::FileEnd, Motion::GotoLine);
                self.reset();
                KeyAction::CaseMotion(case_op, motion, 1)
            }
            // g-prefixed motions (gUgg, gUg_): the partial-key handler hands
            // the motion to motion_or_operator, which sees the case operator.
            (KeyModifiers::NONE, KeyCode::Char('g')) => {
                self.partial_key = Some('g');
                KeyAction::Pending
            }
            // Text object support (guiw, gUaw, etc.)
            (KeyModifiers::NONE, KeyCode::Char('i')) => {
                self.pending_text_object = Some(TextObjectModifier::Inner);
                KeyAction::Pending
            }
            (KeyModifiers::NONE, KeyCode::Char('a')) => {
                self.pending_text_object = Some(TextObjectModifier::Around);
                KeyAction::Pending
            }
            _ => {
                self.reset();
                KeyAction::Unknown
            }
        }
    }
}

/// The character a key gives to a command that takes one, such as `r` or `f`.
/// A Ctrl key is its control character, as in Vim: `r<C-z>` writes `^Z`, and
/// no register, mark or macro has such a name.
pub(crate) fn argument_char(key: KeyEvent) -> Option<char> {
    let KeyCode::Char(c) = key.code else {
        return None;
    };
    // Ctrl+Alt is how some terminals send AltGr, which types its character.
    if !key.modifiers.contains(KeyModifiers::CONTROL) || key.modifiers.contains(KeyModifiers::ALT) {
        return Some(c);
    }
    match control_literal_char(c) {
        // <C-[> is Escape, and <C-k> starts a digraph, which Nevi only has on
        // the command line.
        Some('\x1b' | '\x0b') => None,
        // No control character: Ctrl+Space types a space, Ctrl+? a `?`.
        Some('\0' | '\x7f') | None => Some(c),
        control => control,
    }
}

/// Like `argument_char`, for commands that have no use for a control
/// character, such as `ds` and `di`.
pub(crate) fn printable_char(key: KeyEvent) -> Option<char> {
    argument_char(key).filter(|c| !c.is_control())
}

/// The control character Ctrl makes of `ch`, such as `^Z` for `z`.
pub(crate) fn control_literal_char(ch: char) -> Option<char> {
    let byte = if ch.is_ascii_alphabetic() {
        ch.to_ascii_uppercase() as u8
    } else if ch.is_ascii() {
        ch as u8
    } else {
        return None;
    };

    let code = match byte {
        b' ' | b'@' => 0x00,
        b'A'..=b'Z' => byte - b'@',
        b'[' => 0x1b,
        b'\\' => 0x1c,
        b']' => 0x1d,
        b'^' => 0x1e,
        b'_' => 0x1f,
        // Legacy terminals send Ctrl+], Ctrl+^ and Ctrl+_ as bytes 0x1d to
        // 0x1f, which crossterm reports as Ctrl+5 to Ctrl+7.
        b'5'..=b'7' => byte - b'5' + 0x1d,
        b'?' => 0x7f,
        _ => return None,
    };
    char::from_u32(code as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn shift(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn enter() -> KeyEvent {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }

    fn run(keys: &[KeyEvent]) -> KeyAction {
        let mut input = InputState::new();
        let mut action = KeyAction::Pending;
        for key in keys {
            action = input.process_normal_key(*key);
        }
        action
    }

    #[test]
    fn operator_before_a_non_motion_is_cancelled() {
        for keys in [
            vec![key('d'), shift('J')],
            vec![key('c'), shift('~')],
            vec![key('y'), shift('&')],
            vec![key('d'), key('g'), shift('J')],
            vec![key('d'), key('g'), shift('&')],
            vec![key('2'), key('d'), key('3'), shift('J')],
        ] {
            let mut input = InputState::new();
            let mut action = KeyAction::Pending;
            for k in &keys {
                action = input.process_normal_key(*k);
            }
            assert!(matches!(action, KeyAction::Unknown), "{keys:?}: {action:?}");
            assert!(!input.has_pending_sequence(), "{keys:?}");
            assert_eq!(input.count, None, "{keys:?}");
        }
    }

    fn assert_motion(keys: &[KeyEvent], expected_motion: Motion, expected_count: usize) {
        match run(keys) {
            KeyAction::Motion(motion, count) => {
                assert_eq!(motion, expected_motion);
                assert_eq!(count, expected_count);
            }
            other => panic!("expected motion, got {:?}", other),
        }
    }

    fn assert_page_motion(
        keys: &[KeyEvent],
        expected_motion: Motion,
        expected_count: Option<usize>,
    ) {
        match run(keys) {
            KeyAction::PageMotion(motion, count) => {
                assert_eq!(motion, expected_motion);
                assert_eq!(count, expected_count);
            }
            other => panic!("expected page motion, got {:?}", other),
        }
    }

    fn assert_operator_motion(
        keys: &[KeyEvent],
        expected_operator: Operator,
        expected_motion: Motion,
        expected_count: usize,
    ) {
        match run(keys) {
            KeyAction::OperatorMotion(operator, motion, count) => {
                assert_eq!(operator, expected_operator);
                assert_eq!(motion, expected_motion);
                assert_eq!(count, expected_count);
            }
            other => panic!("expected operator motion, got {:?}", other),
        }
    }

    fn assert_operator_line(keys: &[KeyEvent], expected_operator: Operator, expected_count: usize) {
        match run(keys) {
            KeyAction::OperatorLine(operator, count) => {
                assert_eq!(operator, expected_operator);
                assert_eq!(count, expected_count);
            }
            other => panic!("expected operator line, got {:?}", other),
        }
    }

    fn assert_insert(keys: &[KeyEvent], expected_position: InsertPosition, expected_count: usize) {
        match run(keys) {
            KeyAction::EnterInsert(position, count) => {
                assert!(
                    matches!(
                        (position, expected_position),
                        (InsertPosition::AtCursor, InsertPosition::AtCursor)
                            | (InsertPosition::AfterCursor, InsertPosition::AfterCursor)
                            | (InsertPosition::LineStart, InsertPosition::LineStart)
                            | (InsertPosition::LineEnd, InsertPosition::LineEnd)
                            | (InsertPosition::NewLineBelow, InsertPosition::NewLineBelow)
                            | (InsertPosition::NewLineAbove, InsertPosition::NewLineAbove)
                    ),
                    "expected insert position {:?}, got {:?}",
                    expected_position,
                    position
                );
                assert_eq!(count, expected_count);
            }
            other => panic!("expected insert action, got {:?}", other),
        }
    }

    fn assert_write_quit_if_modified(keys: &[KeyEvent]) {
        match run(keys) {
            KeyAction::WriteQuitIfModified => {}
            other => panic!("expected write quit action, got {:?}", other),
        }
    }

    fn assert_text_object(
        keys: &[KeyEvent],
        expected_operator: Operator,
        expected_modifier: TextObjectModifier,
        expected_object_type: TextObjectType,
    ) {
        match run(keys) {
            KeyAction::OperatorTextObject(operator, text_object, count) => {
                assert_eq!(operator, expected_operator);
                assert_eq!(text_object.modifier, expected_modifier);
                assert_eq!(text_object.object_type, expected_object_type);
                assert_eq!(count, 1);
            }
            other => panic!("expected text object action, got {:?}", other),
        }
    }

    fn assert_case_motion(
        keys: &[KeyEvent],
        expected_case: CaseOperator,
        expected_motion: Motion,
        expected_count: usize,
    ) {
        match run(keys) {
            KeyAction::CaseMotion(case, motion, count) => {
                assert_eq!(case, expected_case);
                assert_eq!(motion, expected_motion);
                assert_eq!(count, expected_count);
            }
            other => panic!("expected case motion, got {:?}", other),
        }
    }

    fn assert_case_line(keys: &[KeyEvent], expected_case: CaseOperator, expected_count: usize) {
        match run(keys) {
            KeyAction::CaseLine(case, count) => {
                assert_eq!(case, expected_case);
                assert_eq!(count, expected_count);
            }
            other => panic!("expected case line, got {:?}", other),
        }
    }

    #[test]
    fn documented_basic_word_line_file_and_screen_motions_map_to_actions() {
        assert_motion(&[key('h')], Motion::Left, 1);
        assert_motion(&[key('j')], Motion::Down, 1);
        assert_motion(&[key('k')], Motion::Up, 1);
        assert_motion(&[key('l')], Motion::Right, 1);
        assert_motion(&[key('3'), key('j')], Motion::Down, 3);
        assert_motion(&[key('g'), key('j')], Motion::DisplayLineDown, 1);
        assert_motion(&[key('g'), key('k')], Motion::DisplayLineUp, 1);
        assert_motion(&[key('3'), key('g'), key('j')], Motion::DisplayLineDown, 3);
        assert_motion(&[key('g'), key('0')], Motion::DisplayLineStart, 1);
        assert_motion(&[key('g'), key('$')], Motion::DisplayLineEnd, 1);
        assert_motion(&[key('g'), key('^')], Motion::DisplayLineFirstNonBlank, 1);

        assert_motion(&[key('w')], Motion::WordForward, 1);
        assert_motion(&[shift('W')], Motion::BigWordForward, 1);
        assert_motion(&[key('b')], Motion::WordBackward, 1);
        assert_motion(&[shift('B')], Motion::BigWordBackward, 1);
        assert_motion(&[key('e')], Motion::WordEnd, 1);
        assert_motion(&[shift('E')], Motion::BigWordEnd, 1);
        assert_motion(&[key('g'), key('e')], Motion::WordEndBackward, 1);
        assert_motion(&[key('g'), shift('E')], Motion::BigWordEndBackward, 1);

        assert_motion(&[key('0')], Motion::LineStart, 1);
        assert_motion(&[key('^')], Motion::FirstNonBlank, 1);
        assert_motion(&[key('$')], Motion::LineEnd, 1);
        assert_motion(&[key('g'), key('_')], Motion::LastNonBlank, 1);
        assert_motion(&[key('3'), key('g'), key('_')], Motion::LastNonBlank, 3);
        assert_motion(&[key('|')], Motion::ToColumn, 1);
        assert_motion(&[key('5'), key('|')], Motion::ToColumn, 5);
        assert_motion(&[key('g'), shift('M')], Motion::MiddleOfLine, 1);
        assert_motion(&[key('g'), key('m')], Motion::DisplayLineMiddle, 1);
        assert_motion(&[key('g'), key('o')], Motion::GoToByte, 1);
        assert_motion(
            &[key('4'), key('2'), key('g'), key('o')],
            Motion::GoToByte,
            42,
        );
        assert_motion(
            &[key('2'), key('0'), key('g'), shift('M')],
            Motion::MiddleOfLine,
            20,
        );
        assert_motion(&[key(']'), key(']')], Motion::SectionForward, 1);
        assert_motion(&[key('['), key('[')], Motion::SectionBackward, 1);
        assert_motion(&[key('2'), key(']'), key(']')], Motion::SectionForward, 2);
        assert_motion(&[key(']'), key('[')], Motion::SectionEndForward, 1);
        assert_motion(&[key('['), key(']')], Motion::SectionEndBackward, 1);
        assert_motion(
            &[key('2'), key(']'), key('[')],
            Motion::SectionEndForward,
            2,
        );
        // Shifted chars may arrive with or without the SHIFT modifier
        // depending on the terminal, so both must dispatch.
        assert_motion(&[key('['), key('{')], Motion::UnmatchedOpenBrace, 1);
        {
            use crate::method_motion::MethodBoundary;
            assert_motion(
                &[key(']'), key('m')],
                Motion::Method(MethodBoundary::NextStart),
                1,
            );
            assert_motion(
                &[key('['), key('m')],
                Motion::Method(MethodBoundary::PrevStart),
                1,
            );
            assert_motion(
                &[key(']'), shift('M')],
                Motion::Method(MethodBoundary::NextEnd),
                1,
            );
            assert_motion(
                &[key('['), shift('M')],
                Motion::Method(MethodBoundary::PrevEnd),
                1,
            );
            assert_motion(
                &[key('2'), key(']'), key('m')],
                Motion::Method(MethodBoundary::NextStart),
                2,
            );
        }

        assert_motion(&[key('['), shift('{')], Motion::UnmatchedOpenBrace, 1);
        assert_motion(&[key(']'), key('}')], Motion::UnmatchedCloseBrace, 1);
        assert_motion(&[key('['), key('(')], Motion::UnmatchedOpenParen, 1);
        assert_motion(&[key(']'), key(')')], Motion::UnmatchedCloseParen, 1);
        assert_motion(
            &[key('2'), key('['), key('{')],
            Motion::UnmatchedOpenBrace,
            2,
        );
        assert_motion(&[key('+')], Motion::NextLineFirstNonBlank, 1);
        assert_motion(&[enter()], Motion::NextLineFirstNonBlank, 1);
        assert_motion(&[key('-')], Motion::PrevLineFirstNonBlank, 1);
        assert_motion(&[key('3'), key('+')], Motion::NextLineFirstNonBlank, 3);
        assert_motion(&[key('3'), enter()], Motion::NextLineFirstNonBlank, 3);
        assert_motion(&[key('3'), key('-')], Motion::PrevLineFirstNonBlank, 3);
        assert_motion(&[key('{')], Motion::ParagraphBackward, 1);
        assert_motion(&[key('}')], Motion::ParagraphForward, 1);
        assert_motion(&[key('(')], Motion::SentenceBackward, 1);
        assert_motion(&[key(')')], Motion::SentenceForward, 1);
        assert_motion(&[key('2'), key(')')], Motion::SentenceForward, 2);

        assert_motion(&[key('g'), key('g')], Motion::FileStart, 1);
        assert_motion(&[shift('G')], Motion::FileEnd, 1);
        assert_motion(&[key('4'), key('2'), shift('G')], Motion::GotoLine(42), 1);
        assert_motion(&[key('%')], Motion::MatchingBracket, 1);

        assert_motion(&[shift('H')], Motion::ScreenTop, 1);
        assert_motion(&[shift('M')], Motion::ScreenMiddle, 1);
        assert_motion(&[shift('L')], Motion::ScreenBottom, 1);
    }

    #[test]
    fn normal_zz_maps_to_write_quit_if_modified() {
        assert_write_quit_if_modified(&[shift('Z'), shift('Z')]);
    }

    #[test]
    fn bracket_space_and_bracket_b_map_with_counts() {
        match run(&[key('['), key(' ')]) {
            KeyAction::BlankLinesAbove(1) => {}
            other => panic!("expected BlankLinesAbove(1), got {other:?}"),
        }
        match run(&[key('2'), key(']'), key(' ')]) {
            KeyAction::BlankLinesBelow(2) => {}
            other => panic!("expected BlankLinesBelow(2), got {other:?}"),
        }
        match run(&[key('['), key('b')]) {
            KeyAction::BufferPrev(1) => {}
            other => panic!("expected BufferPrev(1), got {other:?}"),
        }
        match run(&[key('3'), key(']'), key('b')]) {
            KeyAction::BufferNext(3) => {}
            other => panic!("expected BufferNext(3), got {other:?}"),
        }
        match run(&[key('['), shift('B')]) {
            KeyAction::BufferFirst(None) => {}
            other => panic!("expected BufferFirst(None), got {other:?}"),
        }
        match run(&[key('2'), key('['), shift('B')]) {
            KeyAction::BufferFirst(Some(2)) => {}
            other => panic!("expected BufferFirst(Some(2)), got {other:?}"),
        }
        match run(&[key(']'), shift('B')]) {
            KeyAction::BufferLast(None) => {}
            other => panic!("expected BufferLast(None), got {other:?}"),
        }
        match run(&[key('3'), key(']'), shift('B')]) {
            KeyAction::BufferLast(Some(3)) => {}
            other => panic!("expected BufferLast(Some(3)), got {other:?}"),
        }
    }

    #[test]
    fn normal_zq_maps_to_force_quit() {
        match run(&[shift('Z'), shift('Q')]) {
            KeyAction::ForceQuit => {}
            other => panic!("expected ForceQuit, got {:?}", other),
        }
    }

    #[test]
    fn ctrl_caret_maps_to_alternate_buffer_in_every_spelling() {
        // Legacy terminals send byte 0x1e, which crossterm reports as Ctrl+6;
        // the kitty protocol reports the shifted key with Ctrl and Shift held.
        for key in [
            ctrl('^'),
            ctrl('6'),
            KeyEvent::new(
                KeyCode::Char('^'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
        ] {
            match run(&[key]) {
                KeyAction::AlternateBuffer => {}
                other => panic!("expected AlternateBuffer for {key:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn ctrl_e_and_ctrl_y_map_to_line_scroll_actions_with_counts() {
        match run(&[ctrl('e')]) {
            KeyAction::ScrollLineDown(1) => {}
            other => panic!("expected ScrollLineDown(1), got {:?}", other),
        }
        match run(&[key('3'), ctrl('e')]) {
            KeyAction::ScrollLineDown(3) => {}
            other => panic!("expected ScrollLineDown(3), got {:?}", other),
        }
        match run(&[ctrl('y')]) {
            KeyAction::ScrollLineUp(1) => {}
            other => panic!("expected ScrollLineUp(1), got {:?}", other),
        }
        match run(&[key('5'), ctrl('y')]) {
            KeyAction::ScrollLineUp(5) => {}
            other => panic!("expected ScrollLineUp(5), got {:?}", other),
        }
    }

    #[test]
    fn documented_find_scroll_jump_and_change_list_keys_map_to_actions() {
        assert_motion(&[key('f'), key('a')], Motion::FindChar('a'), 1);
        assert_motion(&[shift('F'), key('a')], Motion::FindCharBack('a'), 1);
        assert_motion(&[key('t'), key('a')], Motion::TillChar('a'), 1);
        assert_motion(&[shift('T'), key('a')], Motion::TillCharBack('a'), 1);
        assert_motion(&[key('f'), key('a'), key(';')], Motion::FindChar('a'), 1);
        assert_motion(
            &[key('f'), key('a'), key(',')],
            Motion::FindCharBack('a'),
            1,
        );

        assert_page_motion(&[ctrl('f')], Motion::PageDown, None);
        assert_page_motion(&[ctrl('b')], Motion::PageUp, None);
        assert_page_motion(&[ctrl('d')], Motion::HalfPageDown, None);
        assert_page_motion(&[ctrl('u')], Motion::HalfPageUp, None);
        assert_page_motion(&[key('2'), ctrl('f')], Motion::PageDown, Some(2));
        assert_page_motion(&[key('1'), ctrl('d')], Motion::HalfPageDown, Some(1));

        assert!(matches!(run(&[key('&')]), KeyAction::RepeatSubstitute(1)));
        assert!(matches!(
            run(&[key('3'), shift('&')]),
            KeyAction::RepeatSubstitute(3)
        ));
        assert!(matches!(
            run(&[key('g'), key('&')]),
            KeyAction::RepeatSubstituteAll
        ));
        match run(&[key('z'), key('z')]) {
            KeyAction::ScrollCenter(None, false) => {}
            other => panic!("expected ScrollCenter, got {:?}", other),
        }
        match run(&[key('z'), key('t')]) {
            KeyAction::ScrollTop(None, false) => {}
            other => panic!("expected ScrollTop, got {:?}", other),
        }
        match run(&[key('z'), key('b')]) {
            KeyAction::ScrollBottom(None, false) => {}
            other => panic!("expected ScrollBottom, got {:?}", other),
        }
        // The first-non-blank spellings, counts, and the horizontal family.
        assert!(matches!(
            run(&[key('z'), enter()]),
            KeyAction::ScrollTop(None, true)
        ));
        assert!(matches!(
            run(&[key('5'), key('z'), key('.')]),
            KeyAction::ScrollCenter(Some(5), true)
        ));
        assert!(matches!(
            run(&[key('z'), key('-')]),
            KeyAction::ScrollBottom(None, true)
        ));
        assert!(matches!(
            run(&[key('3'), key('z'), key('t')]),
            KeyAction::ScrollTop(Some(3), false)
        ));
        assert!(matches!(
            run(&[key('z'), key('l')]),
            KeyAction::ScrollColumns(1)
        ));
        assert!(matches!(
            run(&[key('4'), key('z'), key('h')]),
            KeyAction::ScrollColumns(-4)
        ));
        assert!(matches!(
            run(&[key('z'), shift('L')]),
            KeyAction::ScrollHalfScreenColumns(1)
        ));
        assert!(matches!(
            run(&[key('2'), key('z'), shift('H')]),
            KeyAction::ScrollHalfScreenColumns(-2)
        ));
        assert!(matches!(
            run(&[key('z'), key('s')]),
            KeyAction::ScrollCursorToScreenStart
        ));
        assert!(matches!(
            run(&[key('z'), key('e')]),
            KeyAction::ScrollCursorToScreenEnd
        ));

        match run(&[ctrl('o')]) {
            KeyAction::JumpBack(1) => {}
            other => panic!("expected JumpBack(1), got {:?}", other),
        }
        match run(&[key('2'), ctrl('o')]) {
            KeyAction::JumpBack(2) => {}
            other => panic!("expected JumpBack(2), got {:?}", other),
        }
        match run(&[ctrl('i')]) {
            KeyAction::JumpForward(1) => {}
            other => panic!("expected JumpForward(1), got {:?}", other),
        }
        match run(&[key('3'), ctrl('i')]) {
            KeyAction::JumpForward(3) => {}
            other => panic!("expected JumpForward(3), got {:?}", other),
        }
        match run(&[key('g'), key(';')]) {
            KeyAction::ChangeListOlder => {}
            other => panic!("expected ChangeListOlder, got {:?}", other),
        }
        match run(&[key('g'), key(',')]) {
            KeyAction::ChangeListNewer => {}
            other => panic!("expected ChangeListNewer, got {:?}", other),
        }
        match run(&[key('g'), key('i')]) {
            KeyAction::GotoLastInsert => {}
            other => panic!("expected GotoLastInsert, got {:?}", other),
        }
    }

    #[test]
    fn documented_editing_operator_and_insert_keys_map_to_actions() {
        assert_operator_motion(
            &[key('d'), key('w')],
            Operator::Delete,
            Motion::WordForward,
            1,
        );
        assert_operator_motion(
            &[key('d'), enter()],
            Operator::Delete,
            Motion::NextLineFirstNonBlank,
            1,
        );
        assert_operator_motion(
            &[key('2'), key('d'), key('3'), key('w')],
            Operator::Delete,
            Motion::WordForward,
            6,
        );
        assert_operator_motion(
            &[key('2'), key('d'), key('3'), enter()],
            Operator::Delete,
            Motion::NextLineFirstNonBlank,
            6,
        );
        assert_operator_line(&[key('d'), key('d')], Operator::Delete, 1);
        assert_operator_motion(&[shift('D')], Operator::Delete, Motion::LineEnd, 1);
        assert_operator_line(&[key('c'), key('c')], Operator::Change, 1);
        assert_operator_motion(&[shift('C')], Operator::Change, Motion::LineEnd, 1);
        assert_operator_line(&[key('y'), key('y')], Operator::Yank, 1);
        assert_operator_motion(&[shift('Y')], Operator::Yank, Motion::LineEnd, 1);
        assert_operator_line(&[key('>'), key('>')], Operator::Indent, 1);
        assert_operator_motion(&[key('>'), key('j')], Operator::Indent, Motion::Down, 1);
        assert_operator_line(&[key('<'), key('<')], Operator::Dedent, 1);
        assert_operator_motion(&[key('<'), key('j')], Operator::Dedent, Motion::Down, 1);
        assert_operator_line(&[key('='), key('=')], Operator::AutoIndent, 1);
        assert_operator_motion(&[key('='), key('j')], Operator::AutoIndent, Motion::Down, 1);
        assert_operator_line(&[key('2'), key('='), key('=')], Operator::AutoIndent, 2);

        match run(&[key('x')]) {
            KeyAction::DeleteChar(1) => {}
            other => panic!("expected DeleteChar, got {:?}", other),
        }
        match run(&[shift('X')]) {
            KeyAction::DeleteCharBefore(1) => {}
            other => panic!("expected DeleteCharBefore, got {:?}", other),
        }
        match run(&[key('3'), key('s')]) {
            KeyAction::SubstituteChars(3) => {}
            other => panic!("expected SubstituteChars, got {:?}", other),
        }
        assert_operator_line(&[key('2'), shift('S')], Operator::Change, 2);
        match run(&[key('p')]) {
            KeyAction::PasteAfter(1) => {}
            other => panic!("expected PasteAfter, got {:?}", other),
        }
        match run(&[shift('P')]) {
            KeyAction::PasteBefore(1) => {}
            other => panic!("expected PasteBefore, got {:?}", other),
        }
        match run(&[key('g'), key('p')]) {
            KeyAction::PasteAfterMove(1) => {}
            other => panic!("expected PasteAfterMove, got {:?}", other),
        }
        match run(&[key('g'), shift('P')]) {
            KeyAction::PasteBeforeMove(1) => {}
            other => panic!("expected PasteBeforeMove, got {:?}", other),
        }
        match run(&[key('r'), key('x')]) {
            KeyAction::ReplaceChar('x', 1) => {}
            other => panic!("expected ReplaceChar, got {:?}", other),
        }
        match run(&[key('r'), enter()]) {
            KeyAction::ReplaceChar('\n', 1) => {}
            other => panic!("expected newline ReplaceChar, got {:?}", other),
        }
        match run(&[key('2'), key('r'), enter()]) {
            KeyAction::ReplaceChar('\n', 2) => {}
            other => panic!("expected counted newline ReplaceChar, got {:?}", other),
        }
        match run(&[key('.')]) {
            KeyAction::RepeatLastChange(None) => {}
            other => panic!("expected RepeatLastChange, got {:?}", other),
        }
        match run(&[key('3'), key('.')]) {
            KeyAction::RepeatLastChange(Some(3)) => {}
            other => panic!("expected counted RepeatLastChange, got {:?}", other),
        }
        match run(&[key('u')]) {
            KeyAction::Undo => {}
            other => panic!("expected Undo, got {:?}", other),
        }
        match run(&[ctrl('r')]) {
            KeyAction::Redo => {}
            other => panic!("expected Redo, got {:?}", other),
        }

        assert_insert(&[key('i')], InsertPosition::AtCursor, 1);
        assert_insert(&[key('a')], InsertPosition::AfterCursor, 1);
        assert_insert(&[shift('I')], InsertPosition::LineStart, 1);
        assert_insert(&[shift('A')], InsertPosition::LineEnd, 1);
        assert_insert(&[key('o')], InsertPosition::NewLineBelow, 1);
        assert_insert(&[shift('O')], InsertPosition::NewLineAbove, 1);
        assert_insert(&[key('3'), key('o')], InsertPosition::NewLineBelow, 3);
        assert_insert(&[key('3'), shift('O')], InsertPosition::NewLineAbove, 3);
        assert_insert(&[key('3'), shift('I')], InsertPosition::LineStart, 3);
        assert_insert(&[key('3'), shift('A')], InsertPosition::LineEnd, 3);
        match run(&[shift('R')]) {
            KeyAction::EnterReplace(1) => {}
            other => panic!("expected EnterReplace, got {:?}", other),
        }
        match run(&[key('3'), shift('R')]) {
            KeyAction::EnterReplace(3) => {}
            other => panic!("expected counted EnterReplace, got {:?}", other),
        }
    }

    #[test]
    fn uppercase_y_maps_to_yank_through_line_end_like_neovim() {
        assert_operator_motion(&[shift('Y')], Operator::Yank, Motion::LineEnd, 1);
    }

    #[test]
    fn text_object_operator_combines_counts_from_either_position() {
        for keys in [
            vec![key('2'), key('c'), key('a'), key('w')],
            vec![key('c'), key('2'), key('a'), key('w')],
        ] {
            match run(&keys) {
                KeyAction::OperatorTextObject(operator, text_object, count) => {
                    assert_eq!(operator, Operator::Change);
                    assert_eq!(text_object.modifier, TextObjectModifier::Around);
                    assert_eq!(text_object.object_type, TextObjectType::Word);
                    assert_eq!(count, 2);
                }
                other => panic!("expected counted text object action, got {other:?}"),
            }
        }
    }

    #[test]
    fn documented_case_join_search_visual_and_lsp_keys_map_to_actions() {
        match run(&[shift('~')]) {
            KeyAction::ToggleCaseChars(1) => {}
            other => panic!("expected ToggleCaseChars, got {:?}", other),
        }
        assert_case_motion(
            &[key('g'), key('u'), key('w')],
            CaseOperator::Lowercase,
            Motion::WordForward,
            1,
        );
        assert_case_line(&[key('g'), key('u'), key('u')], CaseOperator::Lowercase, 1);
        assert_case_motion(
            &[key('g'), shift('U'), key('w')],
            CaseOperator::Uppercase,
            Motion::WordForward,
            1,
        );
        assert_case_motion(
            &[key('g'), shift('U'), enter()],
            CaseOperator::Uppercase,
            Motion::NextLineFirstNonBlank,
            1,
        );
        assert_case_line(
            &[key('g'), shift('U'), shift('U')],
            CaseOperator::Uppercase,
            1,
        );
        assert_case_motion(
            &[key('g'), shift('~'), key('w')],
            CaseOperator::ToggleCase,
            Motion::WordForward,
            1,
        );
        assert_case_line(
            &[key('g'), shift('~'), shift('~')],
            CaseOperator::ToggleCase,
            1,
        );

        match run(&[shift('J')]) {
            KeyAction::JoinLines(1) => {}
            other => panic!("expected JoinLines, got {:?}", other),
        }
        match run(&[key('g'), shift('J')]) {
            KeyAction::JoinLinesNoSpace(1) => {}
            other => panic!("expected JoinLinesNoSpace, got {:?}", other),
        }

        match run(&[key('/')]) {
            KeyAction::EnterSearchForward => {}
            other => panic!("expected EnterSearchForward, got {:?}", other),
        }
        match run(&[key('?')]) {
            KeyAction::EnterSearchBackward => {}
            other => panic!("expected EnterSearchBackward, got {:?}", other),
        }
        match run(&[key('n')]) {
            KeyAction::SearchNext(1) => {}
            other => panic!("expected SearchNext(1), got {:?}", other),
        }
        match run(&[key('3'), key('n')]) {
            KeyAction::SearchNext(3) => {}
            other => panic!("expected SearchNext(3), got {:?}", other),
        }
        match run(&[shift('N')]) {
            KeyAction::SearchPrev(1) => {}
            other => panic!("expected SearchPrev(1), got {:?}", other),
        }
        match run(&[key('2'), shift('N')]) {
            KeyAction::SearchPrev(2) => {}
            other => panic!("expected SearchPrev(2), got {:?}", other),
        }
        match run(&[key('*')]) {
            KeyAction::SearchWordForward => {}
            other => panic!("expected SearchWordForward, got {:?}", other),
        }
        match run(&[key('#')]) {
            KeyAction::SearchWordBackward => {}
            other => panic!("expected SearchWordBackward, got {:?}", other),
        }
        match run(&[key('g'), key('*')]) {
            KeyAction::SearchWordForwardAnywhere => {}
            other => panic!("expected SearchWordForwardAnywhere, got {:?}", other),
        }
        match run(&[key('g'), key('#')]) {
            KeyAction::SearchWordBackwardAnywhere => {}
            other => panic!("expected SearchWordBackwardAnywhere, got {:?}", other),
        }
        match run(&[key('g'), key('n')]) {
            KeyAction::SearchSelectNext(1) => {}
            other => panic!("expected SearchSelectNext, got {:?}", other),
        }
        match run(&[key('g'), shift('N')]) {
            KeyAction::SearchSelectPrev(1) => {}
            other => panic!("expected SearchSelectPrev, got {:?}", other),
        }

        match run(&[key('v')]) {
            KeyAction::EnterVisual => {}
            other => panic!("expected EnterVisual, got {:?}", other),
        }
        match run(&[shift('V')]) {
            KeyAction::EnterVisualLine => {}
            other => panic!("expected EnterVisualLine, got {:?}", other),
        }
        match run(&[ctrl('v')]) {
            KeyAction::EnterVisualBlock => {}
            other => panic!("expected EnterVisualBlock, got {:?}", other),
        }
        match run(&[key('g'), key('v')]) {
            KeyAction::ReselectVisual => {}
            other => panic!("expected ReselectVisual, got {:?}", other),
        }

        match run(&[key('g'), key('d')]) {
            KeyAction::GotoDefinition => {}
            other => panic!("expected GotoDefinition, got {:?}", other),
        }
        assert_eq!(
            format!("{:?}", run(&[key('g'), shift('D')])),
            "GotoDeclaration"
        );
        assert_eq!(
            format!("{:?}", run(&[key('g'), shift('I')])),
            "GotoImplementation"
        );
        assert_eq!(format!("{:?}", run(&[key('g'), key('x')])), "OpenUrl");
        match run(&[key('g'), key('f')]) {
            KeyAction::GotoFile => {}
            other => panic!("expected GotoFile, got {:?}", other),
        }
        match run(&[key('g'), key('r')]) {
            KeyAction::FindReferences => {}
            other => panic!("expected FindReferences, got {:?}", other),
        }
        match run(&[shift('K')]) {
            KeyAction::Hover => {}
            other => panic!("expected Hover, got {:?}", other),
        }
        match run(&[key('g'), key('l')]) {
            KeyAction::ShowDiagnosticFloat => {}
            other => panic!("expected ShowDiagnosticFloat, got {:?}", other),
        }
        match run(&[key(']'), key('d')]) {
            KeyAction::NextDiagnostic => {}
            other => panic!("expected NextDiagnostic, got {:?}", other),
        }
        match run(&[key('['), key('d')]) {
            KeyAction::PrevDiagnostic => {}
            other => panic!("expected PrevDiagnostic, got {:?}", other),
        }
        match run(&[key('['), shift('D')]) {
            KeyAction::FirstDiagnostic => {}
            other => panic!("expected FirstDiagnostic, got {:?}", other),
        }
        match run(&[key(']'), shift('D')]) {
            KeyAction::LastDiagnostic => {}
            other => panic!("expected LastDiagnostic, got {:?}", other),
        }
    }

    #[test]
    fn documented_text_object_surround_comment_mark_macro_window_and_harpoon_keys_map_to_actions() {
        assert_text_object(
            &[key('d'), key('i'), key('w')],
            Operator::Delete,
            TextObjectModifier::Inner,
            TextObjectType::Word,
        );
        assert_text_object(
            &[key('c'), key('a'), key('(')],
            Operator::Change,
            TextObjectModifier::Around,
            TextObjectType::Paren,
        );
        assert_text_object(
            &[key('y'), key('i'), key('"')],
            Operator::Yank,
            TextObjectModifier::Inner,
            TextObjectType::DoubleQuote,
        );

        match run(&[key('d'), key('s'), key('"')]) {
            KeyAction::DeleteSurround('"') => {}
            other => panic!("expected DeleteSurround, got {:?}", other),
        }
        match run(&[key('c'), key('s'), key('"'), key('\'')]) {
            KeyAction::ChangeSurround('"', '\'') => {}
            other => panic!("expected ChangeSurround, got {:?}", other),
        }
        match run(&[key('y'), key('s'), key('i'), key('w'), key('"')]) {
            KeyAction::AddSurround(text_object, '"') => {
                assert_eq!(text_object.modifier, TextObjectModifier::Inner);
                assert_eq!(text_object.object_type, TextObjectType::Word);
            }
            other => panic!("expected AddSurround, got {:?}", other),
        }
        match run(&[key('y'), key('s'), key('s'), key(')')]) {
            KeyAction::AddSurroundLine(')') => {}
            other => panic!("expected AddSurroundLine, got {:?}", other),
        }

        match run(&[key('g'), key('c'), key('c')]) {
            KeyAction::ToggleCommentLine => {}
            other => panic!("expected ToggleCommentLine, got {:?}", other),
        }
        match run(&[key('g'), key('c'), key('j')]) {
            KeyAction::ToggleCommentMotion(Motion::Down, 1) => {}
            other => panic!("expected ToggleCommentMotion, got {:?}", other),
        }

        match run(&[key('m'), key('a')]) {
            KeyAction::SetMark('a') => {}
            other => panic!("expected SetMark, got {:?}", other),
        }
        match run(&[key('\''), key('a')]) {
            KeyAction::GotoMarkLine('a') => {}
            other => panic!("expected GotoMarkLine, got {:?}", other),
        }
        match run(&[key('`'), key('a')]) {
            KeyAction::GotoMarkExact('a') => {}
            other => panic!("expected GotoMarkExact, got {:?}", other),
        }
        for mark in ['[', ']', '<', '>'] {
            assert!(matches!(
                run(&[key('\''), key(mark)]),
                KeyAction::JumpToSpecialMark(m, false) if m == mark
            ));
            assert!(matches!(
                run(&[key('`'), key(mark)]),
                KeyAction::JumpToSpecialMark(m, true) if m == mark
            ));
        }
        match run(&[key('\''), key('\'')]) {
            KeyAction::JumpToPreviousPosition => {}
            other => panic!("expected JumpToPreviousPosition, got {:?}", other),
        }
        match run(&[key('`'), key('`')]) {
            KeyAction::JumpToPreviousPositionExact => {}
            other => panic!("expected JumpToPreviousPositionExact, got {:?}", other),
        }
        match run(&[key('\''), key('.')]) {
            KeyAction::JumpToLastChange => {}
            other => panic!("expected JumpToLastChange, got {:?}", other),
        }
        match run(&[key('`'), key('.')]) {
            KeyAction::JumpToLastChangeExact => {}
            other => panic!("expected JumpToLastChangeExact, got {:?}", other),
        }
        match run(&[key('\''), key('^')]) {
            KeyAction::JumpToLastInsert => {}
            other => panic!("expected JumpToLastInsert, got {:?}", other),
        }
        match run(&[key('`'), key('^')]) {
            KeyAction::JumpToLastInsertExact => {}
            other => panic!("expected JumpToLastInsertExact, got {:?}", other),
        }

        match run(&[key('q'), key('a')]) {
            KeyAction::StartRecordMacro('a') => {}
            other => panic!("expected StartRecordMacro, got {:?}", other),
        }
        match run(&[key('@'), key('a')]) {
            KeyAction::PlayMacro('a', 1) => {}
            other => panic!("expected PlayMacro, got {:?}", other),
        }
        match run(&[key('3'), key('@'), key('@')]) {
            KeyAction::ReplayLastMacro(3) => {}
            other => panic!("expected ReplayLastMacro, got {:?}", other),
        }
        match run(&[key('@'), key(':')]) {
            KeyAction::RepeatLastExCommand(1) => {}
            other => panic!("expected RepeatLastExCommand, got {:?}", other),
        }
        match run(&[key('2'), key('@'), key(':')]) {
            KeyAction::RepeatLastExCommand(2) => {}
            other => panic!("expected counted RepeatLastExCommand, got {:?}", other),
        }
        match run(&[shift('Q')]) {
            KeyAction::ReplayLastRecordedMacro(1) => {}
            other => panic!("expected ReplayLastRecordedMacro, got {:?}", other),
        }
        match run(&[key('3'), shift('Q')]) {
            KeyAction::ReplayLastRecordedMacro(3) => {}
            other => panic!("expected counted ReplayLastRecordedMacro, got {:?}", other),
        }

        match run(&[ctrl('w'), key('v')]) {
            KeyAction::WindowSplitVertical => {}
            other => panic!("expected WindowSplitVertical, got {:?}", other),
        }
        match run(&[ctrl('w'), key('s')]) {
            KeyAction::WindowSplitHorizontal => {}
            other => panic!("expected WindowSplitHorizontal, got {:?}", other),
        }
        match run(&[ctrl('w'), key('q')]) {
            KeyAction::WindowClose => {}
            other => panic!("expected WindowClose, got {:?}", other),
        }
        match run(&[ctrl('w'), key('o')]) {
            KeyAction::WindowCloseOthers => {}
            other => panic!("expected WindowCloseOthers, got {:?}", other),
        }
        match run(&[ctrl('w'), key('=')]) {
            KeyAction::WindowEqualize => {}
            other => panic!("expected WindowEqualize, got {:?}", other),
        }
        match run(&[ctrl('w'), key('r')]) {
            KeyAction::WindowRotateDownRight => {}
            other => panic!("expected WindowRotateDownRight, got {:?}", other),
        }
        match run(&[ctrl('w'), shift('R')]) {
            KeyAction::WindowRotateUpLeft => {}
            other => panic!("expected WindowRotateUpLeft, got {:?}", other),
        }
        match run(&[ctrl('w'), key('x')]) {
            KeyAction::WindowExchangeNext => {}
            other => panic!("expected WindowExchangeNext, got {:?}", other),
        }
        match run(&[ctrl('w'), shift('H')]) {
            KeyAction::WindowMoveFarLeft => {}
            other => panic!("expected WindowMoveFarLeft, got {:?}", other),
        }
        match run(&[ctrl('w'), shift('J')]) {
            KeyAction::WindowMoveBottom => {}
            other => panic!("expected WindowMoveBottom, got {:?}", other),
        }
        match run(&[ctrl('w'), shift('K')]) {
            KeyAction::WindowMoveTop => {}
            other => panic!("expected WindowMoveTop, got {:?}", other),
        }
        match run(&[ctrl('w'), shift('L')]) {
            KeyAction::WindowMoveFarRight => {}
            other => panic!("expected WindowMoveFarRight, got {:?}", other),
        }
        match run(&[ctrl('w'), key('+')]) {
            KeyAction::WindowIncreaseHeight => {}
            other => panic!("expected WindowIncreaseHeight, got {:?}", other),
        }
        match run(&[ctrl('w'), key('-')]) {
            KeyAction::WindowDecreaseHeight => {}
            other => panic!("expected WindowDecreaseHeight, got {:?}", other),
        }
        match run(&[ctrl('w'), key('>')]) {
            KeyAction::WindowIncreaseWidth => {}
            other => panic!("expected WindowIncreaseWidth, got {:?}", other),
        }
        match run(&[ctrl('w'), key('<')]) {
            KeyAction::WindowDecreaseWidth => {}
            other => panic!("expected WindowDecreaseWidth, got {:?}", other),
        }
        match run(&[ctrl('w'), key('_')]) {
            KeyAction::WindowMaximizeHeight => {}
            other => panic!("expected WindowMaximizeHeight, got {:?}", other),
        }
        match run(&[ctrl('w'), key('|')]) {
            KeyAction::WindowMaximizeWidth => {}
            other => panic!("expected WindowMaximizeWidth, got {:?}", other),
        }
        match run(&[ctrl('w'), key('w')]) {
            KeyAction::WindowNext => {}
            other => panic!("expected WindowNext, got {:?}", other),
        }
        match run(&[ctrl('w'), shift('W')]) {
            KeyAction::WindowPrev => {}
            other => panic!("expected WindowPrev, got {:?}", other),
        }
        match run(&[ctrl('h')]) {
            KeyAction::WindowLeft => {}
            other => panic!("expected WindowLeft, got {:?}", other),
        }
        match run(&[ctrl('j')]) {
            KeyAction::WindowDown => {}
            other => panic!("expected WindowDown, got {:?}", other),
        }
        match run(&[ctrl('k')]) {
            KeyAction::WindowUp => {}
            other => panic!("expected WindowUp, got {:?}", other),
        }
        match run(&[ctrl('l')]) {
            KeyAction::WindowRight => {}
            other => panic!("expected WindowRight, got {:?}", other),
        }

        match run(&[key(']'), key('h')]) {
            KeyAction::HarpoonNext => {}
            other => panic!("expected HarpoonNext, got {:?}", other),
        }
        match run(&[key('['), key('h')]) {
            KeyAction::HarpoonPrev => {}
            other => panic!("expected HarpoonPrev, got {:?}", other),
        }
    }

    #[test]
    fn window_move_commands_accept_uppercase_chars_without_shift_modifier() {
        match run(&[ctrl('w'), key('H')]) {
            KeyAction::WindowMoveFarLeft => {}
            other => panic!("expected WindowMoveFarLeft, got {:?}", other),
        }
        match run(&[ctrl('w'), key('J')]) {
            KeyAction::WindowMoveBottom => {}
            other => panic!("expected WindowMoveBottom, got {:?}", other),
        }
        match run(&[ctrl('w'), key('K')]) {
            KeyAction::WindowMoveTop => {}
            other => panic!("expected WindowMoveTop, got {:?}", other),
        }
        match run(&[ctrl('w'), key('L')]) {
            KeyAction::WindowMoveFarRight => {}
            other => panic!("expected WindowMoveFarRight, got {:?}", other),
        }
    }

    #[test]
    fn window_move_commands_accept_shift_modifier_with_lowercase_chars() {
        match run(&[
            ctrl('w'),
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::SHIFT),
        ]) {
            KeyAction::WindowMoveFarLeft => {}
            other => panic!("expected WindowMoveFarLeft, got {:?}", other),
        }
        match run(&[
            ctrl('w'),
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::SHIFT),
        ]) {
            KeyAction::WindowMoveBottom => {}
            other => panic!("expected WindowMoveBottom, got {:?}", other),
        }
        match run(&[
            ctrl('w'),
            KeyEvent::new(KeyCode::Char('k'), KeyModifiers::SHIFT),
        ]) {
            KeyAction::WindowMoveTop => {}
            other => panic!("expected WindowMoveTop, got {:?}", other),
        }
        match run(&[
            ctrl('w'),
            KeyEvent::new(KeyCode::Char('l'), KeyModifiers::SHIFT),
        ]) {
            KeyAction::WindowMoveFarRight => {}
            other => panic!("expected WindowMoveFarRight, got {:?}", other),
        }
    }
}
