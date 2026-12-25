use crate::editor::Buffer;

/// Represents a motion that can move the cursor
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    // Character motions
    Left,
    Right,
    Up,
    Down,
    DisplayLineUp,            // gk - up one display line when wrap is enabled
    DisplayLineDown,          // gj - down one display line when wrap is enabled
    DisplayLineStart,         // g0 - start of current display line
    DisplayLineEnd,           // g$ - end of current display line
    DisplayLineFirstNonBlank, // g^ - first non-blank of current display line

    // Word motions
    WordForward,        // w
    WordBackward,       // b
    WordEnd,            // e
    WordEndBackward,    // ge
    BigWordForward,     // W
    BigWordBackward,    // B
    BigWordEnd,         // E
    BigWordEndBackward, // gE

    // Line motions
    LineStart,             // 0
    FirstNonBlank,         // ^
    LinewiseFirstNonBlank, // _ - first non-blank [count-1] lines down
    LineEnd,               // $
    LastNonBlank,          // g_ - last non-blank, [count-1] lines downward
    ToColumn,              // | - to column [count]
    MiddleOfLine,          // gM - middle of the line's text
    NextLineFirstNonBlank, // +
    PrevLineFirstNonBlank, // -

    // File motions
    FileStart,       // gg
    FileEnd,         // G
    GotoLine(usize), // {count}G

    // Screen motions
    HalfPageDown, // Ctrl-d
    HalfPageUp,   // Ctrl-u
    PageDown,     // Ctrl-f
    PageUp,       // Ctrl-b
    ScreenTop,    // H - top of screen
    ScreenMiddle, // M - middle of screen
    ScreenBottom, // L - bottom of screen

    // Find char motions
    FindChar(char),     // f{char}
    FindCharBack(char), // F{char}
    TillChar(char),     // t{char}
    TillCharBack(char), // T{char}
    // ; and , after t or T
    RepeatTillChar(char),
    RepeatTillCharBack(char),

    // Paragraph motions
    ParagraphForward,  // }
    ParagraphBackward, // {

    // Sentence motions
    SentenceForward,  // )
    SentenceBackward, // (

    // Bracket matching
    MatchingBracket, // %

    // Section motions (Vim sections: a '{' in the first column starts a
    // section, a '}' in the first column ends one)
    SectionForward,     // ]]
    SectionBackward,    // [[
    SectionEndForward,  // ][
    SectionEndBackward, // []

    // Unmatched-bracket motions (jump out of the enclosing {} or () block)
    UnmatchedOpenBrace,  // [{
    UnmatchedCloseBrace, // ]}
    UnmatchedOpenParen,  // [(
    UnmatchedCloseParen, // ])

    // gm - middle of the screen line (handled in Editor::apply_motion where
    // pane width is available, like the other display-line motions)
    DisplayLineMiddle,

    // ]m [m ]M [M - tree-sitter function boundaries (handled in
    // Editor::apply_motion / motion_range where the parse tree lives; see
    // src/method_motion.rs for the deliberate Vim deviation)
    Method(crate::method_motion::MethodBoundary),

    // go - go to the [count]'th byte of the buffer (1-based, default 1)
    GoToByte,
}

/// Check if a character is a "word" character (alphanumeric or underscore)
fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Check if a character is a "keyword" character (non-blank, non-word)
#[allow(dead_code)]
fn is_keyword_char(ch: char) -> bool {
    !ch.is_whitespace() && !is_word_char(ch)
}

/// Character classification for word motion
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Whitespace,
    Word,    // alphanumeric + underscore
    Keyword, // punctuation, symbols
}

fn classify_char(ch: char) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Whitespace
    } else if is_word_char(ch) {
        CharClass::Word
    } else {
        CharClass::Keyword
    }
}

