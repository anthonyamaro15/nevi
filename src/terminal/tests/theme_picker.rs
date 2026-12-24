//! Theme picker input modes (issue #554). The picker opens in Normal mode,
//! where `j`/`k` move and `g`/`G` jump, like the finder; Insert mode types
//! into the filter. None of these tests press Enter: confirming a theme
//! writes the config file.

use super::{handle_key, render_editor_to_string, screen_row_text};
use crate::editor::{Editor, ThemePicker};
use crate::input::key_notation::parse_key_sequence;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn feed(editor: &mut Editor, keys: &str) {
    for key in parse_key_sequence(keys).unwrap() {
        handle_key(editor, key);
    }
}

fn picker_editor(width: u16, height: u16) -> Editor {
    let mut editor = Editor::default();
    editor.set_size(width, height);
    assert!(editor.set_theme("onedark"));
    feed(&mut editor, ":Themes<CR>");
    editor
}

fn picker(editor: &Editor) -> &ThemePicker {
    editor.theme_picker.as_ref().expect("theme picker is open")
}

fn selected(editor: &Editor) -> String {
    picker(editor).selected_name().unwrap().to_string()
}

fn name_at(editor: &Editor, index: usize) -> String {
    let picker = picker(editor);
    picker.all_items[picker.filtered[index]].0.clone()
}

fn active_theme(editor: &Editor) -> String {
    editor.theme().name.clone()
}

/// Screen rows `0..height` as plain text.
fn screen_rows(editor: &Editor) -> Vec<String> {
    let rendered = render_editor_to_string(editor);
    (0..editor.term_height as usize)
        .map(|row| screen_row_text(&rendered, row))
        .collect()
}

const NORMAL_HELP: &str = "j/k move • i filter • Enter select • Esc close";
const INSERT_HELP: &str = "Type to filter • Ctrl-j/k move • Enter • Esc normal";

#[test]
fn theme_picker_opens_in_normal_mode() {
    let editor = picker_editor(80, 24);
    assert!(picker(&editor).is_normal_mode());
    assert_eq!(picker(&editor).query, "");
    assert_eq!(picker(&editor).selected, 0);
}

#[test]
fn theme_picker_j_and_k_move_and_preview_in_normal_mode() {
    let mut editor = picker_editor(80, 24);

    feed(&mut editor, "j");
    assert_eq!(picker(&editor).selected, 1);
    assert_eq!(picker(&editor).query, "");
    assert!(picker(&editor).is_normal_mode());
    assert_eq!(active_theme(&editor), name_at(&editor, 1));

    feed(&mut editor, "j");
    assert_eq!(picker(&editor).selected, 2);
    assert_eq!(active_theme(&editor), name_at(&editor, 2));

    feed(&mut editor, "k");
    assert_eq!(picker(&editor).selected, 1);
    assert_eq!(picker(&editor).query, "");
    assert_eq!(active_theme(&editor), name_at(&editor, 1));
}

#[test]
fn theme_picker_g_and_shift_g_jump_to_the_ends_and_scroll_the_list() {
    let mut editor = picker_editor(80, 24);
    let count = picker(&editor).filtered.len();
    assert!(count > 10, "needs more themes than the 10 visible rows");

    feed(&mut editor, "G");
    assert_eq!(picker(&editor).selected, count - 1);
    assert_eq!(picker(&editor).query, "");
    let last = name_at(&editor, count - 1);
    assert_eq!(active_theme(&editor), last);
    let rows = screen_rows(&editor);
    let selected_row = format!(" > {last}");
    assert!(
        rows.iter().any(|row| row.contains(&selected_row)),
        "the last theme is scrolled into view: {rows:#?}"
    );

    feed(&mut editor, "g");
    assert_eq!(picker(&editor).selected, 0);
    let first = name_at(&editor, 0);
    assert_eq!(active_theme(&editor), first);
    let rows = screen_rows(&editor);
    let selected_row = format!(" > {first} ");
    assert!(
        rows.iter().any(|row| row.contains(&selected_row)),
        "the first theme is scrolled back into view: {rows:#?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains(&format!(" {last}"))),
        "the last theme is scrolled out again: {rows:#?}"
    );
}

