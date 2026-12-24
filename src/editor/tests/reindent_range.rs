//! `=` over a range carries a running bracket level instead of recounting the
//! brackets from the top of the file for every line. These tests hold the
//! result to the old algorithm: a copy of its rescan, and text it produced.

use std::path::Path;

use crate::editor::Editor;
use crate::terminal::handle_key;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// One of each awkward case: a closer with nothing to close, `//` with
/// brackets after it (also inside a string), brackets in strings, blank lines,
/// tabs, multi-byte text, a line that closes and opens, and CRLF.
const TRICKY: &str = "\
\t} // stray
)]
   fn main() {
let url = \"http://x/{\"; {

\t\tlet s = \"é🙂({\"; // } ] )
   \t
      } else {
漢字([
1, 2,
        ]); // (
\t}
if a { b(); }\r
  call(|x| {
x
   })
}
      fn tail() {
let open = [
";

/// What `gg=G` made of `TRICKY` before the running level, as Rust.
const TRICKY_RUST: &str = "\
} // stray
)]
fn main() {
    let url = \"http://x/{\"; {

        let s = \"é🙂({\"; // } ] )
   \t
    } else {
        漢字([
            1, 2,
    ]); // (
    }
    if a { b(); }\r
    call(|x| {
        x
    })
    }
    fn tail() {
        let open = [
";

/// The same as plain text, where only the brackets decide.
const TRICKY_PLAIN: &str = "\
} // stray
)]
fn main() {
    let url = \"http://x/{\"; {

    let s = \"é🙂({\"; // } ] )
   \t
        } else {
            漢字([
                    1, 2,
                ]); // (
        }
        if a { b(); }\r
        call(|x| {
                x
            })
    }
    fn tail() {
        let open = [
";

fn press(editor: &mut Editor, keys: &str) {
    for ch in keys.chars() {
        let modifiers = if ch.is_ascii_uppercase() {
            KeyModifiers::SHIFT
        } else {
            KeyModifiers::NONE
        };
        handle_key(editor, KeyEvent::new(KeyCode::Char(ch), modifiers));
    }
}

/// An editor on `text`, parsed as the language of `file`.
fn editor_with(file: &str, text: &str) -> Editor {
    let mut editor = Editor::default();
    editor.settings.editor.tab_width = 4;
    editor.replace_buffer_content(text);
    editor.syntax.set_language_from_path(Path::new(file));
    editor.parse_current_buffer();
    editor
}

/// The bracket level above `line_num` as it was counted for every line before.
fn rescanned_level(editor: &Editor, line_num: usize) -> usize {
    let mut level = 0usize;
    for prev_line in 0..line_num {
        let line = editor.buffer().line(prev_line).unwrap().to_string();
        let code = line
            .split_once("//")
            .map_or(line.as_str(), |(code, _)| code);
        for ch in code.chars() {
            match ch {
                '{' | '[' | '(' => level += 1,
                '}' | ']' | ')' => level = level.saturating_sub(1),
                _ => {}
            }
        }
    }
    level
}

/// `=` over the range with the level recounted for every line.
fn reindent_with_rescan(editor: &mut Editor, start: usize, end: usize) {
    for line_num in start..=end {
        let line = editor.buffer().line(line_num).unwrap().to_string();
        if line.trim().is_empty() {
            continue;
        }
        let level = rescanned_level(editor, line_num);
        let indent = " ".repeat(editor.expected_auto_indent_for_line(line_num, level));
        let old_len = line.chars().take_while(|ch| " \t".contains(*ch)).count();
        editor
            .buffer_mut()
            .delete_range(line_num, 0, line_num, old_len);
        editor.buffer_mut().insert_str(line_num, 0, &indent);
    }
}

/// A repeatable jumble of lines that rarely balance.
fn scrambled(seed: u64, lines: usize) -> String {
    const INDENTS: [&str; 6] = ["", "  ", "\t", "       ", " \t ", "    "];
    const CODE: [&str; 20] = [
        "",
        "",
        "}",
        "})",
        "]);",
        "} else {",
        ") -> u8 {",
        "fn f(a: u8) {",
        "if x {",
        "let v = [",
        "call(",
        "x += 1;",
        "let s = \"{[(\";",
        "let u = \"https://é.x/{\"; {",
        "// {{ ((",
        "{ // }",
        "a / b; }",
        "漢字(\"🙂\", {",
        "/* [ */ y();",
        "match z { _ => {} }",
    ];
    let mut state = seed;
    let mut pick = |len: usize| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 33) as usize % len
    };
    let mut text = String::new();
    for _ in 0..lines {
        text.push_str(INDENTS[pick(INDENTS.len())]);
        text.push_str(CODE[pick(CODE.len())]);
        text.push('\n');
    }
    text
}

