#![forbid(unsafe_code)]

//! Persistent widget board, separate from the catalogue used to add/configure cards.
use super::*;
use network::DisplayMode;

const WIDTH: u32 = 980;
const HEIGHT: u32 = 640;

pub(super) const fn widget_bit(mode: DisplayMode) -> u8 {
    match mode {
        DisplayMode::Cpu => 1,
        DisplayMode::Ip => 2,
        DisplayMode::Target => 4,
    }
}

impl PanelLayerApp {
    pub(super) fn open_widget_board(&mut self) {
        self.widget_menu = None;
        self.popup_state = PanelPopupState::WidgetBoard;
        self.pending_popup = Some(PopupCommand::Open(PopupRequest {
            anchor_rect: self.widgets_anchor,
            width: WIDTH,
            height: HEIGHT,
            gravity: self.popup_gravity(),
            grab: true,
        }));
    }

    pub(super) fn open_widget_catalogue(&mut self, mode: DisplayMode) {
        self.catalogue_mode = mode;
        self.catalogue_target = self.target;
        self.catalogue_network = self.selected_network;
        self.catalogue_scroll = 0;
        self.widget_menu = None;
        self.popup_state = PanelPopupState::LeftIndicatorMenu;
        self.pending_popup = Some(PopupCommand::Open(PopupRequest {
            anchor_rect: self.widgets_anchor,
            width: catalogue::WIDTH,
            height: catalogue::HEIGHT,
            gravity: self.popup_gravity(),
            grab: true,
        }));
    }

