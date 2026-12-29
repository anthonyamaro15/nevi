//! Finder drawing. Includes the preview speed checks from issue #355: the
//! frame-budget guard CI runs for a grep preview of a minified one-line file,
//! and the bench that times loading the preview for a hit deep in a large
//! file.
//!
//! The bench is a measuring tool, not a pass/fail gate, so CI skips it (see
//! `opt_in_gates`). It only runs when asked to, in release:
//!
//! ```text
//! NEVI_PERF_BENCH=1 cargo test --release --lib finder_preview_bench -- --ignored --nocapture
//! ```
//!
//! The first run writes a 72 MB file to `~/.cache/nevi-perf/` and keeps it,
//! for the same reason the live grep bench keeps its repo: antivirus scanners
//! inspect freshly written files and slow down the first reads.

use super::{
    ReplayDimensions, SharedOutput, assert_render_frame_budget, background_sequence,
    check_render_frame_budget, handle_key, key, minified_js_document, render_editor_to_string,
};
use crate::editor::{Editor, Mode};
use crate::finder::{FinderItem, FloatingWindow};
use crate::perf::print_perf_row;
use crate::terminal::Terminal;
use alacritty_terminal::event::VoidListener;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::{Config as AlacrittyConfig, Term as AlacrittyTerm};
use alacritty_terminal::vte::ansi::{
    Color as AnsiColor, Processor as VteProcessor, Rgb as AnsiRgb,
};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Lines in the large file, and the line its one hit is on.
const LARGE_FILE_LINES: usize = 1_000_000;
const DEEP_HIT_LINE: usize = 999_990;
const DEEP_HIT_QUERY: &str = "account";
const SAMPLES: usize = 5;

/// The grep picker with one result, `path:line`, selected and previewed.
fn grep_preview_editor(path: &Path, line: usize, query: &str) -> Editor {
    let mut editor = Editor::default();
    editor.set_size(120, 40);
    editor
        .finder
        .open_grep(path.parent().unwrap_or(Path::new(".")));
    editor.finder.query = query.to_string();
    editor.finder.items = vec![FinderItem::new("hit".to_string(), path.into()).with_line(line)];
    editor.finder.filtered = vec![0];
    editor.finder.preview_enabled = true;
    editor.mode = Mode::Finder;
    editor
}

#[test]
#[ignore = "CI render frame-budget guard; run explicitly with cargo test render_frame_budget -- --ignored --nocapture"]
fn render_frame_budget_grep_preview_of_minified_one_line_file_stays_bounded() {
    // The same 1.6 MB line as the editor's minified-file guard, shown in the
    // grep preview with matches in view.
    let path = PathBuf::from("data.min.js");
    let mut editor = grep_preview_editor(&path, 1, "render_target");
    let line = minified_js_document(25_000).trim_end().to_string();
    editor.finder.set_preview_content(path, vec![line]);

    assert_render_frame_budget(
        "grep preview of a minified one-line file",
        &editor,
        5,
        Duration::from_millis(100),
    );
}

/// What a fresh terminal shows after one full frame.
fn screen_after_frame(editor: &Editor) -> AlacrittyTerm<VoidListener> {
    crossterm::style::force_color_output(true);
    let output = SharedOutput::default();
    let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
    terminal.render(editor).expect("render should succeed");
    let dimensions = ReplayDimensions {
        rows: editor.term_height as usize,
        cols: editor.term_width as usize,
    };
    let mut screen = AlacrittyTerm::new(AlacrittyConfig::default(), &dimensions, VoidListener);
    let mut processor: VteProcessor = VteProcessor::new();
    processor.advance(&mut screen, output.into_string().as_bytes());
    screen
}

fn screen_row(screen: &AlacrittyTerm<VoidListener>, row: u16) -> String {
    (0..120)
        .map(|col| screen.grid()[Line(row as i32)][Column(col)].c)
        .collect()
}