#[test]
fn theme_picker_i_starts_filtering_and_then_letters_are_typed() {
    let mut editor = picker_editor(80, 24);

    feed(&mut editor, "i");
    assert!(!picker(&editor).is_normal_mode());
    assert_eq!(picker(&editor).query, "");
    assert_eq!(picker(&editor).selected, 0);

    feed(&mut editor, "jk");
    assert_eq!(picker(&editor).query, "jk");

    // The Normal-mode command keys are plain text in Insert mode.
    feed(&mut editor, "gG/i");
    assert_eq!(picker(&editor).query, "jkgG/i");
    assert!(!picker(&editor).is_normal_mode());
}

#[test]
fn theme_picker_slash_starts_filtering_without_typing() {
    let mut editor = picker_editor(80, 24);
    feed(&mut editor, "/");
    assert!(!picker(&editor).is_normal_mode());
    assert_eq!(picker(&editor).query, "");
}

#[test]
fn theme_picker_other_letter_in_normal_mode_starts_the_filter() {
    let mut editor = picker_editor(80, 24);
    feed(&mut editor, "d");
    assert!(!picker(&editor).is_normal_mode());
    assert_eq!(picker(&editor).query, "d");
    assert!(
        picker(&editor)
            .visible_items()
            .iter()
            .all(|(name, _)| name.contains('d'))
    );
    assert_eq!(active_theme(&editor), selected(&editor));
}

#[test]
fn theme_picker_esc_leaves_filtering_then_closes_and_restores_the_theme() {
    let mut editor = picker_editor(80, 24);
    feed(&mut editor, "jid");
    let query = picker(&editor).query.clone();
    let filtered = picker(&editor).filtered.clone();
    let selection = picker(&editor).selected;
    assert_eq!(query, "d");
    assert_ne!(active_theme(&editor), "onedark");

    feed(&mut editor, "<Esc>");
    assert!(picker(&editor).is_normal_mode(), "back in Normal mode");
    assert_eq!(picker(&editor).query, query);
    assert_eq!(picker(&editor).filtered, filtered);
    assert_eq!(picker(&editor).selected, selection);

    feed(&mut editor, "<Esc>");
    assert!(editor.theme_picker.is_none());
    assert_eq!(active_theme(&editor), "onedark");
}

#[test]
fn theme_picker_ctrl_bracket_works_like_esc() {
    let ctrl_bracket = KeyEvent::new(KeyCode::Char('['), KeyModifiers::CONTROL);
    let mut editor = picker_editor(80, 24);
    feed(&mut editor, "jx");
    handle_key(&mut editor, ctrl_bracket);
    assert!(picker(&editor).is_normal_mode());
    assert_eq!(picker(&editor).query, "x");
    handle_key(&mut editor, ctrl_bracket);
    assert!(editor.theme_picker.is_none());
    assert_eq!(active_theme(&editor), "onedark");
}

#[test]
fn theme_picker_arrows_and_ctrl_keys_move_in_both_modes() {
    for setup in ["", "i"] {
        let mut editor = picker_editor(80, 24);
        feed(&mut editor, setup);
        let normal = picker(&editor).is_normal_mode();
        assert_eq!(normal, setup.is_empty());

        for (down, up) in [("<C-j>", "<C-k>"), ("<C-n>", "<C-p>"), ("<Down>", "<Up>")] {
            feed(&mut editor, down);
            assert_eq!(picker(&editor).selected, 1, "{down} in mode {setup:?}");
            assert_eq!(active_theme(&editor), name_at(&editor, 1));
            feed(&mut editor, up);
            assert_eq!(picker(&editor).selected, 0, "{up} in mode {setup:?}");
            assert_eq!(active_theme(&editor), name_at(&editor, 0));
            assert_eq!(picker(&editor).query, "");
            assert_eq!(picker(&editor).is_normal_mode(), normal);
        }
    }
}

