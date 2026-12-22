//! Native Fluent Wayland picker dialog (`core-ui` + `core-arena`) for choosing
//! a window or monitor to share via `rx-portal`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Instant;

use core_arena::{Bump, CycleArena};
use core_ui::{
    run_xdg_app, ButtonVariant, ButtonWidget, InputState, RectWidget, SurfaceCanvas, TextEngine,
    Theme, UiRect, XdgAppHandler, XdgWindowConfig,
};

use crate::capture::{CaptureTarget, OutputEntry, WindowEntry};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PickerTab {
    Windows,
    Monitors,
}

pub struct PickerRequest {
    pub app_id: String,
    pub allow_monitors: bool,
    pub allow_windows: bool,
    pub windows: Vec<WindowEntry>,
    pub monitors: Vec<OutputEntry>,
    pub cancel_flag: Arc<AtomicBool>,
}

pub(crate) struct PickerApp {
    req: PickerRequest,
    tab: PickerTab,
    selected_win: usize,
    selected_mon: usize,
    scroll_y: f32,
    last_click: Option<(usize, Instant)>,
    result: Rc<RefCell<Option<CaptureTarget>>>,
}

impl PickerApp {
    pub(crate) fn new(
        req: PickerRequest,
        result: Rc<RefCell<Option<CaptureTarget>>>,
    ) -> Self {
        let tab = if req.allow_windows && (!req.windows.is_empty() || !req.allow_monitors) {
            PickerTab::Windows
        } else {
            PickerTab::Monitors
        };
        Self {
            req,
            tab,
            selected_win: 0,
            selected_mon: 0,
            scroll_y: 0.0,
            last_click: None,
            result,
        }
    }

    fn current_len(&self) -> usize {
        match self.tab {
            PickerTab::Windows => self.req.windows.len(),
            PickerTab::Monitors => self.req.monitors.len(),
        }
    }

    fn current_selected(&self) -> usize {
        match self.tab {
            PickerTab::Windows => self.selected_win,
            PickerTab::Monitors => self.selected_mon,
        }
    }

    fn set_selected(&mut self, idx: usize) {
        match self.tab {
            PickerTab::Windows => self.selected_win = idx,
            PickerTab::Monitors => self.selected_mon = idx,
        }
    }

    fn can_confirm(&self) -> bool {
        match self.tab {
            PickerTab::Windows => {
                self.req.allow_windows && self.selected_win < self.req.windows.len()
            }
            PickerTab::Monitors => {
                self.req.allow_monitors && self.selected_mon < self.req.monitors.len()
            }
        }
    }

    fn confirm(&mut self) -> bool {
        let target = match self.tab {
            PickerTab::Windows if self.req.allow_windows => {
                self.req.windows.get(self.selected_win).map(|w| CaptureTarget::Window {
                    identifier: w.identifier.clone(),
                    app_id: w.app_id.clone(),
                    title: w.title.clone(),
                })
            }
            PickerTab::Monitors if self.req.allow_monitors => {
                self.req.monitors.get(self.selected_mon).map(|m| CaptureTarget::Monitor {
                    name: m.name.clone(),
                    width: m.width,
                    height: m.height,
                })
            }
            _ => None,
        };
        if let Some(t) = target {
            *self.result.borrow_mut() = Some(t);
            true
        } else {
            false
        }
    }
}

impl XdgAppHandler for PickerApp {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if self.req.cancel_flag.load(Ordering::Relaxed) || input.key_escape {
            *self.result.borrow_mut() = None;
            return false;
        }

        if input.key_tab && self.req.allow_windows && self.req.allow_monitors {
            self.tab = match self.tab {
                PickerTab::Windows => PickerTab::Monitors,
                PickerTab::Monitors => PickerTab::Windows,
            };
            self.scroll_y = 0.0;
        }

        let len = self.current_len();
        if len > 0 {
            let sel = crate::verified::clamp_selection_index(
                self.current_selected(),
                len,
                input.key_up,
                input.key_down,
            );
            self.set_selected(sel);
        }