/// Find the position after applying a motion
/// Returns (line, col) or None if motion is invalid
pub fn apply_motion(
    buffer: &Buffer,
    motion: Motion,
    line: usize,
    col: usize,
    count: usize,
    text_rows: usize,
) -> Option<(usize, usize)> {
    let count = count.max(1);

    match motion {
        Motion::Left => Some((line, col.saturating_sub(count))),

        Motion::Right => {
            let line_len = buffer.line_len(line);
            let new_col = (col + count).min(line_len.saturating_sub(1));
            Some((line, new_col))
        }

        Motion::Up => Some((line.saturating_sub(count), col)),

        Motion::Down => {
            let max_line = last_addressable_line(buffer);
            let new_line = (line + count).min(max_line);
            Some((new_line, col))
        }

        Motion::DisplayLineUp => Some((line.saturating_sub(count), col)),

        Motion::DisplayLineDown => {
            let max_line = last_addressable_line(buffer);
            let new_line = (line + count).min(max_line);
            Some((new_line, col))
        }

        Motion::DisplayLineStart => Some((line, 0)),

        Motion::DisplayLineEnd => {
            let line_len = buffer.line_len(line);
            Some((line, line_len.saturating_sub(1)))
        }

        Motion::DisplayLineFirstNonBlank => {
            let first_non_blank = find_first_non_blank(buffer, line);
            Some((line, first_non_blank))
        }

        Motion::WordForward => {
            let mut l = line;
            let mut c = col;
            for _ in 0..count {
                if let Some((nl, nc)) = find_word_forward(buffer, l, c, false) {
                    l = nl;
                    c = nc;
                } else {
                    break;
                }
            }
            Some((l, c))
        }

        Motion::BigWordForward => {
            let mut l = line;
            let mut c = col;
            for _ in 0..count {
                if let Some((nl, nc)) = find_word_forward(buffer, l, c, true) {
                    l = nl;
                    c = nc;
                } else {
                    break;
                }
            }
            Some((l, c))
        }

        Motion::WordBackward => {
            let mut l = line;
            let mut c = col;
            for _ in 0..count {
                if let Some((nl, nc)) = find_word_backward(buffer, l, c, false) {
                    l = nl;
                    c = nc;
                } else {
                    break;
                }
            }
            Some((l, c))
        }

        Motion::BigWordBackward => {
            let mut l = line;
            let mut c = col;
            for _ in 0..count {
                if let Some((nl, nc)) = find_word_backward(buffer, l, c, true) {
                    l = nl;
                    c = nc;
                } else {
                    break;
                }
            }
            Some((l, c))
        }

        Motion::WordEnd => {
            let mut l = line;
            let mut c = col;
            for _ in 0..count {
                if let Some((nl, nc)) = find_word_end(buffer, l, c, false) {
                    l = nl;
                    c = nc;
                } else {
                    break;
                }
            }
            Some((l, c))
        }

        Motion::BigWordEnd => {
            let mut l = line;
            let mut c = col;
            for _ in 0..count {
                if let Some((nl, nc)) = find_word_end(buffer, l, c, true) {
                    l = nl;
                    c = nc;
                } else {
                    break;
                }
            }
            Some((l, c))
        }

        Motion::WordEndBackward => {
            let mut l = line;
            let mut c = col;
            for _ in 0..count {
                if let Some((nl, nc)) = find_word_end_backward(buffer, l, c, false) {
                    l = nl;
                    c = nc;
                } else {
                    break;
                }
            }
            Some((l, c))
        }

        Motion::BigWordEndBackward => {
            let mut l = line;
            let mut c = col;
            for _ in 0..count {
                if let Some((nl, nc)) = find_word_end_backward(buffer, l, c, true) {
                    l = nl;
                    c = nc;
                } else {
                    break;
                }
            }
            Some((l, c))
        }

        Motion::LineStart => Some((line, 0)),

        Motion::FirstNonBlank => {
            let first_non_blank = find_first_non_blank(buffer, line);
            Some((line, first_non_blank))
        }

        Motion::LinewiseFirstNonBlank => {
            let advance = count.saturating_sub(1);
            let last_line = last_addressable_line(buffer);
            if advance > 0 && line == last_line {
                return None;
            }
            let target = line.saturating_add(advance).min(last_line);
            let len = buffer.line_len(target);
            // :help _ skips spaces and tabs, landing on the last character
            // of a line that contains only blanks.
            let first = (0..len)
                .find(|&column| !matches!(buffer.char_at(target, column), Some(' ' | '\t')))
                .unwrap_or(len.saturating_sub(1));
            Some((target, first))
        }

        Motion::LineEnd => {
            let target_line = line.checked_add(count.max(1).saturating_sub(1))?;
            if target_line > last_addressable_line(buffer) {
                return None;
            }
            let line_len = buffer.line_len(target_line);
            Some((target_line, line_len.saturating_sub(1)))
        }

        Motion::LastNonBlank => {
            // Like $, a count moves [count-1] lines downward first (Vim g_).
            let target_line = line.checked_add(count.max(1).saturating_sub(1))?;
            if target_line > last_addressable_line(buffer) {
                return None;
            }
            Some((target_line, find_last_non_blank(buffer, target_line)))
        }

        Motion::ToColumn => {
            // Vim | uses screen columns; we use char columns, which differs on tabs.
            let line_len = buffer.line_len(line);
            Some((
                line,
                count.saturating_sub(1).min(line_len.saturating_sub(1)),
            ))
        }

        Motion::MiddleOfLine => {
            // Vim gM: halfway the text of the line; a count of 2-100 jumps to
            // that percentage instead. Vim treats a bare 1 as "no count", which
            // our dispatcher can't distinguish, so 1gM also means halfway.
            // Char columns, like |, so tabs differ.
            let line_len = buffer.line_len(line);
            let target = if (2..=100).contains(&count) {
                line_len * count / 100
            } else {
                line_len / 2
            };
            Some((line, target.min(line_len.saturating_sub(1))))
        }

        Motion::SectionForward => {
            // Vim ]]: to the [count]'th next '{' in column 0, or end of file.
            let last_line = last_addressable_line(buffer);
            let mut current = line;
            for _ in 0..count {
                match ((current + 1)..=last_line)
                    .find(|&candidate| buffer.char_at(candidate, 0) == Some('{'))
                {
                    Some(section) => current = section,
                    None => {
                        current = last_line;
                        break;
                    }
                }
            }
            Some((current, 0))
        }

        Motion::SectionBackward => {
            // Vim [[: to the [count]'th previous '{' in column 0, or start of file.
            let mut current = line;
            for _ in 0..count {
                match (0..current)
                    .rev()
                    .find(|&candidate| buffer.char_at(candidate, 0) == Some('{'))
                {
                    Some(section) => current = section,
                    None => {
                        current = 0;
                        break;
                    }
                }
            }
            Some((current, 0))
        }

        Motion::SectionEndForward => {
            // Vim ][: to the [count]'th next '}' in column 0, or end of file.
            let last_line = last_addressable_line(buffer);
            let mut current = line;
            for _ in 0..count {
                match ((current + 1)..=last_line)
                    .find(|&candidate| buffer.char_at(candidate, 0) == Some('}'))
                {
                    Some(section) => current = section,
                    None => {
                        current = last_line;
                        break;
                    }
                }
            }
            Some((current, 0))
        }

        Motion::SectionEndBackward => {
            // Vim []: to the [count]'th previous '}' in column 0, or start of file.
            let mut current = line;
            for _ in 0..count {
                match (0..current)
                    .rev()
                    .find(|&candidate| buffer.char_at(candidate, 0) == Some('}'))
                {
                    Some(section) => current = section,
                    None => {
                        current = 0;
                        break;
                    }
                }
            }
            Some((current, 0))
        }

        Motion::DisplayLineMiddle => {
            // Screen-aware handling lives in Editor::apply_motion; operator
            // ranges would need the pane width, so the motion fails there
            // rather than computing a wrong range.
            None
        }

        Motion::Method(_) => {
            // Needs the parse tree; resolved in Editor::apply_motion and
            // Editor::motion_range, which both hold self.syntax.
            None
        }

        Motion::GoToByte => {
            // Vim go: cursor to the [count]'th byte, newlines included.
            let (target_line, target_col) = buffer.byte_to_line_col(count.saturating_sub(1));
            Some((target_line, target_col))
        }

        Motion::UnmatchedOpenBrace => find_unmatched_backward(buffer, line, col, '{', '}', count),
        Motion::UnmatchedCloseBrace => find_unmatched_forward(buffer, line, col, '{', '}', count),
        Motion::UnmatchedOpenParen => find_unmatched_backward(buffer, line, col, '(', ')', count),
        Motion::UnmatchedCloseParen => find_unmatched_forward(buffer, line, col, '(', ')', count),

        Motion::NextLineFirstNonBlank => {
            let max_line = last_addressable_line(buffer);
            let target_line = (line + count).min(max_line);
            let first_non_blank = find_first_non_blank(buffer, target_line);
            Some((target_line, first_non_blank))
        }

        Motion::PrevLineFirstNonBlank => {
            let target_line = line.saturating_sub(count);
            let first_non_blank = find_first_non_blank(buffer, target_line);
            Some((target_line, first_non_blank))
        }

        Motion::FileStart => Some((0, 0)),

        Motion::FileEnd => {
            let last_line = last_addressable_line(buffer);
            Some((last_line, 0))
        }

        Motion::GotoLine(target) => {
            let target_line = target.saturating_sub(1).min(last_addressable_line(buffer));
            Some((target_line, 0))
        }

        Motion::HalfPageDown => {
            let half = text_rows / 2;
            let max_line = last_addressable_line(buffer);
            let new_line = (line + half * count).min(max_line);
            Some((new_line, col))
        }

        Motion::HalfPageUp => {
            let half = text_rows / 2;
            let new_line = line.saturating_sub(half * count);
            Some((new_line, col))
        }

        Motion::PageDown => {
            let max_line = last_addressable_line(buffer);
            let new_line = (line + text_rows * count).min(max_line);
            Some((new_line, col))
        }

        Motion::PageUp => {
            let new_line = line.saturating_sub(text_rows * count);
            Some((new_line, col))
        }

        Motion::FindChar(target) => find_char_forward(buffer, line, col, target, count, false),

        Motion::FindCharBack(target) => find_char_backward(buffer, line, col, target, count, false),

        Motion::TillChar(target) => find_char_forward(buffer, line, col, target, count, true),

        Motion::TillCharBack(target) => find_char_backward(buffer, line, col, target, count, true),

        // The cursor is often already next to the target. Without a count Vim
        // starts one character further on, or ; would never move (:h cpo-;).
        Motion::RepeatTillChar(target) => {
            let from = col + usize::from(count == 1);
            find_char_forward(buffer, line, from, target, count, true)
        }

        Motion::RepeatTillCharBack(target) => {
            let from = col.saturating_sub(usize::from(count == 1));
            find_char_backward(buffer, line, from, target, count, false)
                .map(|(line, col)| (line, col + 1))
        }

        Motion::ScreenTop => {
            // H - move to top of screen
            // Note: This requires the caller to provide viewport_offset (first visible line)
            // Since we don't have access to that here, we return (0, col) as placeholder
            // The actual implementation should be handled in terminal.rs where viewport info is available
            Some((0, col))
        }

        Motion::ScreenMiddle => {
            // M - move to middle of screen
            // Similar to ScreenTop, needs viewport info from caller
            let middle = text_rows / 2;
            Some((middle, col))
        }

        Motion::ScreenBottom => {
            // L - move to bottom of screen
            // Similar to ScreenTop, needs viewport info from caller
            let bottom = text_rows.saturating_sub(1);
            Some((bottom, col))
        }

        Motion::ParagraphForward => {
            // } - move to next paragraph (next blank line after non-blank content)
            let mut l = line;
            let total_lines = buffer.addressable_line_count();

            // Apply count times
            for _ in 0..count {
                // Skip current blank lines
                while l < total_lines && is_blank_line(buffer, l) {
                    l += 1;
                }
                // Skip non-blank lines until we find a blank line
                while l < total_lines && !is_blank_line(buffer, l) {
                    l += 1;
                }
            }

            let target_line = l.min(total_lines.saturating_sub(1));
            Some((target_line, 0))
        }

        Motion::ParagraphBackward => {
            // { - move to previous paragraph (previous blank line before non-blank content)
            let mut l = line;

            // Apply count times
            for _ in 0..count {
                // If we're on line 0, stay there
                if l == 0 {
                    break;
                }

                // Move back one line to start
                l = l.saturating_sub(1);

                // Vim stops at the first blank line above the cursor: if the
                // line immediately above is blank, that IS the boundary.
                // Only non-blank lines are skipped on the way up.
                while l > 0 && !is_blank_line(buffer, l) {
                    l -= 1;
                }
            }

            Some((l, 0))
        }

        Motion::SentenceForward => {
            find_sentence_start(buffer, line, col, count, SentenceDirection::Forward)
        }

        Motion::SentenceBackward => {
            find_sentence_start(buffer, line, col, count, SentenceDirection::Backward)
        }

        Motion::MatchingBracket => {
            // % - jump to matching bracket
            find_matching_bracket(buffer, line, col)
        }
    }
}

