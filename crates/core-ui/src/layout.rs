//! Zero-allocation responsive layout solver for `core-ui`.
//!
//! Solves horizontal (`row`) and vertical (`col`) flex-box-style constraints into
//! [`UiRect`] slices using either caller-provided stack buffers or a per-frame
//! [`core_arena::Bump`] arena.

use core_arena::Bump;

use crate::theme::UiRect;

/// Sizing rule for a single child along the main axis of a row or column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SizeConstraint {
    /// Exact size in logical pixels.
    Fixed(f32),
    /// Proportional share of remaining space (`weight`).
    Flex(u16),
    /// Proportional share clamped between `min` and `max` logical pixels.
    MinMax { min: f32, max: f32, weight: u16 },
}

impl SizeConstraint {
    /// Convenience constructor for a clamped flex item.
    #[must_use]
    pub const fn minmax(min: f32, max: f32, weight: u16) -> Self {
        Self::MinMax { min, max, weight }
    }
}

/// Returns `rect` shrunk inward by `(left, top, right, bottom)` logical pixels.
#[must_use]
pub fn inset_rect(rect: UiRect, left: f32, top: f32, right: f32, bottom: f32) -> UiRect {
    UiRect::new(
        rect.x + left,
        rect.y + top,
        (rect.w - left - right).max(0.0),
        (rect.h - top - bottom).max(0.0),
    )
}

/// Solves `items` horizontally inside `bounds` with `gap` between adjacent items.
///
/// Writes `n = items.len().min(out.len())` rectangles into `out` and returns `n`.
pub fn solve_row(bounds: UiRect, gap: f32, items: &[SizeConstraint], out: &mut [UiRect]) -> usize {
    solve_axis(bounds, gap, items, out, true)
}

/// Solves `items` vertically inside `bounds` with `gap` between adjacent items.
///
/// Writes `n = items.len().min(out.len())` rectangles into `out` and returns `n`.
pub fn solve_col(bounds: UiRect, gap: f32, items: &[SizeConstraint], out: &mut [UiRect]) -> usize {
    solve_axis(bounds, gap, items, out, false)
}

/// Solves `items` horizontally inside `bounds`, allocating the result slice in `arena`.
#[must_use]
pub fn solve_row_arena<'a>(
    arena: &'a Bump,
    bounds: UiRect,
    gap: f32,
    items: &[SizeConstraint],
) -> &'a mut [UiRect] {
    let out = arena.alloc_slice_fill_copy(items.len(), UiRect::new(0.0, 0.0, 0.0, 0.0));
    solve_axis(bounds, gap, items, out, true);
    out
}

/// Solves `items` vertically inside `bounds`, allocating the result slice in `arena`.
#[must_use]
pub fn solve_col_arena<'a>(
    arena: &'a Bump,
    bounds: UiRect,
    gap: f32,
    items: &[SizeConstraint],
) -> &'a mut [UiRect] {
    let out = arena.alloc_slice_fill_copy(items.len(), UiRect::new(0.0, 0.0, 0.0, 0.0));
    solve_axis(bounds, gap, items, out, false);
    out
}

