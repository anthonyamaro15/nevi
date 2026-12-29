use crate::editor::Editor;
use crate::terminal::handle_key;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn press(editor: &mut Editor, code: KeyCode, modifiers: KeyModifiers) {
    handle_key(editor, KeyEvent::new(code, modifiers));
}

fn type_chars(editor: &mut Editor, chars: &str) {
    for ch in chars.chars() {
        let modifiers = if ch.is_ascii_uppercase() {
            KeyModifiers::SHIFT
        } else {
            KeyModifiers::NONE
        };
        press(editor, KeyCode::Char(ch), modifiers);
    }
}

fn editor_with(text: &str) -> Editor {
    let mut editor = Editor::default();
    editor.replace_buffer_content(text);
    editor
}

fn long_text() -> String {
    (0..200).map(|n| format!("line {n}\n")).collect()
}

fn state(editor: &Editor) -> (String, usize, usize, usize) {
    (
        editor.buffer().content(),
        editor.cursor.line,
        editor.cursor.col,
        editor.viewport_offset,
    )
}

/// Run `setup`, then `named` on one editor and `twin` on another, and require
/// identical buffer, cursor and scroll.
fn assert_same(text: &str, setup: &str, named: &[(KeyCode, KeyModifiers)], twin: &str) {
    let mut a = editor_with(text);
    let mut b = editor_with(text);
    type_chars(&mut a, setup);
    type_chars(&mut b, setup);
    for &(code, modifiers) in named {
        press(&mut a, code, modifiers);
    }
    type_chars(&mut b, twin);
    assert_eq!(state(&a), state(&b));
}

const NONE: KeyModifiers = KeyModifiers::NONE;

#[test]
fn home_moves_to_line_start_like_zero() {
    assert_same("  alpha beta\n", "ww", &[(KeyCode::Home, NONE)], "0");
}

#[test]
fn end_moves_to_line_end_like_dollar() {
    assert_same("alpha beta\n", "", &[(KeyCode::End, NONE)], "$");
}

#[test]
fn counted_end_moves_down_lines_like_dollar() {
    assert_same(
        "one\ntwo two\nthree three three\n",
        "",
        &[(KeyCode::Char('2'), NONE), (KeyCode::End, NONE)],
        "2$",
    );
}

#[test]
fn operator_then_end_deletes_to_line_end_like_d_dollar() {
    assert_same(
        "alpha beta\n",
        "w",
        &[(KeyCode::Char('d'), NONE), (KeyCode::End, NONE)],
        "d$",
    );
}

#[test]
fn operator_then_home_deletes_to_line_start_like_d_zero() {
    assert_same(
        "alpha beta\n",
        "w",
        &[(KeyCode::Char('d'), NONE), (KeyCode::Home, NONE)],
        "d0",
    );
}