#[test]
fn theme_picker_backspace_edits_the_filter_in_both_modes() {
    let mut editor = picker_editor(80, 24);
    feed(&mut editor, "no<Esc>");
    assert!(picker(&editor).is_normal_mode());
    feed(&mut editor, "<BS>");
    assert_eq!(picker(&editor).query, "n");
    assert!(picker(&editor).is_normal_mode());
}

#[test]
fn theme_picker_paste_in_normal_mode_filters_and_ends_in_insert_mode() {
    let mut editor = picker_editor(80, 24);
    editor.paste_text("nord");
    assert_eq!(picker(&editor).query, "nord");
    assert!(!picker(&editor).is_normal_mode());
    assert_eq!(selected(&editor), "nord");
    assert_eq!(active_theme(&editor), "nord");
}

#[test]
fn theme_picker_shows_the_mode_and_its_own_help() {
    let mut editor = picker_editor(80, 24);
    let rows = screen_rows(&editor);
    assert!(rows.iter().any(|row| row.contains("│[N] > ")), "{rows:#?}");
    assert!(
        rows.iter().any(|row| row.contains(NORMAL_HELP)),
        "{rows:#?}"
    );
    assert!(!rows.iter().any(|row| row.contains("[I]")), "{rows:#?}");

    feed(&mut editor, "i");
    let rows = screen_rows(&editor);
    assert!(rows.iter().any(|row| row.contains("│[I] > ")), "{rows:#?}");
    assert!(
        rows.iter().any(|row| row.contains(INSERT_HELP)),
        "{rows:#?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains(NORMAL_HELP)),
        "{rows:#?}"
    );
}

/// Every popup row starts and ends on the frame, and nothing is drawn past
/// the popup's right edge.
fn assert_popup_inside_its_frame(editor: &Editor, label: &str) {
    let rows = screen_rows(editor);
    let top = rows
        .iter()
        .position(|row| row.contains('╭'))
        .unwrap_or_else(|| panic!("{label}: no popup drawn: {rows:#?}"));
    let bottom = rows
        .iter()
        .position(|row| row.contains('╰'))
        .unwrap_or_else(|| panic!("{label}: no bottom border: {rows:#?}"));
    let top_cells: Vec<char> = rows[top].chars().collect();
    let left = top_cells.iter().position(|&ch| ch == '╭').unwrap();
    let right = top_cells.iter().position(|&ch| ch == '╮').unwrap();
    let width = editor.term_width as usize;
    assert_eq!(right - left + 1, 60.min(width - 4), "{label}: popup width");

    for (offset, row) in rows[top..=bottom].iter().enumerate() {
        let cells: Vec<char> = row.chars().collect();
        assert!(
            matches!(cells.get(left), Some('╭' | '│' | '├' | '╰')),
            "{label}: row {offset} left edge: {row:?}"
        );
        assert!(
            matches!(cells.get(right), Some('╮' | '│' | '┤' | '╯')),
            "{label}: row {offset} right edge: {row:?}"
        );
        assert!(
            cells.len() <= width,
            "{label}: row {offset} runs past the screen: {row:?}"
        );
    }
}

#[test]
fn theme_picker_rows_fit_the_popup_in_narrow_terminals() {
    for width in [16, 20, 30, 40, 50, 64, 80] {
        for keys in ["", "i", "ié", "jjx<Esc>"] {
            let mut editor = picker_editor(width, 24);
            feed(&mut editor, keys);
            assert_popup_inside_its_frame(&editor, &format!("width {width}, keys {keys:?}"));
        }
    }
}

#[test]
fn theme_picker_cuts_the_help_short_but_keeps_the_count() {
    let editor = picker_editor(30, 24);
    let picker = picker(&editor);
    let count = format!("{}/{}", picker.filtered.len(), picker.all_items.len());
    let rows = screen_rows(&editor);
    let help_row = rows
        .iter()
        .find(|row| row.contains("j/k"))
        .unwrap_or_else(|| panic!("no help row: {rows:#?}"));
    assert!(help_row.contains('…'), "help is cut short: {help_row:?}");
    assert!(help_row.contains(&count), "count is kept: {help_row:?}");
}
