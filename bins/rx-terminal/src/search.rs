#![forbid(unsafe_code)]

use core_arena::InlineStr;
use vt100::Screen;

use super::selection::AbsPoint;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct SearchMatch {
    pub start_abs_row: usize,
    pub start_col: u16,
    pub end_abs_row: usize,
    pub end_col: u16,
}

impl SearchMatch {
    pub fn contains(&self, abs_row: usize, col: u16) -> bool {
        let pt = AbsPoint { row: abs_row, col };
        let start = AbsPoint {
            row: self.start_abs_row,
            col: self.start_col,
        };
        let end = AbsPoint {
            row: self.end_abs_row,
            col: self.end_col,
        };
        pt >= start && pt <= end
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct PromptMark {
    pub abs_row: usize,
    pub exit_code: Option<i32>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum MatchKind {
    None,
    Match,
    Active,
}

const MATCH_LIMIT: usize = 4096;

#[derive(Default)]
pub(super) struct SearchState {
    pub active: bool,
    pub query: InlineStr<128>,
    pub case_sensitive: bool,
    pub regex_mode: bool,
    pub matches: Vec<SearchMatch>,
    pub current: Option<usize>,
    haystack: String,
    positions: Vec<AbsPoint>,
}

impl SearchState {
    pub fn clear_results(&mut self) {
        self.matches.clear();
        self.current = None;
    }

    pub fn close(&mut self) {
        self.active = false;
        self.clear_results();
    }

    pub fn rebuild(&mut self, screen: &Screen) {
        self.matches.clear();
        self.current = None;
        let query = self.query.as_str();
        if query.is_empty() {
            return;
        }
        let needle: String = if self.case_sensitive {
            query.to_owned()
        } else {
            query.chars().flat_map(char::to_lowercase).collect()
        };
        if needle.is_empty() {
            return;
        }

        let total = screen.total_rows();
        let mut start_row = 0;
        while start_row < total && self.matches.len() < MATCH_LIMIT {
            let mut end_row = start_row;
            while end_row + 1 < total && screen.row_wrapped_abs(end_row) {
                end_row += 1;
            }
            self.haystack.clear();
            self.positions.clear();

            for r in start_row..=end_row {
                let row_len = screen.row_len_abs(r);
                let limit = if r == end_row {
                    let mut last = 0;
                    for c in 0..row_len {
                        if let Some(cell) = screen.cell_abs(r, c as u16) {
                            if cell.has_contents() || cell.is_wide_continuation() {
                                last = c + 1;
                            }
                        }
                    }
                    last
                } else if r < end_row
                    && row_len > 0
                    && screen
                        .cell_abs(r, (row_len - 1) as u16)
                        .is_some_and(|c| !c.has_contents() && !c.is_wide_continuation())
                    && screen.cell_abs(r + 1, 0).is_some_and(vt100::Cell::is_wide)
                {
                    row_len - 1
                } else {
                    row_len
                };

                for c in 0..limit {
                    let col = c as u16;
                    let Some(cell) = screen.cell_abs(r, col) else {
                        continue;
                    };
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    let pt = AbsPoint { row: r, col };
                    if !cell.has_contents() {
                        self.haystack.push(' ');
                        self.positions.push(pt);
                    } else if self.case_sensitive {
                        let text = cell.contents();
                        self.haystack.push_str(text);
                        for _ in 0..text.len() {
                            self.positions.push(pt);
                        }
                    } else {
                        for ch in cell.contents().chars().flat_map(char::to_lowercase) {
                            let before = self.haystack.len();
                            self.haystack.push(ch);
                            for _ in before..self.haystack.len() {
                                self.positions.push(pt);
                            }
                        }
                    }
                }
            }

            let mut offset = 0;
            while offset < self.haystack.len() && self.matches.len() < MATCH_LIMIT {
                let (found, mlen) = if self.regex_mode {
                    let Some((s, e)) = find_regex_lite(&self.haystack[offset..], &needle) else {
                        break;
                    };
                    (s, e - s)
                } else {
                    let Some(s) = self.haystack[offset..].find(&needle) else {
                        break;
                    };
                    (s, needle.len())
                };
                let match_start = offset + found;
                let match_end = match_start + mlen.max(1);
                if let (Some(&sp), Some(&ep_raw)) = (
                    self.positions.get(match_start),
                    self.positions.get(match_end.saturating_sub(1)),
                ) {
                    let mut end_col = ep_raw.col;
                    if screen
                        .cell_abs(ep_raw.row, ep_raw.col)
                        .is_some_and(vt100::Cell::is_wide)
                        && usize::from(ep_raw.col + 1) < screen.row_len_abs(ep_raw.row)
                    {
                        end_col += 1;
                    }
                    self.matches.push(SearchMatch {
                        start_abs_row: sp.row,
                        start_col: sp.col,
                        end_abs_row: ep_raw.row,
                        end_col,
                    });
                }
                offset = match_end.max(match_start + 1);
            }

            start_row = end_row + 1;
        }

        if !self.matches.is_empty() {
            self.current = Some(self.matches.len() - 1);
        }
    }

    pub fn step_older(&mut self) -> Option<SearchMatch> {
        let len = self.matches.len();
        if len == 0 {
            self.current = None;
            return None;
        }
        let next = match self.current {
            Some(0) | None => len - 1,
            Some(i) => i - 1,
        };
        self.current = Some(next);
        self.matches.get(next).copied()
    }

    pub fn step_newer(&mut self) -> Option<SearchMatch> {
        let len = self.matches.len();
        if len == 0 {
            self.current = None;
            return None;
        }
        let next = match self.current {
            Some(i) if i + 1 < len => i + 1,
            _ => 0,
        };
        self.current = Some(next);
        self.matches.get(next).copied()
    }

    pub fn current_match(&self) -> Option<SearchMatch> {
        self.current.and_then(|i| self.matches.get(i).copied())
    }

    pub fn visible_slice(&self, top_abs_row: usize, bottom_abs_row: usize) -> &[SearchMatch] {
        if !self.active || self.matches.is_empty() {
            return &[];
        }
        let lo = self
            .matches
            .partition_point(|m| m.end_abs_row < top_abs_row);
        let hi = self
            .matches
            .partition_point(|m| m.start_abs_row <= bottom_abs_row);
        if lo <= hi {
            &self.matches[lo..hi]
        } else {
            &[]
        }
    }

    pub fn cell_match(&self, visible: &[SearchMatch], abs_row: usize, col: u16) -> MatchKind {
        if !self.active || visible.is_empty() {
            return MatchKind::None;
        }
        if let Some(active) = self.current_match() {
            if active.contains(abs_row, col) {
                return MatchKind::Active;
            }
        }
        for m in visible {
            if m.contains(abs_row, col) {
                return MatchKind::Match;
            }
        }
        MatchKind::None
    }
}

/// Safe zero-dependency regex-lite matcher supporting `.`, `*`, `+`, `?`, `^`, `$`, `|`, and `\`.
fn find_regex_lite(haystack: &str, pattern: &str) -> Option<(usize, usize)> {
    if pattern.is_empty() {
        return None;
    }
    for branch in pattern.split('|') {
        if branch.is_empty() {
            continue;
        }
        let anchored_start = branch.starts_with('^');
        let core = branch.strip_prefix('^').unwrap_or(branch);
        let anchored_end = core.ends_with('$');
        let pat_chars: Vec<char> = core.strip_suffix('$').unwrap_or(core).chars().collect();
        if pat_chars.is_empty() {
            continue;
        }
        if anchored_start {
            if let Some(end) = match_here(haystack, &pat_chars, anchored_end) {
                return Some((0, end));
            }
        } else {
            for (idx, _) in haystack.char_indices() {
                if let Some(len) = match_here(&haystack[idx..], &pat_chars, anchored_end) {
                    if len > 0 {
                        return Some((idx, idx + len));
                    }
                }
            }
        }
    }
    None
}

fn match_here(text: &str, pat: &[char], anchored_end: bool) -> Option<usize> {
    if pat.is_empty() {
        return if !anchored_end || text.is_empty() {
            Some(0)
        } else {
            None
        };
    }
    let (atom, escaped, rest_idx) = if pat[0] == '\\' && pat.len() > 1 {
        (pat[1], true, 2)
    } else {
        (pat[0], false, 1)
    };
    let quant = pat
        .get(rest_idx)
        .copied()
        .filter(|c| matches!(c, '*' | '+' | '?'));
    let next_pat = &pat[rest_idx + usize::from(quant.is_some())..];

    let matches_atom = |ch: char| -> bool {
        if !escaped && atom == '.' {
            true
        } else {
            ch == atom
        }
    };

    match quant {
        Some('*') => {
            let mut count = 0usize;
            for ch in text.chars() {
                if matches_atom(ch) {
                    count += ch.len_utf8();
                } else {
                    break;
                }
            }
            loop {
                if let Some(tail) = match_here(&text[count..], next_pat, anchored_end) {
                    return Some(count + tail);
                }
                if count == 0 {
                    return None;
                }
                count = text[..count]
                    .char_indices()
                    .next_back()
                    .map(|(i, _)| i)
                    .unwrap_or(0);
            }
        }
        Some('+') => {
            let first = text.chars().next()?;
            if !matches_atom(first) {
                return None;
            }
            let first_len = first.len_utf8();
            let mut count = first_len;
            for ch in text[first_len..].chars() {
                if matches_atom(ch) {
                    count += ch.len_utf8();
                } else {
                    break;
                }
            }
            loop {
                if let Some(tail) = match_here(&text[count..], next_pat, anchored_end) {
                    return Some(count + tail);
                }
                if count <= first_len {
                    return None;
                }
                count = text[..count]
                    .char_indices()
                    .next_back()
                    .map(|(i, _)| i)
                    .unwrap_or(first_len);
            }
        }
        Some('?') => {
            if let Some(first) = text.chars().next() {
                if matches_atom(first) {
                    if let Some(tail) =
                        match_here(&text[first.len_utf8()..], next_pat, anchored_end)
                    {
                        return Some(first.len_utf8() + tail);
                    }
                }
            }
            match_here(text, next_pat, anchored_end)
        }
        _ => {
            let first = text.chars().next()?;
            if matches_atom(first) {
                match_here(&text[first.len_utf8()..], next_pat, anchored_end)
                    .map(|tail| first.len_utf8() + tail)
            } else {
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::num::NonZeroU16;

    fn nz(v: u16) -> NonZeroU16 {
        NonZeroU16::new(v).unwrap()
    }

    #[test]
    fn finds_scrollback_and_wrapped_matches_and_steps_cleanly() {
        let mut parser = vt100::Parser::new(nz(4), nz(10), 50);
        parser.process(b"First Alpha\r\n");
        for _ in 0..8 {
            parser.process(b"filler\r\n");
        }
        parser.process(b"prefix_alpha_wrapped");

        let mut search = SearchState {
            active: true,
            query: InlineStr::from_str_truncate("ALPHA"),
            ..SearchState::default()
        };
        search.rebuild(parser.screen());
        assert_eq!(search.matches.len(), 2);
        assert_eq!(search.current, Some(1));
        assert!(search.current_match().unwrap().start_abs_row >= 8);

        let older = search.step_older().unwrap();
        assert_eq!(older.start_abs_row, 0);
        let newer = search.step_newer().unwrap();
        assert!(newer.start_abs_row >= 8);

        search.case_sensitive = true;
        search.rebuild(parser.screen());
        assert!(search.matches.is_empty());

        search.query = InlineStr::from_str_truncate("Alpha");
        search.rebuild(parser.screen());
        assert_eq!(search.matches.len(), 1);
        assert_eq!(search.matches[0].start_abs_row, 0);
    }
}