fn check_overlay_resize(mut editor: Editor, width: u16, height: u16) {
    crossterm::style::force_color_output(true);
    let corner = |editor: &Editor| {
        if editor.mode == Mode::Finder {
            let win = FloatingWindow::centered(editor.term_width, editor.term_height);
            (win.x, win.y)
        } else {
            let rect = Terminal::markdown_preview_rect(editor);
            (rect.x, rect.y)
        }
    };
    let (x, y) = corner(&editor);
    let (row, col) = (Line(y as i32), Column(x as usize));
    let dimensions = ReplayDimensions {
        rows: editor.term_height as usize,
        cols: editor.term_width as usize,
    };
    let mut screen = AlacrittyTerm::new(AlacrittyConfig::default(), &dimensions, VoidListener);
    let mut processor: VteProcessor = VteProcessor::new();
    let output = SharedOutput::default();
    let mut terminal = Terminal::new_for_test(Box::new(output.clone()));
    let mut consumed = 0;
    let mut draw = |editor: &Editor, screen: &mut AlacrittyTerm<VoidListener>| {
        terminal.render(editor).expect("render overlay");
        let bytes = output.into_string();
        processor.advance(screen, &bytes.as_bytes()[consumed..]);
        consumed = bytes.len();
    };

    draw(&editor, &mut screen);
    let old = &screen.grid()[row][col];
    assert_eq!(old.c.to_string(), editor.ui_glyphs().corner_tl);
    let old_bg = old.bg;

    editor.set_size(width, height);
    let (new_x, new_y) = corner(&editor);
    assert!(x < new_x || y < new_y, "old corner must be exposed");
    screen.resize(ReplayDimensions {
        rows: height as usize,
        cols: width as usize,
    });
    draw(&editor, &mut screen);
    let fresh = screen_after_frame(&editor);
    let expected = &fresh.grid()[row][col];
    assert_ne!(expected.bg, old_bg);
    let cell = &screen.grid()[row][col];
    assert_eq!(
        (cell.c, cell.bg),
        (expected.c, expected.bg),
        "{width}x{height}"
    );

    // Navigation should leave the newly exposed editor cell untouched.
    let sentinel = AnsiColor::Spec(AnsiRgb { r: 1, g: 2, b: 3 });
    screen.grid_mut()[row][col].c = '#';
    screen.grid_mut()[row][col].bg = sentinel;
    handle_key(&mut editor, key('j'));
    if editor.mode == Mode::Finder {
        assert_eq!(editor.finder.selected, 1);
    } else {
        assert_eq!(editor.markdown_preview.as_ref().unwrap().scroll, 1);
    }
    draw(&editor, &mut screen);
    let cell = &screen.grid()[row][col];
    assert_eq!((cell.c, cell.bg), ('#', sentinel));
}

#[test]
fn finder_overlay_resize_repaints_background_at_exposed_old_edge() {
    for (width, height) in [(160, 30), (100, 50)] {
        let mut editor = Editor::default();
        editor.set_size(100, 30);
        editor.replace_buffer_content("alpha\nbeta\ngamma\n");
        editor.open_finder_buffer_lines();
        editor.finder.enter_normal_mode();
        editor.finder.selected = 2;
        check_overlay_resize(editor, width, height);
    }
}

#[test]
fn markdown_preview_overlay_resize_repaints_background_at_exposed_old_edge() {
    // At eight rows the minimum preview height puts its top edge one row higher.
    for (rows, width, height) in [(30, 160, 30), (8, 100, 10)] {
        let mut editor = Editor::default();
        editor.set_size(100, rows);
        editor.buffer_mut().path = Some(PathBuf::from("notes.md"));
        editor.replace_buffer_content(&"line\n".repeat(40));
        editor.open_markdown_preview().expect("open preview");
        check_overlay_resize(editor, width, height);
    }
}

#[test]
fn finder_preview_draws_tabs_and_control_characters_like_the_editor() {
    let path = PathBuf::from("notes.txt");
    let mut editor = grep_preview_editor(&path, 1, "");
    editor
        .finder
        .set_preview_content(path, vec!["a\tb\u{1b}c\u{7}d".to_string()]);
    let win = FloatingWindow::centered_with_preview(120, 40, true);

    let row = screen_row(&screen_after_frame(&editor), win.y + 1);
    assert!(row.contains("a    b c d"), "row={row:?}");
}

#[test]
fn finder_preview_keeps_wide_characters_inside_the_pane() {
    let path = PathBuf::from("zh-Hans.strings");
    let mut editor = grep_preview_editor(&path, 1, "");
    editor
        .finder
        .set_preview_content(path, vec!["中文".repeat(100)]);
    let win = FloatingWindow::centered_with_preview(120, 40, true);

    let screen = screen_after_frame(&editor);
    let right_border =
        screen.grid()[Line((win.y + 1) as i32)][Column((win.x + win.width - 1) as usize)].c;
    assert_eq!(
        right_border,
        '│',
        "row={:?}",
        screen_row(&screen, win.y + 1)
    );
}

