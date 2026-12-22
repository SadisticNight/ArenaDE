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

pub open spec fn spec_clamped_step(idx: nat, len: nat, steps: nat) -> nat
    decreases steps,
{
    if len == 0 {
        0
    } else if steps == 0 {
        if idx < len { idx } else { (len - 1) as nat }
    } else {
        let prev = spec_clamped_step(idx, len, (steps - 1) as nat);
        if prev + 1 < len {
            prev + 1
        } else {
            (len - 1) as nat
        }
    }
}

proof fn lemma_clamped_step_bounded(idx: nat, len: nat, steps: nat)
    requires
        len > 0,
    ensures
        spec_clamped_step(idx, len, steps) < len,
    decreases steps,
{
    if steps > 0 {
        lemma_clamped_step_bounded(idx, len, (steps - 1) as nat);
    }
}

} // verus!

verus! {

/// Normalizes XDG ScreenCast `types` bitmask to Monitor (1), Window (2), or both (3).
pub fn normalize_source_types(raw_types: u32) -> (res: u32)
    ensures
        res >= 1 && res <= 3,
        (raw_types % 4u32) != 0 ==> res == (raw_types % 4u32),
        (raw_types % 4u32) == 0 ==> res == 3u32,
{
    let masked = raw_types % 4u32;
    if masked == 0 {
        3
    } else {
        masked
    }
}

/// Normalizes XDG ScreenCast `cursor_mode` to Hidden (1) or Embedded (2).
pub fn normalize_cursor_mode(raw_cursor: u32) -> (res: u32)
    ensures
        res == 1 || res == 2,
        raw_cursor == 1 ==> res == 1,
        raw_cursor != 1 ==> res == 2,
{
    if raw_cursor == 1 {
        1
    } else {
        2
    }
}

/// Clamps an unsigned dimension into `[1, i32::MAX]` for D-Bus / PipeWire metadata.
pub fn clamp_dim_i32(dim: u32) -> (res: i32)
    ensures
        res >= 1,
        dim == 0 ==> res == 1,
        dim > 0 && dim <= i32::MAX as u32 ==> res == dim as i32,
        dim > i32::MAX as u32 ==> res == i32::MAX,
{
    if dim == 0 {
        1
    } else if dim <= i32::MAX as u32 {
        dim as i32
    } else {
        i32::MAX
    }
}

} // verus!

verus! {

/// Validates Wayland SHM capture geometry and returns `(row_bytes, total_bytes)` without overflow.
#[cfg_attr(verus_keep_ghost, verifier::nonlinear)]
pub fn checked_capture_layout(
    width: u32,
    height: u32,
    stride: u32,
    src_len: usize,
    max_bytes: usize,
) -> (res: Option<(usize, usize)>)
    ensures
        res is Some ==> (
            width > 0
                && height > 0
                && (res->0).0 == (width as usize) * 4
                && (res->0).1 == (res->0).0 * (height as usize)
                && (res->0).1 <= max_bytes
                && (stride as usize) >= (res->0).0
                && (stride as usize) * (height as usize) <= src_len
        ),
{
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return None;
    }
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w * 4;
    let total_bytes = row_bytes * h;
    if total_bytes > max_bytes {
        return None;
    }
    let s = stride as usize;
    if s < row_bytes {
        return None;
    }
    if s > src_len / h {
        return None;
    }
    Some((row_bytes, total_bytes))
}

/// Computes `(row_stride, copy_len)` for a PipeWire buffer without division-by-zero or overflow.
#[cfg_attr(verus_keep_ghost, verifier::nonlinear)]
pub fn checked_pipewire_copy_len(
    width: u32,
    height: u32,
    dst_len: usize,
    src_len: usize,
) -> (res: (usize, usize))
    ensures
        res.1 <= dst_len && res.1 <= src_len,
{
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return (0, 0);
    }
    let row_stride = (width as usize) * 4;
    let max_dst_rows = dst_len / row_stride;
    let max_src_rows = src_len / row_stride;
    let mut rows = height as usize;
    if max_dst_rows < rows {
        rows = max_dst_rows;
    }
    if max_src_rows < rows {
        rows = max_src_rows;
    }
    (row_stride, rows * row_stride)
}

/// Updates a list selection index with bounds clamped to `[0, len - 1]`.
pub fn clamp_selection_index(
    selected: usize,
    len: usize,
    move_up: bool,
    move_down: bool,
) -> (res: usize)
    requires
        len > 0,
    ensures
        res < len,
{
    let mut sel = if selected < len { selected } else { len - 1 };
    if move_up && sel > 0 {
        sel -= 1;
    }
    if move_down && sel + 1 < len {
        sel += 1;
    }
    sel
}

} // verus!
