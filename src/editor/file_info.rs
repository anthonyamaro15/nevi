//! `Ctrl+g` and `g Ctrl+g`: report the file and cursor position in the
//! message line, in Neovim's wording.

use std::path::Path;

use unicode_width::UnicodeWidthChar;

use super::Editor;

const NO_LINES: &str = "--No lines in buffer--";

impl Editor {
    /// `Ctrl+g` (`:h CTRL-G`) with Neovim's default `'ruler'` and
    /// `'shortmess'`: `"name" [Modified][readonly] 3 lines --33%--`. The
    /// percentage is the cursor line over the line count, rounded down. A
    /// count (full path, buffer number) is ignored.
    pub fn show_file_info(&mut self) {
        let buffer = self.buffer();
        let name = match &buffer.path {
            Some(path) => display_path(path),
            None => buffer.display_name(),
        };
        let modified = buffer.dirty;
        let read_only = buffer.is_read_only();
        // Vim writes " [Modified]" or a single space, then "[readonly]",
        // and one more space after either flag.
        let mut msg = format!("\"{name}\"");
        msg.push_str(if modified { " [Modified]" } else { " " });
        if read_only {
            msg.push_str("[readonly]");
        }
        if modified || read_only {
            msg.push(' ');
        }
        if buffer.is_empty() {
            msg.push_str(NO_LINES);
        } else {
            let lines = buffer.addressable_line_count();
            let percent = (self.cursor.line + 1) * 100 / lines;
            let noun = if lines == 1 { "line" } else { "lines" };
            msg.push_str(&format!("{lines} {noun} --{percent}%--"));
        }
        self.set_status(msg);
    }

    /// `g Ctrl+g` (`:h g_CTRL-G`): `Col 5 of 12; Line 2 of 4; Word 4 of 6;
    /// Byte 13 of 26`. Columns are byte columns, followed by the screen
    /// column after a dash when they differ. `Char` is shown only when the
    /// buffer has multibyte characters. A word is a run of characters other
    /// than ASCII white space, and the position counts up to and including
    /// the character under the cursor, as Vim's `line_count_info()` does. On
    /// a tab the screen column is the tab's last cell, where the cursor is
    /// drawn. The CR of a CRLF line ending is not a column.
    pub fn show_cursor_position_info(&mut self) {
        let buffer = self.buffer();
        if buffer.is_empty() {
            self.set_status(NO_LINES);
            return;
        }
        let tab_width = self.get_effective_tab_width().max(1);
        let cursor_line = self.cursor.line;
        let cursor_col = self.cursor.col;
        let lines = buffer.addressable_line_count();

        let (mut words, mut chars, mut bytes) = (0, 0, 0);
        let (mut cursor_words, mut cursor_chars, mut cursor_bytes) = (0, 0, 0);
        let mut col_text = String::new();
        for line_idx in 0..lines {
            let Some(line) = buffer.line(line_idx) else {
                break;
            };
            let mut in_word = false;
            let (mut vcol, mut byte_col) = (0, 0);
            let (mut cursor_byte_col, mut cursor_vcol) = (None, None);
            // Characters before the line ending (`\n` or `\r\n`).
            let len = line.len_chars();
            let ends_with = |c: char, back: usize| len >= back && line.char(len - back) == c;
            let line_end = if ends_with('\n', 1) {
                len - if ends_with('\r', 2) { 2 } else { 1 }
            } else {
                len
            };
            for (col, ch) in line.chars().enumerate() {
                let in_line = col < line_end;
                let is_blank = is_vim_space(ch);
                if !is_blank && !in_word {
                    words += 1;
                }
                in_word = !is_blank;
                chars += 1;
                bytes += ch.len_utf8();
                let width = if ch == '\t' {
                    tab_width - vcol % tab_width
                } else {
                    UnicodeWidthChar::width(ch).unwrap_or(0)
                };
                if line_idx == cursor_line && col <= cursor_col && in_line {
                    cursor_words = words;
                    cursor_chars = chars;
                    cursor_bytes = bytes;
                    cursor_byte_col = Some(byte_col);
                    cursor_vcol = Some(if ch == '\t' { vcol + width - 1 } else { vcol });
                }
                if in_line {
                    byte_col += ch.len_utf8();
                    vcol += width;
                }
            }
            if line_idx == cursor_line {
                if cursor_byte_col.is_none() {
                    // An empty line: Vim counts what comes before it and the
                    // newline under the cursor.
                    cursor_words = words;
                    cursor_chars = chars;
                    cursor_bytes = bytes;
                }
                col_text = format!(
                    "{} of {}",
                    col_pair(
                        cursor_byte_col.unwrap_or(0) + 1,
                        cursor_vcol.unwrap_or(0) + 1
                    ),
                    col_pair(byte_col, vcol)
                );
            }
        }

        let mut msg = format!(
            "Col {col_text}; Line {} of {lines}; Word {cursor_words} of {words}; ",
            cursor_line + 1
        );
        if chars != bytes {
            msg.push_str(&format!("Char {cursor_chars} of {chars}; "));
        }
        msg.push_str(&format!("Byte {cursor_bytes} of {bytes}"));
        self.set_status(msg);
    }
}

/// Vim's `vim_isspace()`: only ASCII white space separates words, not a
/// non-breaking or ideographic space.
fn is_vim_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t'..='\r')
}

/// The file name as Neovim shows it: relative to the working directory
/// (the one `:pwd` shows) when the file is inside it, else the full path.
fn display_path(path: &Path) -> String {
    let Ok(cwd) = std::env::current_dir() else {
        return path.display().to_string();
    };
    let canonical_cwd = crate::paths::canonicalize(&cwd).unwrap_or_else(|_| cwd.clone());
    [&cwd, &canonical_cwd]
        .into_iter()
        .find_map(|dir| path.strip_prefix(dir).ok())
        .filter(|relative| !relative.as_os_str().is_empty())
        .unwrap_or(path)
        .display()
        .to_string()
}

/// Vim's `col_print`: the byte column, then the screen column if it differs.
fn col_pair(byte_col: usize, screen_col: usize) -> String {
    if byte_col == screen_col {
        byte_col.to_string()
    } else {
        format!("{byte_col}-{screen_col}")
    }
}
