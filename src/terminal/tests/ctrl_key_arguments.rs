//! Ctrl keys typed where a command waits for a character (#364): what the Vim
//! oracle cannot check.

use super::handle_key;
use crate::editor::{Editor, Mode};
use crate::input::key_notation::parse_key_sequence;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn editor_after(text: &str, keys: &str) -> Editor {
    let mut editor = Editor::default();
    editor.set_size(80, 24);
    editor.replace_buffer_content(text);
    for key in parse_key_sequence(keys).unwrap() {
        handle_key(&mut editor, key);
    }
    editor
}

#[test]
fn ctrl_keys_name_no_surround_character() {
    for (text, keys) in [
        ("(foo) bar\n", "lds<C-b>"),
        ("(foo) bar\n", "lcs<C-b>\""),
        ("(foo) bar\n", "lcs(<C-b>"),
        ("foo bar\n", "ysiw<C-b>"),
        ("foo bar\n", "yse<C-b>"),
        ("foo bar\n", "yss<C-b>"),
        ("foo bar\n", "ysi<C-w>\""),
        ("foo bar\n", "ys<C-w>\""),
        ("foo bar\n", "viwS<C-b>"),
    ] {
        let editor = editor_after(text, keys);
        assert_eq!(editor.buffer().content(), text, "{keys}");
    }
}

#[test]
fn replace_cancels_for_ctrl_keys_nevi_does_not_support() {
    let text = "abc\ndef\nghi\n";
    for keys in [
        "jr<C-e>", "jr<C-k>", "jr<C-q>", "jr<C-v>", "jr<C-y>", "jvr<C-j>", "jvr<C-k>", "jvr<C-m>",
        "jvr<C-q>", "jvr<C-v>",
    ] {
        let editor = editor_after(text, keys);
        assert_eq!(editor.buffer().content(), text, "{keys}");
        assert!(!editor.input_state.has_pending_sequence(), "{keys}");
    }
}

#[test]
fn ctrl_key_arguments_work_however_the_terminal_reports_them() {
    // Ctrl+] is byte 0x1d, which crossterm reports as Ctrl+5.
    for keys in ["r<C-5>", "r<C-]>"] {
        let editor = editor_after("abc\n", keys);
        assert_eq!(editor.buffer().content(), "\u{1d}bc\n", "{keys}");
    }
    // The kitty protocol does not turn Ctrl+[ into Esc or Ctrl+m into Enter.
    assert_eq!(editor_after("abc\n", "r<C-[>").buffer().content(), "abc\n");
    assert_eq!(editor_after("abc\n", "r<C-m>").buffer().content(), "\nbc\n");
    assert_eq!(editor_after("azbzcz\n", "fzf<C-[>;").cursor.col, 3);

    // Keys with no control character type their own, and Ctrl+Alt is AltGr on
    // some terminals.
    for (c, modifiers) in [
        (' ', KeyModifiers::CONTROL),
        (';', KeyModifiers::CONTROL),
        ('?', KeyModifiers::CONTROL),
        ('[', KeyModifiers::CONTROL | KeyModifiers::ALT),
    ] {
        let mut editor = editor_after("abc\n", "r");
        handle_key(&mut editor, KeyEvent::new(KeyCode::Char(c), modifiers));
        assert_eq!(editor.buffer().content(), format!("{c}bc\n"));
    }
}

#[test]
fn ctrl_r_in_a_prompt_reads_a_ctrl_key_as_no_register() {
    let editor = editor_after("hello\n", "\"byiw:<C-r><C-b>");
    assert_eq!(editor.command_line.input, "");
    let editor = editor_after("hello\n", "\"byiw/<C-r><C-b>");
    assert_eq!(editor.search.input, "");
}

#[test]
fn ctrl_c_after_visual_g_only_leaves_visual_mode() {
    let editor = editor_after("abc\n", "vlg<C-c>");
    assert_eq!(editor.buffer().content(), "abc\n");
    assert_eq!(editor.mode, Mode::Normal);
}
