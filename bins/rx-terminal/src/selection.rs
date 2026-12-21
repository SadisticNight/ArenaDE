#![forbid(unsafe_code)]

use vt100::Screen;

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct AbsPoint {
    pub row: usize,
    pub col: u16,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum SelectionMode {
    Normal,
    Word,
    Line,
    Block,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    pub mode: SelectionMode,
    anchor_start: AbsPoint,
    anchor_end: AbsPoint,
    active_start: AbsPoint,
    active_end: AbsPoint,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum CharClass {
    Blank,
    Word,
    Punct,
}

fn classify_cell(screen: &Screen, row: usize, col: u16) -> CharClass {
    let mut c = col;
    let Some(mut cell) = screen.cell_abs(row, c) else {
        return CharClass::Blank;
    };
    if cell.is_wide_continuation() && c > 0 {
        c -= 1;
        let Some(prev) = screen.cell_abs(row, c) else {
            return CharClass::Blank;
        };
        cell = prev;
    }
    if !cell.has_contents() {
        return CharClass::Blank;
    }
    let Some(ch) = cell.contents().chars().next() else {
        return CharClass::Blank;
    };
    if ch.is_whitespace() {
        CharClass::Blank
    } else if ch.is_alphanumeric()
        || matches!(ch, '_' | '-' | '.' | '/' | '~' | '@' | '+' | '%' | ':')
    {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

fn step_prev(screen: &Screen, pt: AbsPoint) -> Option<AbsPoint> {
    if pt.col > 0 {
        let mut col = pt.col - 1;
        if col > 0
            && screen
                .cell_abs(pt.row, col)
                .is_some_and(vt100::Cell::is_wide_continuation)
        {
            col -= 1;
        }
        return Some(AbsPoint { row: pt.row, col });
    }
    if pt.row > 0 && screen.row_wrapped_abs(pt.row - 1) {
        let prev_row = pt.row - 1;
        let cols = screen.row_len_abs(prev_row).max(1) as u16;
        let mut col = cols - 1;
        if col > 0
            && screen
                .cell_abs(prev_row, col)
                .is_some_and(vt100::Cell::is_wide_continuation)
        {
            col -= 1;
        }
        return Some(AbsPoint { row: prev_row, col });
    }
    None
}

fn step_next(screen: &Screen, pt: AbsPoint) -> Option<AbsPoint> {
    let cols = screen.row_len_abs(pt.row) as u16;
    if cols == 0 {
        return None;
    }
    let is_wide = screen
        .cell_abs(pt.row, pt.col)
        .is_some_and(vt100::Cell::is_wide);
    if let Some(next_col) = super::verified::step_next_col(pt.col, is_wide, cols) {
        return Some(AbsPoint {
            row: pt.row,
            col: next_col,
        });
    }
    if pt.row + 1 < screen.total_rows() && screen.row_wrapped_abs(pt.row) {
        return Some(AbsPoint {
            row: pt.row + 1,
            col: 0,
        });
    }
    None
}

fn normalize_wide_start(screen: &Screen, mut pt: AbsPoint) -> AbsPoint {
    if pt.col > 0
        && screen
            .cell_abs(pt.row, pt.col)
            .is_some_and(vt100::Cell::is_wide_continuation)
    {
        pt.col -= 1;
    }
    pt
}

fn normalize_wide_end(screen: &Screen, mut pt: AbsPoint) -> AbsPoint {
    let cols = screen.row_len_abs(pt.row) as u16;
    let is_wide = screen
        .cell_abs(pt.row, pt.col)
        .is_some_and(vt100::Cell::is_wide);
    pt.col = super::verified::normalize_wide_end_col(pt.col, is_wide, cols);
    pt
}

pub(super) fn word_bounds(screen: &Screen, point: AbsPoint) -> (AbsPoint, AbsPoint) {
    let start_pt = normalize_wide_start(screen, point);
    let class = classify_cell(screen, start_pt.row, start_pt.col);
    let mut start = start_pt;
    while let Some(prev) = step_prev(screen, start) {
        if classify_cell(screen, prev.row, prev.col) == class {
            start = prev;
        } else {
            break;
        }
    }
    let mut end = start_pt;
    while let Some(next) = step_next(screen, end) {
        if classify_cell(screen, next.row, next.col) == class {
            end = next;
        } else {
            break;
        }
    }
    end = normalize_wide_end(screen, end);
    (start, end)
}

pub(super) fn line_bounds(screen: &Screen, row: usize, cols: u16) -> (AbsPoint, AbsPoint) {
    let total = screen.total_rows();
    if total == 0 {
        return (AbsPoint { row: 0, col: 0 }, AbsPoint { row: 0, col: 0 });
    }
    let clamped_row = super::verified::clamp_row_index(row, total);
    let mut start_row = clamped_row;
    while start_row > 0 && screen.row_wrapped_abs(start_row - 1) {
        start_row -= 1;
    }
    let mut end_row = clamped_row;
    while end_row + 1 < total && screen.row_wrapped_abs(end_row) {
        end_row += 1;
    }
    let end_cols = (screen.row_len_abs(end_row) as u16).max(cols).max(1);
    (
        AbsPoint {
            row: start_row,
            col: 0,
        },
        AbsPoint {
            row: end_row,
            col: super::verified::last_col_index(end_cols),
        },
    )
}

impl Selection {
    pub fn normal(point: AbsPoint) -> Self {
        Self {
            mode: SelectionMode::Normal,
            anchor_start: point,
            anchor_end: point,
            active_start: point,
            active_end: point,
        }
    }

    pub fn block(point: AbsPoint) -> Self {
        Self {
            mode: SelectionMode::Block,
            anchor_start: point,
            anchor_end: point,
            active_start: point,
            active_end: point,
        }
    }

    pub fn word(screen: &Screen, point: AbsPoint) -> Self {
        let (start, end) = word_bounds(screen, point);
        Self {
            mode: SelectionMode::Word,
            anchor_start: start,
            anchor_end: end,
            active_start: start,
            active_end: end,
        }
    }

    pub fn line(screen: &Screen, point: AbsPoint, cols: u16) -> Self {
        let (start, end) = line_bounds(screen, point.row, cols);
        Self {
            mode: SelectionMode::Line,
            anchor_start: start,
            anchor_end: end,
            active_start: start,
            active_end: end,
        }
    }

    pub fn extend(&mut self, screen: &Screen, point: AbsPoint, cols: u16) -> bool {
        let (next_start, next_end) = match self.mode {
            SelectionMode::Normal | SelectionMode::Block => (point, point),
            SelectionMode::Word => word_bounds(screen, point),
            SelectionMode::Line => line_bounds(screen, point.row, cols),
        };
        let changed = self.active_start != next_start || self.active_end != next_end;
        self.active_start = next_start;
        self.active_end = next_end;
        changed
    }

    pub fn bounds(&self) -> (AbsPoint, AbsPoint) {
        if self.mode == SelectionMode::Block {
            let ((start_row, start_col), (end_row, end_col)) = super::verified::block_bounds_ordered(
                (self.anchor_start.row, self.anchor_start.col),
                (self.anchor_end.row, self.anchor_end.col),
                (self.active_start.row, self.active_start.col),
                (self.active_end.row, self.active_end.col),
            );
            (
                AbsPoint {
                    row: start_row,
                    col: start_col,
                },
                AbsPoint {
                    row: end_row,
                    col: end_col,
                },
            )
        } else {
            (
                self.anchor_start.min(self.active_start),
                self.anchor_end.max(self.active_end),
            )
        }
    }

    pub fn contains(&self, abs_row: usize, col: u16) -> bool {
        let (start, end) = self.bounds();
        if self.mode == SelectionMode::Block {
            super::verified::point_in_block_range(
                abs_row, col, start.row, start.col, end.row, end.col,
            )
        } else {
            super::verified::point_in_linear_range(
                abs_row, col, start.row, start.col, end.row, end.col,
            )
        }
    }

    pub fn extract_text(&self, screen: &Screen, cols: u16) -> String {
        let (start, end) = self.bounds();
        let total = screen.total_rows();
        if total == 0 || start.row >= total {
            return String::new();
        }
        let end_row = super::verified::clamp_row_index(end.row, total);
        let mut result = String::new();
        for row in start.row..=end_row {
            let (first, last) = if self.mode == SelectionMode::Block {
                (start.col, end.col)
            } else {
                let first = if row == start.row { start.col } else { 0 };
                let last = if row == end_row {
                    end.col
                } else {
                    super::verified::last_col_index(cols)
                };
                (first, last)
            };
            let line_start = result.len();
            for col in first..=last {
                if let Some(cell) = screen.cell_abs(row, col) {
                    if cell.is_wide_continuation() {
                        if self.mode == SelectionMode::Block && col == first {
                            result.push(' ');
                        }
                        continue;
                    }
                    if cell.has_contents() {
                        result.push_str(cell.contents());
                    } else {
                        result.push(' ');
                    }
                }
            }
            while result.len() > line_start && result.ends_with(' ') {
                result.pop();
            }
            if row < end_row && (self.mode == SelectionMode::Block || !screen.row_wrapped_abs(row))
            {
                result.push('\n');
            }
        }
        result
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
    fn word_line_and_block_selection_modes_extract_expected_text() {
        let mut parser = vt100::Parser::new(nz(5), nz(20), 20);
        parser.process(b"hello foo_bar-1 baz\r\n1234\r\nabcd\r\n");

        let mut word = Selection::word(parser.screen(), AbsPoint { row: 0, col: 8 });
        assert_eq!(word.extract_text(parser.screen(), 20), "foo_bar-1");
        word.extend(parser.screen(), AbsPoint { row: 0, col: 17 }, 20);
        assert_eq!(word.extract_text(parser.screen(), 20), "foo_bar-1 baz");

        let line = Selection::line(parser.screen(), AbsPoint { row: 0, col: 2 }, 20);
        assert_eq!(
            line.extract_text(parser.screen(), 20),
            "hello foo_bar-1 baz"
        );

        let mut block = Selection::block(AbsPoint { row: 1, col: 1 });
        block.extend(parser.screen(), AbsPoint { row: 2, col: 2 }, 20);
        assert!(block.contains(1, 1));
        assert!(block.contains(2, 2));
        assert!(!block.contains(1, 0));
        assert!(!block.contains(1, 3));
        assert_eq!(block.extract_text(parser.screen(), 20), "23\nbc");
    }

    #[test]
    fn wrapped_word_selection_crosses_soft_wrap_boundary() {
        let mut parser = vt100::Parser::new(nz(4), nz(10), 10);
        parser.process(b"url https://example.org/path");
        let sel = Selection::word(parser.screen(), AbsPoint { row: 1, col: 2 });
        assert_eq!(
            sel.extract_text(parser.screen(), 10),
            "https://example.org/path"
        );
    }
}