/// Check if a line is blank (empty or only whitespace)
fn is_blank_line(buffer: &Buffer, line: usize) -> bool {
    let line_len = buffer.line_len(line);
    if line_len == 0 {
        return true;
    }
    for c in 0..line_len {
        if let Some(ch) = buffer.char_at(line, c) {
            if !ch.is_whitespace() {
                return false;
            }
        }
    }
    true
}

enum SentenceDirection {
    Forward,
    Backward,
}

fn find_sentence_start(
    buffer: &Buffer,
    line: usize,
    col: usize,
    count: usize,
    direction: SentenceDirection,
) -> Option<(usize, usize)> {
    let content = buffer.content();
    let chars: Vec<char> = content.chars().collect();
    if chars.is_empty() {
        return Some((0, 0));
    }

    let current_idx = buffer
        .line_col_to_char(line, col)
        .min(chars.len().saturating_sub(1));
    let starts = sentence_starts(&chars);
    if starts.is_empty() {
        return Some(char_index_to_line_col(buffer, current_idx));
    }

    let mut idx = current_idx;
    for _ in 0..count {
        match direction {
            SentenceDirection::Forward => {
                if let Some(next) = starts.iter().copied().find(|start| *start > idx) {
                    idx = next;
                }
            }
            SentenceDirection::Backward => {
                if let Some(prev) = starts.iter().rev().copied().find(|start| *start < idx) {
                    idx = prev;
                } else {
                    idx = starts[0];
                }
            }
        }
    }

    Some(char_index_to_line_col(buffer, idx))
}

