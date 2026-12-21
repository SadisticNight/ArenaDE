#![forbid(unsafe_code)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(not(verus_keep_ghost))]
macro_rules! verus {
    () => {};
    ($(#[$meta:meta])* pub open spec fn $name:ident ($($args:tt)*) $($rest:tt)*) => {
        verus!(@drop_until_body $($rest)*);
    };
    ($(#[$meta:meta])* open spec fn $name:ident ($($args:tt)*) $($rest:tt)*) => {
        verus!(@drop_until_body $($rest)*);
    };
    ($(#[$meta:meta])* spec fn $name:ident ($($args:tt)*) $($rest:tt)*) => {
        verus!(@drop_until_body $($rest)*);
    };
    ($(#[$meta:meta])* pub proof fn $name:ident ($($args:tt)*) $($rest:tt)*) => {
        verus!(@drop_until_body $($rest)*);
    };
    ($(#[$meta:meta])* proof fn $name:ident ($($args:tt)*) $($rest:tt)*) => {
        verus!(@drop_until_body $($rest)*);
    };
    ($(#[$meta:meta])* pub fn $name:ident ($($args:tt)*) -> ($ret_name:ident : $ret_ty:ty) $($rest:tt)*) => {
        verus!(@emit_fn [$(#[$meta])* pub fn $name ($($args)*) -> $ret_ty] $($rest)*);
    };
    (@drop_until_body { $($body:tt)* } $($rest:tt)*) => {
        verus!($($rest)*);
    };
    (@drop_until_body $tok:tt $($rest:tt)*) => {
        verus!(@drop_until_body $($rest)*);
    };
    (@emit_fn [$($sig:tt)*] { $($body:tt)* } $($rest:tt)*) => {
        $($sig)* { $($body)* }
        verus!($($rest)*);
    };
    (@emit_fn [$($sig:tt)*] $tok:tt $($rest:tt)*) => {
        verus!(@emit_fn [$($sig)*] $($rest)*);
    };
}

verus! {

pub open spec fn spec_point_le(a_row: int, a_col: int, b_row: int, b_col: int) -> bool {
    a_row < b_row || (a_row == b_row && a_col <= b_col)
}

pub open spec fn spec_sat_add_u8(val: nat, steps: nat) -> nat
    decreases steps,
{
    if steps == 0 {
        val
    } else {
        let prev = spec_sat_add_u8(val, (steps - 1) as nat);
        if prev < 255 {
            prev + 1
        } else {
            255
        }
    }
}

proof fn lemma_sat_add_u8_bounded(val: nat, steps: nat)
    requires
        val <= 255,
    ensures
        spec_sat_add_u8(val, steps) <= 255,
    decreases steps,
{
    if steps > 0 {
        lemma_sat_add_u8_bounded(val, (steps - 1) as nat);
    }
}

} // verus!

verus! {

/// Computes the next or previous pane index with wrap-around, free of overflow/underflow.
pub fn cycle_index(idx: usize, len: usize, forward: bool) -> (res: usize)
    requires
        len > 0,
        idx < len,
    ensures
        res < len,
        forward && idx + 1 < len ==> res == idx + 1,
        forward && idx + 1 == len ==> res == 0,
        !forward && idx > 0 ==> res == idx - 1,
        !forward && idx == 0 ==> res == len - 1,
{
    if forward {
        if idx + 1 < len {
            idx + 1
        } else {
            0
        }
    } else if idx > 0 {
        idx - 1
    } else {
        len - 1
    }
}

/// Sets the right-branch bit in a divider path when `path_len < 32`.
pub fn split_child_path_bits(path_bits: u32, path_len: u8) -> (res: u32)
    ensures
        path_len < 32 ==> res == (path_bits | (1u32 << path_len)),
        path_len >= 32 ==> res == path_bits,
{
    if path_len < 32 {
        path_bits | (1u32 << path_len)
    } else {
        path_bits
    }
}

/// Increments a tree path length with saturation at `u8::MAX`.
pub fn next_path_len(path_len: u8) -> (res: u8)
    ensures
        path_len < u8::MAX ==> res == path_len + 1,
        path_len == u8::MAX ==> res == u8::MAX,
        res >= path_len,
{
    path_len.saturating_add(1)
}

/// Checks whether a divider path branches to the second child at `depth` without shift overflow.
pub fn path_branch_is_second(path_bits: u32, depth: u8) -> (is_second: bool)
    ensures
        depth >= 32 ==> !is_second,
        depth < 32 ==> is_second == (((path_bits >> depth) & 1u32) != 0),
{
    depth < 32 && ((path_bits >> depth) & 1u32) != 0
}

} // verus!

verus! {

/// Checks whether `(row, col)` lies within the inclusive linear range `[start, end]`.
pub fn point_in_linear_range(
    row: usize,
    col: u16,
    start_row: usize,
    start_col: u16,
    end_row: usize,
    end_col: u16,
) -> (res: bool)
    ensures
        res == (spec_point_le(start_row as int, start_col as int, row as int, col as int)
            && spec_point_le(row as int, col as int, end_row as int, end_col as int)),
{
    let ge_start = row > start_row || (row == start_row && col >= start_col);
    let le_end = row < end_row || (row == end_row && col <= end_col);
    ge_start && le_end
}

/// Checks whether `(row, col)` lies within the inclusive rectangular block `[start, end]`.
pub fn point_in_block_range(
    row: usize,
    col: u16,
    start_row: usize,
    start_col: u16,
    end_row: usize,
    end_col: u16,
) -> (res: bool)
    ensures
        res == (start_row <= row && row <= end_row && start_col <= col && col <= end_col),
{
    row >= start_row && row <= end_row && col >= start_col && col <= end_col
}

/// Computes the ordered bounding rectangle of two ordered `(row, col)` spans.
pub fn block_bounds_ordered(
    a_start: (usize, u16),
    a_end: (usize, u16),
    b_start: (usize, u16),
    b_end: (usize, u16),
) -> (res: ((usize, u16), (usize, u16)))
    requires
        a_start.0 <= a_end.0,
        a_start.1 <= a_end.1,
        b_start.0 <= b_end.0,
        b_start.1 <= b_end.1,
    ensures
        res.0.0 <= res.1.0,
        res.0.1 <= res.1.1,
        res.0.0 <= a_start.0 && res.0.0 <= b_start.0,
        res.1.0 >= a_end.0 && res.1.0 >= b_end.0,
        res.0.1 <= a_start.1 && res.0.1 <= b_start.1,
        res.1.1 >= a_end.1 && res.1.1 >= b_end.1,
{
    let min_row = if a_start.0 < b_start.0 { a_start.0 } else { b_start.0 };
    let min_col = if a_start.1 < b_start.1 { a_start.1 } else { b_start.1 };
    let max_row = if a_end.0 > b_end.0 { a_end.0 } else { b_end.0 };
    let max_col = if a_end.1 > b_end.1 { a_end.1 } else { b_end.1 };
    ((min_row, min_col), (max_row, max_col))
}

} // verus!

verus! {

/// Clamps `row` into `[0, total_rows - 1]` when `total_rows > 0`.
pub fn clamp_row_index(row: usize, total_rows: usize) -> (res: usize)
    requires
        total_rows > 0,
    ensures
        res < total_rows,
        res <= row,
        row < total_rows ==> res == row,
        row >= total_rows ==> res == total_rows - 1,
{
    if row < total_rows {
        row
    } else {
        total_rows - 1
    }
}

/// Returns the last valid column index (`cols - 1`) or `0` when `cols == 0`.
pub fn last_col_index(cols: u16) -> (res: u16)
    ensures
        cols == 0 ==> res == 0,
        cols > 0 ==> (res == cols - 1 && res < cols),
{
    cols.saturating_sub(1)
}

/// Advances `col` by 1 or 2 cells (for wide glyphs) within `cols` without `u16` overflow.
pub fn step_next_col(col: u16, is_wide: bool, cols: u16) -> (res: Option<u16>)
    ensures
        res is Some ==> (res->0 < cols
            && res->0 as int == col as int + (if is_wide { 2int } else { 1int })),
        res is None ==> col as int + (if is_wide { 2int } else { 1int }) >= cols as int,
{
    let width: u16 = if is_wide { 2 } else { 1 };
    if cols > width && col < cols - width {
        Some(col + width)
    } else {
        None
    }
}

/// Extends `col` by 1 onto the trailing half of a wide glyph when within `cols`.
pub fn normalize_wide_end_col(col: u16, is_wide: bool, cols: u16) -> (res: u16)
    ensures
        (is_wide && (col as int) + 1 < cols as int) ==> res as int == col as int + 1,
        !(is_wide && (col as int) + 1 < cols as int) ==> res == col,
        res >= col,
{
    if is_wide && cols > 1 && col < cols - 1 {
        col + 1
    } else {
        col
    }
}

} // verus!

verus! {

/// Steps the active search match index forward or backward with wrap-around and overflow safety.
pub fn step_search_index(current: Option<usize>, len: usize, older: bool) -> (res: Option<usize>)
    ensures
        len == 0 ==> res is None,
        len > 0 ==> (res is Some && res->0 < len),
        (len > 0 && older && (current is None || current == Some(0usize))) ==> res == Some((len - 1) as usize),
        (len > 0 && older && current is Some && current->0 > 0 && current->0 < len) ==> res == Some((current->0 - 1) as usize),
        (len > 0 && !older && current is Some && current->0 + 1 < len) ==> res == Some((current->0 + 1) as usize),
        (len > 0 && !older && (current is None || (current is Some && current->0 + 1 >= len))) ==> res == Some(0usize),
{
    if len == 0 {
        return None;
    }
    let next = if older {
        match current {
            Some(i) if i > 0 && i < len => i - 1,
            _ => len - 1,
        }
    } else {
        match current {
            Some(i) if i < len - 1 => i + 1,
            _ => 0,
        }
    };
    Some(next)
}

} // verus!

#[cfg(all(test, not(verus_keep_ghost)))]
mod tests {
    use super::*;

    #[test]
    fn cycle_and_path_helpers_handle_boundaries() {
        assert_eq!(cycle_index(0, 1, true), 0);
        assert_eq!(cycle_index(0, 1, false), 0);
        assert_eq!(cycle_index(2, 3, true), 0);
        assert_eq!(cycle_index(0, 3, false), 2);
        assert_eq!(cycle_index(usize::MAX - 1, usize::MAX, true), 0);

        assert_eq!(split_child_path_bits(0, 31), 1u32 << 31);
        assert_eq!(split_child_path_bits(5, 32), 5);
        assert_eq!(next_path_len(254), 255);
        assert_eq!(next_path_len(255), 255);
        assert!(path_branch_is_second(1u32 << 31, 31));
        assert!(!path_branch_is_second(u32::MAX, 32));
    }

    #[test]
    fn selection_and_search_helpers_avoid_overflow() {
        assert!(point_in_linear_range(1, 0, 0, 5, 2, 0));
        assert!(!point_in_linear_range(0, 4, 0, 5, 2, 0));
        assert!(point_in_block_range(1, 3, 1, 2, 2, 4));
        assert!(!point_in_block_range(1, 1, 1, 2, 2, 4));
        assert_eq!(
            block_bounds_ordered((2, 3), (4, 5), (1, 4), (3, 6)),
            ((1, 3), (4, 6))
        );

        assert_eq!(clamp_row_index(10, 5), 4);
        assert_eq!(clamp_row_index(2, 5), 2);
        assert_eq!(last_col_index(0), 0);
        assert_eq!(last_col_index(80), 79);

        assert_eq!(step_next_col(u16::MAX, false, u16::MAX), None);
        assert_eq!(step_next_col(u16::MAX, true, u16::MAX), None);
        assert_eq!(step_next_col(8, true, 12), Some(10));
        assert_eq!(step_next_col(10, true, 12), None);

        assert_eq!(normalize_wide_end_col(u16::MAX, true, u16::MAX), u16::MAX);
        assert_eq!(normalize_wide_end_col(5, true, 8), 6);
        assert_eq!(normalize_wide_end_col(7, true, 8), 7);

        assert_eq!(step_search_index(None, 0, true), None);
        assert_eq!(step_search_index(Some(0), 3, true), Some(2));
        assert_eq!(step_search_index(Some(2), 3, false), Some(0));
        assert_eq!(step_search_index(Some(usize::MAX), usize::MAX, false), Some(0));
    }
}
