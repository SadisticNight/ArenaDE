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
    arrow: Option<UiRect>,
    bar: UiRect,
}

impl Interaction {
    pub fn new() -> Self {
        Self {
            drag: None,
            popup: None,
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
    pub fn open(&mut self, request: PopupRequest) {
        self.popup = Some(request);
    }
    #[cfg(test)]
    pub fn popup(&self) -> Option<PopupRequest> {
        self.popup
    }
    pub fn cancel(&mut self) {
        self.drag = None;
        self.popup = None;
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
                let r = popup_bounds(p);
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
                let r = popup_bounds(p);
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
        let visibility = point.and_then(|p| match drag.source {
            Surface::Bar
                if self.arrow.is_some_and(|r| r.contains(p.0, p.1))
                    || self
                        .popup
                        .is_some_and(|r| popup_bounds(r).contains(p.0, p.1)) =>
            {
                Some((drag.slot, true))
            }
            Surface::Popup if self.bar.contains(p.0, p.1) => Some((drag.slot, false)),
            _ => None,
        });
        // Releasing inside overflow keeps it open for further icon moves.
        let inside_popup = point.is_some_and(|p| {
            self.popup
                .is_some_and(|request| popup_bounds(request).contains(p.0, p.1))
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