fn sentence_starts(chars: &[char]) -> Vec<usize> {
    let mut starts = Vec::new();
    if let Some(first) = skip_sentence_space(chars, 0) {
        starts.push(first);
    }

    for idx in 0..chars.len() {
        if !is_sentence_end(chars[idx]) {
            continue;
        }

        let after_closers = skip_sentence_closers(chars, idx + 1);
        if after_closers < chars.len() && !chars[after_closers].is_whitespace() {
            continue;
        }

        if let Some(start) = skip_sentence_space(chars, after_closers) {
            if starts.last().copied() != Some(start) {
                starts.push(start);
            }
        }
    }

    starts
}

fn is_sentence_end(ch: char) -> bool {
    matches!(ch, '.' | '!' | '?')
}

fn skip_sentence_closers(chars: &[char], mut idx: usize) -> usize {
    while idx < chars.len() && matches!(chars[idx], '"' | '\'' | ')' | ']' | '}') {
        idx += 1;
    }
    idx
}

fn skip_sentence_space(chars: &[char], mut idx: usize) -> Option<usize> {
    while idx < chars.len() && chars[idx].is_whitespace() {
        idx += 1;
    }
    (idx < chars.len()).then_some(idx)
}

fn char_index_to_line_col(buffer: &Buffer, char_idx: usize) -> (usize, usize) {
    let mut remaining = char_idx;
    for line in 0..buffer.len_lines() {
        let len = buffer.line_len_including_newline(line);
        if remaining < len {
            return (line, remaining.min(buffer.line_len(line)));
        }
        remaining = remaining.saturating_sub(len);
    }

    let last_line = buffer.len_lines().saturating_sub(1);
    (last_line, buffer.line_len(last_line).saturating_sub(1))
}

