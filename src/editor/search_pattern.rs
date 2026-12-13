//! Literal search pattern with Vim's word-boundary atoms.
//!
//! Search is a plain substring match, with one borrowing from Vim's regex
//! syntax: a leading `\<` requires the match to start a keyword and a
//! trailing `\>` requires it to end one. `*` and `#` record `\<word\>`
//! exactly like Vim does, so `n`, `N`, `gn`, `gN`, the highlights, the
//! match counter, and an empty `/` prompt all respect the boundaries
//! without a separate flag that could drift from the stored pattern.
//! A leading `\V` marks the rest as fully literal, so `{Visual}*` can
//! store a selection that itself starts with `\<` or ends with `\>`.
//!
//! Matching is case sensitive unless the caller turns that off for the
//! `ignorecase` option. A match then has as many chars as the pattern but
//! not always as many bytes, so callers ask `match_end` where it stops.

use super::Editor;

pub struct SearchPattern<'a> {
    /// The literal text once the boundary atoms are stripped.
    pub text: &'a str,
    word_start: bool,
    word_end: bool,
    ignore_case: bool,
}

impl<'a> SearchPattern<'a> {
    pub fn parse(pattern: &'a str) -> Self {
        if let Some(text) = pattern.strip_prefix("\\V") {
            return Self {
                text,
                word_start: false,
                word_end: false,
                ignore_case: false,
            };
        }
        let (text, word_start) = match pattern.strip_prefix("\\<") {
            Some(rest) => (rest, true),
            None => (pattern, false),
        };
        let (text, word_end) = match text.strip_suffix("\\>") {
            Some(rest) => (rest, true),
            None => (text, false),
        };
        Self {
            text,
            word_start,
            word_end,
            ignore_case: false,
        }
    }

    /// A pattern matched as is, with no atoms: the pattern of `:s`.
    pub fn plain(text: &'a str) -> Self {
        Self {
            text,
            word_start: false,
            word_end: false,
            ignore_case: false,
        }
    }

    /// Match letters without regard to case, as under `ignorecase`.
    pub fn ignoring_case(mut self, ignore_case: bool) -> Self {
        self.ignore_case = ignore_case;
        self
    }

    /// Whether the text has an uppercase letter, which is what makes
    /// `smartcase` match case.
    pub fn has_uppercase(&self) -> bool {
        self.text.chars().any(char::is_uppercase)
    }

    /// Byte offset just past the match that starts at `pos`.
    pub fn match_end(&self, haystack: &str, pos: usize) -> usize {
        let len = if self.ignore_case {
            self.folded_prefix_len(&haystack[pos..])
        } else {
            None
        };
        pos + len.unwrap_or(self.text.len())
    }

    /// Byte length of the start of `rest` that equals the text when case is
    /// ignored.
    fn folded_prefix_len(&self, rest: &str) -> Option<usize> {
        let mut found = rest.chars();
        let mut len = 0;
        for wanted in self.text.chars() {
            let ch = found.next()?;
            if ch != wanted && !ch.to_lowercase().eq(wanted.to_lowercase()) {
                return None;
            }
            len += ch.len_utf8();
        }
        Some(len)
    }

    fn find_text(&self, haystack: &str) -> Option<usize> {
        if !self.ignore_case {
            return haystack.find(self.text);
        }
        haystack
            .char_indices()
            .map(|(pos, _)| pos)
            .find(|&pos| self.folded_prefix_len(&haystack[pos..]).is_some())
    }

    fn rfind_text(&self, haystack: &str) -> Option<usize> {
        if !self.ignore_case {
            return haystack.rfind(self.text);
        }
        haystack
            .char_indices()
            .map(|(pos, _)| pos)
            .rev()
            .find(|&pos| self.folded_prefix_len(&haystack[pos..]).is_some())
    }

    /// The pattern `*` and `#` record for a keyword under the cursor.
    pub fn whole_word(word: &str) -> String {
        format!("\\<{word}\\>")
    }

    /// The pattern `{Visual}*` and `{Visual}#` record for the selected
    /// text: every char after `\V` is matched as is, boundary atoms too.
    pub fn literal(text: &str) -> String {
        format!("\\V{text}")
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Byte offset of the first match starting at or after `from`.
    pub fn find(&self, haystack: &str, from: usize) -> Option<usize> {
        let mut from = from;
        while from <= haystack.len() {
            let pos = from + self.find_text(&haystack[from..])?;
            if self.bounded(haystack, pos) {
                return Some(pos);
            }
            // Step one char past the rejected start so overlapping
            // occurrences are still considered.
            from = pos + haystack[pos..].chars().next().map_or(1, char::len_utf8);
        }
        None
    }

    /// Byte offset of the last match that ends at or before `end`.
    pub fn rfind(&self, haystack: &str, end: usize) -> Option<usize> {
        let mut end = end;
        loop {
            let pos = self.rfind_text(&haystack[..end])?;
            if self.bounded(haystack, pos) {
                return Some(pos);
            }
            // Retry with the window ending inside the rejected match so an
            // overlapping earlier occurrence is still considered. The last
            // char's start is a char boundary; `match_end - 1` may not be.
            let match_end = self.match_end(haystack, pos);
            let last_char_len = haystack[..match_end]
                .chars()
                .next_back()
                .map_or(1, char::len_utf8);
            end = match_end - last_char_len;
        }
    }

    /// Vim's `\<` needs a keyword char at the match start and none before
    /// it; `\>` needs a keyword char at the match end and none after it.
    fn bounded(&self, haystack: &str, pos: usize) -> bool {
        let is_word = |ch: char| Editor::is_word_char(ch);
        let match_end = self.match_end(haystack, pos);
        let start_ok = !self.word_start
            || (self.text.chars().next().is_some_and(is_word)
                && !haystack[..pos].chars().next_back().is_some_and(is_word));
        let end_ok = !self.word_end
            || (self.text.chars().next_back().is_some_and(is_word)
                && !haystack[match_end..].chars().next().is_some_and(is_word));
        start_ok && end_ok
    }
}

#[cfg(test)]
mod tests {
    use super::SearchPattern;