fn inputs() -> Vec<String> {
    let mut inputs = vec![TRICKY.to_string()];
    inputs.extend((1..=12).map(|seed| scrambled(seed, 60)));
    inputs
}

#[test]
fn equals_output_cursor_and_undo_are_unchanged() {
    for (file, reindented, first_col) in [("a.rs", TRICKY_RUST, 8), ("a.txt", TRICKY_PLAIN, 4)] {
        let mut editor = editor_with(file, TRICKY);
        press(&mut editor, "gg=G");
        assert_eq!(editor.buffer().content(), reindented, "{file}");
        assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
        editor.undo();
        assert_eq!(editor.buffer().content(), TRICKY, "{file}: one undo step");
        editor.redo();
        assert_eq!(editor.buffer().content(), reindented, "{file}");

        // Lines 6 to 12 come out the same with the lines around them left alone.
        let mut expected: Vec<&str> = TRICKY.split_inclusive('\n').collect();
        let whole: Vec<&str> = reindented.split_inclusive('\n').collect();
        expected[5..=11].copy_from_slice(&whole[5..=11]);
        let expected = expected.concat();
        let mut editor = editor_with(file, TRICKY);
        press(&mut editor, "6G=12G");
        assert_eq!(editor.buffer().content(), expected, "{file}");
        assert_eq!((editor.cursor.line, editor.cursor.col), (5, first_col));
        editor.undo();
        assert_eq!(editor.buffer().content(), TRICKY, "{file}: one undo step");
        assert_eq!((editor.cursor.line, editor.cursor.col), (5, 0));
        editor.redo();
        assert_eq!(editor.buffer().content(), expected, "{file}");
        assert_eq!((editor.cursor.line, editor.cursor.col), (5, 0));
    }
}

#[test]
fn running_bracket_level_matches_a_rescan_at_every_line() {
    for text in inputs() {
        let editor = editor_with("a.txt", &text);
        let mut level = 0;
        for line_num in 0..editor.buffer().len_lines() {
            let expected = rescanned_level(&editor, line_num);
            assert_eq!(level, expected, "line {line_num} of\n{text}");
            assert_eq!(editor.bracket_level_before_line(line_num), expected);
            let line = editor.buffer().line(line_num).unwrap().to_string();
            level = Editor::bracket_level_after_line(level, &line);
        }
    }
}

#[test]
fn range_reindent_matches_a_rescan_for_every_line() {
    for file in ["a.rs", "a.txt"] {
        for text in inputs() {
            let last = text.lines().count() - 1;
            for (start, end) in [(0, last), (last / 3, last * 2 / 3)] {
                let mut editor = editor_with(file, &text);
                assert_eq!(
                    editor.syntax.get_tree_and_source().is_some(),
                    file == "a.rs"
                );
                let mut reference = editor_with(file, &text);
                editor.auto_indent_lines(start, end);
                reindent_with_rescan(&mut reference, start, end);
                assert_eq!(
                    editor.buffer().content(),
                    reference.buffer().content(),
                    "{file} lines {start}..={end} of\n{text}"
                );
            }
        }
    }
}