/// Find the matching bracket for the character at (line, col)
/// Supports (), [], {}, <>
fn find_matching_bracket(buffer: &Buffer, line: usize, col: usize) -> Option<(usize, usize)> {
    // First, find a bracket on or after the cursor on the current line.
    // On the line break, Vim looks at the last character.
    let line_len = buffer.line_len(line);
    let mut search_col = col.min(line_len.saturating_sub(1));
    let mut bracket_char = None;

    // Search for a bracket starting at cursor position
    while search_col < line_len {
        if let Some(ch) = buffer.char_at(line, search_col) {
            if is_bracket(ch) {
                bracket_char = Some((ch, search_col));
                break;
            }
        }
        search_col += 1;
    }

    let (bracket, start_col) = bracket_char?;

    // Determine direction and matching bracket
    let (is_open, matching) = match bracket {
        '(' => (true, ')'),
        ')' => (false, '('),
        '[' => (true, ']'),
        ']' => (false, '['),
        '{' => (true, '}'),
        '}' => (false, '{'),
        '<' => (true, '>'),
        '>' => (false, '<'),
        _ => return None,
    };

    if is_open {
        // Search forward for matching close bracket
        find_matching_forward(buffer, line, start_col, bracket, matching)
    } else {
        // Search backward for matching open bracket
        find_matching_backward(buffer, line, start_col, bracket, matching)
    }
}

/// Check if a character is a bracket
fn is_bracket(ch: char) -> bool {
    matches!(ch, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>')
}

/// Vim [{ / [(: scan backward from before the cursor for the [count]'th
/// unmatched `open`. Pairs that close between the cursor and the candidate
/// cancel out; like Vim, the motion fails (None) when nothing encloses the
/// cursor. Purely textual — strings and comments are not special.
fn find_unmatched_backward(
    buffer: &Buffer,
    line: usize,
    col: usize,
    open: char,
    close: char,
    count: usize,
) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    let mut remaining = count.max(1);
    let mut current_line = line;
    // Exclusive upper bound: the char under the cursor is never a candidate.
    let mut end_col = col;
    loop {
        for c in (0..end_col).rev() {
            match buffer.char_at(current_line, c) {
                Some(ch) if ch == close => depth += 1,
                Some(ch) if ch == open => {
                    if depth == 0 {
                        remaining -= 1;
                        if remaining == 0 {
                            return Some((current_line, c));
                        }
                    } else {
                        depth -= 1;
                    }
                }
                _ => {}
            }
        }
        if current_line == 0 {
            return None;
        }
        current_line -= 1;
        end_col = buffer.line_len(current_line);
    }
}

