#![forbid(unsafe_code)]

use core_ui::UiRect;

pub(super) const MAX_PANES_PER_TAB: usize = 16;
const DIVIDER_THICKNESS: f32 = 2.0;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum SplitAxis {
    Vertical,
    Horizontal,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum MoveDir {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(super) struct Divider {
    pub axis: SplitAxis,
    pub rect: UiRect,
    pub path_bits: u32,
    pub path_len: u8,
}

impl Default for Divider {
    fn default() -> Self {
        Self {
            axis: SplitAxis::Vertical,
            rect: UiRect::new(0.0, 0.0, 0.0, 0.0),
            path_bits: 0,
            path_len: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum LayoutNode {
    Leaf(u32),
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<LayoutNode>,
        second: Box<LayoutNode>,
    },
}

impl LayoutNode {
    #[cfg(test)]
    pub fn pane_count(&self) -> usize {
        match self {
            Self::Leaf(_) => 1,
            Self::Split { first, second, .. } => first.pane_count() + second.pane_count(),
        }
    }

    pub fn split_leaf(&mut self, target_id: u32, new_id: u32, axis: SplitAxis) -> bool {
        match self {
            Self::Leaf(id) if *id == target_id => {
                *self = Self::Split {
                    axis,
                    ratio: 0.5,
                    first: Box::new(Self::Leaf(target_id)),
                    second: Box::new(Self::Leaf(new_id)),
                };
                true
            }
            Self::Leaf(_) => false,
            Self::Split { first, second, .. } => {
                first.split_leaf(target_id, new_id, axis)
                    || second.split_leaf(target_id, new_id, axis)
            }
        }
    }

    pub fn reset_dividers(&mut self) {
        if let Self::Split {
            ratio,
            first,
            second,
            ..
        } = self
        {
            *ratio = 0.5;
            first.reset_dividers();
            second.reset_dividers();
        }
    }

    fn first_leaf(&self) -> u32 {
        match self {
            Self::Leaf(id) => *id,
            Self::Split { first, .. } => first.first_leaf(),
        }
    }

    pub fn remove_leaf(self, target_id: u32) -> (Option<Self>, Option<u32>) {
        match self {
            Self::Leaf(id) => {
                if id == target_id {
                    (None, None)
                } else {
                    (Some(Self::Leaf(id)), None)
                }
            }
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let (next_first, fallback_first) = first.remove_leaf(target_id);
                let Some(next_first) = next_first else {
                    let focus = second.first_leaf();
                    return (Some(*second), Some(focus));
                };
                if let Some(focus) = fallback_first {
                    return (
                        Some(Self::Split {
                            axis,
                            ratio,
                            first: Box::new(next_first),
                            second,
                        }),
                        Some(focus),
                    );
                }
                let (next_second, fallback_second) = second.remove_leaf(target_id);
                let Some(next_second) = next_second else {
                    let focus = next_first.first_leaf();
                    return (Some(next_first), Some(focus));
                };
                (
                    Some(Self::Split {
                        axis,
                        ratio,
                        first: Box::new(next_first),
                        second: Box::new(next_second),
                    }),
                    fallback_second,
                )
            }
        }
    }

    pub fn compute_layout(
        &self,
        area: UiRect,
        panes: &mut [(u32, UiRect); MAX_PANES_PER_TAB],
        pane_count: &mut usize,
        dividers: &mut [Divider; MAX_PANES_PER_TAB],
        divider_count: &mut usize,
    ) {
        *pane_count = 0;
        *divider_count = 0;
        self.collect_layout(area, 0, 0, panes, pane_count, dividers, divider_count);
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_layout(
        &self,
        area: UiRect,
        path_bits: u32,
        path_len: u8,
        panes: &mut [(u32, UiRect); MAX_PANES_PER_TAB],
        pane_count: &mut usize,
        dividers: &mut [Divider; MAX_PANES_PER_TAB],
        divider_count: &mut usize,
    ) {
        match self {
            Self::Leaf(id) => {
                if *pane_count < MAX_PANES_PER_TAB {
                    panes[*pane_count] = (*id, area);
                    *pane_count += 1;
                }
            }
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let r = ratio.clamp(0.15, 0.85);
                let (r1, div_rect, r2) = match axis {
                    SplitAxis::Vertical => {
                        let gap = DIVIDER_THICKNESS.min(area.w.max(0.0));
                        let avail = (area.w - gap).max(0.0);
                        let w1 = (avail * r).round();
                        let w2 = (avail - w1).max(0.0);
                        (
                            UiRect::new(area.x, area.y, w1, area.h),
                            UiRect::new(area.x + w1, area.y, gap, area.h),
                            UiRect::new(area.x + w1 + gap, area.y, w2, area.h),
                        )
                    }
                    SplitAxis::Horizontal => {
                        let gap = DIVIDER_THICKNESS.min(area.h.max(0.0));
                        let avail = (area.h - gap).max(0.0);
                        let h1 = (avail * r).round();
                        let h2 = (avail - h1).max(0.0);
                        (
                            UiRect::new(area.x, area.y, area.w, h1),
                            UiRect::new(area.x, area.y + h1, area.w, gap),
                            UiRect::new(area.x, area.y + h1 + gap, area.w, h2),
                        )
                    }
                };
                if *divider_count < MAX_PANES_PER_TAB {
                    dividers[*divider_count] = Divider {
                        axis: *axis,
                        rect: div_rect,
                        path_bits,
                        path_len,
                    };
                    *divider_count += 1;
                }
                let next_len = path_len.saturating_add(1);
                first.collect_layout(
                    r1,
                    path_bits,
                    next_len,
                    panes,
                    pane_count,
                    dividers,
                    divider_count,
                );
                let right_bit = if path_len < 32 { 1u32 << path_len } else { 0 };
                second.collect_layout(
                    r2,
                    path_bits | right_bit,
                    next_len,
                    panes,
                    pane_count,
                    dividers,
                    divider_count,
                );
            }
        }
    }

    pub fn set_ratio_at_path(&mut self, path_bits: u32, path_len: u8, ratio: f32) {
        let mut node = self;
        for depth in 0..path_len {
            let Self::Split { first, second, .. } = node else {
                return;
            };
            if (path_bits >> depth) & 1 == 0 {
                node = first;
            } else {
                node = second;
            }
        }
        if let Self::Split {
            ratio: target_ratio,
            ..
        } = node
        {
            *target_ratio = ratio.clamp(0.15, 0.85);
        }
    }

    pub fn resize_pane_dir(&mut self, target_id: u32, dir: MoveDir, step: f32) -> bool {
        let wanted_axis = match dir {
            MoveDir::Left | MoveDir::Right => SplitAxis::Vertical,
            MoveDir::Up | MoveDir::Down => SplitAxis::Horizontal,
        };
        let delta = match dir {
            MoveDir::Left | MoveDir::Up => -step,
            MoveDir::Right | MoveDir::Down => step,
        };
        self.resize_nearest_split(target_id, wanted_axis, delta)
    }

    fn contains_leaf(&self, target_id: u32) -> bool {
        match self {
            Self::Leaf(id) => *id == target_id,
            Self::Split { first, second, .. } => {
                first.contains_leaf(target_id) || second.contains_leaf(target_id)
            }
        }
    }

    fn resize_nearest_split(&mut self, target_id: u32, wanted_axis: SplitAxis, delta: f32) -> bool {
        let Self::Split {
            axis,
            ratio,
            first,
            second,
        } = self
        else {
            return false;
        };
        let in_first = first.contains_leaf(target_id);
        let in_second = !in_first && second.contains_leaf(target_id);
        if !in_first && !in_second {
            return false;
        }
        let child_handled = if in_first {
            first.resize_nearest_split(target_id, wanted_axis, delta)
        } else {
            second.resize_nearest_split(target_id, wanted_axis, delta)
        };
        if child_handled {
            return true;
        }
        if *axis == wanted_axis {
            *ratio = (*ratio + delta).clamp(0.15, 0.85);
            return true;
        }
        false
    }

    pub fn find_neighbor(panes: &[(u32, UiRect)], active_id: u32, dir: MoveDir) -> Option<u32> {
        let &(_, active) = panes.iter().find(|&&(id, _)| id == active_id)?;
        let acx = active.x + active.w * 0.5;
        let acy = active.y + active.h * 0.5;

        let mut best: Option<(f32, u32)> = None;
        for &(id, rect) in panes {
            if id == active_id {
                continue;
            }
            let cx = rect.x + rect.w * 0.5;
            let cy = rect.y + rect.h * 0.5;
            let valid = match dir {
                MoveDir::Left => {
                    cx < active.x
                        && ranges_overlap(active.y, active.y + active.h, rect.y, rect.y + rect.h)
                }
                MoveDir::Right => {
                    cx > active.x + active.w
                        && ranges_overlap(active.y, active.y + active.h, rect.y, rect.y + rect.h)
                }
                MoveDir::Up => {
                    cy < active.y
                        && ranges_overlap(active.x, active.x + active.w, rect.x, rect.x + rect.w)
                }
                MoveDir::Down => {
                    cy > active.y + active.h
                        && ranges_overlap(active.x, active.x + active.w, rect.x, rect.x + rect.w)
                }
            };
            if !valid {
                continue;
            }
            let dist = (cx - acx).hypot(cy - acy);
            if best.is_none_or(|(bdist, _)| dist < bdist) {
                best = Some((dist, id));
            }
        }
        best.map(|(_, id)| id)
    }

    pub fn cycle_pane(panes: &[(u32, UiRect)], active_id: u32, forward: bool) -> Option<u32> {
        if panes.len() <= 1 {
            return None;
        }
        let idx = panes.iter().position(|&(id, _)| id == active_id)?;
        let next = if forward {
            (idx + 1) % panes.len()
        } else {
            (idx + panes.len() - 1) % panes.len()
        };
        Some(panes[next].0)
    }
}

fn ranges_overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> bool {
    a0.max(b0) < a1.min(b1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_compute_rects_dividers_neighbors_and_collapse() {
        let mut root = LayoutNode::Leaf(1);
        assert!(root.split_leaf(1, 2, SplitAxis::Vertical));
        assert!(root.split_leaf(2, 3, SplitAxis::Horizontal));
        assert_eq!(root.pane_count(), 3);

        let mut panes = [(0, UiRect::new(0.0, 0.0, 0.0, 0.0)); MAX_PANES_PER_TAB];
        let mut pane_count = 0;
        let mut divs = [Divider::default(); MAX_PANES_PER_TAB];
        let mut div_count = 0;
        root.compute_layout(
            UiRect::new(0.0, 0.0, 800.0, 600.0),
            &mut panes,
            &mut pane_count,
            &mut divs,
            &mut div_count,
        );
        assert_eq!(pane_count, 3);
        assert_eq!(div_count, 2);

        let slice = &panes[..pane_count];
        assert_eq!(LayoutNode::find_neighbor(slice, 1, MoveDir::Right), Some(2));
        assert_eq!(LayoutNode::find_neighbor(slice, 2, MoveDir::Down), Some(3));
        assert_eq!(LayoutNode::find_neighbor(slice, 3, MoveDir::Up), Some(2));
        assert_eq!(LayoutNode::find_neighbor(slice, 3, MoveDir::Left), Some(1));
        assert_eq!(LayoutNode::cycle_pane(slice, 1, true), Some(2));
        assert_eq!(LayoutNode::cycle_pane(slice, 1, false), Some(3));

        let (after, focus) = root.remove_leaf(2);
        let after = after.unwrap();
        assert_eq!(focus, Some(3));
        assert_eq!(after.pane_count(), 2);
    }
}