    #[test]
    fn very_nomagic_prefix_keeps_boundary_atoms_literal() {
        let stored = SearchPattern::literal("\\<foo\\>");
        assert_eq!(stored, "\\V\\<foo\\>");
        let pat = SearchPattern::parse(&stored);
        assert_eq!(pat.text, "\\<foo\\>");
        assert_eq!(pat.find("foo \\<foo\\>", 0), Some(4));
        assert_eq!(SearchPattern::parse("\\Vfoo").find("xfoox", 0), Some(1));
    }

    #[test]
    fn ignoring_case_matches_any_case_in_both_directions() {
        let pat = SearchPattern::parse("FoO").ignoring_case(true);
        assert_eq!(pat.find("x foo FOO", 0), Some(2));
        assert_eq!(pat.find("x foo FOO", 3), Some(6));
        assert_eq!(pat.rfind("x foo FOO", 9), Some(6));
        assert_eq!(pat.rfind("x foo FOO", 8), Some(2));
        assert_eq!(pat.find("x fo", 0), None);
        // Without the option the same pattern only matches itself.
        assert_eq!(SearchPattern::parse("FoO").find("x foo FOO", 0), None);
    }

    #[test]
    fn ignoring_case_keeps_word_boundaries() {
        let pat = SearchPattern::parse("\\<foo\\>").ignoring_case(true);
        assert_eq!(pat.find("Foobar xFOO Foo", 0), Some(12));
        assert_eq!(pat.rfind("FOO Foobar", 10), Some(0));
    }

    #[test]
    fn ignoring_case_measures_the_match_in_the_text() {
        // `É` and `é` are two bytes each, `E` is one; the match is as long
        // as what it found, not as the pattern.
        let pat = SearchPattern::parse("é").ignoring_case(true);
        assert_eq!(pat.find("aÉb", 0), Some(1));
        assert_eq!(pat.match_end("aÉb", 1), 3);
        // The Kelvin sign is three bytes and lowercases to `k`.
        let pat = SearchPattern::parse("k").ignoring_case(true);
        assert_eq!(pat.find("\u{212A}k", 0), Some(0));
        assert_eq!(pat.match_end("\u{212A}k", 0), 3);
        assert_eq!(pat.rfind("\u{212A}k", 4), Some(3));
    }

    #[test]
    fn uppercase_is_looked_for_in_the_text_not_the_atoms() {
        assert!(SearchPattern::parse("\\<Foo\\>").has_uppercase());
        assert!(!SearchPattern::parse("\\Vfoo").has_uppercase());
        assert!(!SearchPattern::parse("foo1_").has_uppercase());
    }

    #[test]
    fn plain_pattern_matches_inside_words() {
        let pat = SearchPattern::parse("abc");
        assert_eq!(pat.find("xabcdef", 0), Some(1));
        assert_eq!(pat.rfind("xabcdef", 7), Some(1));
    }

    #[test]
    fn parse_strips_boundary_atoms() {
        let pat = SearchPattern::parse("\\<abc\\>");
        assert_eq!(pat.text, "abc");
        assert!(pat.word_start && pat.word_end);
        assert_eq!(SearchPattern::whole_word("abc"), "\\<abc\\>");
        assert!(SearchPattern::parse("\\<\\>").is_empty());
    }

    #[test]
    fn whole_word_skips_embedded_and_keeps_searching() {
        let pat = SearchPattern::parse("\\<abc\\>");
        assert_eq!(pat.find("abcdef abc_x abc", 0), Some(13));
        assert_eq!(pat.find("abcdef abc_x abc", 14), None);
        assert_eq!(pat.rfind("abc xabc abcx", 13), Some(0));
        assert_eq!(pat.rfind("xabc abcx", 9), None);
    }

    #[test]
    fn one_sided_atoms_check_one_side() {
        assert_eq!(SearchPattern::parse("\\<abc").find("xabc abcd", 0), Some(5));
        assert_eq!(SearchPattern::parse("abc\\>").find("abcd xabc", 0), Some(6));
    }

    #[test]
    fn boundary_needs_a_keyword_char_on_the_inside() {
        // `\<` never matches when the pattern itself starts with punctuation.
        assert_eq!(SearchPattern::parse("\\<-x").find("a -x", 0), None);
    }

    #[test]
    fn overlapping_occurrences_are_retried_both_directions() {
        let pat = SearchPattern::parse("\\<aa\\>");
        assert_eq!(pat.find("aaa aa", 0), Some(4));
        assert_eq!(pat.rfind("aa aaa", 6), Some(0));
    }

    #[test]
    fn multibyte_neighbors_are_word_chars() {
        let pat = SearchPattern::parse("\\<abc\\>");
        // `é` is two bytes, so the standalone word starts at byte 12.
        assert_eq!(pat.find("éabc abcé abc", 0), Some(12));
        assert_eq!(pat.rfind("abc éabc", 9), Some(0));
    }
}
