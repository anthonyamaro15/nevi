use super::OracleCase;

/// Visual-mode operator cases, verified against real Neovim: the case
/// operators in both spellings (`u`/`U`/`~` and `gu`/`gU`/`g~`), `r{char}`,
/// and `J`/`gJ`, across charwise, linewise, and blockwise selections. The
/// cursor position after each operator is part of the snapshot, so these
/// also pin where Vim leaves the cursor.
pub(super) const VISUAL_CASES: &[OracleCase] = &[
    OracleCase {
        name: "visual underscore deletes back to the first nonblank",
        initial_text: "  alpha\n",
        keys: "$v_d",
    },
    OracleCase {
        name: "visual counted underscore extends to the target line",
        initial_text: "alpha\n  beta\ngamma\n",
        keys: "v2_d",
    },
    OracleCase {
        name: "visual zero without a count selects back to column zero",
        initial_text: "  alpha\n",
        keys: "$v0d",
    },
    OracleCase {
        name: "visual count ending in zero extends horizontally",
        initial_text: "abcdefghijklmnop\n",
        keys: "v10ld",
    },
    OracleCase {
        name: "visual End deletes through the line break",
        initial_text: "abc def\nxyz\n",
        keys: "v<End>d",
    },
    OracleCase {
        name: "visual Home deletes back to the start of the line",
        initial_text: "abc def\nxyz\n",
        keys: "$v<Home>d",
    },
    OracleCase {
        name: "visual line Home keeps the whole line selected",
        initial_text: "abc def\nxyz\n",
        keys: "$V<Home>d",
    },
    OracleCase {
        name: "visual block End deletes to the end of each line",
        initial_text: "abc def\nxy\n",
        keys: "<C-v>j<End>d",
    },
    OracleCase {
        name: "counted visual End includes the target line break",
        initial_text: "abc\ndef\nghi\n",
        keys: "v2<End>d",
    },
    OracleCase {
        name: "visual End selection survives reselect after moving",
        initial_text: "abc def\nxy\n",
        keys: "v<End><Esc>jgvd",
    },
    OracleCase {
        name: "visual block End keeps the short row as the left edge on reselect",
        initial_text: "abc def\nxy\n",
        keys: "3l<C-v>j<End><Esc>gg0gvd",
    },
    OracleCase {
        name: "moving right at visual block End preserves the line ends",
        initial_text: "abc def\nxy\n",
        keys: "<C-v><End>jld",
    },
    OracleCase {
        name: "visual k on the first line keeps the cursor on the last character",
        initial_text: "ab\n\ncd\n",
        keys: "gg$vkd",
    },
    OracleCase {
        name: "visual j on the last line keeps the cursor on the last character",
        initial_text: "five\n",
        keys: "$vjhd",
    },
    OracleCase {
        name: "visual iw on the line break keeps the selection",
        initial_text: "one two\nx\nfive\n",
        keys: "Gv$iwd",
    },
    OracleCase {
        name: "visual aW on the line break keeps the selection",
        initial_text: "one two\nx\nfive\n",
        keys: "Gv$aWd",
    },
    OracleCase {
        name: "visual half page up on the first line keeps the cursor on the line break",
        initial_text: "ab\n\ncd\n",
        keys: "ggv$<C-u>hd",
    },
    OracleCase {
        name: "visual half page down on the last line keeps the cursor on the line break",
        initial_text: "ab\n\ncd\n",
        keys: "Gv$<C-d>hd",
    },
    OracleCase {
        name: "visual percent on the line break matches the bracket before it",
        initial_text: "if (x) {\n  y\n}\nz\n",
        keys: "V$%d",
    },
    OracleCase {
        name: "visual percent from a closing bracket selects both brackets",
        initial_text: "f(a, [b])\n",
        keys: "$v%d",
    },
    // Case operators.
    OracleCase {
        name: "visual lowercase charwise",
        initial_text: "ABC DEF\n",
        keys: "lvlu",
    },
    OracleCase {
        name: "visual uppercase linewise",
        initial_text: "abc\ndef\nghi\n",
        keys: "jVjU",
    },
    OracleCase {
        name: "visual uppercase linewise from mid column",
        initial_text: "abc\ndef\n",
        keys: "lVjU",
    },
    OracleCase {
        name: "visual toggle case block",
        initial_text: "aBc\nDeF\nghi\n",
        keys: "l<C-v>j~",
    },
    OracleCase {
        name: "visual toggle case across lines",
        initial_text: "abc\ndef\n",
        keys: "lvj~",
    },
    OracleCase {
        name: "visual g-lowercase charwise",
        initial_text: "ABC DEF\n",
        keys: "wvlgu",
    },
    OracleCase {
        name: "visual g-uppercase linewise",
        initial_text: "abc\ndef\n",
        keys: "VjgU",
    },
    OracleCase {
        name: "visual g-toggle case charwise",
        initial_text: "aBc dEf\n",
        keys: "v$g~",
    },
    OracleCase {
        name: "visual g-uppercase block",
        initial_text: "abc\ndef\nghi\n",
        keys: "l<C-v>jlgU",
    },
    OracleCase {
        name: "visual g with ctrl-u changes nothing",
        initial_text: "ABC\n",
        keys: "vlg<C-u>",
    },
    OracleCase {
        name: "visual g with ctrl-g stays on the line",
        initial_text: "one\ntwo\n",
        keys: "jvg<C-g>",
    },
    OracleCase {
        name: "visual g with ctrl-v keeps the selection charwise",
        initial_text: "abc\n",
        keys: "vlg<C-v>",
    },
    // r{char} replaces every selected character.
    OracleCase {
        name: "visual replace charwise",
        initial_text: "abcdef\n",
        keys: "lvlrx",
    },
    OracleCase {
        name: "visual replace across lines keeps newlines",
        initial_text: "abc\ndef\n",
        keys: "lvjrx",
    },
    OracleCase {
        name: "visual replace linewise",
        initial_text: "ab cd\nef\nx\n",
        keys: "Vjr-",
    },
    OracleCase {
        name: "visual replace block",
        initial_text: "abcd\nefgh\nijkl\n",
        keys: "l<C-v>jlrx",
    },
    OracleCase {
        name: "visual replace block skips short lines",
        initial_text: "abcd\nef\nijkl\n",
        keys: "ll<C-v>jjlrx",
    },
    OracleCase {
        name: "visual replace with multibyte char",
        initial_text: "abc\n",
        keys: "vlré",
    },
    OracleCase {
        name: "visual replace with a control key",
        initial_text: "abcd\n",
        keys: "vlr<C-z>",
    },
    OracleCase {
        name: "visual replace then undo",
        initial_text: "abcdef\n",
        keys: "vllrxu",
    },
    // J and gJ join the selected lines, at least two.
    OracleCase {
        name: "visual join two lines",
        initial_text: "one\ntwo\nthree\n",
        keys: "VjJ",
    },
    OracleCase {
        name: "visual join three lines",
        initial_text: "one\ntwo\nthree\nfour\n",
        keys: "VjjJ",
    },
    OracleCase {
        name: "visual join single line selection joins with next",
        initial_text: "one\ntwo\nthree\n",
        keys: "VJ",
    },
    OracleCase {
        name: "visual join charwise across lines",
        initial_text: "one\ntwo\nthree\n",
        keys: "lvjJ",
    },
    OracleCase {
        name: "visual join strips leading whitespace",
        initial_text: "one\n    two\n",
        keys: "VjJ",
    },
    OracleCase {
        name: "visual join without spaces keeps whitespace",
        initial_text: "one\n    two\n",
        keys: "VjgJ",
    },
    OracleCase {
        name: "visual join on last line does nothing",
        initial_text: "one\ntwo\n",
        keys: "jVJ",
    },
    OracleCase {
        name: "visual join then undo",
        initial_text: "one\ntwo\nthree\n",
        keys: "VjjJu",
    },
    // Block `O` and `o` keep the cursor on its line. Vim moves both corners
    // with coladvance, so a corner never lands past the end of a short line.
    OracleCase {
        name: "visual block O onto an empty line",
        initial_text: "hello world\n\n",
        keys: "w<C-v>jO",
    },
    OracleCase {
        name: "visual block O then o from an empty line",
        initial_text: "h\u{e9}llo w\u{f6}rld\n\n",
        keys: "wVj<C-v>oOo",
    },
    OracleCase {
        name: "visual block O then o onto a short line",
        initial_text: "ab\nabcdefgh\n",
        keys: "<C-v>jllllllOo",
    },
    OracleCase {
        name: "visual block O keeps the block width",
        initial_text: "hello world\n\nhello world\n",
        keys: "w<C-v>jjOd",
    },
    OracleCase {
        name: "visual block O twice returns to the start",
        initial_text: "abcdef\nabcdef\n",
        keys: "l<C-v>jllOO",
    },
    // Uppercase Visual operators: Y, D, X, C, R, P.
    OracleCase {
        name: "visual uppercase yank charwise yanks whole lines",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "llvjYGp",
    },
    OracleCase {
        name: "visual uppercase yank linewise",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "lVjYGp",
    },
    OracleCase {
        name: "visual block Y yanks block",
        initial_text: "aXc\naXd\n123\n456\n",
        keys: "l<C-v>jYjj<C-v>jP",
    },
    OracleCase {
        name: "visual uppercase yank moves cursor to start of first yanked line",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "jllvjY",
    },
    OracleCase {
        name: "visual uppercase D charwise deletes whole lines",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "llvjD",
    },
    OracleCase {
        name: "visual uppercase D linewise",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "jVD",
    },
    OracleCase {
        name: "visual block D deletes from left edge to line end",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "ll<C-v>jlD",
    },
    OracleCase {
        name: "visual block D skips short lines",
        initial_text: "abcdef\nx\nghijkl\n",
        keys: "ll<C-v>jjD",
    },
    OracleCase {
        name: "visual block D then undo",
        initial_text: "abcdef\nx\nghijkl\n",
        keys: "ll<C-v>jjDu",
    },
    OracleCase {
        name: "visual uppercase D then undo",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "llvjDu",
    },
    OracleCase {
        name: "visual uppercase X charwise deletes whole lines",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "llvjX",
    },
    OracleCase {
        name: "visual uppercase X linewise",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "jVjX",
    },
    OracleCase {
        name: "visual block X deletes block",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "ll<C-v>jX",
    },
    OracleCase {
        name: "visual uppercase C charwise changes whole lines",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "llvjCdone<Esc>",
    },
    OracleCase {
        name: "visual uppercase C linewise",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "VjCdone<Esc>",
    },
    OracleCase {
        name: "visual uppercase C then undo",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "VjCdone<Esc>u",
    },
    OracleCase {
        name: "visual block C changes from left edge to line end across block",
        initial_text: "alpha\nbravo\ncharlie\n",
        keys: "l<C-v>jjCXY<Esc>",
    },
    OracleCase {
        name: "visual block C with empty insert deletes to line end",
        initial_text: "alpha\nbravo\n",
        keys: "ll<C-v>jC<Esc>",
    },
    OracleCase {
        name: "visual block C skips short lines",
        initial_text: "abcdef\nx\nghijkl\n",
        keys: "ll<C-v>jjCXY<Esc>",
    },
    OracleCase {
        name: "visual block C appends to line ending at left edge",
        initial_text: "abcdef\nab\nghijkl\n",
        keys: "ll<C-v>jjCXY<Esc>",
    },
    OracleCase {
        name: "visual block c skips short lines",
        initial_text: "abcdef\nx\nghijkl\n",
        keys: "ll<C-v>jjcXY<Esc>",
    },
    OracleCase {
        name: "visual block c appends to line ending at left edge",
        initial_text: "abcdef\nab\nghi\n",
        keys: "ll<C-v>jjcXY<Esc>",
    },
    OracleCase {
        name: "visual uppercase R charwise changes whole lines",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "llvjRdone<Esc>",
    },
    OracleCase {
        name: "visual uppercase R linewise",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "VjRdone<Esc>",
    },
    OracleCase {
        name: "visual block R changes whole lines",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "l<C-v>jRdone<Esc>",
    },
    OracleCase {
        name: "visual uppercase R then undo",
        initial_text: "alpha\nbeta\ngamma\n",
        keys: "VjRdone<Esc>u",
    },
    OracleCase {
        name: "visual uppercase P charwise keeps unnamed register",
        initial_text: "one two three\n",
        keys: "yiwwvePwveP",
    },
    OracleCase {
        name: "visual uppercase P keeps unnamed register for normal paste",
        initial_text: "one two\n",
        keys: "yiwwveP$p",
    },
    OracleCase {
        name: "visual uppercase P linewise keeps unnamed register",
        initial_text: "  alpha\n  beta\n  gamma\n",
        keys: "yyjVPjVP",
    },
    OracleCase {
        name: "visual block P keeps unnamed register",
        initial_text: "aXc\naXd\n123\n456\n789\n012\n",
        keys: "l<C-v>jyjj<C-v>jPjj<C-v>jP",
    },
    OracleCase {
        name: "visual uppercase P then undo",
        initial_text: "one two\n",
        keys: "yiwwvePu",
    },
    // `*` and `#` search for the selected text as plain text (Neovim's
    // default `xmap *` / `xmap #`).
    OracleCase {
        name: "visual star searches forward for the selection",
        initial_text: "foo bar\nbar foo\nfoo\n",
        keys: "wviw*",
    },
    OracleCase {
        name: "visual hash searches backward for the selection",
        initial_text: "foo bar\nbar foo\nfoo\n",
        keys: "jviw#",
    },
    OracleCase {
        name: "visual star matches inside longer words",
        initial_text: "foobar\nfoo\nfoobar\n",
        keys: "vll*",
    },
    OracleCase {
        name: "visual star matches punctuation literally",
        initial_text: "a.b\naxb\na.b\n",
        keys: "vll*",
    },
    OracleCase {
        name: "visual star then n repeats the selected text",
        initial_text: "foo bar\nbar foo\nfoo bar\n",
        keys: "wviw*n",
    },
    OracleCase {
        name: "visual hash then n keeps searching backward",
        initial_text: "ab x\nab y\nab z\n",
        keys: "Gvl#n",
    },
    OracleCase {
        name: "visual hash with the cursor on the selection start",
        initial_text: "ab x\nab y\nab z\n",
        keys: "Gvlo#",
    },
    OracleCase {
        name: "visual star with a count skips matches",
        initial_text: "ab\nab\nab\nab\n",
        keys: "vl2*",
    },
    OracleCase {
        name: "visual hash with a count skips matches",
        initial_text: "ab\nab\nab\nab\n",
        keys: "Gvl2#",
    },
    OracleCase {
        name: "visual star leaves the unnamed register alone",
        initial_text: "foo bar\nbar\n",
        keys: "yiwwviw*P",
    },
    OracleCase {
        name: "visual line star searches for the whole line",
        initial_text: "foo\nfoo bar\nfoo\n",
        keys: "V*",
    },
    OracleCase {
        name: "visual star keeps word boundary atoms in the selection literal",
        initial_text: "\\<foo\\> a\nfoo\n\\<foo\\>\n",
        keys: "vE*",
    },
    OracleCase {
        name: "visual star on an empty line keeps the cursor",
        initial_text: "x\n\nfoo\n\ny\n",
        keys: "jv*",
    },
    OracleCase {
        name: "visual hash on the only match stays on the selection",
        initial_text: "foo bar\nbaz\n",
        keys: "wviw#",
    },
    // Visual Block `A` pads short lines to the block's right edge (:h v_b_A).
    OracleCase {
        name: "visual block A pads a short line in the block",
        initial_text: "abcdef\na\nabcdef\n",
        keys: "l<C-v>jjAX<Esc>",
    },
    OracleCase {
        name: "visual block A pads a short line two columns",
        initial_text: "abcdef\na\nabcdef\n",
        keys: "ll<C-v>jjAX<Esc>",
    },
    OracleCase {
        name: "visual block A pads an empty line in the block",
        initial_text: "abcdef\n\nabcdef\n",
        keys: "l<C-v>jjAX<Esc>",
    },
    OracleCase {
        name: "visual block A pads when the short line is the top line",
        initial_text: "a\nabcdef\nabcdef\n",
        keys: "jjl<C-v>kkAX<Esc>",
    },
    OracleCase {
        name: "visual block dollar A appends at each line end without padding",
        initial_text: "abcdef\na\nabcdef\n",
        keys: "l<C-v>jj$AX<Esc>",
    },
    OracleCase {
        name: "visual block A pads when the bottom line reaches the block edge without dollar",
        initial_text: "abcdef\na\nabcdef\n",
        keys: "lllll<C-v>jjAX<Esc>",
    },
    OracleCase {
        name: "visual block dollar A before selecting the block appends at line ends",
        initial_text: "abcdef\na\nabcdef\n",
        keys: "$<C-v>jjAX<Esc>",
    },
    OracleCase {
        name: "visual block I inserts on each line and exits to top left",
        initial_text: "alpha\nbravo\ncharlie\n",
        keys: "l<C-v>jjIXY<Esc>",
    },
    OracleCase {
        name: "visual block A appends after the block edge and exits to top left",
        initial_text: "alpha\nbravo\ncharlie\n",
        keys: "l<C-v>jjlA_<Esc>",
    },
    OracleCase {
        name: "visual block A padding then undo restores whole edit",
        initial_text: "abcdef\na\nabcdef\n",
        keys: "l<C-v>jjAX<Esc>u",
    },
    OracleCase {
        name: "visual block A undo removes padding on the short top line",
        initial_text: "a\nabcdef\nabcdef\n",
        keys: "jjl<C-v>kkAX<Esc>u",
    },
    OracleCase {
        name: "visual block I escapes without moving the cursor",
        initial_text: "abcdef\na\nabcdef\n",
        keys: "l<C-v>jjI<Esc>",
    },
    OracleCase {
        name: "visual block dollar A escapes without moving the cursor",
        initial_text: "abcdef\na\nabcdef\n",
        keys: "l<C-v>jj$A<Esc>",
    },
    OracleCase {
        name: "visual block A uses the effective column on a short line",
        initial_text: "abcdef\na\nabcdef\n",
        keys: "<C-v>llljAX<Esc>",
    },
    OracleCase {
        name: "visual block I uses the effective column on a short line",
        initial_text: "abcdef\na\nabcdef\n",
        keys: "lll<C-v>jIX<Esc>",
    },
    OracleCase {
        name: "visual block dollar A uses each line length on the first line",
        initial_text: "abcdef\na\nabcdef\n",
        keys: "l<C-v>j$AX<Esc>",
    },
];