#[test]
fn finder_preview_highlights_a_match_after_a_tab() {
    let path = PathBuf::from("main.rs");
    let mut editor = grep_preview_editor(&path, 1, "needle");
    editor
        .finder
        .set_preview_content(path, vec!["\tneedle".to_string()]);
    // The tab draws as four plain spaces and the highlight starts right
    // after them, on the match.
    let highlight_after_tab = format!(
        "    {}",
        background_sequence(editor.theme().ui.search_match_bg)
    );

    let rendered = render_editor_to_string(&editor);
    assert!(
        rendered.contains(&highlight_after_tab),
        "rendered={rendered:?}"
    );
    assert!(!rendered.contains('\t'), "rendered={rendered:?}");
}

#[test]
fn finder_preview_title_draws_control_characters_as_blanks() {
    let editor = grep_preview_editor(Path::new("x\u{1b}c.txt"), 1, "");
    let win = FloatingWindow::centered_with_preview(120, 40, true);

    let header = screen_row(&screen_after_frame(&editor), win.y);
    assert!(header.contains("x c.txt"), "header={header:?}");
}

#[test]
fn finder_preview_title_keeps_wide_names_inside_the_border() {
    let editor = grep_preview_editor(Path::new("中文.txt"), 1, "");
    let win = FloatingWindow::centered_with_preview(120, 40, true);

    let screen = screen_after_frame(&editor);
    let corner = screen.grid()[Line(win.y as i32)][Column((win.x + win.width - 1) as usize)].c;
    assert_eq!(
        corner.to_string(),
        editor.ui_glyphs().corner_tr,
        "header={:?}",
        screen_row(&screen, win.y)
    );
}

#[test]
fn finder_preview_keeps_the_border_in_place_for_long_line_numbers() {
    // A hit deep in a big file shows six and seven digit line numbers.
    let path = PathBuf::from("big.txt");
    let mut editor = grep_preview_editor(&path, 1_000_000, "");
    let lines = (0..20).map(|i| format!("line {i}")).collect();
    editor.finder.set_preview_content(path, lines);
    editor.finder.preview_line_offset = 999_989;
    let win = FloatingWindow::centered_with_preview(120, 40, true);

    let screen = screen_after_frame(&editor);
    let right = Column((win.x + win.width - 1) as usize);
    for row in win.y + 1..win.y + 21 {
        assert_eq!(
            screen.grid()[Line(row as i32)][right].c,
            '│',
            "row={:?}",
            screen_row(&screen, row)
        );
    }
}

#[test]
fn finder_bottom_border_ends_at_the_corner_with_the_preview_on() {
    let editor = grep_preview_editor(Path::new("notes.txt"), 1, "");
    let win = FloatingWindow::centered_with_preview(120, 40, true);

    let screen = screen_after_frame(&editor);
    let bottom = win.y + win.height - 1;
    let corner = screen.grid()[Line(bottom as i32)][Column((win.x + win.width - 1) as usize)].c;
    assert_eq!(
        corner.to_string(),
        editor.ui_glyphs().corner_br,
        "bottom={:?}",
        screen_row(&screen, bottom)
    );
}

#[test]
fn finder_rows_draw_control_characters_as_blanks() {
    let editor = grep_rows_editor("notes.txt", 1, "a\tb\u{1b}c", "");

    // Results are drawn bottom-up, so look on every row.
    let screen = screen_after_frame(&editor);
    assert!(
        (0..40).any(|row| screen_row(&screen, row).contains("notes.txt:1: a b c")),
        "no row shows the result as plain text"
    );
}

const DEEP_PATH: &str = "domain/CustomerAccount/AccountRegistrationFeature/Sources/Resources/Localization/en.lproj/Localizable.strings";
const DEEP_TEXT: &str = r#""account_registration_paragraph_termsOfUse" = "By registering you agree to the Terms of Use";"#;

/// Live grep searched from `/repo`, with one hit on `line` of `rel_path`,
/// whose line is `text`, highlighted where it matches `query`.
fn grep_rows_editor(rel_path: &str, line: usize, text: &str, query: &str) -> Editor {
    let root = Path::new("/repo");
    let mut editor = Editor::default();
    editor.set_size(120, 40);
    editor.finder.open_grep(root);
    editor.finder.query = query.to_string();
    let matches = crate::finder::case_insensitive_match_ranges(text, query);
    editor.finder.items = vec![
        FinderItem::new(text.to_string(), root.join(rel_path))
            .with_line(line)
            .with_match_indices(
                matches
                    .iter()
                    .flat_map(|&(start, end)| start..end)
                    .collect(),
            ),
    ];
    editor.finder.filtered = vec![0];
    editor.mode = Mode::Finder;
    editor
}

