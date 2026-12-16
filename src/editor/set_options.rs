//! `:set`: change an `[editor]` option for the session, with Vim's option
//! names, short names, and argument forms (`nu`, `nonu`, `nu!`, `invnu`,
//! `nu?`, `ts=4`). Messages follow Vim's wording without the error numbers.

use super::Editor;
use crate::config::{FillChars, SignColumn};

/// The largest `tabstop` Vim accepts.
const MAX_TABSTOP: usize = 9999;

/// An option `:set` understands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetOption {
    Number,
    RelativeNumber,
    Wrap,
    CursorLine,
    TabStop,
    ScrollOff,
    SignColumn,
    FillChars,
    Mouse,
    BufferLine,
    IgnoreCase,
    SmartCase,
}

impl SetOption {
    pub(crate) const ALL: [SetOption; 12] = [
        SetOption::Number,
        SetOption::RelativeNumber,
        SetOption::Wrap,
        SetOption::CursorLine,
        SetOption::TabStop,
        SetOption::ScrollOff,
        SetOption::SignColumn,
        SetOption::FillChars,
        SetOption::Mouse,
        SetOption::BufferLine,
        SetOption::IgnoreCase,
        SetOption::SmartCase,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            SetOption::Number => "number",
            SetOption::RelativeNumber => "relativenumber",
            SetOption::Wrap => "wrap",
            SetOption::CursorLine => "cursorline",
            SetOption::TabStop => "tabstop",
            SetOption::ScrollOff => "scrolloff",
            SetOption::SignColumn => "signcolumn",
            SetOption::FillChars => "fillchars",
            SetOption::Mouse => "mouse",
            SetOption::BufferLine => "bufferline",
            SetOption::IgnoreCase => "ignorecase",
            SetOption::SmartCase => "smartcase",
        }
    }

    /// Vim's short name, for the options that have one.
    pub(crate) fn short_name(self) -> Option<&'static str> {
        match self {
            SetOption::Number => Some("nu"),
            SetOption::RelativeNumber => Some("rnu"),
            SetOption::CursorLine => Some("cul"),
            SetOption::TabStop => Some("ts"),
            SetOption::ScrollOff => Some("so"),
            SetOption::SignColumn => Some("scl"),
            SetOption::FillChars => Some("fcs"),
            SetOption::IgnoreCase => Some("ic"),
            SetOption::SmartCase => Some("scs"),
            SetOption::Wrap | SetOption::Mouse | SetOption::BufferLine => None,
        }
    }

    fn lookup(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|option| option.name() == name || option.short_name() == Some(name))
    }

    /// The on/off setting behind the option. `mouse` is a string option in
    /// Vim, but Nevi only tracks whether capture is on, so it also takes the
    /// boolean forms.
    fn flag(self, editor: &mut Editor) -> Option<&mut bool> {
        let settings = &mut editor.settings.editor;
        match self {
            SetOption::Number => Some(&mut settings.line_numbers),
            SetOption::RelativeNumber => Some(&mut settings.relative_numbers),
            SetOption::Wrap => Some(&mut settings.wrap),
            SetOption::CursorLine => Some(&mut settings.cursor_line),
            SetOption::Mouse => Some(&mut settings.mouse),
            SetOption::BufferLine => Some(&mut settings.bufferline),
            SetOption::IgnoreCase => Some(&mut settings.ignore_case),
            SetOption::SmartCase => Some(&mut settings.smart_case),
            SetOption::TabStop
            | SetOption::ScrollOff
            | SetOption::SignColumn
            | SetOption::FillChars => None,
        }
    }

    /// Whether the option is set with `name=value`; the others are flags.
    /// `mouse` takes both forms and counts as a flag.
    pub(crate) fn takes_value(self) -> bool {
        matches!(
            self,
            SetOption::TabStop
                | SetOption::ScrollOff
                | SetOption::SignColumn
                | SetOption::FillChars
        )
    }

    /// The current value as the completion list shows it: `on`, `off`, `4`,
    /// `yes`.
    pub(crate) fn value(self, editor: &Editor) -> String {
        let settings = &editor.settings.editor;
        let on_off = |on: bool| if on { "on" } else { "off" }.to_string();
        match self {
            SetOption::Number => on_off(settings.line_numbers),
            SetOption::RelativeNumber => on_off(settings.relative_numbers),
            SetOption::Wrap => on_off(settings.wrap),
            SetOption::CursorLine => on_off(settings.cursor_line),
            SetOption::Mouse => on_off(settings.mouse),
            SetOption::BufferLine => on_off(settings.bufferline),
            SetOption::IgnoreCase => on_off(settings.ignore_case),
            SetOption::SmartCase => on_off(settings.smart_case),
            SetOption::TabStop => editor.get_effective_tab_width().to_string(),
            SetOption::ScrollOff => settings.scroll_off.to_string(),
            SetOption::SignColumn => settings.sign_column.as_str().to_string(),
            SetOption::FillChars => format!("eob:{}", editor.eob_fill()),
        }
    }

    /// The option as Vim's `:set name?` prints it: `  number`, `nonumber`,
    /// `  tabstop=4`.
    pub(crate) fn display(self, editor: &Editor) -> String {
        let settings = &editor.settings.editor;
        let name = self.name();
        let flag = |on: bool| {
            if on {
                format!("  {name}")
            } else {
                format!("no{name}")
            }
        };
        match self {
            SetOption::Number => flag(settings.line_numbers),
            SetOption::RelativeNumber => flag(settings.relative_numbers),
            SetOption::Wrap => flag(settings.wrap),
            SetOption::CursorLine => flag(settings.cursor_line),
            SetOption::BufferLine => flag(settings.bufferline),
            SetOption::IgnoreCase => flag(settings.ignore_case),
            SetOption::SmartCase => flag(settings.smart_case),
            SetOption::TabStop => format!("  {name}={}", editor.get_effective_tab_width()),
            SetOption::ScrollOff => format!("  {name}={}", settings.scroll_off),
            SetOption::SignColumn => format!("  {name}={}", settings.sign_column.as_str()),
            SetOption::FillChars => format!("  {name}=eob:{}", editor.eob_fill()),
            // Capture works like nvim's `mouse=nvi` when it is on.
            SetOption::Mouse => format!("  {name}={}", if settings.mouse { "nvi" } else { "" }),
        }
    }
}

