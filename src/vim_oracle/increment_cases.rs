use super::OracleCase;

/// `Ctrl-a` / `Ctrl-x` cases, verified against real Neovim with its default
/// `nrformats=bin,hex`: decimal with a leading minus, `0x` hex, `0b` binary,
/// no octal. Width is preserved when the number has leading zeros, hex digit
/// case follows the existing digits. In Normal mode the cursor ends on the last digit.
pub(super) const INCREMENT_CASES: &[OracleCase] = &[
    OracleCase {
        name: "increment number after cursor",
        initial_text: "x = 5\n",
        keys: "<C-a>",
    },
    OracleCase {
        name: "decrement number after cursor",
        initial_text: "x = 5\n",
        keys: "<C-x>",
    },
    OracleCase {
        name: "count adds to the number",
        initial_text: "x = 5\n",
        keys: "5<C-a>",
    },
    OracleCase {
        name: "count with two digits",
        initial_text: "1\n",
        keys: "10<C-a>",
    },
    OracleCase {
        name: "cursor inside number uses the whole number",
        initial_text: "abc 123 def\n",
        keys: "5l<C-a>",
    },
    OracleCase {
        name: "cursor after last number does nothing",
        initial_text: "12 abc\n",
        keys: "$<C-a>",
    },
    OracleCase {
        name: "number on a later line is not found",
        initial_text: "abc\n5\n",
        keys: "<C-a>",
    },
    OracleCase {
        name: "cursor between numbers takes the next one",
        initial_text: "1 2\n",
        keys: "l<C-a>",
    },
    OracleCase {
        name: "number embedded in a word grows",
        initial_text: "foo9bar\n",
        keys: "<C-a>",
    },
    // Signed decimals.
    OracleCase {
        name: "negative one increments to zero",
        initial_text: "-1\n",
        keys: "<C-a>",
    },
    OracleCase {
        name: "negative crosses zero with count",
        initial_text: "-1\n",
        keys: "3<C-a>",
    },
    OracleCase {
        name: "zero decrements to negative",
        initial_text: "0\n",
        keys: "<C-x>",
    },
    OracleCase {
        name: "count decrement goes negative",
        initial_text: "10\n",
        keys: "15<C-x>",
    },
    OracleCase {
        name: "minus after a word char is still a sign",
        initial_text: "x-5\n",
        keys: "<C-x>",
    },
    OracleCase {
        name: "cursor on the minus sign",
        initial_text: "-5\n",
        keys: "<C-a>",
    },
    // Leading zeros keep the width.
    OracleCase {
        name: "leading zeros keep width",
        initial_text: "007\n",
        keys: "<C-a>",
    },
    OracleCase {
        name: "leading zeros grow when needed",
        initial_text: "099\n",
        keys: "<C-a>",
    },
    OracleCase {
        name: "negative with leading zeros",
        initial_text: "-007\n",
        keys: "<C-a>",
    },
    // Hex.
    OracleCase {
        name: "hex increment keeps width",
        initial_text: "0x0f\n",
        keys: "<C-a>",
    },
    OracleCase {
        name: "hex grows past its width",
        initial_text: "0xff\n",
        keys: "<C-a>",
    },
    OracleCase {
        name: "hex keeps leading zeros",
        initial_text: "0x00ff\n",
        keys: "<C-a>",
    },
    OracleCase {
        name: "hex keeps uppercase digits",
        initial_text: "0XAB\n",
        keys: "<C-x>",
    },
    OracleCase {
        name: "hex cursor on a letter digit",
        initial_text: "0x1f\n",
        keys: "$<C-a>",
    },
    OracleCase {
        name: "hex cursor on the x",
        initial_text: "0x0f\n",
        keys: "l<C-a>",
    },
    OracleCase {
        name: "hex ignores a leading minus",
        initial_text: "-0x10\n",
        keys: "<C-a>",
    },
    OracleCase {
        name: "hex zero wraps on decrement",
        initial_text: "0x0\n",
        keys: "<C-x>",
    },
    // Binary.
    OracleCase {
        name: "binary increment",
        initial_text: "0b101\n",
        keys: "<C-a>",
    },
    OracleCase {
        name: "binary grows past its width",
        initial_text: "0b11\n",
        keys: "<C-a>",
    },
    // Repeat and undo.
    OracleCase {
        name: "dot repeats increment",
        initial_text: "5\n",
        keys: "<C-a>.",
    },
    OracleCase {
        name: "dot repeats counted increment",
        initial_text: "5\n",
        keys: "3<C-a>.",
    },
    OracleCase {
        name: "undo restores number",
        initial_text: "x = 5\n",
        keys: "<C-a>u",
    },
    // Visual mode: each selected line, sequence with g, undo and dot.
    OracleCase {
        name: "visual increment on three lines",
        initial_text: "1\n1\n1\n",
        keys: "Vjj<C-a>",
    },
    OracleCase {
        name: "visual counted increment on three lines",
        initial_text: "1\n1\n1\n",
        keys: "Vjj3<C-a>",
    },
    OracleCase {
        name: "visual sequential increment on three lines",
        initial_text: "1\n1\n1\n",
        keys: "Vjjg<C-a>",
    },
    OracleCase {
        name: "visual counted sequential increment on three lines",
        initial_text: "1\n1\n1\n",
        keys: "Vjj2g<C-a>",
    },
    OracleCase {
        name: "visual decrement on three lines",
        initial_text: "5\n5\n5\n",
        keys: "Vjj<C-x>",
    },
    OracleCase {
        name: "visual sequential decrement on three lines",
        initial_text: "5\n5\n5\n",
        keys: "Vjjg<C-x>",
    },
    OracleCase {
        name: "visual increment changes only the first number",
        initial_text: "1 1\n1 1\n",
        keys: "Vj<C-a>",
    },
    OracleCase {
        name: "visual block increment uses the selected columns",
        initial_text: "1 1\n1 1\n",
        keys: "w<C-v>j<C-a>",
    },
    OracleCase {
        name: "visual charwise increment uses the selected text",
        initial_text: "a1 b2\n",
        keys: "wv$<C-a>",
    },
    OracleCase {
        name: "visual sequential increment skips a line with no number",
        initial_text: "1\nx\n1\n",
        keys: "Vjjg<C-a>",
    },
    OracleCase {
        name: "visual sequential increment undo restores every line",
        initial_text: "1\n1\n1\n",
        keys: "Vjjg<C-a>u",
    },
    OracleCase {
        name: "dot repeats visual increment",
        initial_text: "1\n1\n1\n",
        keys: "Vjj<C-a>.",
    },
    OracleCase {
        name: "visual decrement caps a large count at nine digits",
        initial_text: "1\n",
        keys: "v1000000000<C-x>",
    },
    OracleCase {
        name: "dot repeats a counted sequence on a new block",
        initial_text: "1 1\n1 1\n1 1\n",
        keys: "<C-v>j2g<C-x>w.",
    },
    OracleCase {
        name: "dot repeats only the selected digits",
        initial_text: "123\n456\n",
        keys: "vl<C-a>j.",
    },
    OracleCase {
        name: "a normal edit replaces the visual increment for dot",
        initial_text: "1\nabc\n",
        keys: "V<C-a>jx.",
    },
    OracleCase {
        name: "visual g consumes a following count digit",
        initial_text: "1\n1\n",
        keys: "Vjg2<C-a>",
    },
    OracleCase {
        name: "dot after visual dollar from the second word",
        initial_text: "a1 b2\n",
        keys: "wv$<C-a>.",
    },
    OracleCase {
        name: "dot leaves the original number selection for gv",
        initial_text: "1\n2\n3\n4\n",
        keys: "Vj<C-a>jj.gvd",
    },
    OracleCase {
        name: "undo after a numberless selection keeps the previous edit",
        initial_text: "aaa\n12\n",
        keys: "xV<C-a>u",
    },
    OracleCase {
        name: "undo after dot on a numberless line keeps the original decrement",
        initial_text: "5\nabc\n",
        keys: "Vg<C-x>j.u",
    },
];