#[test]
fn live_grep_rows_keep_the_match_visible_with_deep_paths() {
    for preview in [false, true] {
        let mut editor = grep_rows_editor(DEEP_PATH, 135, DEEP_TEXT, "paragraph_terms");
        editor.finder.preview_enabled = preview;
        let screen = screen_after_frame(&editor);
        assert!(
            (0..40).any(|row| {
                let text = screen_row(&screen, row);
                text.contains("Localizable.strings:135:") && text.contains("paragraph_terms")
            }),
            "preview {preview}: no row shows the file and the match"
        );
    }
}

#[test]
fn live_grep_rows_draw_the_location_quieter_than_the_code() {
    let editor = grep_rows_editor("src/main.rs", 12, "fn main() {}", "main");
    let screen = screen_after_frame(&editor);
    let row = (0..40)
        .find(|&row| screen_row(&screen, row).contains("src/main.rs:12: fn main"))
        .expect("a row shows the hit");
    let text = screen_row(&screen, row);
    let col_of = |needle: &str| text.find(needle).map(|byte| text[..byte].chars().count());
    let fg = |col: usize| match screen.grid()[Line(row as i32)][Column(col)].fg {
        alacritty_terminal::vte::ansi::Color::Spec(rgb) => crossterm::style::Color::Rgb {
            r: rgb.r,
            g: rgb.g,
            b: rgb.b,
        },
        other => panic!("expected an RGB color, got {other:?}"),
    };
    let theme = editor.theme();
    let path_col = col_of("src/main.rs").unwrap();
    let code_col = col_of("fn main").unwrap();
    assert_eq!(fg(path_col), theme.ui.line_number, "path");
    assert_eq!(fg(code_col), theme.ui.foreground, "code");
    assert_eq!(fg(code_col + 3), theme.ui.finder_match, "match");
}

#[test]
fn live_grep_shows_the_selected_path_above_the_query() {
    let win = FloatingWindow::centered_with_preview(120, 40, false);
    let separator_row = win.y + win.height - 3;

    let short = grep_rows_editor("src/main.rs", 12, "fn main() {}", "main");
    let separator = screen_row(&screen_after_frame(&short), separator_row);
    assert!(
        separator.contains("src/main.rs:12"),
        "separator={separator:?}"
    );

    // Too long for the line: cut from the left at a folder.
    let deep = grep_rows_editor(DEEP_PATH, 135, DEEP_TEXT, "paragraph_terms");
    let separator = screen_row(&screen_after_frame(&deep), separator_row);
    assert!(
        separator.contains(
            "…/AccountRegistrationFeature/Sources/Resources/Localization/en.lproj/Localizable.strings:135"
        ),
        "separator={separator:?}"
    );
}

#[test]
fn live_grep_selected_path_draws_control_characters_as_blanks() {
    let editor = grep_rows_editor("x\u{1b}c/notes.txt", 7, "hit", "hit");
    let win = FloatingWindow::centered_with_preview(120, 40, false);

    let separator = screen_row(&screen_after_frame(&editor), win.y + win.height - 3);
    assert!(
        separator.contains("x c/notes.txt:7"),
        "separator={separator:?}"
    );
}

#[test]
fn finder_rows_keep_wide_characters_inside_the_border() {
    let wide = "利用規約に同意して続行してください。".repeat(10);
    // Live grep, and a picker that shows its text as is.
    let grep = grep_rows_editor("ja.lproj/Localizable.strings", 1, &wide, "");
    let mut lines = Editor::default();
    lines.set_size(120, 40);
    lines
        .finder
        .open_buffer_lines(0, PathBuf::from("notes.txt"), vec![(0, wide.clone())]);
    lines.mode = Mode::Finder;
    let win = FloatingWindow::centered_with_preview(120, 40, false);
    let right = Column((win.x + win.width - 1) as usize);

    for editor in [grep, lines] {
        let screen = screen_after_frame(&editor);
        for row in win.y + 1..win.y + win.height - 3 {
            assert_eq!(
                screen.grid()[Line(row as i32)][right].c,
                '│',
                "row={:?}",
                screen_row(&screen, row)
            );
        }
    }
}