impl Editor {
    /// Run the arguments of a `:set` command. Several options may be given,
    /// separated by spaces; they apply in order and stop at the first error,
    /// like Vim. Returns the text to show for `name?` queries.
    pub fn set_options(&mut self, args: &str) -> Result<Option<String>, String> {
        let mut shown = Vec::new();
        let mut changed = false;
        let mut result = Ok(());
        let bufferline = self.settings.editor.bufferline;

        for word in set_words(args) {
            match self.set_option_word(&word) {
                Ok(Some(text)) => shown.push(text),
                Ok(None) => changed = true,
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }

        if self.settings.editor.bufferline != bufferline {
            // The bar takes the top row, so every pane moves and loses or
            // gains a row.
            self.update_pane_rects();
        }
        if changed {
            // Most of these move or resize the text area: the gutter, the
            // wrap, the tab width, the scroll margin. The offsets were
            // computed for the old layout, so repaint and rescroll.
            self.render_damage.mark_full();
            self.scroll_to_cursor();
            // `ignorecase` and `smartcase` change what the last search
            // matches, so redo the highlights that are showing.
            self.refresh_visible_search_matches_for_last_pattern();
        }

        result?;
        Ok((!shown.is_empty()).then(|| shown.join("  ")))
    }

    /// Apply one `:set` argument. `Ok(Some(text))` is the answer to a query,
    /// `Ok(None)` means the option was changed.
    fn set_option_word(&mut self, word: &str) -> Result<Option<String>, String> {
        let unknown = |name: &str| format!("Unknown option: {name}");

        if let Some((name, value)) = word.split_once('=') {
            let option = SetOption::lookup(name).ok_or_else(|| unknown(name))?;
            self.assign_option(option, value, word)?;
            return Ok(None);
        }
        if let Some(name) = word.strip_suffix('?') {
            let option = SetOption::lookup(name).ok_or_else(|| unknown(name))?;
            return Ok(Some(option.display(self)));
        }
        if let Some(name) = word.strip_suffix('!') {
            let option = SetOption::lookup(name).ok_or_else(|| unknown(name))?;
            return self.switch_option(option, None, word);
        }
        if let Some(option) = SetOption::lookup(word) {
            // A bare name turns a flag on and shows any other option.
            return match option.flag(self) {
                Some(flag) => {
                    *flag = true;
                    Ok(None)
                }
                None => Ok(Some(option.display(self))),
            };
        }
        if let Some(option) = word.strip_prefix("no").and_then(SetOption::lookup) {
            return self.switch_option(option, Some(false), word);
        }
        if let Some(option) = word.strip_prefix("inv").and_then(SetOption::lookup) {
            return self.switch_option(option, None, word);
        }
        Err(unknown(word))
    }

    /// Turn a flag off (`noname`) or flip it (`name!`, `invname`).
    fn switch_option(
        &mut self,
        option: SetOption,
        value: Option<bool>,
        word: &str,
    ) -> Result<Option<String>, String> {
        let flag = option
            .flag(self)
            .ok_or_else(|| format!("Invalid argument: {word}"))?;
        *flag = value.unwrap_or(!*flag);
        Ok(None)
    }

    /// `name=value`.
    fn assign_option(&mut self, option: SetOption, value: &str, word: &str) -> Result<(), String> {
        match option {
            SetOption::TabStop => {
                let width = parse_number(value, word)?;
                if width == 0 {
                    return Err(format!("Argument must be positive: {word}"));
                }
                if width > MAX_TABSTOP {
                    return Err(format!("Invalid argument: {word}"));
                }
                self.set_tab_width(width);
            }
            SetOption::ScrollOff => {
                self.settings.editor.scroll_off = parse_number(value, word)?;
            }
            SetOption::SignColumn => {
                self.settings.editor.sign_column = SignColumn::parse(value)
                    .ok_or_else(|| "signcolumn: expected auto, yes, or no".to_string())?;
            }
            SetOption::FillChars => self.settings.editor.fillchars = FillChars::parse(value)?,
            // Vim's 'mouse' holds mode flags: empty turns capture off, any
            // flags (`a`, `nvi`) turn it on.
            SetOption::Mouse => self.settings.editor.mouse = !value.is_empty(),
            SetOption::Number
            | SetOption::RelativeNumber
            | SetOption::Wrap
            | SetOption::CursorLine
            | SetOption::BufferLine
            | SetOption::IgnoreCase
            | SetOption::SmartCase => return Err(format!("Invalid argument: {word}")),
        }
        Ok(())
    }

    /// Set the tab width for the session. Like Vim's `:set tabstop`, which
    /// sets the buffer's value and the default for new ones, this sets the
    /// default and, when `languages.toml` gives the current file's language
    /// its own width, that one too. Other languages keep theirs.
    fn set_tab_width(&mut self, width: usize) {
        self.settings.editor.tab_width = width;
        let language = self
            .buffer()
            .path
            .as_deref()
            .and_then(Self::config_language_for_path);
        if let Some(config) =
            language.and_then(|name| self.languages_config.languages.get_mut(&name))
        {
            if config.tab_width.is_some() {
                config.tab_width = Some(width);
            }
        }
    }
}

/// Split `:set` arguments on white space. As in Vim, a backslash is dropped
/// and the character after it kept, so `fillchars=eob:\ ` is one word ending
/// in a space and `eob:\~` is `eob:~`. A trailing lone backslash stays.
fn set_words(args: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut chars = args.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => word.push(chars.next().unwrap_or(c)),
            c if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn parse_number(value: &str, word: &str) -> Result<usize, String> {
    if value.starts_with('-') && value[1..].parse::<usize>().is_ok() {
        return Err(format!("Argument must be positive: {word}"));
    }
    value
        .parse()
        .map_err(|_| format!("Number required after =: {word}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LanguageConfig;

    fn editor() -> Editor {
        let mut editor = Editor::default();
        editor.set_size(80, 24);
        editor.update_pane_rects();
        editor
    }

    fn set(editor: &mut Editor, args: &str) -> Option<String> {
        editor
            .set_options(args)
            .unwrap_or_else(|error| panic!(":set {args} failed: {error}"))
    }

    fn error(editor: &mut Editor, args: &str) -> String {
        editor
            .set_options(args)
            .expect_err(&format!(":set {args} should fail"))
    }

    #[test]
    fn flags_take_every_vim_form_under_both_names() {
        type Field = fn(&Editor) -> bool;
        let flags: [(&str, Field); 12] = [
            ("number", |e| e.settings.editor.line_numbers),
            ("nu", |e| e.settings.editor.line_numbers),
            ("relativenumber", |e| e.settings.editor.relative_numbers),
            ("rnu", |e| e.settings.editor.relative_numbers),
            ("wrap", |e| e.settings.editor.wrap),
            ("cursorline", |e| e.settings.editor.cursor_line),
            ("cul", |e| e.settings.editor.cursor_line),
            ("bufferline", |e| e.settings.editor.bufferline),
            ("ignorecase", |e| e.settings.editor.ignore_case),
            ("ic", |e| e.settings.editor.ignore_case),
            ("smartcase", |e| e.settings.editor.smart_case),
            ("scs", |e| e.settings.editor.smart_case),
        ];
        for (name, field) in flags {
            let mut editor = editor();
            assert_eq!(set(&mut editor, name), None);
            assert!(field(&editor), ":set {name}");
            set(&mut editor, &format!("no{name}"));
            assert!(!field(&editor), ":set no{name}");
            set(&mut editor, &format!("{name}!"));
            assert!(field(&editor), ":set {name}!");
            set(&mut editor, &format!("inv{name}"));
            assert!(!field(&editor), ":set inv{name}");
        }
    }

    fn search(editor: &mut Editor, pattern: &str) {
        editor.cursor.line = 0;
        editor.cursor.col = 0;
        editor.enter_search_forward();
        for ch in pattern.chars() {
            editor.search.insert_char(ch);
        }
        editor.execute_search();
    }

    fn highlighted_lines(editor: &Editor) -> Vec<usize> {
        editor.search_matches.iter().map(|m| m.0).collect()
    }

    #[test]
    fn ignorecase_and_smartcase_pick_what_a_search_matches() {
        let mut editor = editor();
        editor.replace_buffer_content("x\nfoo\nFoo\nFOO\n");

        search(&mut editor, "Foo");
        assert_eq!(editor.cursor.line, 2, "case sensitive by default");
        assert_eq!(highlighted_lines(&editor), [2]);

        // smartcase does nothing on its own.
        set(&mut editor, "smartcase");
        search(&mut editor, "foo");
        assert_eq!(highlighted_lines(&editor), [1]);
        set(&mut editor, "nosmartcase");

        set(&mut editor, "ignorecase");
        search(&mut editor, "Foo");
        assert_eq!(editor.cursor.line, 1);
        assert_eq!(highlighted_lines(&editor), [1, 2, 3]);

        set(&mut editor, "smartcase");
        search(&mut editor, "Foo");
        assert_eq!(editor.cursor.line, 2);
        assert_eq!(highlighted_lines(&editor), [2]);
        search(&mut editor, "foo");
        assert_eq!(highlighted_lines(&editor), [1, 2, 3]);
    }

    #[test]
    fn changing_ignorecase_redoes_the_highlights_on_screen() {
        let mut editor = editor();
        editor.replace_buffer_content("x\nfoo\nFoo\n");
        search(&mut editor, "foo");
        assert_eq!(highlighted_lines(&editor), [1]);

        set(&mut editor, "ignorecase");
        assert_eq!(highlighted_lines(&editor), [1, 2]);
        set(&mut editor, "noic");
        assert_eq!(highlighted_lines(&editor), [1]);
    }

    #[test]
    fn star_follows_ignorecase_but_not_smartcase() {
        let mut editor = editor();
        editor.replace_buffer_content("Foo\nfoo\nFoo\n");
        set(&mut editor, "ic scs");

        editor.search_word_forward();
        assert_eq!(editor.cursor.line, 1);
        editor.search_next(1);
        assert_eq!(editor.cursor.line, 2);
        editor.search_prev(1);
        assert_eq!(editor.cursor.line, 1);

        // The same text typed at the prompt matches case again.
        search(&mut editor, "Foo");
        assert_eq!(editor.cursor.line, 2);
    }

    #[test]
    fn queries_print_the_value_like_vim() {
        let mut editor = editor();
        assert_eq!(set(&mut editor, "nu?").as_deref(), Some("  number"));
        set(&mut editor, "nonu");
        assert_eq!(set(&mut editor, "number?").as_deref(), Some("nonumber"));
        assert_eq!(set(&mut editor, "ts?").as_deref(), Some("  tabstop=4"));
        // A bare name shows an option that is not a flag.
        assert_eq!(set(&mut editor, "tabstop").as_deref(), Some("  tabstop=4"));
        set(&mut editor, "so=3");
        assert_eq!(set(&mut editor, "so?").as_deref(), Some("  scrolloff=3"));
        assert_eq!(set(&mut editor, "scl").as_deref(), Some("  signcolumn=yes"));
        assert_eq!(set(&mut editor, "mouse?").as_deref(), Some("  mouse=nvi"));
        set(&mut editor, "nomouse");
        assert_eq!(set(&mut editor, "mouse?").as_deref(), Some("  mouse="));
        assert_eq!(
            set(&mut editor, "wrap? cul?").as_deref(),
            Some("nowrap  nocursorline")
        );
    }

    #[test]
    fn number_options_take_a_value() {
        let mut editor = editor();
        set(&mut editor, "ts=2");
        assert_eq!(editor.settings.editor.tab_width, 2);
        set(&mut editor, "tabstop=8");
        assert_eq!(editor.settings.editor.tab_width, 8);
        set(&mut editor, "so=5");
        assert_eq!(editor.settings.editor.scroll_off, 5);
        set(&mut editor, "scrolloff=0");
        assert_eq!(editor.settings.editor.scroll_off, 0);
    }

    #[test]
    fn bad_arguments_are_rejected_with_vims_wording() {
        let mut editor = editor();
        let scroll_off = editor.settings.editor.scroll_off;
        for (args, expected) in [
            ("foo", "Unknown option: foo"),
            ("foo=1", "Unknown option: foo"),
            ("nofoo", "Unknown option: nofoo"),
            ("foo?", "Unknown option: foo"),
            ("nu=1", "Invalid argument: nu=1"),
            ("nots", "Invalid argument: nots"),
            ("ts!", "Invalid argument: ts!"),
            ("invso", "Invalid argument: invso"),
            ("ts=abc", "Number required after =: ts=abc"),
            ("ts=", "Number required after =: ts="),
            ("ts=0", "Argument must be positive: ts=0"),
            ("ts=10000", "Invalid argument: ts=10000"),
            ("so=-1", "Argument must be positive: so=-1"),
            ("scl=maybe", "signcolumn: expected auto, yes, or no"),
        ] {
            assert_eq!(error(&mut editor, args), expected, ":set {args}");
        }
        assert_eq!(editor.settings.editor.tab_width, 4, "nothing changed");
        assert_eq!(
            editor.settings.editor.scroll_off, scroll_off,
            "nothing changed"
        );
        assert!(editor.settings.editor.line_numbers, "nothing changed");
    }

    #[test]
    fn several_options_apply_in_order_and_stop_at_the_first_error() {
        let mut editor = editor();
        set(&mut editor, "nonu rnu so=3");
        assert!(!editor.settings.editor.line_numbers);
        assert!(editor.settings.editor.relative_numbers);
        assert_eq!(editor.settings.editor.scroll_off, 3);

        assert_eq!(
            error(&mut editor, "wrap bogus cul"),
            "Unknown option: bogus"
        );
        assert!(editor.settings.editor.wrap, "applied before the error");
        assert!(!editor.settings.editor.cursor_line, "not reached");
    }

    #[test]
    fn tabstop_also_changes_the_current_languages_own_width() {
        let width = |tab_width| LanguageConfig {
            tab_width: Some(tab_width),
            ..LanguageConfig::default()
        };
        let mut editor = editor();
        let languages = &mut editor.languages_config.languages;
        languages.insert("rust".to_string(), width(4));
        languages.insert("typescript".to_string(), width(2));
        editor.buffer_mut().path = Some("main.rs".into());
        assert_eq!(editor.get_effective_tab_width(), 4);

        set(&mut editor, "ts=8");

        assert_eq!(editor.get_effective_tab_width(), 8);
        assert_eq!(set(&mut editor, "ts?").as_deref(), Some("  tabstop=8"));
        assert_eq!(editor.settings.editor.tab_width, 8, "the default too");
        assert_eq!(
            editor.languages_config.get_tab_width("typescript"),
            Some(2),
            "other languages keep their width"
        );
    }

    #[test]
    fn turning_wrap_on_recomputes_the_scroll_for_the_wrapped_layout() {
        let mut editor = editor();
        editor.set_size(30, 6);
        editor.update_pane_rects();
        editor.replace_buffer_content(&format!("{}\n", "x".repeat(60)));
        editor.cursor.col = 50;
        editor.scroll_to_cursor();
        assert!(editor.h_offset > 20, "columns scrolled off without wrap");

        set(&mut editor, "wrap");

        // With wrap on, h_offset counts wrapped rows of the top line. The
        // line takes three rows here, so a stale column count would scroll
        // the whole line out of view.
        assert!(editor.h_offset < 3, "h_offset = {}", editor.h_offset);
    }

    #[test]
    fn showing_line_numbers_rescrolls_so_the_cursor_stays_in_view() {
        let mut editor = editor();
        editor.set_size(30, 6);
        editor.update_pane_rects();
        set(&mut editor, "nonu");
        editor.replace_buffer_content(&format!("{}\n", "x".repeat(60)));
        editor.cursor.col = 40;
        editor.scroll_to_cursor();
        let before = editor.h_offset;

        // The gutter grows, so the text area shrinks under the cursor.
        set(&mut editor, "nu");

        assert!(editor.h_offset > before);
        assert!(editor.cursor.col < editor.h_offset + editor.text_area_width());
    }

    #[test]
    fn fillchars_sets_the_end_of_buffer_filler() {
        let mut editor = editor();
        // Unset, the rich style's filler shows: a blank.
        assert_eq!(editor.settings.editor.fillchars.eob, None);
        assert_eq!(
            set(&mut editor, "fcs?").as_deref(),
            Some("  fillchars=eob: ")
        );

        set(&mut editor, "fillchars=eob:~");
        assert_eq!(editor.settings.editor.fillchars.eob, Some('~'));
        assert_eq!(editor.eob_fill(), '~');
        assert_eq!(
            set(&mut editor, "fillchars").as_deref(),
            Some("  fillchars=eob:~")
        );

        // Vim's escaped space, as typed on the command line.
        set(&mut editor, r"fcs=eob:\ ");
        assert_eq!(editor.settings.editor.fillchars.eob, Some(' '));
        set(&mut editor, "fcs=eob:·");
        assert_eq!(editor.eob_fill(), '·');

        // Like nvim: a comma can be the filler, a backslash before any
        // character is dropped, and the items Nevi does not draw are ignored.
        set(&mut editor, "fcs=eob:,");
        assert_eq!(editor.eob_fill(), ',');
        set(&mut editor, r"fcs=eob:\~");
        assert_eq!(editor.eob_fill(), '~');
        set(&mut editor, "fcs=vert:|,eob:x,fold:-");
        assert_eq!(editor.eob_fill(), 'x');

        // Empty goes back to the style's filler.
        set(&mut editor, "fcs=");
        assert_eq!(editor.settings.editor.fillchars.eob, None);
    }

    #[test]
    fn fillchars_rejects_what_it_cannot_draw() {
        let mut editor = editor();
        set(&mut editor, "fcs=eob:~");
        for (args, expected) in [
            ("fcs=bogus:x", "fillchars: unknown item bogus"),
            ("fcs=eob", "fillchars: expected item:char, got eob"),
            ("fcs=,", "fillchars: expected item:char, got ,"),
            // An empty item between two commas is an error in nvim too.
            ("fcs=eob:x,,eob:y", "fillchars: unknown item ,eob"),
            (
                "fcs=eob:",
                "fillchars: eob needs one single-width character",
            ),
            (
                "fcs=eob:ab",
                "fillchars: eob needs one single-width character",
            ),
            (
                "fcs=eob:中",
                "fillchars: eob needs one single-width character",
            ),
            ("nofcs", "Invalid argument: nofcs"),
        ] {
            assert_eq!(error(&mut editor, args), expected, ":set {args}");
        }
        assert_eq!(
            editor.settings.editor.fillchars.eob,
            Some('~'),
            "nothing changed"
        );
    }

    #[test]
    fn set_words_keep_backslash_escaped_spaces() {
        assert_eq!(
            set_words(r"nu fcs=eob:\  so=3"),
            ["nu", "fcs=eob: ", "so=3"]
        );
        assert_eq!(set_words(r"a\\ b"), [r"a\", "b"]);
        assert_eq!(set_words(r"a\b"), ["ab"]);
        assert_eq!(set_words(r"a\"), [r"a\"], "a trailing backslash stays");
        assert!(set_words("   ").is_empty());
    }
}