#[test]
fn page_down_scrolls_like_ctrl_f() {
    let text = long_text();
    let mut a = editor_with(&text);
    let mut b = editor_with(&text);
    press(&mut a, KeyCode::PageDown, NONE);
    press(&mut b, KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert!(a.cursor.line > 0, "PageDown should move the cursor");
    assert_eq!(state(&a), state(&b));
}

#[test]
fn page_up_scrolls_like_ctrl_b() {
    let text = long_text();
    let mut a = editor_with(&text);
    let mut b = editor_with(&text);
    type_chars(&mut a, "100G");
    type_chars(&mut b, "100G");
    press(&mut a, KeyCode::PageUp, NONE);
    press(&mut b, KeyCode::Char('b'), KeyModifiers::CONTROL);
    assert!(a.cursor.line < 99, "PageUp should move the cursor");
    assert_eq!(state(&a), state(&b));
}

#[test]
fn counted_page_down_matches_counted_ctrl_f() {
    let text = long_text();
    let mut a = editor_with(&text);
    let mut b = editor_with(&text);
    type_chars(&mut a, "2");
    press(&mut a, KeyCode::PageDown, NONE);
    type_chars(&mut b, "2");
    press(&mut b, KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert_eq!(state(&a), state(&b));
}

#[test]
fn delete_removes_the_character_under_the_cursor_like_x() {
    assert_same("abcdef\n", "l", &[(KeyCode::Delete, NONE)], "x");
}

#[test]
fn delete_clears_a_single_digit_count_without_editing() {
    let mut editor = editor_with("abcdef\n");
    type_chars(&mut editor, "3");
    press(&mut editor, KeyCode::Delete, NONE);
    assert_eq!(editor.buffer().content(), "abcdef\n");
    assert!(!editor.input_state.has_pending_sequence());
}

#[test]
fn delete_drops_the_last_digit_before_x() {
    for (count, remaining) in [("3", "bcdef\n"), ("12", "bcdef\n"), ("23", "cdef\n")] {
        let mut editor = editor_with("abcdef\n");
        type_chars(&mut editor, count);
        press(&mut editor, KeyCode::Delete, NONE);
        type_chars(&mut editor, "x");
        assert_eq!(editor.buffer().content(), remaining, "count {count}");
    }
}

#[test]
fn delete_edits_the_motion_count_and_preserves_the_operator() {
    for (prefix, remaining) in [("d3", "bcdef\n"), ("2d23", "ef\n")] {
        let mut editor = editor_with("abcdef\n");
        type_chars(&mut editor, prefix);
        press(&mut editor, KeyCode::Delete, NONE);
        assert_eq!(editor.buffer().content(), "abcdef\n", "prefix {prefix}");
        type_chars(&mut editor, "l");
        assert_eq!(editor.buffer().content(), remaining, "prefix {prefix}");
    }
}

#[test]
fn delete_fills_the_unnamed_register_like_x() {
    let mut editor = editor_with("abcdef\n");
    press(&mut editor, KeyCode::Delete, NONE);
    type_chars(&mut editor, "p");
    assert_eq!(editor.buffer().content(), "bacdef\n");
}

#[test]
fn ctrl_end_does_not_move_to_line_end() {
    let mut editor = editor_with("alpha beta\n");
    press(&mut editor, KeyCode::End, KeyModifiers::CONTROL);
    assert_eq!((editor.cursor.line, editor.cursor.col), (0, 0));
}

#[test]
fn insert_home_end_and_delete_edit_like_vim() {
    use KeyCode::{Char, Delete, End, Esc, Home};
    let cases: &[(&str, &[KeyCode], &str)] = &[
        (
            "  alpha\n",
            &[Char('$'), Char('i'), Char('x'), Home, Char('y'), Esc],
            "y  alphxa\n",
        ),
        (
            "alpha\n",
            &[Char('i'), Char('x'), End, Char('y'), Esc],
            "xalphay\n",
        ),
        (
            "alpha\n",
            &[Char('l'), Char('i'), Delete, Delete, Char('x'), Esc],
            "axha\n",
        ),
        // At the end of a line Del joins the next one and keeps its indent.
        (
            "foo\n  bar\n",
            &[Char('$'), Char('a'), Delete, Char('x'), Esc],
            "foox  bar\n",
        ),
        (
            "foo\n",
            &[Char('$'), Char('a'), Delete, Char('x'), Esc],
            "foox\n",
        ),
        // `.` repeats Del as part of the insert.
        (
            "abcdef\n",
            &[Char('i'), Char('x'), Delete, Esc, Char('l'), Char('.')],
            "xxcdef\n",
        ),
        // One undo takes back Del together with the typed text.
        (
            "foo\nbar\n",
            &[Char('$'), Char('a'), Char('x'), Delete, Esc, Char('u')],
            "foo\nbar\n",
        ),
        // Home and End start a new undo step, also without moving.
        (
            "alpha\n",
            &[Char('i'), Char('x'), End, Char('y'), Esc, Char('u')],
            "xalpha\n",
        ),
        (
            "\n",
            &[Char('i'), Char('x'), End, Char('y'), Esc, Char('u')],
            "x\n",
        ),
    ];
    for (text, keys, expected) in cases {
        let mut editor = editor_with(text);
        for &key in *keys {
            press(&mut editor, key, NONE);
        }
        assert_eq!(editor.buffer().content(), *expected, "{text:?} {keys:?}");
    }
}

#[test]
fn insert_delete_keeps_the_unnamed_register() {
    let mut editor = editor_with("ab cd\n");
    type_chars(&mut editor, "yiwi");
    press(&mut editor, KeyCode::Delete, NONE);
    press(&mut editor, KeyCode::Esc, NONE);
    type_chars(&mut editor, "P");
    assert_eq!(editor.buffer().content(), "abb cd\n");
}
