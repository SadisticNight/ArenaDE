#![forbid(unsafe_code)]

//! Tray gestures: one bounded state, native pointer events, no timers or heap work.
use core_arena::SlotId;
use core_ui::{InputState, PopupGravity, PopupRequest, UiRect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Surface {
    Bar,
    Popup,
}

#[derive(Clone, Copy)]
struct Drag {
    slot: SlotId,
    source: Surface,
    origin: (f32, f32),
    point: (f32, f32),
    active: bool,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Outcome {
    pub visibility: Option<(SlotId, bool)>,
    pub close: bool,
    pub suppress_click: bool,
}

pub(super) struct Interaction {
    drag: Option<Drag>,
    popup: Option<PopupRequest>,
    popup_geometry: Option<UiRect>,
    arrow: Option<UiRect>,
    bar: UiRect,
}

impl Interaction {
    pub fn new() -> Self {
        Self {
            drag: None,
            popup: None,
            popup_geometry: None,
            arrow: None,
            bar: UiRect::new(0.0, 0.0, 1280.0, 48.0),
        }
    }
    pub fn geometry(&mut self, width: f32, height: f32, arrow: Option<UiRect>) {
        self.bar = UiRect::new(0.0, 0.0, width, height);
        self.arrow = arrow;
    }
    pub fn bar_width(&self) -> f32 {
        self.bar.w
    }
    pub fn bar_height(&self) -> f32 {
        self.bar.h
    }
    pub fn bar_drop_zone(&self) -> UiRect {
        UiRect::new(
            self.bar.x - 12.0,
            self.bar.y - 12.0,
            self.bar.w + 24.0,
            self.bar.h + 24.0,
        )
    }
    pub fn popup_rect_to_parent(&self, rect: UiRect) -> UiRect {
        if let Some(request) = self.popup {
            let b = self.bounds(request);
            UiRect::new(b.x + rect.x, b.y + rect.y, rect.w, rect.h)
        } else {
            self.arrow.unwrap_or(rect)
        }
    }
    pub fn open(&mut self, request: PopupRequest) {
        self.popup = Some(request);
        self.popup_geometry = None;
    }
    pub fn configure_popup(&mut self, bounds: UiRect) {
        if self.popup.is_some() {
            self.popup_geometry = Some(bounds);
        }
    }
    fn bounds(&self, request: PopupRequest) -> UiRect {
        self.popup_geometry.unwrap_or_else(|| popup_bounds(request))
    }
    #[cfg(test)]
    pub fn popup(&self) -> Option<PopupRequest> {
        self.popup
    }
    pub fn cancel(&mut self) {
        self.drag = None;
        self.popup = None;
        self.popup_geometry = None;
    }
    pub fn finish_on_dismiss(&mut self) -> Option<(SlotId, bool)> {
        let outcome = self.drag.and_then(|drag| {
            if !drag.active || drag.source != Surface::Popup {
                return None;
            }
            let inside_popup = self
                .popup
                .is_some_and(|request| self.bounds(request).contains(drag.point.0, drag.point.1));
            if !inside_popup && self.bar_drop_zone().contains(drag.point.0, drag.point.1) {
                Some((drag.slot, false))
            } else {
                None
            }
        });
        self.cancel();
        outcome
    }
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some_and(|d| d.active)
    }
    pub fn dragged_from(&self, source: Surface) -> Option<SlotId> {
        self.drag
            .filter(|d| d.active && d.source == source)
            .map(|d| d.slot)
    }
    fn parent_point(&self, surface: Surface, point: (f32, f32)) -> Option<(f32, f32)> {
        if !point.0.is_finite() || !point.1.is_finite() {
            return None;
        }
        match surface {
            Surface::Bar => Some(point),
            Surface::Popup => self.popup.map(|p| {
                let r = self.bounds(p);
                (r.x + point.0, r.y + point.1)
            }),
        }
    }
    pub fn begin(&mut self, source: Surface, slot: SlotId, point: (f32, f32)) {
        if let Some(point) = self.parent_point(source, point) {
            self.drag = Some(Drag {
                slot,
                source,
                origin: point,
                point,
                active: false,
            });
        }
    }
    pub fn wants_popup(&self) -> bool {
        self.popup.is_none()
            && self.drag.is_some_and(|d| {
                d.active
                    && d.source == Surface::Bar
                    && self.arrow.is_some_and(|r| r.contains(d.point.0, d.point.1))
            })
    }
    pub fn ghost(&self, surface: Surface) -> Option<(SlotId, (f32, f32))> {
        let drag = self.drag.filter(|d| d.active)?;
        match surface {
            Surface::Bar => Some((drag.slot, drag.point)),
            Surface::Popup => self.popup.map(|p| {
                let r = self.bounds(p);
                (drag.slot, (drag.point.0 - r.x, drag.point.1 - r.y))
            }),
        }
    }
    pub fn forward(&self, vertical: bool) -> bool {
        self.drag.is_some_and(|d| {
            if vertical {
                d.point.1 >= d.origin.1
            } else {
                d.point.0 >= d.origin.0
            }
        })
    }
    pub fn update(&mut self, surface: Surface, input: &InputState) -> Outcome {
        if self.drag.is_none() {
            return Outcome::default();
        }
        // A compositor may batch Release + Leave. The release position survives Leave.
        let point = self.parent_point(
            surface,
            input.primary_release_pos.unwrap_or(input.pointer_pos),
        );
        if let (Some(point), Some(drag)) = (point, self.drag.as_mut()) {
            drag.point = point;
            drag.active |= (point.0 - drag.origin.0).hypot(point.1 - drag.origin.1) >= 6.0;
        }
        if !input.pointer_just_released {
            return Outcome::default();
        }
        let Some(drag) = self.drag.take() else {
            return Outcome::default();
        };
        if !drag.active {
            return Outcome::default();
        }
        // Releasing inside overflow keeps it open for further icon moves.
        let inside_popup = point.is_some_and(|p| {
            self.popup
                .is_some_and(|request| self.bounds(request).contains(p.0, p.1))
        });
        let visibility = point.and_then(|p| match drag.source {
            Surface::Bar
                if self.arrow.is_some_and(|r| r.contains(p.0, p.1))
                    || self
                        .popup
                        .is_some_and(|r| self.bounds(r).contains(p.0, p.1)) =>
            {
                Some((drag.slot, true))
            }
            Surface::Popup if !inside_popup && self.bar_drop_zone().contains(p.0, p.1) => {
                Some((drag.slot, false))
            }
            _ => None,
        });
        let close = !inside_popup && self.popup.take().is_some();
        Outcome {
            visibility,
            close,
            suppress_click: true,
        }
    }
}

pub(super) fn popup_bounds(request: PopupRequest) -> UiRect {
    let r = request.anchor_rect;
    let w = request.width as f32;
    let h = request.height as f32;
    match request.gravity {
        PopupGravity::Bottom => UiRect::new(r.x + (r.w - w) * 0.5, r.y + r.h, w, h),
        PopupGravity::Left => UiRect::new(r.x - w, r.y + (r.h - h) * 0.5, w, h),
        PopupGravity::Right => UiRect::new(r.x + r.w, r.y + (r.h - h) * 0.5, w, h),
        _ => UiRect::new(r.x + (r.w - w) * 0.5, r.y - h, w, h),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_arena::FixedSlotArena;

    #[test]
    fn restore_uses_compositor_position_after_popup_is_slid_or_flipped() {
        // The requested popup is above the bar, but the compositor can slide
        // it horizontally or flip it below the bar on a top panel.
        for bounds in [
            UiRect::new(1088.0, -272.0, 192.0, 264.0),
            UiRect::new(1088.0, 56.0, 192.0, 264.0),
        ] {
            let mut slots = FixedSlotArena::<(), 1>::new();
            let slot = slots.insert(()).unwrap();
            let mut tray = Interaction::new();
            tray.geometry(1280.0, 48.0, None);
            tray.open(PopupRequest {
                anchor_rect: UiRect::new(1240.0, -8.0, 28.0, 40.0),
                width: 192,
                height: 264,
                gravity: PopupGravity::Top,
                grab: true,
            });
            tray.configure_popup(bounds);
            tray.begin(Surface::Popup, slot, (20.0, 20.0));
            let outcome = tray.update(
                Surface::Popup,
                &InputState {
                    pointer_just_released: true,
                    primary_release_pos: Some((30.0, 24.0 - bounds.y)),
                    pointer_pos: (f32::NAN, f32::NAN),
                    pointer_left: true,
                    ..InputState::new()
                },
            );
            assert_eq!(outcome.visibility, Some((slot, false)));
            assert!(outcome.close);
            assert!(outcome.suppress_click);
        }
    }

    #[test]
    fn finish_on_dismiss_restores_when_dragged_over_bar_and_ignores_inside_popup() {
        let mut slots = FixedSlotArena::<(), 1>::new();
        let slot = slots.insert(()).unwrap();
        let mut tray = Interaction::new();
        tray.geometry(1280.0, 48.0, None);
        let req = PopupRequest {
            anchor_rect: UiRect::new(1240.0, -8.0, 28.0, 40.0),
            width: 192,
            height: 264,
            gravity: PopupGravity::Top,
            grab: true,
        };
        tray.open(req);
        tray.configure_popup(UiRect::new(1088.0, -272.0, 192.0, 264.0));
        tray.begin(Surface::Popup, slot, (20.0, 20.0));
        let _ = tray.update(
            Surface::Popup,
            &InputState {
                pointer_pos: (30.0, 296.0),
                pointer_pressed: true,
                ..InputState::new()
            },
        );
        assert_eq!(tray.finish_on_dismiss(), Some((slot, false)));

        tray.open(req);
        tray.configure_popup(UiRect::new(1088.0, -272.0, 192.0, 264.0));
        tray.begin(Surface::Popup, slot, (20.0, 20.0));
        let _ = tray.update(
            Surface::Popup,
            &InputState {
                pointer_pos: (40.0, 40.0),
                pointer_pressed: true,
                ..InputState::new()
            },
        );
        assert_eq!(tray.finish_on_dismiss(), None);
    }

    #[test]
    fn restore_accepts_drop_in_gap_between_popup_and_bar() {
        let mut slots = FixedSlotArena::<(), 1>::new();
        let slot = slots.insert(()).unwrap();
        let mut tray = Interaction::new();
        tray.geometry(1280.0, 48.0, None);
        tray.open(PopupRequest {
            anchor_rect: UiRect::new(1240.0, -8.0, 28.0, 40.0),
            width: 192,
            height: 264,
            gravity: PopupGravity::Top,
            grab: true,
        });
        tray.configure_popup(UiRect::new(1088.0, -272.0, 192.0, 264.0));
        tray.begin(Surface::Popup, slot, (20.0, 20.0));
        // Release at parent y = -4 (inside the 8px gap between popup bottom -8 and bar top 0)
        let outcome = tray.update(
            Surface::Popup,
            &InputState {
                pointer_just_released: true,
                primary_release_pos: Some((30.0, 268.0)),
                pointer_pos: (30.0, 268.0),
                ..InputState::new()
            },
        );
        assert_eq!(outcome.visibility, Some((slot, false)));
        assert!(outcome.close);
    }

    #[test]
    fn popup_rect_to_parent_translates_cell_into_panel_space() {
        let mut tray = Interaction::new();
        tray.geometry(1280.0, 48.0, Some(UiRect::new(1200.0, 4.0, 28.0, 40.0)));
        tray.open(PopupRequest {
            anchor_rect: UiRect::new(1200.0, -8.0, 28.0, 40.0),
            width: 192,
            height: 264,
            gravity: PopupGravity::Top,
            grab: true,
        });
        tray.configure_popup(UiRect::new(1088.0, -272.0, 192.0, 264.0));
        let mapped = tray.popup_rect_to_parent(UiRect::new(52.0, 8.0, 40.0, 40.0));
        assert_eq!(mapped, UiRect::new(1140.0, -264.0, 40.0, 40.0));
    }
}