#[test]
#[ignore = "CI render frame-budget guard; run explicitly with cargo test render_frame_budget -- --ignored --nocapture"]
fn render_frame_budget_live_grep_rows_with_deep_paths_stays_bounded() {
    // A screen of hits like #351's, where every row shortens its path to
    // keep the match in view. A layout check, not a PERF.md row.
    let mut editor = grep_rows_editor(DEEP_PATH, 135, DEEP_TEXT, "paragraph_terms");
    let hit = editor.finder.items[0].clone();
    editor.finder.items = (1..=1000).map(|line| hit.clone().with_line(line)).collect();
    editor.finder.filtered = (0..1000).collect();

    check_render_frame_budget(
        "live grep rows with deep paths",
        &editor,
        5,
        Duration::from_millis(100),
    );
}

/// A log-like file with one hit, near the end.
fn large_log() -> String {
    let mut text = String::with_capacity(LARGE_FILE_LINES * 72);
    for line in 1..=LARGE_FILE_LINES {
        let event = if line == DEEP_HIT_LINE {
            "account lookup failed"
        } else {
            "request finished in 12ms"
        };
        let _ = writeln!(
            text,
            "2026-10-05 12:{:02}:{:02}.{:03} INFO worker-{:02} {line:07} {event}",
            (line / 60_000) % 60,
            (line / 1_000) % 60,
            line % 1_000,
            line % 16,
        );
    }
    text
}

/// The large file, written on first use.
fn large_file() -> PathBuf {
    // Bump the version whenever large_log changes.
    let dir = dirs::home_dir()
        .expect("home directory")
        .join(".cache/nevi-perf/preview-v1");
    let path = dir.join("large.log");
    let done = dir.with_extension("done");
    if !done.exists() {
        fs::create_dir_all(&dir).expect("create bench dir");
        fs::write(&path, large_log()).expect("write bench file");
        fs::write(&done, "").expect("write marker");
        println!("wrote {}", path.display());
    }
    path
}

/// Selecting a result loads its preview again.
fn load(editor: &mut Editor) -> Duration {
    editor.finder.clear_preview_cache();
    let started = Instant::now();
    editor.update_finder_preview();
    started.elapsed()
}

fn median_load(editor: &mut Editor) -> Duration {
    // The first reads also warm the file up.
    for _ in 0..3 {
        load(editor);
    }
    let mut samples: Vec<Duration> = (0..SAMPLES).map(|_| load(editor)).collect();
    samples.sort();
    samples[SAMPLES / 2]
}

#[test]
#[ignore = "measuring tool for PERF.md: NEVI_PERF_BENCH=1, release, --nocapture"]
fn finder_preview_bench() {
    if std::env::var_os("NEVI_PERF_BENCH").is_none() {
        println!("finder_preview_bench skipped: set NEVI_PERF_BENCH=1 to run it");
        return;
    }
    let path = large_file();

    let mut deep = grep_preview_editor(&path, DEEP_HIT_LINE, DEEP_HIT_QUERY);
    let deep_load = median_load(&mut deep);
    assert!(
        deep.finder
            .preview_content
            .iter()
            .any(|line| line.contains(DEEP_HIT_QUERY)),
        "the preview should show the deep hit"
    );
    let mut shallow = grep_preview_editor(&path, 10, DEEP_HIT_QUERY);
    let shallow_load = median_load(&mut shallow);

    println!(
        "load preview: hit on line {DEEP_HIT_LINE} of {LARGE_FILE_LINES} {:.3}ms, hit on line 10 {:.3}ms",
        deep_load.as_secs_f64() * 1000.0,
        shallow_load.as_secs_f64() * 1000.0,
    );
    print_perf_row("Finder preview: load a hit deep in a large file", deep_load);
}

#[test]
fn finder_profile_log_lives_in_the_state_folder() {
    let path = crate::terminal::finder_profile_log_path();
    assert_eq!(path, crate::shada::state_dir().join("finder_profile.log"));
    assert_ne!(path, std::path::Path::new("/tmp/nevi_finder_profile.log"));

    // Tests run with an unusable state folder, so turning profiling on is
    // quietly skipped and nothing is written.
    crate::terminal::enable_finder_profile();
    assert!(crate::terminal::FINDER_PROFILE_LOG.get().is_none());
}

/// The log is emptied once at startup and every message after that goes
/// through the same handle, in order.
#[test]
fn finder_profile_log_starts_empty_and_appends_in_order() {
    let dir = std::env::temp_dir().join(format!(
        "nevi-finder-profile-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = dir.join("nevi").join("finder_profile.log");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "last session's timings\n").unwrap();

    let file = crate::shada::open_private(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
    crate::terminal::write_finder_profile(&file, "first");
    crate::terminal::write_finder_profile(&file, "second");
    crate::terminal::write_finder_profile(&file, "third");
    drop(file);

    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "first\nsecond\nthird\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
