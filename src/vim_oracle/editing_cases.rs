use super::OracleCase;

/// Editing cases verify both the resulting text and Vim's final cursor/mode.
/// Yank behavior is made observable by pasting the captured register contents.
pub(super) const EDITING_CASES: &[OracleCase] = &[
    OracleCase {
        name: "normal ctrl-c stays in normal mode",
        initial_text: "abc def\n",
        keys: "<C-c>",
    },
    OracleCase {
        name: "insert ctrl-o then ctrl-c stays in normal mode",
        initial_text: "abc def\n",
        keys: "i<C-o><C-c>",
    },
    OracleCase {
        name: "ctrl-c cancels the expression register prompt",
        initial_text: "abc def\n",
        keys: "\"=<C-c>x",
    },
    OracleCase {
        name: "ctrl-c cancels the insert expression register prompt",
        initial_text: "abc def\n",
        keys: "i<C-r>=<C-c>x<Esc>",
    },
    // Headless nvim ignores Ctrl-Z and :stop (checked on 0.11.3), so these pin
    // what Ctrl-Z does to the text, cursor, and mode. An nvim that really
    // stopped would freeze the test run, since it shares our process group.
    // The suspend request itself is pinned in terminal/tests/suspend.rs.
    OracleCase {
        name: "ctrl-z cancels a pending operator",
        initial_text: "abc def\n",
        keys: "d<C-z>w",
    },
    OracleCase {
        name: "ctrl-z drops a pending count",
        initial_text: "abc def\n",
        keys: "3<C-z>x",
    },
    OracleCase {
        name: "visual ctrl-z returns to normal mode",
        initial_text: "abc def\n",
        keys: "vl<C-z>",
    },
    OracleCase {
        name: "delete first char on second line",
        initial_text: "alpha\nbeta\n",
        keys: "j0x",
    },
    OracleCase {
        name: "append punctuation at line end",
        initial_text: "alpha\n",
        keys: "A!<Esc>",
    },
    OracleCase {
        name: "delete current line",
        initial_text: "alpha\nbeta\n",
        keys: "dd",
    },
    OracleCase {
        name: "counted char delete",
        initial_text: "abcdef\n",
        keys: "4x",
    },
    OracleCase {
        name: "del removes a digit from the normal count",
        initial_text: "abcdef\n",
        keys: "23<Del>x",
    },
    OracleCase {
        name: "del removes a digit from the motion count",
        initial_text: "abcdef\n",
        keys: "2d23<Del>l",
    },
    OracleCase {
        name: "counted line delete",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "2dd",
    },
    OracleCase {
        name: "delete to line end",
        initial_text: "alpha beta\n",
        keys: "wD",
    },
    OracleCase {
        name: "insert before cursor",
        initial_text: "alpha\n",
        keys: "iX<Esc>",
    },
    OracleCase {
        name: "append after cursor",
        initial_text: "alpha\n",
        keys: "aX<Esc>",
    },
    OracleCase {
        name: "open line below",
        initial_text: "alpha\n",
        keys: "ochild<Esc>",
    },
    OracleCase {
        name: "open line above",
        initial_text: "alpha\n",
        keys: "Oparent<Esc>",
    },
    OracleCase {
        name: "delete word",
        initial_text: "alpha beta\n",
        keys: "dw",
    },
    OracleCase {
        name: "delete enter motion",
        initial_text: "zero\n    one\n  two\nthree\n",
        keys: "d<CR>",
    },
    OracleCase {
        name: "change inner word",
        initial_text: "alpha beta\n",
        keys: "ciwdone<Esc>",
    },
    OracleCase {
        name: "change current line",
        initial_text: "  alpha beta\nsecond\n",
        keys: "ccreplacement<Esc>",
    },
    OracleCase {
        name: "change current line register shape",
        initial_text: "  alpha beta\nsecond\n",
        keys: "ccreplacement<Esc>p",
    },
    OracleCase {
        name: "counted line change",
        initial_text: "  alpha beta\nsecond\nthird\n",
        keys: "2ccreplacement<Esc>",
    },
    OracleCase {
        name: "undo indented line change",
        initial_text: "  alpha beta\nsecond\n",
        keys: "ccreplacement<Esc>u",
    },
    OracleCase {
        name: "redo indented line change",
        initial_text: "  alpha beta\nsecond\n",
        keys: "ccreplacement<Esc>u<C-r>",
    },
    OracleCase {
        name: "change to line end",
        initial_text: "alpha beta gamma\n",
        keys: "wCreplaced<Esc>",
    },
    OracleCase {
        name: "change to line end register shape",
        initial_text: "alpha beta gamma\n",
        keys: "wCreplaced<Esc>p",
    },
    OracleCase {
        name: "counted change to line end",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "2Creplaced<Esc>",
    },
    OracleCase {
        name: "counted change to line end past eof",
        initial_text: "alpha\n",
        keys: "2C",
    },
    OracleCase {
        name: "yank current line",
        initial_text: "alpha\nbeta\n",
        keys: "yyp",
    },
    OracleCase {
        name: "linewise yank without final newline",
        initial_text: "abc",
        keys: "yypp",
    },
    OracleCase {
        name: "linewise paste does not expose trailing newline as a line",
        initial_text: "",
        keys: "iabc<Esc>yypj",
    },
    OracleCase {
        name: "yank to line end",
        initial_text: "alpha\nbeta\n",
        keys: "YP",
    },
    OracleCase {
        name: "counted yank to line end",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "2YP",
    },
    OracleCase {
        name: "counted yank to line end past eof",
        initial_text: "alpha\n",
        keys: "x2Yp",
    },
    OracleCase {
        name: "paste after linewise yank",
        initial_text: "alpha\nbeta\n",
        keys: "ddp",
    },
    OracleCase {
        name: "paste before linewise yank",
        initial_text: "alpha\nbeta\n",
        keys: "ddP",
    },
    OracleCase {
        name: "delete to word end",
        initial_text: "alpha beta gamma\n",
        keys: "wde",
    },
    OracleCase {
        name: "delete to word end register shape",
        initial_text: "alpha beta gamma\n",
        keys: "wdep",
    },
    OracleCase {
        name: "delete to previous word start",
        initial_text: "alpha beta gamma\n",
        keys: "wdb",
    },
    OracleCase {
        name: "delete to previous word start register shape",
        initial_text: "alpha beta gamma\n",
        keys: "wdbp",
    },
    OracleCase {
        name: "delete with line-end motion",
        initial_text: "alpha beta gamma\n",
        keys: "wd$",
    },
    OracleCase {
        name: "counted delete with line-end motion",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "2d$",
    },
    OracleCase {
        name: "counted delete with line-end motion past eof",
        initial_text: "alpha\n",
        keys: "2d$",
    },
    OracleCase {
        name: "counted delete line-end register",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "2d$p",
    },
    OracleCase {
        name: "change around word",
        initial_text: "alpha beta gamma\n",
        keys: "wcawdone<Esc>",
    },
    OracleCase {
        name: "change around word register shape",
        initial_text: "alpha beta gamma\n",
        keys: "wcawdone<Esc>p",
    },
    OracleCase {
        name: "counted change around word before operator",
        initial_text: "alpha beta gamma delta\n",
        keys: "w2cawdone<Esc>",
    },
    OracleCase {
        name: "counted change around word after operator",
        initial_text: "alpha beta gamma delta\n",
        keys: "wc2awdone<Esc>",
    },
    OracleCase {
        name: "counted line yank",
        initial_text: "alpha\nbeta\ngamma\ndelta\n",
        keys: "3yyp",
    },
    OracleCase {
        name: "counted linewise paste",
        initial_text: "alpha\nbeta\n",
        keys: "dd2p",
    },
    OracleCase {
        name: "undo counted linewise paste",
        initial_text: "alpha\nbeta\n",
        keys: "dd2pu",
    },
    OracleCase {
        name: "redo counted linewise paste",
        initial_text: "alpha\nbeta\n",
        keys: "dd2pu<C-r>",
    },
    OracleCase {
        name: "undo counted linewise paste before",
        initial_text: "alpha\nbeta\n",
        keys: "dd2Pu",
    },
    OracleCase {
        name: "counted multiline linewise paste",
        initial_text: "alpha\nbeta\ngamma\ndelta\n",
        keys: "3yy2p",
    },
    OracleCase {
        name: "counted empty linewise paste",
        initial_text: "\nalpha\n",
        keys: "yy2p",
    },
    OracleCase {
        name: "counted characterwise paste",
        initial_text: "abcd\n",
        keys: "x2p",
    },
    OracleCase {
        name: "undo counted characterwise paste",
        initial_text: "abcd\n",
        keys: "x2pu",
    },
    OracleCase {
        name: "redo counted characterwise paste",
        initial_text: "abcd\n",
        keys: "x2pu<C-r>",
    },
    OracleCase {
        name: "counted characterwise paste before",
        initial_text: "abcd\n",
        keys: "x2P",
    },
    OracleCase {
        name: "counted characterwise paste after and move",
        initial_text: "abcd\n",
        keys: "x2gp",
    },
    OracleCase {
        name: "multiline characterwise paste after and move",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "2Ygp",
    },
    OracleCase {
        name: "counted characterwise paste before and move",
        initial_text: "abcd\n",
        keys: "x2gP",
    },
    // Fuzz-found: J/gJ on the last line must be a no-op. The old guard
    // counted the trailing rope sentinel as a joinable line and silently
    // deleted the file's final newline.
    OracleCase {
        name: "join on last line is a no-op",
        initial_text: "alpha\nbeta\n",
        keys: "GJ",
    },
    OracleCase {
        name: "join without space on last line is a no-op",
        initial_text: "alpha\nbeta\n",
        keys: "GgJ",
    },
    // No-EOL buffers must behave like Neovim ('fixendofline' default):
    // the buffer gains the missing final newline on load.
    OracleCase {
        name: "enter in insert at eof without trailing newline",
        initial_text: "abc",
        keys: "A<CR><Esc>",
    },
    OracleCase {
        name: "join on last line without trailing newline",
        initial_text: "alpha\nbeta",
        keys: "GJ",
    },
    // #294: an empty buffer (a new file) gets its final newline once text
    // goes in, and a blank line opened at its end stays a real line.
    OracleCase {
        name: "type into empty buffer",
        initial_text: "",
        keys: "ix<Esc>",
    },
    OracleCase {
        name: "open line below in empty buffer",
        initial_text: "",
        keys: "o<Esc>",
    },
    OracleCase {
        name: "open line above in empty buffer",
        initial_text: "",
        keys: "O<Esc>",
    },
    OracleCase {
        name: "enter in insert in empty buffer",
        initial_text: "",
        keys: "i<CR><Esc>",
    },
    OracleCase {
        name: "open line below after typing into empty buffer",
        initial_text: "",
        keys: "ix<Esc>o<Esc>",
    },
    OracleCase {
        name: "linewise put below into emptied buffer",
        initial_text: "",
        keys: "iabc<Esc>yy\"_ddp",
    },
    OracleCase {
        name: "linewise put above into emptied buffer",
        initial_text: "",
        keys: "iabc<Esc>yy\"_ddP",
    },
    // Replacing every line empties the buffer for a moment; the new text
    // brings its own final newline, so none may be added.
    OracleCase {
        name: "linewise put over the only line",
        initial_text: "abc\n",
        keys: "yyVp",
    },
    OracleCase {
        name: "linewise put over every line",
        initial_text: "a\nb\n",
        keys: "yyggVGp",
    },
    OracleCase {
        name: "uppercase to end of buffer",
        initial_text: "abc\n",
        keys: "gUG",
    },
    OracleCase {
        name: "toggle case to end of buffer",
        initial_text: "abc\n",
        keys: "g~G",
    },
    // gu/gU/g~/gc followed by a g-prefixed motion (gg, g_), and a count
    // typed before the operator as the line for G and gg.
    OracleCase {
        name: "uppercase to start of buffer",
        initial_text: "ab\ncd\nef\n",
        keys: "jjgUgg",
    },
    OracleCase {
        name: "lowercase to start of buffer",
        initial_text: "AB\nCD\nEF\n",
        keys: "jjgugg",
    },
    OracleCase {
        name: "toggle case to start of buffer",
        initial_text: "aB\ncD\neF\n",
        keys: "jjg~gg",
    },
    OracleCase {
        name: "count before gU makes G go to that line",
        initial_text: "ab\ncd\nef\n",
        keys: "2gUG",
    },
    OracleCase {
        name: "count before gU makes gg go to that line",
        initial_text: "ab\ncd\nef\n",
        keys: "jj2gUgg",
    },
    OracleCase {
        name: "uppercase to the last non-blank",
        initial_text: "abc def  \n",
        keys: "gUg_",
    },
    OracleCase {
        name: "count before gc makes gg go to that line",
        initial_text: "ab\ncd\nef\n",
        keys: "2gcgg",
    },
    OracleCase {
        name: "count before gc makes G go to that line",
        initial_text: "ab\ncd\nef\n",
        keys: "2gcG",
    },
    // Characterwise text put over a linewise selection gets its own line.
    OracleCase {
        name: "characterwise put over the only line",
        initial_text: "abc\n",
        keys: "ylVp",
    },
    OracleCase {
        name: "characterwise put over a middle line",
        initial_text: "a\nb\nc\n",
        keys: "yljVp",
    },
    OracleCase {
        name: "characterwise put over the last line",
        initial_text: "ab\ncd\n",
        keys: "ylGVp",
    },
    // Case-changing operators: gu/gU/g~ with a motion, the doubled line
    // forms, and the ~ quick toggle.
    OracleCase {
        name: "uppercase to word end",
        initial_text: "hello world\n",
        keys: "gUw",
    },
    OracleCase {
        name: "lowercase to word end",
        initial_text: "HELLO World\n",
        keys: "guw",
    },
    OracleCase {
        name: "toggle case to word end",
        initial_text: "Hello world\n",
        keys: "g~w",
    },
    OracleCase {
        name: "uppercase up to the assembly comment",
        initial_text: "ld ($C000),hl ; store text pointer in memory\n",
        keys: "gUt;",
    },
    OracleCase {
        name: "lowercase only the left side of an assignment",
        initial_text: "wire is_next_SETUP = (ns == SETUP);\n",
        keys: "gut=",
    },
    OracleCase {
        name: "uppercase through the second match",
        initial_text: "axbxcd\n",
        keys: "2gUfx",
    },
    OracleCase {
        name: "toggle case back through the match",
        initial_text: "alpha\n",
        keys: "$g~Fl",
    },
    OracleCase {
        name: "toggle case back to just after the match",
        initial_text: "alpha\n",
        keys: "$g~Tl",
    },
    OracleCase {
        name: "uppercase with a repeated till skips the adjacent match",
        initial_text: "ab;cd;ef\n",
        keys: "t;gU;",
    },
    OracleCase {
        name: "reversing a find to toggle case preserves its direction",
        initial_text: "axbxcd\n",
        keys: "2fxg~,;",
    },
    OracleCase {
        name: "a failed uppercase find remembers the target on the next line",
        initial_text: "abc\nox\n",
        keys: "gUfxj;",
    },
    OracleCase {
        name: "a case operator after delete cancels the delete",
        initial_text: "ab;cd;ef\n",
        keys: "dgUt;0",
    },
    OracleCase {
        name: "mixed case operators cancel before a find",
        initial_text: "abX;CdE\n",
        keys: "gUguf;0",
    },
    OracleCase {
        name: "repeated uppercase keeps the column for a following find",
        initial_text: "  abX;CdE\n",
        keys: "0gUgUf ",
    },
    OracleCase {
        name: "a pending delete prevents repeated uppercase",
        initial_text: "abX;CdE\n",
        keys: "dgUgU<Esc>",
    },
    OracleCase {
        name: "a pending comment prevents repeated uppercase",
        initial_text: "abX;CdE\n",
        keys: "gcgUgU<Esc>",
    },
    OracleCase {
        name: "counted lowercase keeps the column across lines",
        initial_text: "ABC\nDEF\n",
        keys: "$2gugu",
    },
    OracleCase {
        name: "repeated toggle returns to the first nonblank from the end of the line",
        initial_text: "  abX;CdE\n",
        keys: "$g~g~",
    },
    OracleCase {
        name: "counted toggle on the last line cancels",
        initial_text: "abX;CdE\n",
        keys: "2g~g~",
    },
    OracleCase {
        name: "uppercase entire line",
        initial_text: "hello World\nnext\n",
        keys: "gUU",
    },
    OracleCase {
        name: "lowercase entire line",
        initial_text: "HELLO World\nnext\n",
        keys: "guu",
    },
    OracleCase {
        name: "toggle case entire line",
        initial_text: "Hello World\nnext\n",
        keys: "g~~",
    },
    OracleCase {
        name: "toggle case single char",
        initial_text: "hello\n",
        keys: "~",
    },
    OracleCase {
        name: "counted toggle case",
        initial_text: "hello\n",
        keys: "3~",
    },
    // Substitute family: X deletes before the cursor, s/S replace and
    // enter insert.
    OracleCase {
        name: "delete char before cursor",
        initial_text: "abcdef\n",
        keys: "3lX",
    },
    OracleCase {
        name: "counted delete before cursor",
        initial_text: "abcdef\n",
        keys: "4l2X",
    },
    OracleCase {
        name: "substitute char",
        initial_text: "abc\n",
        keys: "sX<Esc>",
    },
    OracleCase {
        name: "counted substitute chars",
        initial_text: "abcdef\n",
        keys: "3sXY<Esc>",
    },
    OracleCase {
        name: "substitute line",
        initial_text: "  indented\nnext\n",
        keys: "Sfoo<Esc>",
    },
    OracleCase {
        name: "counted substitute lines",
        initial_text: "one\ntwo\nthree\nfour\n",
        keys: "2Sx<Esc>",
    },
    // :h w special case: dw on the buffer's last word deletes through the
    // end of that word; landing on a real final word stays exclusive.
    OracleCase {
        name: "delete word on last word of buffer",
        initial_text: "one two three\n",
        keys: "wwdw",
    },
    OracleCase {
        name: "delete word landing on short final word",
        initial_text: "one x\n",
        keys: "dw",
    },
    // Dot repeat: `.` replays the last change at the current cursor
    // position, with a typed count replacing the change's own count.
    OracleCase {
        name: "repeat char delete",
        initial_text: "abcdef\n",
        keys: "xl.",
    },
    OracleCase {
        name: "repeat delete word",
        initial_text: "one two three\n",
        keys: "dww.",
    },
    OracleCase {
        name: "repeat insert",
        initial_text: "alpha\nbeta\n",
        keys: "ihi <Esc>j0.",
    },
    OracleCase {
        name: "repeat change word",
        initial_text: "one two\nthree four\n",
        keys: "cwX<Esc>j0.",
    },
    OracleCase {
        name: "repeat with count override",
        initial_text: "abcdef\n",
        keys: "x3.",
    },
    OracleCase {
        name: "repeat keeps original count",
        initial_text: "abcdefgh\n",
        keys: "2x.",
    },
    OracleCase {
        name: "repeat remembers overridden count",
        initial_text: "abcdefghij\n",
        keys: "x3..",
    },
    OracleCase {
        name: "repeat open line below",
        initial_text: "alpha\n",
        keys: "oX<Esc>.",
    },
    OracleCase {
        name: "repeat after undo",
        initial_text: "ab\n",
        keys: "xu.",
    },
    OracleCase {
        name: "repeat paste",
        initial_text: "abc\n",
        keys: "ylp.",
    },
    OracleCase {
        name: "repeat toggle case",
        initial_text: "hello\n",
        keys: "~.",
    },
    OracleCase {
        name: "repeat replace char",
        initial_text: "abcd\n",
        keys: "rXl.",
    },
    OracleCase {
        name: "repeat join",
        initial_text: "a\nb\nc\nd\n",
        keys: "J.",
    },
    OracleCase {
        name: "repeat substitute",
        initial_text: "abc def\n",
        keys: "sX<Esc>w.",
    },
    OracleCase {
        name: "undo reverts whole repeated insert",
        initial_text: "alpha\n",
        keys: "ohi<Esc>.u",
    },
    OracleCase {
        name: "motion between change and repeat is not recorded",
        initial_text: "abc def\n",
        keys: "xww.",
    },
    // gi returns to where insert mode last stopped and resumes inserting.
    OracleCase {
        name: "go to last insert position and insert",
        initial_text: "alpha\nbeta\n",
        keys: "jA!<Esc>gggix<Esc>",
    },
    // Macros: record with q, replay with @, repeat with @@ and counts.
    OracleCase {
        name: "record and play macro",
        initial_text: "one\ntwo\nthree\n",
        keys: "qaxqj@a",
    },
    OracleCase {
        name: "replay last macro",
        initial_text: "one\ntwo\nthree\n",
        keys: "qaxqj@aj@@",
    },
    OracleCase {
        name: "counted macro play",
        initial_text: "abcdefgh\n",
        keys: "qaxq3@a",
    },
    OracleCase {
        name: "Q replays the last recorded macro",
        initial_text: "one\ntwo\nthree\n",
        keys: "qaxqjQ",
    },
    OracleCase {
        name: "counted Q replays the last recorded macro",
        initial_text: "abcdefgh\n",
        keys: "qaxq3Q",
    },
    OracleCase {
        name: "Q replays the last recorded macro, not the last played",
        initial_text: "abcd\nabcd\n",
        keys: "qaxqqbjqgg0@aQx",
    },
    OracleCase {
        name: "at at after Q repeats the macro Q played",
        initial_text: "abcd\nabcd\nabcd\n",
        keys: "qaxqqbjqgg0@aQ@@x",
    },
    OracleCase {
        name: "empty recording clears the macro register",
        initial_text: "abcdefgh\n",
        keys: "qaxqqaq@a",
    },
    OracleCase {
        name: "uppercase register appends to the macro",
        initial_text: "abcdefgh\n",
        keys: "qaxqqAlq@a",
    },
    OracleCase {
        name: "uppercase register records into an empty macro",
        initial_text: "abcdefgh\n",
        keys: "qAxq@a",
    },
    OracleCase {
        name: "empty uppercase recording keeps the macro",
        initial_text: "abcdefgh\n",
        keys: "qaxqqAq@a",
    },
    OracleCase {
        name: "control key does not start a recording",
        initial_text: "abcdef\n",
        keys: "q<C-a>qaxq@a",
    },
    OracleCase {
        name: "control key plays no macro",
        initial_text: "abcdef\n",
        keys: "qaxq@<C-a>",
    },
    // Registers, observed by pasting back.
    OracleCase {
        name: "named register yank and paste",
        initial_text: "alpha\nbeta\n",
        keys: "\"ayyj\"ap",
    },
    OracleCase {
        name: "control key names no register",
        initial_text: "abc\n",
        keys: "\"ayllx\"<C-a>p",
    },
    OracleCase {
        name: "named register append",
        initial_text: "one\ntwo\n",
        keys: "\"ayyj\"Ayygg\"ap",
    },
    OracleCase {
        name: "delete into named register",
        initial_text: "one two\n",
        keys: "\"adw\"ap",
    },
    OracleCase {
        name: "black hole delete keeps unnamed register",
        initial_text: "abc\ndef\n",
        keys: "yy\"_ddp",
    },
    OracleCase {
        name: "register zero keeps last yank after delete",
        initial_text: "abc\ndef\n",
        keys: "yydd\"0p",
    },
    // "0 holds the last yank, so it has to differ from the unnamed register
    // once something else was deleted or yanked into a named register.
    OracleCase {
        name: "register zero survives deleting another line",
        initial_text: "abc\ndef\n",
        keys: "yyjdd\"0p",
    },
    OracleCase {
        name: "register zero survives a characterwise delete",
        initial_text: "foo bar baz\n",
        keys: "yiwwdiw\"0P",
    },
    OracleCase {
        name: "named yank leaves register zero alone",
        initial_text: "abc\ndef\n",
        keys: "yyj\"ayy\"0p",
    },
    // Vim quirk: naming the unnamed register on a delete also writes "0,
    // and a linewise delete still shifts into "1.
    OracleCase {
        name: "explicit unnamed delete writes register zero",
        initial_text: "abc\ndef\n",
        keys: "yyj\"\"dd\"0p",
    },
    OracleCase {
        name: "explicit unnamed x writes register zero",
        initial_text: "abc\ndef\n",
        keys: "yyj\"\"x\"0p",
    },
    OracleCase {
        name: "explicit unnamed delete shifts into register one",
        initial_text: "abc\ndef\nghi\n",
        keys: "jj\"\"ddk\"1p",
    },
    // x and X honor a register like every other delete.
    OracleCase {
        name: "black hole x keeps unnamed register",
        initial_text: "abc\ndef\n",
        keys: "yyj\"_xp",
    },
    OracleCase {
        name: "x into named register",
        initial_text: "abcd\n",
        keys: "\"axx\"ap",
    },
    OracleCase {
        name: "x appends to named register",
        initial_text: "abcd\n",
        keys: "\"ax\"Ax\"aP",
    },
    OracleCase {
        name: "counted x into named register",
        initial_text: "abcd\n",
        keys: "\"a2x\"ap",
    },
    OracleCase {
        name: "black hole X keeps unnamed register",
        initial_text: "abc\ndef\n",
        keys: "yyj$\"_Xp",
    },
    OracleCase {
        name: "X into named register",
        initial_text: "abcd\n",
        keys: "$\"aX\"aP",
    },
    OracleCase {
        name: "last inserted text register",
        initial_text: "x\n",
        keys: "ihello<Esc>\".p",
    },
    // Insert-mode editing keys.
    OracleCase {
        name: "insert backspace deletes typed chars",
        initial_text: "z\n",
        keys: "ihello<BS><BS><Esc>",
    },
    OracleCase {
        name: "insert backspace joins lines at line start",
        initial_text: "foo\nbar\n",
        keys: "ji<BS><Esc>",
    },
    OracleCase {
        name: "insert Home moves to the start of the line",
        initial_text: "  alpha\n",
        keys: "$iX<Home>Y<Esc>",
    },
    OracleCase {
        name: "insert End moves past the end of the line",
        initial_text: "alpha\n",
        keys: "iX<End>Y<Esc>",
    },
    OracleCase {
        name: "insert Del deletes the character under the cursor",
        initial_text: "alpha\n",
        keys: "li<Del><Del>X<Esc>",
    },
    OracleCase {
        name: "insert Del at the end of a line joins the next line",
        initial_text: "foo\n  bar\n",
        keys: "A<Del>X<Esc>",
    },
    OracleCase {
        name: "insert Del at the end of the last line does nothing",
        initial_text: "foo\n",
        keys: "A<Del>X<Esc>",
    },
    OracleCase {
        name: "insert Del keeps the unnamed register",
        initial_text: "ab cd\n",
        keys: "yiwwi<Del><Esc>p",
    },
    OracleCase {
        name: "dot repeats an insert Del",
        initial_text: "abcdef\n",
        keys: "iX<Del><Esc>l.",
    },
    OracleCase {
        name: "dot after insert Home repeats only the new text",
        initial_text: "alpha\nbeta\n",
        keys: "AX<Home>Y<Esc>j.",
    },
    OracleCase {
        name: "undo after insert End takes back only the text after it",
        initial_text: "alpha\n",
        keys: "iX<End>Y<Esc>u",
    },
    OracleCase {
        name: "insert Home at the line start still starts a new undo step",
        initial_text: "alpha\n",
        keys: "i<Home>X<Home>Y<Esc>u",
    },
    OracleCase {
        name: "one undo takes back an insert Del and the typed text",
        initial_text: "foo\nbar\n",
        keys: "AX<Del>Y<Esc>u",
    },
    OracleCase {
        name: "insert ctrl-w deletes word before cursor",
        initial_text: "z\n",
        keys: "ifoo bar<C-w>baz<Esc>",
    },
    OracleCase {
        name: "insert ctrl-a repeats last inserted text",
        initial_text: "x\n",
        keys: "ihey<Esc>A<C-a><Esc>",
    },
    OracleCase {
        name: "insert ctrl-r pastes named register",
        initial_text: "hello\n",
        keys: "\"ayiwA <C-r>a<Esc>",
    },
    OracleCase {
        name: "insert ctrl-r with a control key pastes nothing",
        initial_text: "hello\n",
        keys: "\"byiwi<C-r><C-b><Esc>",
    },
    OracleCase {
        name: "ctrl-bracket exits insert like escape",
        initial_text: "z\n",
        keys: "iab<C-[>",
    },
    // Visual mode basics.
    OracleCase {
        name: "visual charwise delete",
        initial_text: "abcdef\n",
        keys: "vlld",
    },
    OracleCase {
        name: "visual linewise delete",
        initial_text: "one\ntwo\nthree\n",
        keys: "Vjd",
    },
    OracleCase {
        name: "visual block delete",
        initial_text: "abc\nabd\n",
        keys: "l<C-v>jd",
    },
    OracleCase {
        name: "escape cancels visual selection",
        initial_text: "abc\n",
        keys: "vll<Esc>x",
    },
    OracleCase {
        name: "reselect last visual selection",
        initial_text: "alpha\nbeta\n",
        keys: "vl<Esc>jgvd",
    },
    // Plain joins (the last-line no-op pins above cover the boundary).
    OracleCase {
        name: "join lines with space",
        initial_text: "foo\nbar\nbaz\n",
        keys: "J",
    },
    OracleCase {
        name: "counted join",
        initial_text: "a\nb\nc\nd\n",
        keys: "3J",
    },
    // A counted join is one change: a single undo restores every line.
    OracleCase {
        name: "counted join then undo",
        initial_text: "one\ntwo\nthree\nfour\n",
        keys: "3Ju",
    },
    OracleCase {
        name: "counted join without space then undo",
        initial_text: "one\ntwo\nthree\nfour\n",
        keys: "3gJu",
    },
    // [<Space> and ]<Space> (Neovim defaults) add blank lines around the
    // cursor line. Above pushes the cursor down with its text, keeping the
    // column; below leaves it alone. Count, dot repeat, and undo apply.
    OracleCase {
        name: "blank line below",
        initial_text: "one\ntwo\nthree\n",
        keys: "j]<Space>",
    },
    OracleCase {
        name: "blank line above moves with the text",
        initial_text: "one\ntwo\nthree\n",
        keys: "jll[<Space>",
    },
    OracleCase {
        name: "counted blank lines below",
        initial_text: "one\ntwo\nthree\n",
        keys: "j2]<Space>",
    },
    OracleCase {
        name: "counted blank lines above",
        initial_text: "one\ntwo\nthree\n",
        keys: "j2[<Space>",
    },
    OracleCase {
        name: "blank line below on last line",
        initial_text: "one\ntwo\n",
        keys: "G]<Space>",
    },
    OracleCase {
        name: "blank line below on last line without trailing newline",
        initial_text: "one\ntwo",
        keys: "G]<Space>",
    },
    OracleCase {
        name: "blank line above on first line",
        initial_text: "one\ntwo\n",
        keys: "[<Space>",
    },
    OracleCase {
        name: "dot repeats counted blank lines below",
        initial_text: "one\ntwo\n",
        keys: "2]<Space>.",
    },
    OracleCase {
        name: "undo removes counted blank lines above",
        initial_text: "one\ntwo\nthree\n",
        keys: "jll2[<Space>u",
    },
    OracleCase {
        name: "join without added space",
        initial_text: "foo \nbar\n",
        keys: "gJ",
    },
    // Linewise gp/gP land the cursor after the pasted text (the charwise
    // forms are pinned by the "characterwise paste ... and move" cases).
    OracleCase {
        name: "linewise paste after and move",
        initial_text: "one\ntwo\n",
        keys: "yygp",
    },
    OracleCase {
        name: "linewise paste before and move",
        initial_text: "one\ntwo\n",
        keys: "yygP",
    },
    // Issue #272: cw on a non-blank must not include the trailing
    // whitespace the w motion covers (:h cw special case).
    OracleCase {
        name: "change word excludes trailing spaces",
        initial_text: "abc def  # text\n",
        keys: "llllcwxyz<Esc>",
    },
    // On the last char of a word, cw changes just that char (unlike ce,
    // which would jump to the next word's end).
    OracleCase {
        name: "change word at last char of word",
        initial_text: "ab cd ef\n",
        keys: "lcwX<Esc>",
    },
    // With a count, the stand-still at word end consumes the first count.
    OracleCase {
        name: "counted change word from word end",
        initial_text: "ab cd ef\n",
        keys: "lc2wX<Esc>",
    },
    OracleCase {
        name: "counted change word excludes trailing spaces",
        initial_text: "abc def ghi jkl\n",
        keys: "c2wX<Esc>",
    },
    // On whitespace the special case does not apply; cw keeps the
    // exclusive w range and changes the blanks up to the next word.
    OracleCase {
        name: "change word on whitespace",
        initial_text: "ab   cd\n",
        keys: "llcwX<Esc>",
    },
    OracleCase {
        name: "change big word excludes trailing spaces",
        initial_text: "a.b c.d  e\n",
        keys: "cWX<Esc>",
    },
    OracleCase {
        name: "change word stops at punctuation boundary",
        initial_text: "abc# def\n",
        keys: "cwX<Esc>",
    },
    // t{char} under an operator covers everything before the character.
    OracleCase {
        name: "delete till char",
        initial_text: "foo(bar, baz)\n",
        keys: "dt(",
    },
    OracleCase {
        name: "delete till the next char",
        initial_text: "foo\n",
        keys: "dto",
    },
    OracleCase {
        name: "counted delete till char",
        initial_text: "xxaxxaxx\n",
        keys: "d2ta",
    },
    OracleCase {
        name: "yank till char",
        initial_text: "foo(bar, baz)\n",
        keys: "yt($p",
    },
    OracleCase {
        name: "dot repeats change till char",
        initial_text: "foo(bar)\nqux(quux)\n",
        keys: "ct(X<Esc>j0.",
    },
    OracleCase {
        name: "delete to the repeated till char",
        initial_text: "xxaxxaxx\n",
        keys: "tad;",
    },
    // Insert-mode <C-v> takes the next key literally (issue #281's repro
    // inserted "vy" instead of the 0x19 control byte).
    OracleCase {
        name: "ctrl-v inserts literal control char",
        initial_text: "\n",
        keys: "i<C-v><C-y><Esc>",
    },
    OracleCase {
        name: "ctrl-v inserts literal escape and insert continues",
        initial_text: "\n",
        keys: "iA<C-v><Esc>B<Esc>",
    },
    OracleCase {
        name: "ctrl-v inserts literal tab",
        initial_text: "\n",
        keys: "iA<C-v><Tab>B<Esc>",
    },
    // A literal CR stays inside its line (#297). Before, it split the line,
    // and Ctrl-U then sliced past the end of the shorter half and crashed.
    OracleCase {
        name: "ctrl-v enter inserts a literal carriage return",
        initial_text: "\n",
        keys: "iA<C-v><CR>B<Esc>",
    },
    OracleCase {
        name: "ctrl-u deletes typed text across a literal carriage return",
        initial_text: "\n",
        keys: "iab<C-v><CR>cd<C-u><Esc>",
    },
    // The literal path must bypass auto-pairs: Vim inserts a lone paren.
    OracleCase {
        name: "ctrl-v open paren inserts without auto pair",
        initial_text: "\n",
        keys: "i<C-v>(<Esc>",
    },
    OracleCase {
        name: "ctrl-q aliases ctrl-v literal insert",
        initial_text: "\n",
        keys: "i<C-v><C-y>x<C-q><C-y><Esc>",
    },
    // The literal must belong to the surrounding insert session for undo,
    // counts, and dot repeat.
    OracleCase {
        name: "undo removes literal insert with its session",
        initial_text: "\n",
        keys: "i<C-v><C-y><Esc>u",
    },
    OracleCase {
        name: "counted literal insert repeats the control char",
        initial_text: "\n",
        keys: "3i<C-v><C-y><Esc>",
    },
    OracleCase {
        name: "dot repeat replays literal insert",
        initial_text: "\n",
        keys: "i<C-v><C-y><Esc>.",
    },
    OracleCase {
        name: "dot repeat replays a literal carriage return",
        initial_text: "\n",
        keys: "iA<C-v><CR>B<Esc>.",
    },
    // Insert <C-y>/<C-e> copy the character in the cursor's screen column
    // from the line above/below, one per press. Texts are asymmetric so a
    // copy from the wrong line or column shows up in the snapshot.
    OracleCase {
        name: "insert ctrl-y copies char from line above",
        initial_text: "abc\nxyz\n",
        keys: "jli<C-y><Esc>",
    },
    OracleCase {
        name: "insert ctrl-e copies char from line below",
        initial_text: "abc\nxyz\n",
        keys: "li<C-e><Esc>",
    },
    // Each copy advances the cursor, so presses walk along the other line
    // and stop inserting once it runs out.
    OracleCase {
        name: "repeated ctrl-e walks along the line below",
        initial_text: "ab\nwxyz\n",
        keys: "A<C-e><C-e><C-e><Esc>",
    },
    // No line to copy from, or a line that ends before the column: Vim
    // beeps and stays in insert mode.
    OracleCase {
        name: "ctrl-y on the first line inserts nothing",
        initial_text: "abc\n",
        keys: "li<C-y>Q<Esc>",
    },
    OracleCase {
        name: "ctrl-e on the last line inserts nothing",
        initial_text: "abc\nxyz\n",
        keys: "jli<C-e>Q<Esc>",
    },
    OracleCase {
        name: "ctrl-e past the end of a shorter line inserts nothing",
        initial_text: "abcdef\nxy\n",
        keys: "4li<C-e>Q<Esc>",
    },
    // Columns are screen columns: a wide character counts for two, and a
    // character that spans the cursor column is copied whole.
    OracleCase {
        name: "ctrl-y matches wide characters by screen column",
        initial_text: "日本\nabcd\n",
        keys: "jlli<C-y><Esc>",
    },
    OracleCase {
        name: "ctrl-e from a wide character copies the char in its column",
        initial_text: "日本\nabcd\n",
        keys: "li<C-e><Esc>",
    },
    OracleCase {
        name: "ctrl-e inside a wide character copies the spanning char",
        initial_text: "abcd\n日本\n",
        keys: "3li<C-e><Esc>",
    },
    // Copied like a literal: no auto pair for a paren.
    OracleCase {
        name: "ctrl-e copies an open paren without auto pairing",
        initial_text: "x\n(\n",
        keys: "i<C-e><Esc>",
    },
    OracleCase {
        name: "undo removes ctrl-y copies with the session",
        initial_text: "abc\nxyz\n",
        keys: "ji<C-y><C-y><Esc>u",
    },
    OracleCase {
        name: "counted insert repeats the copied character",
        initial_text: "ab\ncd\n",
        keys: "3i<C-e><Esc>",
    },
    // Vim's redo buffer holds the copied character, not the key, so `.`
    // re-inserts the same text instead of copying from the new neighbour.
    OracleCase {
        name: "dot repeat re-inserts the copied character not the key",
        initial_text: "ab\ncd\nef\n",
        keys: "i<C-e><Esc>j.",
    },
    OracleCase {
        name: "dot after an insert arrow repeats the text typed after the move",
        initial_text: "original\n",
        keys: "ifoo<Left>bar<Esc>.",
    },
    OracleCase {
        name: "dot after an insert arrow with no more typing keeps the previous insert",
        initial_text: "original\n",
        keys: "ifoo<Left><Esc>.",
    },
    OracleCase {
        name: "a blocked insert arrow does not split dot repeat",
        initial_text: "original\n",
        keys: "Afoo<Right>bar<Esc>.",
    },
    OracleCase {
        name: "dot after a vertical insert arrow repeats only the new text",
        initial_text: "original\nsecond\n",
        keys: "ifoo<Down>bar<Esc>.",
    },
    // An insert arrow that moves the cursor also starts a new undo step, so
    // `u` takes back only the text typed after it (#508).
    OracleCase {
        name: "undo after an insert right arrow takes back only the text after it",
        initial_text: "abc\n",
        keys: "iX<Right>Y<Esc>u",
    },
    OracleCase {
        name: "undo after an insert left arrow takes back only the text after it",
        initial_text: "abc\n",
        keys: "iX<Left>Y<Esc>u",
    },
    OracleCase {
        name: "a second undo after an insert arrow takes back the text before it",
        initial_text: "abc\n",
        keys: "iX<Right>Y<Esc>uu",
    },
    // Ends with `0`: where redo leaves the cursor after any insert already
    // differs from Neovim (`aXY<Esc>u<C-r>` too), so only the text is checked.
    OracleCase {
        name: "redo after undoing the text typed after an insert arrow",
        initial_text: "abc\n",
        keys: "iX<Right>Y<Esc>u<C-r>0",
    },
    OracleCase {
        name: "every insert arrow that moves starts its own undo step",
        initial_text: "abc\n",
        keys: "iX<Right>Y<Right>Z<Esc>u",
    },
    OracleCase {
        name: "undo after an insert up arrow takes back only the text after it",
        initial_text: "abc\nabc\n",
        keys: "jiX<Up>Y<Esc>u",
    },
    OracleCase {
        name: "a blocked insert arrow keeps one undo step",
        initial_text: "abc\n",
        keys: "AX<Right>Y<Esc>u",
    },
    // Insert Ctrl-O ends the insert as a change of its own (as if <Esc> was
    // typed) and the one-shot command is its own change. Text typed after
    // it is redone like an `i` command, so a typed `.` or `@a` stays text;
    // replaying them as commands recursed until the stack overflowed (#338).
    OracleCase {
        name: "dot after ctrl-o repeats a typed dot as text",
        initial_text: "original\n",
        keys: "i<C-o>h.<Esc>.",
    },
    OracleCase {
        name: "counted dot after ctrl-o repeats the typed text",
        initial_text: "original\n",
        keys: "i<C-o>h.<Esc>3.",
    },
    OracleCase {
        name: "dot after ctrl-o inserts the typed text at the cursor",
        initial_text: "original\n",
        keys: "ifoo<C-o>0xyz<Esc>.",
    },
    OracleCase {
        name: "dot after ctrl-o keeps a typed macro call as text",
        initial_text: "original\n",
        keys: "i<C-o>h@a<Esc>.",
    },
    OracleCase {
        name: "dot after ctrl-o redoes the restarted insert as i",
        initial_text: "original\n",
        keys: "oabc<C-o>0X<Esc>.",
    },
    // Nothing typed after the one-shot command, so the insert before Ctrl-O
    // is still the last change. The trailing `k` would run as a one-shot
    // command and land in insert mode if `.` replayed the Ctrl-O itself.
    OracleCase {
        name: "dot after ctrl-o with nothing typed repeats the open line",
        initial_text: "original\n",
        keys: "oabc<C-o>0<Esc>.k",
    },
    OracleCase {
        name: "dot after ctrl-o with nothing typed repeats the append",
        initial_text: "original\n",
        keys: "A tail<C-o>0<Esc>.",
    },
    OracleCase {
        name: "dot after ctrl-o repeats the one-shot change",
        initial_text: "original\nsecond\n",
        keys: "i!<C-o>r#<Esc>j.",
    },
    OracleCase {
        name: "ctrl-o at end of line resumes after the replaced last character",
        initial_text: "original\n",
        keys: "A!<C-o>r#Z<Esc>",
    },
    OracleCase {
        name: "ctrl-o at end of line resumes at the end after typing",
        initial_text: "original\n",
        keys: "A!<C-o>zzZ<Esc>",
    },
    OracleCase {
        name: "ctrl-o dollar resumes after the last character",
        initial_text: "original\n",
        keys: "i!<C-o>$Z<Esc>",
    },
    OracleCase {
        name: "ctrl-o x on the last character resumes after the new last one",
        initial_text: "original\n",
        keys: "$i<C-o>xZ<Esc>",
    },
    OracleCase {
        name: "ctrl-o delete to end resumes after the remaining text",
        initial_text: "original\n",
        keys: "i!<C-o>DZ<Esc>",
    },
    OracleCase {
        name: "ctrl-o k from a longer line resumes after the shorter line",
        initial_text: "original\nsecond line\n",
        keys: "jA!<C-o>kZ<Esc>",
    },
    OracleCase {
        name: "ctrl-o h at end of line resumes where the cursor moved",
        initial_text: "original\n",
        keys: "A!<C-o>hZ<Esc>",
    },
    OracleCase {
        name: "ctrl-o zero at end of line resumes at the start",
        initial_text: "original\n",
        keys: "A!<C-o>0Z<Esc>",
    },
    OracleCase {
        name: "ctrl-o delete to line start on the last character stays before it",
        initial_text: "original\n",
        keys: "A!<C-o>d0Z<Esc>",
    },
    OracleCase {
        name: "j after leaving insert resumed by ctrl-o uses the new column",
        initial_text: "ab\na much longer line\n",
        keys: "A<C-o>yy<Esc>jiZ<Esc>",
    },
    OracleCase {
        name: "ctrl-o j from the end of a line keeps the column past it",
        initial_text: "ab\na much longer line\n",
        keys: "A<C-o>jZ<Esc>",
    },
    OracleCase {
        name: "ctrl-o yank after an earlier dollar stays before the last character",
        initial_text: "original\n",
        keys: "$i<C-o>yyZ<Esc>",
    },
    OracleCase {
        name: "ctrl-o k uses the current column, not one from before the insert",
        initial_text: "original\nsecond line\n",
        keys: "jA<Esc>ki<C-o>kZ<Esc>",
    },
    OracleCase {
        name: "ctrl-o caret on a one-character line resumes before the character",
        initial_text: "original\n",
        keys: "O!<C-o>^Z<Esc>",
    },
    OracleCase {
        name: "ctrl-o zero on a one-character line resumes before the character",
        initial_text: "original\n",
        keys: "o!<C-o>0Z<Esc>",
    },
    OracleCase {
        name: "dot after ctrl-o prefers text typed after the one-shot change",
        initial_text: "aaa\nbbb\nccc\n",
        keys: "i<C-o>r#zz<Esc>j0.",
    },
    // ]p and [p paste with the indent adjusted to the current line: the
    // first non-empty pasted line takes the current line's indent and the
    // rest keep their indent relative to it. Only "]p" pastes below; [p,
    // [P and ]P all paste above. Indents stay under 8 columns so Neovim's
    // noexpandtab never turns them into tabs.
    OracleCase {
        name: "bracket p pastes below with the current indent",
        initial_text: "  a\nb\n    c\n",
        keys: "jyyj]p",
    },
    OracleCase {
        name: "bracket open p pastes above with the current indent",
        initial_text: "  a\nb\n    c\n",
        keys: "jyyj[p",
    },
    OracleCase {
        name: "bracket open P pastes above with the current indent",
        initial_text: "  a\nb\n    c\n",
        keys: "jyyj[P",
    },
    OracleCase {
        name: "bracket close P pastes above with the current indent",
        initial_text: "  a\nb\n    c\n",
        keys: "jyyj]P",
    },
    OracleCase {
        name: "bracket p keeps relative indent and clamps at zero",
        initial_text: "    x\n      y\n\n  z\nq\n",
        keys: "4yyG]p",
    },
    OracleCase {
        name: "bracket p reindents whitespace-only lines",
        initial_text: "  a\n   \n  b\n    q\n",
        keys: "3yyG]p",
    },
    OracleCase {
        name: "bracket p onto an empty line removes the indent",
        initial_text: "    x\n  y\n\n",
        keys: "yyG]p",
    },
    OracleCase {
        name: "bracket p with a charwise register pastes like p",
        initial_text: "ab\n    cd\n",
        keys: "ylj]p",
    },
    // Neovim's nostartofline default: a counted G keeps column 0, so the
    // charwise put lands after the first space, not after the `c`.
    OracleCase {
        name: "bracket p charwise keeps the column counted G lands on",
        initial_text: "  a\nb\n    c\n",
        keys: "2Gyl3G]p",
    },
    // A multi-line charwise register keeps its first line merged into the
    // current line untouched; the lines after it get the indent fix, with
    // the first of them taking the current line's indent. Not covered: a
    // charwise register whose LAST line is empty or whitespace-only. Vim
    // re-indents that merged line including the tail's own whitespace;
    // Nevi leaves the tail alone. Rare enough to leave undone.
    OracleCase {
        name: "bracket p with a multiline charwise register",
        initial_text: "ab\ncd\n    q\n",
        keys: "vjyG]p",
    },
    // Plain multi-line charwise puts leave the cursor on the first pasted
    // character. `p` used to land one column right of it (single-line math
    // applied to multi-line text); `P` was already right.
    OracleCase {
        name: "multiline charwise paste after leaves cursor at its start",
        initial_text: "ab\ncd\n    q\n",
        keys: "vjyGp",
    },
    OracleCase {
        name: "multiline charwise paste before leaves cursor at its start",
        initial_text: "ab\ncd\n    q\n",
        keys: "vjyGP",
    },
    OracleCase {
        name: "counted bracket p indents every copy",
        initial_text: "  a\nb\n    c\n",
        keys: "jyyj3]p",
    },
    OracleCase {
        name: "bracket p from a named register",
        initial_text: "  a\nb\n    c\n",
        keys: "j\"ayyj\"a]p",
    },
    OracleCase {
        name: "undo bracket p",
        initial_text: "  a\nb\n    c\n",
        keys: "jyyj]pu",
    },
    OracleCase {
        name: "dot repeat bracket p",
        initial_text: "a\n  b\n    c\n",
        keys: "yyj]pj.",
    },
    // & repeats the last :s on the cursor line, a count covers that many
    // lines, and g& repeats it on every line (`:%s//~/&`). Both keep the
    // flags: Neovim maps & to `:&&` by default, which the oracle's
    // `nvim -u NONE` still loads. Patterns stay literal so Neovim's regex
    // engine sees the same text.
    OracleCase {
        name: "ampersand repeats the last substitute on the current line",
        initial_text: "a a\na a\n",
        keys: ":s/a/b/<CR>j&",
    },
    OracleCase {
        name: "ampersand keeps the global flag like neovim",
        initial_text: "a a\na a\n",
        keys: ":s/a/b/g<CR>j&",
    },
    OracleCase {
        name: "counted ampersand covers that many lines",
        initial_text: "a\na\na\na\na\n",
        keys: ":s/a/b/<CR>j3&",
    },
    OracleCase {
        name: "g ampersand repeats on every line with the flags",
        initial_text: "a a\na a\nx\na a\n",
        keys: ":s/a/b/g<CR>g&",
    },
    OracleCase {
        name: "g ampersand after ampersand still has the flags",
        initial_text: "a a a\na a a\na a a\n",
        keys: ":s/a/b/g<CR>j&g&",
    },
    OracleCase {
        name: "ampersand with no previous substitute does nothing",
        initial_text: "a\n",
        keys: "&",
    },
    OracleCase {
        name: "ampersand with no match leaves the cursor",
        initial_text: "a\nx\n",
        keys: ":s/a/b/<CR>j$&",
    },
    // :s itself leaves the cursor on the first non-blank of the last line
    // it changed; Nevi used to leave it where it was.
    OracleCase {
        name: "substitute moves to the first non-blank of the changed line",
        initial_text: "  a a\n",
        keys: "$:s/a/b/<CR>",
    },
    OracleCase {
        name: "file substitute moves to the last changed line",
        initial_text: "a\nx\na\nx\n",
        keys: ":%s/a/b/<CR>",
    },
    OracleCase {
        name: "undo ampersand",
        initial_text: "a a\na a\n",
        keys: ":s/a/b/<CR>j&u",
    },
    // & runs an Ex command underneath, and `.` never repeats those: with
    // no earlier change it does nothing, and with one it repeats that.
    OracleCase {
        name: "dot repeat after ampersand",
        initial_text: "a\na\na\n",
        keys: ":s/a/b/<CR>j&j.",
    },
    OracleCase {
        name: "dot repeat skips ampersand back to the earlier change",
        initial_text: "za\nza\nza\n",
        keys: "x:s/a/b/<CR>j&j.",
    },
    // Edge cases: the pattern is remembered even when :s found nothing,
    // an empty & must not swallow the next undo, a count past the end
    // stops at the last line, and g& with nothing remembered is a no-op.
    OracleCase {
        name: "substitute with no match is still remembered",
        initial_text: "a\nq\n",
        keys: ":s/q/y/<CR>j&",
    },
    OracleCase {
        name: "undo after a no-match ampersand undoes the substitute",
        initial_text: "a\nx\n",
        keys: ":s/a/b/<CR>j&u",
    },
    OracleCase {
        name: "counted ampersand past the end is an invalid range",
        initial_text: "a\na\n",
        keys: ":s/a/b/<CR>j9&",
    },
    OracleCase {
        name: "g ampersand with no previous substitute does nothing",
        initial_text: "a\n",
        keys: "g&",
    },
    OracleCase {
        name: "substitute cursor uses character columns after multibyte",
        initial_text: "  é a\n",
        keys: "$:s/a/b/<CR>",
    },
    OracleCase {
        name: "global substitute whose replacement contains the pattern",
        initial_text: "a a\n",
        keys: ":s/a/aa/g<CR>",
    },
    OracleCase {
        name: "at colon repeats the last ex command",
        initial_text: "a\nb\nc\n",
        keys: ":3<CR>gg@:",
    },
    OracleCase {
        name: "counted at colon repeats the last ex command",
        initial_text: "aaa\n",
        keys: ":s/a/b/<CR>2@:",
    },
    OracleCase {
        name: "at at repeats the last ex command",
        initial_text: "a\nb\nc\n",
        keys: ":3<CR>gg@:gg@@",
    },
    OracleCase {
        name: "counted at colon undoes as one step",
        initial_text: "aaaa\n",
        keys: ":s/a/b/<CR>3@:u",
    },
    OracleCase {
        name: "dot after at colon repeats the last normal change",
        initial_text: "aaaa\n",
        keys: ":s/a/b/<CR>x@:.",
    },
    OracleCase {
        name: "counted insert drops its count after an arrow key",
        initial_text: "abc\n",
        keys: "3iX<Right>Y<Esc>",
    },
    OracleCase {
        name: "counted append drops its count after an arrow key",
        initial_text: "abc\n",
        keys: "3aX<Right>Y<Esc>",
    },
    OracleCase {
        name: "counted open line drops its count after an arrow key",
        initial_text: "abc\n",
        keys: "3oX<Left>Y<Esc>",
    },
    OracleCase {
        name: "counted insert keeps its count after a blocked arrow",
        initial_text: "abc\n",
        keys: "3i<Left>X<Esc>",
    },
    // `%` under an operator is inclusive whichever way it jumps (:h %).
    // Most of these jump back to an earlier bracket, so the character under
    // the cursor is included too (#575).
    OracleCase {
        name: "d percent from a closing bracket deletes both brackets",
        initial_text: "f(a, [b])\n",
        keys: "$d%",
    },
    OracleCase {
        name: "c percent from a closing bracket changes both brackets",
        initial_text: "f(a, [b])\n",
        keys: "$c%!<Esc>",
    },
    OracleCase {
        name: "d percent from an inner closing bracket deletes both brackets",
        initial_text: "f(a, [b])\n",
        keys: "$hd%",
    },
    OracleCase {
        name: "d percent before a closing bracket deletes back to its partner",
        initial_text: "f(a, [b])\n",
        keys: "$hhd%",
    },
    OracleCase {
        name: "y percent from a closing bracket moves to the opening bracket",
        initial_text: "x = [1, 2]\n",
        keys: "$y%P",
    },
    OracleCase {
        name: "y back word moves to the start of the yanked text",
        initial_text: "abc def\n",
        keys: "$yb",
    },
    OracleCase {
        name: "d percent inside brackets deletes back to the opening bracket",
        initial_text: "(a) b\n",
        keys: "ld%",
    },
    OracleCase {
        name: "d percent before a closing bracket across lines",
        initial_text: "a (b\nc) d\n",
        keys: "jd%",
    },
    OracleCase {
        name: "d percent from a closing bracket across lines",
        initial_text: "a (b\nc) d\n",
        keys: "jld%",
    },
    OracleCase {
        name: "d percent from an opening bracket deletes both brackets",
        initial_text: "(a) b\n",
        keys: "d%",
    },
];