fn solve_axis(
    bounds: UiRect,
    gap: f32,
    items: &[SizeConstraint],
    out: &mut [UiRect],
    horizontal: bool,
) -> usize {
    let n = items.len().min(out.len());
    if n == 0 {
        return 0;
    }

    let gap = gap.max(0.0);
    let total_gap = gap * (n.saturating_sub(1) as f32);
    let main_total = if horizontal { bounds.w } else { bounds.h };
    let available = (main_total - total_gap).max(0.0);

    // First pass: assign fixed sizes and initialize flexible items as unresolved.
    // We encode resolved sizes in `out[i].w` (or `.h` for vertical) temporarily,
    // and use `out[i].x` as a resolved flag (`0.0` = unresolved, `1.0` = resolved).
    let mut used_fixed = 0.0f32;
    for i in 0..n {
        match items[i] {
            SizeConstraint::Fixed(px) => {
                let sz = px.max(0.0);
                out[i] = UiRect::new(1.0, 0.0, sz, sz);
                used_fixed += sz;
            }
            SizeConstraint::Flex(_) | SizeConstraint::MinMax { .. } => {
                out[i] = UiRect::new(0.0, 0.0, 0.0, 0.0);
            }
        }
    }

    let mut remaining = (available - used_fixed).max(0.0);

    // Iterative redistribution: if any `MinMax` item hits its `min` or `max` bound,
    // freeze it and redistribute the remaining space among the still-open flex items.
    for _ in 0..n {
        let mut total_weight = 0u32;
        for i in 0..n {
            if out[i].x == 0.0 {
                let w = match items[i] {
                    SizeConstraint::Flex(w) | SizeConstraint::MinMax { weight: w, .. } => {
                        u32::from(w.max(1))
                    }
                    SizeConstraint::Fixed(_) => 0,
                };
                total_weight += w;
            }
        }
        if total_weight == 0 {
            break;
        }

        let unit = remaining / (total_weight as f32);
        let mut clamped_any = false;

        for i in 0..n {
            if out[i].x != 0.0 {
                continue;
            }
            if let SizeConstraint::MinMax { min, max, weight } = items[i] {
                let lo = min.max(0.0);
                let hi = max.max(lo);
                let raw = unit * f32::from(weight.max(1));
                if raw < lo {
                    out[i] = UiRect::new(1.0, 0.0, lo, lo);
                    remaining = (remaining - lo).max(0.0);
                    clamped_any = true;
                } else if raw > hi {
                    out[i] = UiRect::new(1.0, 0.0, hi, hi);
                    remaining = (remaining - hi).max(0.0);
                    clamped_any = true;
                }
            }
        }

        if !clamped_any {
            for i in 0..n {
                if out[i].x == 0.0 {
                    let w = match items[i] {
                        SizeConstraint::Flex(w) | SizeConstraint::MinMax { weight: w, .. } => {
                            f32::from(w.max(1))
                        }
                        SizeConstraint::Fixed(_) => 0.0,
                    };
                    let sz = unit * w;
                    out[i] = UiRect::new(1.0, 0.0, sz, sz);
                }
            }
            break;
        }
    }

    // Final pass: place rects sequentially along the main axis.
    let mut cursor = if horizontal { bounds.x } else { bounds.y };
    for rect in out.iter_mut().take(n) {
        let sz = if horizontal { rect.w } else { rect.h };
        *rect = if horizontal {
            UiRect::new(cursor, bounds.y, sz, bounds.h.max(0.0))
        } else {
            UiRect::new(bounds.x, cursor, bounds.w.max(0.0), sz)
        };
        cursor += sz + gap;
    }

    n
}

#[cfg(test)]
mod tests {
    use core_arena::CycleArena;

    use super::*;

    #[test]
    fn row_fixed_and_flex_adapts_across_resolutions() {
        let items = [
            SizeConstraint::Fixed(48.0),
            SizeConstraint::Flex(1),
            SizeConstraint::Fixed(80.0),
        ];

        for width in [800.0f32, 1280.0, 1920.0] {
            let mut out = [UiRect::new(0.0, 0.0, 0.0, 0.0); 3];
            let n = solve_row(UiRect::new(0.0, 0.0, width, 36.0), 4.0, &items, &mut out);
            assert_eq!(n, 3);
            assert!((out[0].w - 48.0).abs() < 0.01);
            assert!((out[2].w - 80.0).abs() < 0.01);
            let expected_mid = width - 48.0 - 80.0 - 8.0;
            assert!((out[1].w - expected_mid).abs() < 0.01);
            assert!((out[2].x + out[2].w - width).abs() < 0.01);
        }
    }

    #[test]
    fn minmax_redistributes_clamped_space() {
        let items = [
            SizeConstraint::minmax(50.0, 100.0, 1),
            SizeConstraint::Flex(1),
        ];
        let mut arena = CycleArena::new();
        arena.scope(|bump| {
            let out = solve_row_arena(bump, UiRect::new(0.0, 0.0, 500.0, 40.0), 0.0, &items);
            assert!((out[0].w - 100.0).abs() < 0.01);
            assert!((out[1].w - 400.0).abs() < 0.01);
        });
    }
}