        if input.key_enter && self.confirm() {
            return false;
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear_window(theme.bg_window);
        let panel = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(panel, theme.bg_window, theme.border).draw(canvas, theme);

        let inner = panel.inset(16.0);
        let (title_r, rest) = inner.split_top(26.0);
        canvas.draw_text(
            text,
            "Compartir pantalla o ventana",
            title_r,
            theme.text_primary,
            theme.font_size + 2.0,
        );

        let (sub_r, rest) = rest.split_top(22.0);
        let subtitle = if self.req.app_id.trim().is_empty() {
            "Elige qué contenido quieres compartir en la sesión:"
        } else {
            CycleArena::alloc_fmt(
                bump,
                format_args!("Solicitud de: {}", self.req.app_id.trim()),
            )
        };
        canvas.draw_text(
            text,
            subtitle,
            sub_r,
            theme.text_secondary,
            theme.font_size - 1.0,
        );

        let (_, rest) = rest.split_top(8.0);
        let (tab_row, rest) = rest.split_top(34.0);
        let tab_w = ((tab_row.w - 8.0) * 0.5).max(80.0);
        let win_tab_r = UiRect::new(tab_row.x, tab_row.y, tab_w, 32.0);
        let mon_tab_r = UiRect::new(tab_row.x + tab_w + 8.0, tab_row.y, tab_w, 32.0);

        let win_label = CycleArena::alloc_fmt(
            bump,
            format_args!("Ventanas ({})", self.req.windows.len()),
        );
        let mon_label = CycleArena::alloc_fmt(
            bump,
            format_args!("Pantallas ({})", self.req.monitors.len()),
        );

        let win_btn = ButtonWidget {
            rect: win_tab_r,
            label: win_label,
            variant: if self.tab == PickerTab::Windows {
                ButtonVariant::Accent
            } else {
                ButtonVariant::Normal
            },
            focused: false,
            disabled: !self.req.allow_windows,
        }
        .show(canvas, text, input, theme);
        if win_btn.clicked && self.req.allow_windows {
            self.tab = PickerTab::Windows;
            self.scroll_y = 0.0;
        }

        let mon_btn = ButtonWidget {
            rect: mon_tab_r,
            label: mon_label,
            variant: if self.tab == PickerTab::Monitors {
                ButtonVariant::Accent
            } else {
                ButtonVariant::Normal
            },
            focused: false,
            disabled: !self.req.allow_monitors,
        }
        .show(canvas, text, input, theme);
        if mon_btn.clicked && self.req.allow_monitors {
            self.tab = PickerTab::Monitors;
            self.scroll_y = 0.0;
        }

        let (_, rest) = rest.split_top(10.0);
        let footer_h = 44.0;
        let list_h = (rest.h - footer_h - 10.0).max(60.0);
        let list_rect = UiRect::new(rest.x, rest.y, rest.w, list_h);
        RectWidget::bordered(list_rect, theme.bg_widget, theme.border).draw(canvas, theme);

        let row_h = 46.0;
        let content_h = len as f32 * row_h;
        let max_scroll = (content_h - (list_rect.h - 8.0)).max(0.0);
        if list_rect.contains(input.pointer_pos.0, input.pointer_pos.1)
            && input.scroll_delta_y.abs() > 0.01
        {
            self.scroll_y = (self.scroll_y - input.scroll_delta_y * 28.0).clamp(0.0, max_scroll);
        } else {
            self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
        }

        if len == 0 {
            let empty_msg = match self.tab {
                PickerTab::Windows => "No hay ventanas disponibles para compartir.",
                PickerTab::Monitors => "No hay pantallas disponibles para compartir.",
            };
            canvas.draw_text(
                text,
                empty_msg,
                list_rect.inset(14.0),
                theme.text_secondary,
                theme.font_size,
            );
        } else {
            let sel = self.current_selected().min(len - 1);
            let inner_list = list_rect.inset(4.0);
            for idx in 0..len {
                let ry = inner_list.y + idx as f32 * row_h - self.scroll_y;
                if ry + row_h < inner_list.y || ry > inner_list.y + inner_list.h {
                    continue;
                }
                let row_r = UiRect::new(inner_list.x, ry, inner_list.w, row_h - 2.0);
                let visible_r = UiRect::new(
                    row_r.x,
                    row_r.y.max(inner_list.y),
                    row_r.w,
                    (row_r.y + row_r.h).min(inner_list.y + inner_list.h)
                        - row_r.y.max(inner_list.y),
                );
                if visible_r.h <= 6.0 {
                    continue;
                }

                let hovered = visible_r.contains(input.pointer_pos.0, input.pointer_pos.1);
                let is_sel = idx == sel;
                let bg = if is_sel {
                    theme.accent
                } else if hovered {
                    theme.bg_panel
                } else {
                    theme.bg_widget
                };
                let fg_primary = if is_sel {
                    theme.bg_window
                } else {
                    theme.text_primary
                };
                let fg_secondary = if is_sel {
                    theme.bg_window
                } else {
                    theme.text_secondary
                };

                RectWidget::new(visible_r, bg).draw(canvas, theme);

                let (primary, secondary): (&str, &str) = match self.tab {
                    PickerTab::Windows => {
                        let win = &self.req.windows[idx];
                        let title = if win.title.trim().is_empty() {
                            if win.app_id.trim().is_empty() {
                                "Ventana sin título"
                            } else {
                                win.app_id.as_str()
                            }
                        } else {
                            win.title.as_str()
                        };
                        let app = if win.app_id.trim().is_empty() {
                            "Ventana Wayland"
                        } else {
                            win.app_id.as_str()
                        };
                        (title, app)
                    }
                    PickerTab::Monitors => {
                        let mon = &self.req.monitors[idx];
                        let title = if mon.description.trim().is_empty() {
                            mon.name.as_str()
                        } else {
                            mon.description.as_str()
                        };
                        let sub = CycleArena::alloc_fmt(
                            bump,
                            format_args!("{} — {}×{}", mon.name, mon.width, mon.height),
                        );
                        (title, sub)
                    }
                };

                let text_box = visible_r.inset(6.0);
                let (p_rect, s_rect) = text_box.split_top(18.0);
                canvas.draw_text(text, primary, p_rect, fg_primary, theme.font_size);
                canvas.draw_text(text, secondary, s_rect, fg_secondary, theme.font_size - 2.0);

                if hovered && input.pointer_just_released {
                    self.set_selected(idx);
                    let now = Instant::now();
                    let is_double = self.last_click.is_some_and(|(prev_idx, prev_t)| {
                        prev_idx == idx && now.duration_since(prev_t).as_millis() <= 450
                    });
                    self.last_click = Some((idx, now));
                    if is_double && self.confirm() {
                        return false;
                    }
                }
            }
        }

        let btn_y = list_rect.y + list_rect.h + 12.0;
        let btn_w = 120.0;
        let btn_h = 34.0;
        let cancel_r = UiRect::new(rest.x + rest.w - btn_w * 2.0 - 8.0, btn_y, btn_w, btn_h);
        let share_r = UiRect::new(rest.x + rest.w - btn_w, btn_y, btn_w, btn_h);

        let cancel_res = ButtonWidget {
            rect: cancel_r,
            label: "Cancelar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        }
        .show(canvas, text, input, theme);
        if cancel_res.clicked {
            *self.result.borrow_mut() = None;
            return false;
        }

        let share_res = ButtonWidget {
            rect: share_r,
            label: "Compartir",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: !self.can_confirm(),
        }
        .show(canvas, text, input, theme);
        if share_res.clicked && self.confirm() {
            return false;
        }

        true
    }
}

pub fn run_picker_dialog(req: PickerRequest) -> Option<CaptureTarget> {
    let result = Rc::new(RefCell::new(None));
    let app = PickerApp::new(req, Rc::clone(&result));
    let cfg = XdgWindowConfig {
        title: "Compartir pantalla — ArenaDE",
        app_id: "rx-portal",
        width: 520,
        height: 400,
        resizable: false,
    };
    if let Err(err) = run_xdg_app(cfg, app) {
        eprintln!("rx-portal: picker Wayland error: {err}");
        return None;
    }
    let picked = result.borrow_mut().take();
    picked
}