    pub(super) fn draw_widget_board(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            return false;
        }
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let mut chrome = RectWidget::bordered(
            UiRect::new(1.0, 1.0, w - 2.0, h - 2.0),
            with_alpha(theme.bg_panel, 215),
            theme.border,
        );
        chrome.radius = 9.0;
        chrome.draw_surface(canvas, theme);
        let rail = UiRect::new(3.0, 3.0, 68.0, h - 6.0);
        canvas.fill_rounded_rect(rail, 7.0, with_alpha(theme.bg_window, 145));
        let selected = UiRect::new(7.0, 12.0, 60.0, 64.0);
        canvas.fill_rounded_rect(selected, 5.0, theme.bg_hover);
        canvas.fill_rounded_rect(UiRect::new(7.0, 29.0, 3.0, 24.0), 1.5, theme.accent);
        for row in 0..2 {
            for column in 0..2 {
                canvas.fill_rounded_rect(
                    UiRect::new(
                        27.0 + column as f32 * 11.0,
                        23.0 + row as f32 * 11.0,
                        9.0,
                        9.0,
                    ),
                    1.0,
                    theme.accent,
                );
            }
        }
        canvas.draw_text_aligned(
            text,
            "Widgets",
            UiRect::new(8.0, 49.0, 58.0, 20.0),
            theme.text_primary,
            theme.font_size - 3.0,
            20.0,
            TextAlign::Center,
        );
        canvas.draw_text(
            text,
            "Widgets",
            UiRect::new(94.0, 22.0, 250.0, 30.0),
            theme.text_primary,
            theme.font_size + 2.0,
        );
        if ButtonWidget::new(UiRect::new(w - 94.0, 17.0, 34.0, 34.0), "+")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.open_widget_catalogue(self.catalogue_mode);
            return true;
        }
        if ButtonWidget::new(UiRect::new(w - 49.0, 17.0, 32.0, 34.0), "×")
            .show(canvas, text, input, theme)
            .clicked
        {
            return false;
        }
        if ButtonWidget::new(UiRect::new(12.0, h - 44.0, 50.0, 30.0), "")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.open_widget_catalogue(self.left_mode);
            return true;
        }

        core_ui::draw_vector_icon(
            canvas,
            core_ui::VectorIcon::Settings,
            UiRect::new(27.0, h - 39.0, 20.0, 20.0),
            theme.text_primary,
        );

        let columns = if w >= 800.0 { 3 } else { 2 };
        let gap = 14.0;
        let card_width = (w - 114.0 - gap * (columns - 1) as f32) / columns as f32;
        let mut visible = 0;
        let mut action_menu = None;
        for mode in [DisplayMode::Cpu, DisplayMode::Ip, DisplayMode::Target] {
            if self.board_widgets & widget_bit(mode) == 0
                || (mode == DisplayMode::Target && self.target.as_str().trim().is_empty())
            {
                continue;
            }
            let card = UiRect::new(
                94.0 + (visible % columns) as f32 * (card_width + gap),
                76.0 + (visible / columns) as f32 * 194.0,
                card_width,
                178.0,
            );
            visible += 1;
            canvas.fill_rounded_rect(
                UiRect::new(card.x, card.y + 4.0, card.w, card.h),
                8.0,
                ColorRgba::rgba(0, 0, 0, 40),
            );
            let mut surface = RectWidget::bordered(card, theme.bg_widget, theme.border);
            surface.radius = 8.0;
            surface.draw(canvas, theme);
            network::draw_indicator_icon(
                &mut self.icon_cache,
                canvas,
                mode,
                UiRect::new(card.x + 14.0, card.y + 14.0, 18.0, 18.0),
            );
            let title = match mode {
                DisplayMode::Cpu => "CPU",
                DisplayMode::Ip => "IP de conexión",
                DisplayMode::Target => "Target",
            };
            let title_offset = if mode == DisplayMode::Cpu { 14.0 } else { 42.0 };
            canvas.draw_text(
                text,
                title,
                UiRect::new(
                    card.x + title_offset,
                    card.y + 10.0,
                    card.w - title_offset - 44.0,
                    26.0,
                ),
                theme.text_primary,
                theme.font_size - 1.0,
            );
            let more = UiRect::new(card.x + card.w - 37.0, card.y + 8.0, 28.0, 28.0);
            if ButtonWidget::new(more, "···")
                .show(canvas, text, input, theme)
                .clicked
            {
                self.widget_menu = if self.widget_menu == Some(mode) {
                    None
                } else {
                    Some(mode)
                };
            }
            let value = match mode {
                DisplayMode::Cpu => {
                    CycleArena::alloc_fmt(bump, format_args!("{}%", self.stats.cpu_pct))
                }
                DisplayMode::Ip => self
                    .stats
                    .networks
                    .selected(self.selected_network.as_str())
                    .map(|row| row.address.as_str())
                    .unwrap_or("Sin conexión"),
                DisplayMode::Target => self.target.as_str().trim(),
            };
            canvas.draw_text_mono(
                text,
                value,
                UiRect::new(card.x + 14.0, card.y + 51.0, card.w - 28.0, 40.0),
                theme.text_primary,
                theme.font_size + 7.0,
                38.0,
                TextAlign::Center,
            );
            let detail = match mode {
                DisplayMode::Cpu => "Uso del procesador",
                DisplayMode::Ip => self
                    .stats
                    .networks
                    .selected(self.selected_network.as_str())
                    .map(|row| row.name.as_str())
                    .unwrap_or("Conecta una interfaz de red"),
                DisplayMode::Target => "Objetivo actual",
            };
            canvas.draw_text_aligned(
                text,
                detail,
                UiRect::new(card.x + 12.0, card.y + 100.0, card.w - 24.0, 24.0),
                theme.text_secondary,
                theme.font_size - 2.0,
                24.0,
                TextAlign::Center,
            );
            if mode == DisplayMode::Cpu {
                let track = UiRect::new(card.x + 18.0, card.y + 133.0, card.w - 36.0, 4.0);
                canvas.fill_rounded_rect(track, 2.0, theme.border);
                canvas.fill_rounded_rect(
                    UiRect::new(
                        track.x,
                        track.y,
                        track.w * self.stats.cpu_pct as f32 / 100.0,
                        track.h,
                    ),
                    2.0,
                    theme.accent,
                );
            }
            let label = match mode {
                DisplayMode::Cpu => "Configurar",
                DisplayMode::Ip => "Copiar IP",
                DisplayMode::Target => "Copiar Target",
            };
            if ButtonWidget::new(
                UiRect::new(card.x + 12.0, card.y + 142.0, card.w - 24.0, 27.0),
                label,
            )
            .show(canvas, text, input, theme)
            .clicked
            {
                if mode == DisplayMode::Cpu {
                    self.open_widget_catalogue(mode);
                    return true;
                }
                if self.stats.live_system && (mode != DisplayMode::Ip || value != "Sin conexión") {
                    network::copy_text(InlineStr::from_str_truncate(value), mode);
                }
            }
            if self.widget_menu == Some(mode) {
                action_menu = Some((
                    mode,
                    UiRect::new(card.x + card.w - 168.0, card.y + 39.0, 156.0, 72.0),
                ));
            }
        }
        if let Some((mode, menu)) = action_menu {
            let mut surface = RectWidget::bordered(menu, theme.bg_panel, theme.border);
            surface.radius = 5.0;
            surface.draw(canvas, theme);
            if ButtonWidget::new(
                UiRect::new(menu.x + 4.0, menu.y + 4.0, menu.w - 8.0, 30.0),
                "Configurar",
            )
            .show(canvas, text, input, theme)
            .clicked
            {
                self.open_widget_catalogue(mode);
                return true;
            }
            if ButtonWidget::new(
                UiRect::new(menu.x + 4.0, menu.y + 38.0, menu.w - 8.0, 30.0),
                "Quitar widget",
            )
            .show(canvas, text, input, theme)
            .clicked
            {
                self.board_widgets &= !widget_bit(mode);
                self.widget_menu = None;
                if self.stats.live_system {
                    network::save_widgets(self.board_widgets);
                }
            }
        }
        if visible == 0 {
            canvas.draw_text_aligned(
                text,
                "Agrega widgets a tu tablero",
                UiRect::new(94.0, 204.0, w - 114.0, 42.0),
                theme.text_primary,
                theme.font_size + 3.0,
                40.0,
                TextAlign::Center,
            );
            if ButtonWidget::new(
                UiRect::new((w + 72.0 - 174.0) * 0.5, 266.0, 174.0, 36.0),
                "+ Agregar widget",
            )
            .show(canvas, text, input, theme)
            .clicked
            {
                self.open_widget_catalogue(self.left_mode);
                return true;
            }
        }
        true
    }
}