/// Vim ]} / ]): scan forward from after the cursor for the [count]'th
/// unmatched `close`. Mirror of [`find_unmatched_backward`].
fn find_unmatched_forward(
    buffer: &Buffer,
    line: usize,
    col: usize,
    open: char,
    close: char,
    count: usize,
) -> Option<(usize, usize)> {
    let total_lines = buffer.len_lines();
    let mut depth = 0usize;
    let mut remaining = count.max(1);
    for current_line in line..total_lines {
        // The char under the cursor is never a candidate.
        let start_col = if current_line == line { col + 1 } else { 0 };
        for c in start_col..buffer.line_len(current_line) {
            match buffer.char_at(current_line, c) {
                Some(ch) if ch == open => depth += 1,
                Some(ch) if ch == close => {
                    if depth == 0 {
                        remaining -= 1;
                        if remaining == 0 {
                            return Some((current_line, c));
                        }
                    } else {
                        depth -= 1;
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// Search forward for matching bracket
fn find_matching_forward(
    buffer: &Buffer,
    start_line: usize,
    start_col: usize,
    open: char,
    close: char,
) -> Option<(usize, usize)> {
    let total_lines = buffer.len_lines();
    let mut depth = 0;

    for l in start_line..total_lines {
        let line_len = buffer.line_len(l);
        let start_c = if l == start_line { start_col } else { 0 };

        for c in start_c..line_len {
            if let Some(ch) = buffer.char_at(l, c) {
                if ch == open {
                    depth += 1;
                } else if ch == close {
                    depth -= 1;
                    if depth == 0 {
                        return Some((l, c));
                    }
                }
            }
        }
    }
    None
}

/// Search backward for matching bracket
fn find_matching_backward(
    buffer: &Buffer,
    start_line: usize,
    start_col: usize,
    close: char,
    open: char,
) -> Option<(usize, usize)> {
    let mut depth = 0;

    for l in (0..=start_line).rev() {
        let line_len = buffer.line_len(l);
        let end_c = if l == start_line {
            start_col
        } else {
            line_len.saturating_sub(1)
        };

        if line_len == 0 {
            continue;
        }

        for c in (0..=end_c).rev() {
            if let Some(ch) = buffer.char_at(l, c) {
                if ch == close {
                    depth += 1;
                } else if ch == open {
                    depth -= 1;
                    if depth == 0 {
                        return Some((l, c));
                    }
                }
            }
        }
    }
    None
}

/// Find the start of the next word (w motion)
fn find_word_forward(
    buffer: &Buffer,
    line: usize,
    col: usize,
    big_word: bool,
) -> Option<(usize, usize)> {
    let mut l = line;
    let mut c = col;
    let total_lines = buffer.addressable_line_count();

    // Vim `w` with no next word stops on the buffer's LAST character
    // (:h w), never at column 0 of the last line.
    let end_of_buffer = {
        let last_line = total_lines.saturating_sub(1);
        (last_line, buffer.line_len(last_line).saturating_sub(1))
    };

    // Get current character class
    let start_class = buffer.char_at(l, c).map(|ch| classify_char(ch));

    // Phase 1: Move past current word (same class characters)
    loop {
        if l >= total_lines {
            return Some(end_of_buffer);
        }

        let line_len = buffer.line_len(l);

        if c >= line_len {
            // Move to next line
            l += 1;
            c = 0;
            break;
        }

        if let Some(ch) = buffer.char_at(l, c) {
            let class = classify_char(ch);
            let same_class = if big_word {
                // For WORD, only whitespace breaks
                class != CharClass::Whitespace
                    && start_class.map_or(false, |sc| sc != CharClass::Whitespace)
            } else {
                // For word, same class continues
                Some(class) == start_class && class != CharClass::Whitespace
            };

            if same_class {
                c += 1;
            } else {
                break;
            }
        } else {
            l += 1;
            c = 0;
            break;
        }
    }

    // Phase 2: Skip whitespace
    loop {
        if l >= total_lines {
            return Some(end_of_buffer);
        }

        let line_len = buffer.line_len(l);

        if c >= line_len {
            // Move to next line
            l += 1;
            c = 0;
            continue;
        }

        if let Some(ch) = buffer.char_at(l, c) {
            if ch.is_whitespace() && ch != '\n' {
                c += 1;
            } else {
                break;
            }
        } else {
            break;
        }
    }

    // Clamp to valid position
    if l >= total_lines {
        return Some(end_of_buffer);
    }

    Some((l, c))
}

/// Find the start of the previous word (b motion)
fn find_word_backward(
    buffer: &Buffer,
    line: usize,
    col: usize,
    big_word: bool,
) -> Option<(usize, usize)> {
    let mut l = line;
    let mut c = col;

    // Move back one character to start
    if c == 0 {
        if l == 0 {
            return Some((0, 0));
        }
        l -= 1;
        c = buffer.line_len(l).saturating_sub(1);
    } else {
        c -= 1;
    }

    // Phase 1: Skip whitespace going backward
    loop {
        if let Some(ch) = buffer.char_at(l, c) {
            if ch.is_whitespace() && ch != '\n' {
                if c == 0 {
                    if l == 0 {
                        return Some((0, 0));
                    }
                    l -= 1;
                    c = buffer.line_len(l).saturating_sub(1);
                } else {
                    c -= 1;
                }
            } else if ch == '\n' || buffer.line_len(l) == 0 {
                if l == 0 {
                    return Some((0, 0));
                }
                l -= 1;
                c = buffer.line_len(l).saturating_sub(1);
            } else {
                break;
            }
        } else {
            if l == 0 {
                return Some((0, 0));
            }
            l -= 1;
            c = buffer.line_len(l).saturating_sub(1);
        }
    }

    // Get the class of the character we landed on
    let target_class = buffer.char_at(l, c).map(|ch| classify_char(ch))?;

    // Phase 2: Move back through same-class characters
    loop {
        if c == 0 {
            break;
        }

        let prev_c = c - 1;
        if let Some(ch) = buffer.char_at(l, prev_c) {
            let class = classify_char(ch);
            let same_class = if big_word {
                class != CharClass::Whitespace
            } else {
                class == target_class
            };

            if same_class {
                c = prev_c;
            } else {
                break;
            }
        } else {
            break;
        }
    }

    Some((l, c))
}

/// Inclusive end position for the `cw`/`cW` special case (:h cw): when the
/// cursor is on a non-blank, change stops at the end of the word instead of
/// covering the trailing whitespace `w` spans. Not the same as `ce` — Vim's
/// end_word "stop" flag means a cursor already on the last char of a word
/// consumes the first count standing still, so `cw` there changes only that
/// char. Returns None on whitespace or an empty line, where `cw` keeps the
/// normal exclusive `w` range.
pub fn change_word_end(
    buffer: &Buffer,
    line: usize,
    col: usize,
    count: usize,
    big_word: bool,
) -> Option<(usize, usize)> {
    let ch = buffer.char_at(line, col)?;
    if ch.is_whitespace() {
        return None;
    }

    let cursor_class = classify_char(ch);
    let at_word_end = match buffer.char_at(line, col + 1) {
        None => true,
        Some(next) => {
            let next_class = classify_char(next);
            if big_word {
                next_class == CharClass::Whitespace
            } else {
                next_class != cursor_class
            }
        }
    };

    let mut l = line;
    let mut c = col;
    let reps = count.max(1) - usize::from(at_word_end);
    for _ in 0..reps {
        if let Some((nl, nc)) = find_word_end(buffer, l, c, big_word) {
            l = nl;
            c = nc;
        } else {
            break;
        }
    }
    Some((l, c))
}

/// Find the end of the current/next word (e motion)
fn find_word_end(
    buffer: &Buffer,
    line: usize,
    col: usize,
    big_word: bool,
) -> Option<(usize, usize)> {
    let mut l = line;
    let mut c = col;
    let total_lines = buffer.addressable_line_count();

    // Move forward one character first
    c += 1;
    let line_len = buffer.line_len(l);
    if c >= line_len {
        l += 1;
        c = 0;
    }

    if l >= total_lines {
        return Some((
            total_lines.saturating_sub(1),
            buffer
                .line_len(total_lines.saturating_sub(1))
                .saturating_sub(1),
        ));
    }

    // Phase 1: Skip whitespace
    loop {
        if l >= total_lines {
            return Some((total_lines.saturating_sub(1), 0));
        }

        let line_len = buffer.line_len(l);
        if c >= line_len {
            l += 1;
            c = 0;
            continue;
        }

        if let Some(ch) = buffer.char_at(l, c) {
            if ch.is_whitespace() && ch != '\n' {
                c += 1;
            } else if ch == '\n' || line_len == 0 {
                l += 1;
                c = 0;
            } else {
                break;
            }
        } else {
            break;
        }
    }

    if l >= total_lines {
        return Some((total_lines.saturating_sub(1), 0));
    }

    // Get the class of the character we're on
    let target_class = buffer.char_at(l, c).map(|ch| classify_char(ch))?;

    // Phase 2: Move forward through same-class characters
    loop {
        let next_c = c + 1;
        let line_len = buffer.line_len(l);

        if next_c >= line_len {
            break;
        }

        if let Some(ch) = buffer.char_at(l, next_c) {
            let class = classify_char(ch);
            let same_class = if big_word {
                class != CharClass::Whitespace
            } else {
                class == target_class
            };

            if same_class {
                c = next_c;
            } else {
                break;
            }
        } else {
            break;
        }
    }

    Some((l, c))
}

/// Find the first non-blank character on a line
fn find_first_non_blank(buffer: &Buffer, line: usize) -> usize {
    let line_len = buffer.line_len(line);
    for c in 0..line_len {
        if let Some(ch) = buffer.char_at(line, c) {
            if !ch.is_whitespace() {
                return c;
            }
        }
    }
    0
}

fn find_last_non_blank(buffer: &Buffer, line: usize) -> usize {
    let line_len = buffer.line_len(line);
    for c in (0..line_len).rev() {
        if let Some(ch) = buffer.char_at(line, c) {
            if !ch.is_whitespace() {
                return c;
            }
        }
    }
    0
}

pub(crate) fn last_addressable_line(buffer: &Buffer) -> usize {
    buffer.addressable_line_count().saturating_sub(1)
}

/// Find character forward on the same line (f/t motions)
/// If `till` is true, stop one position before the character (t motion)
fn find_char_forward(
    buffer: &Buffer,
    line: usize,
    col: usize,
    target: char,
    count: usize,
    till: bool,
) -> Option<(usize, usize)> {
    let line_len = buffer.line_len(line);
    let mut found_count = 0;

    // Search forward from col+1 to end of line
    for c in (col + 1)..line_len {
        if let Some(ch) = buffer.char_at(line, c) {
            if ch == target {
                found_count += 1;
                if found_count == count {
                    let result_col = if till { c.saturating_sub(1) } else { c };
                    return Some((line, result_col));
                }
            }
        }
    }

    // Character not found (or not enough occurrences)
    None
}

/// Find character backward on the same line (F/T motions)
/// If `till` is true, stop one position after the character (T motion)
fn find_char_backward(
    buffer: &Buffer,
    line: usize,
    col: usize,
    target: char,
    count: usize,
    till: bool,
) -> Option<(usize, usize)> {
    if col == 0 {
        return None;
    }

    let mut found_count = 0;

    // Search backward from col-1 to start of line
    for c in (0..col).rev() {
        if let Some(ch) = buffer.char_at(line, c) {
            if ch == target {
                found_count += 1;
                if found_count == count {
                    let result_col = if till { c + 1 } else { c };
                    // For till, don't move if we'd stay at the same position
                    if till && result_col >= col {
                        return None;
                    }
                    return Some((line, result_col));
                }
            }
        }
    }

    // Character not found (or not enough occurrences)
    None
}

/// Find the end of the previous word (ge/gE motion)
fn find_word_end_backward(
    buffer: &Buffer,
    line: usize,
    col: usize,
    big_word: bool,
) -> Option<(usize, usize)> {
    let mut l = line;
    let mut c = col;

    // Move back one character to start
    if c == 0 {
        if l == 0 {
            return Some((0, 0));
        }
        l -= 1;
        c = buffer.line_len(l).saturating_sub(1);
    } else {
        c -= 1;
    }

    // Phase 1: Skip whitespace going backward (and newlines)
    loop {
        if let Some(ch) = buffer.char_at(l, c) {
            if ch.is_whitespace() && ch != '\n' {
                if c == 0 {
                    if l == 0 {
                        return Some((0, 0));
                    }
                    l -= 1;
                    c = buffer.line_len(l).saturating_sub(1);
                } else {
                    c -= 1;
                }
            } else if ch == '\n' || buffer.line_len(l) == 0 {
                if l == 0 {
                    return Some((0, 0));
                }
                l -= 1;
                c = buffer.line_len(l).saturating_sub(1);
            } else {
                break;
            }
        } else {
            if l == 0 {
                return Some((0, 0));
            }
            l -= 1;
            c = buffer.line_len(l).saturating_sub(1);
        }
    }

    // For gE (big_word), we're done - we landed on the last non-whitespace char
    if big_word {
        return Some((l, c));
    }

    // For ge, we need to check if we're on a word char or keyword char
    // and potentially skip to the end of that class
    let _target_class = buffer.char_at(l, c).map(|ch| classify_char(ch))?;

    // We're at the end of some word/keyword sequence
    // Now skip backward through same-class characters to find where we should land
    // Actually, for ge, we want to land at the END of the previous word,
    // so if we skipped whitespace and landed on a char, we're already there
    // unless we started inside a word and need to skip to the previous word

    // Check if we need to skip backward through same-class chars
    // to get to the previous word's end (in case we were at the start of a word)
    Some((l, c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer_with(content: &str) -> Buffer {
        let mut buffer = Buffer::new();
        buffer.insert_str(0, 0, content);
        buffer.dirty = false;
        buffer
    }

    #[test]
    fn file_end_ignores_trailing_empty_rope_line() {
        let buffer = buffer_with("alpha\nbeta\ngamma\n");

        let position = apply_motion(&buffer, Motion::FileEnd, 0, 0, 1, 24);

        assert_eq!(position, Some((2, 0)));
    }

    #[test]
    fn goto_line_beyond_eof_ignores_trailing_empty_rope_line() {
        let content = (1..=30)
            .map(|line| format!("line {line:02}\n"))
            .collect::<String>();
        let buffer = buffer_with(&content);

        let position = apply_motion(&buffer, Motion::GotoLine(999), 0, 0, 1, 22);

        assert_eq!(position, Some((29, 0)));
    }

    #[test]
    fn downward_motions_ignore_trailing_empty_rope_line() {
        let buffer = buffer_with("alpha\nbeta\n");

        for motion in [
            Motion::Down,
            Motion::DisplayLineDown,
            Motion::NextLineFirstNonBlank,
            Motion::HalfPageDown,
            Motion::PageDown,
        ] {
            let position = apply_motion(&buffer, motion, 1, 0, 1, 24);

            assert_eq!(position, Some((1, 0)), "motion={motion:?}");
        }
    }

    #[test]
    fn downward_motions_reach_real_final_blank_line() {
        let buffer = buffer_with("alpha\nbeta\n\n");

        for motion in [
            Motion::Down,
            Motion::DisplayLineDown,
            Motion::NextLineFirstNonBlank,
            Motion::HalfPageDown,
            Motion::PageDown,
        ] {
            let position = apply_motion(&buffer, motion, 1, 0, 1, 24);

            assert_eq!(position, Some((2, 0)), "motion={motion:?}");
        }
    }

    #[test]
    fn change_word_end_stops_at_current_word_end() {
        // cols: a0 b1 c2 _3 d4 e5 f6 _7 _8 #9
        let buffer = buffer_with("abc def  # text\n");

        // mid-word: end of the current word, not the trailing spaces
        assert_eq!(change_word_end(&buffer, 0, 4, 1, false), Some((0, 6)));
        // already on the last char of a word: stand still
        assert_eq!(change_word_end(&buffer, 0, 6, 1, false), Some((0, 6)));
        // counted from a word end: the stand-still consumes the first count
        assert_eq!(change_word_end(&buffer, 0, 6, 2, false), Some((0, 9)));
    }

    #[test]
    fn change_word_end_ignores_whitespace_and_empty_lines() {
        let buffer = buffer_with("abc def\n\nx\n");

        assert_eq!(change_word_end(&buffer, 0, 3, 1, false), None);
        assert_eq!(change_word_end(&buffer, 1, 0, 1, false), None);
    }

    #[test]
    fn change_word_end_big_word_spans_punctuation() {
        let buffer = buffer_with("a.b c.d  e\n");

        assert_eq!(change_word_end(&buffer, 0, 0, 1, true), Some((0, 2)));
        // small-word variant stops at the class boundary instead
        assert_eq!(change_word_end(&buffer, 0, 0, 1, false), Some((0, 0)));
    }
}
