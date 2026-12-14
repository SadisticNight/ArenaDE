#![forbid(unsafe_code)]

//! Native widget catalogue: browsing a card never changes the active indicator.
use super::*;
use network::DisplayMode;

pub(super) const WIDTH: u32 = 622;
pub(super) const HEIGHT: u32 = 592;
const SIDEBAR: f32 = 220.0;
const NETWORK_ROWS: usize = 5;

impl PanelLayerApp {
    pub(super) fn draw_widget_catalogue(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        let full = UiRect::new(0.0, 0.0, w, h);
        if input.key_escape {
            self.open_widget_board();
            return true;
        }
        let mut chrome = RectWidget::bordered(
            full.inset(1.0),
            with_alpha(theme.bg_panel, 215),
            theme.border,
        );
        chrome.radius = 8.0;
        chrome.draw_surface(canvas, theme);
        canvas.fill_rounded_rect(
            UiRect::new(2.0, 32.0, SIDEBAR - 2.0, h - 34.0),
            5.0,
            with_alpha(theme.bg_window, 145),
        );
        canvas.draw_text(
            text,
            "Agregar widget",
            UiRect::new(12.0, 5.0, 180.0, 24.0),
            theme.text_primary,
            theme.font_size - 1.0,
        );
        if ButtonWidget::new(UiRect::new(w - 34.0, 3.0, 28.0, 26.0), "×")
            .show(canvas, text, input, theme)
            .clicked
        {
            self.open_widget_board();
            return true;
        }

        for (index, (mode, label)) in [
            (DisplayMode::Cpu, "CPU"),
            (DisplayMode::Ip, "IP"),
            (DisplayMode::Target, "Target"),
        ]
        .into_iter()
        .enumerate()
        {
            let row = UiRect::new(6.0, 34.0 + index as f32 * 42.0, SIDEBAR - 12.0, 36.0);
            let hovered = row.contains(input.pointer_pos.0, input.pointer_pos.1);
            if self.catalogue_mode == mode || hovered {
                canvas.fill_rounded_rect(row, 5.0, theme.bg_hover);
            }
            if self.catalogue_mode == mode {
                canvas.fill_rounded_rect(
                    UiRect::new(row.x, row.y + 10.0, 3.0, 16.0),
                    1.5,
                    theme.accent,
                );
            }
            network::draw_indicator_icon(
                &mut self.icon_cache,
                canvas,
                mode,
                UiRect::new(row.x + 12.0, row.y + 9.0, 18.0, 18.0),
            );
            let left = if mode == DisplayMode::Cpu { 16.0 } else { 40.0 };
            canvas.draw_text(
                text,
                label,
                UiRect::new(row.x + left, row.y + 5.0, row.w - left - 8.0, 26.0),
                theme.text_primary,
                theme.font_size,
            );
            if hovered && input.pointer_just_released {
                self.catalogue_mode = mode;
                self.catalogue_scroll = 0;
            }
        }
        canvas.draw_text(
            text,
            "IP y Target van juntos.",
            UiRect::new(16.0, h - 68.0, SIDEBAR - 30.0, 22.0),
            theme.text_secondary,
            theme.font_size - 2.0,
        );
        canvas.draw_text(
            text,
            "Target vacío se oculta.",
            UiRect::new(16.0, h - 44.0, SIDEBAR - 30.0, 22.0),
            theme.text_secondary,
            theme.font_size - 2.0,
        );

        let mode = self.catalogue_mode;
        let title = match mode {
            DisplayMode::Cpu => "CPU",
            DisplayMode::Ip => "IP",
            DisplayMode::Target => "Target",
        };
        let content_x = SIDEBAR + 18.0;
        let content_w = (w - content_x - 18.0).max(1.0);
        canvas.draw_text_aligned(
            text,
            title,
            UiRect::new(content_x, 40.0, content_w, 44.0),
            theme.text_primary,
            theme.font_size + 14.0,
            44.0,
            TextAlign::Center,
        );
        let card_y = if mode == DisplayMode::Cpu {
            210.0
        } else {
            140.0
        };
        let card = UiRect::new(content_x + (content_w - 300.0) * 0.5, card_y, 300.0, 156.0);
        canvas.fill_rounded_rect(
            UiRect::new(card.x, card.y + 5.0, card.w, card.h),
            9.0,
            ColorRgba::rgba(0, 0, 0, 45),
        );
        let mut card_box = RectWidget::bordered(card, theme.bg_widget, theme.border);
        card_box.radius = 9.0;
        card_box.draw(canvas, theme);
        network::draw_indicator_icon(
            &mut self.icon_cache,
            canvas,
            mode,
            UiRect::new(card.x + 16.0, card.y + 16.0, 20.0, 20.0),
        );
        let title_x = if mode == DisplayMode::Cpu {
            card.x + 16.0
        } else {
            card.x + 46.0
        };
        canvas.draw_text(
            text,
            title,
            UiRect::new(title_x, card.y + 14.0, 140.0, 26.0),
            theme.text_primary,
            theme.font_size,
        );
        let value = match mode {
            DisplayMode::Cpu => {
                CycleArena::alloc_fmt(bump, format_args!("{}%", self.stats.cpu_pct))
            }
            DisplayMode::Ip => self
                .stats
                .networks
                .selected(self.catalogue_network.as_str())
                .map(|row| row.address.as_str())
                .unwrap_or("Sin conexión"),
            DisplayMode::Target => {
                if self.catalogue_target.as_str().trim().is_empty() {
                    "Sin target"
                } else {
                    self.catalogue_target.as_str()
                }
            }
        };
        canvas.draw_text_mono(
            text,
            value,
            UiRect::new(card.x + 16.0, card.y + 56.0, card.w - 32.0, 42.0),
            theme.text_primary,
            theme.font_size + 9.0,
            40.0,
            TextAlign::Center,
        );
        let caption = match mode {
            DisplayMode::Cpu => "Uso del procesador",
            DisplayMode::Ip => "Clic en la barra para copiar la IP",
            DisplayMode::Target => "Clic en la barra para copiar el Target",
        };
        canvas.draw_text_aligned(
            text,
            caption,
            UiRect::new(card.x + 12.0, card.y + 112.0, card.w - 24.0, 24.0),
            theme.text_secondary,
            theme.font_size - 2.0,
            24.0,
            TextAlign::Center,
        );

        let mut submitted = false;
        match mode {
            DisplayMode::Cpu => {
                canvas.fill_rounded_rect(
                    UiRect::new(card.x + 18.0, card.y + 144.0, card.w - 36.0, 3.0),
                    1.5,
                    theme.border,
                );
                canvas.fill_rounded_rect(
                    UiRect::new(
                        card.x + 18.0,
                        card.y + 144.0,
                        (card.w - 36.0) * self.stats.cpu_pct as f32 / 100.0,
                        3.0,
                    ),
                    1.5,
                    theme.accent,
                );
                canvas.draw_text_aligned(
                    text,
                    "Clic normal: información de CPU",
                    UiRect::new(content_x, card.y + card.h + 24.0, content_w, 26.0),
                    theme.text_secondary,
                    theme.font_size - 1.0,
                    26.0,
                    TextAlign::Center,
                );
            }
            DisplayMode::Ip => {
                canvas.draw_text(
                    text,
                    "Interfaz de red",
                    UiRect::new(content_x, 310.0, content_w, 26.0),
                    theme.text_primary,
                    theme.font_size,
                );
                let total = self.stats.networks.len + 1;
                let list = UiRect::new(content_x, 342.0, content_w, NETWORK_ROWS as f32 * 30.0);
                if list.contains(input.pointer_pos.0, input.pointer_pos.1)
                    && input.scroll_delta_y != 0.0
                {
                    if input.scroll_delta_y > 0.0 {
                        self.catalogue_scroll = self.catalogue_scroll.saturating_add(1);
                    } else {
                        self.catalogue_scroll = self.catalogue_scroll.saturating_sub(1);
                    }
                }
                self.catalogue_scroll = self
                    .catalogue_scroll
                    .min(total.saturating_sub(NETWORK_ROWS));
                for (visible, index) in (self.catalogue_scroll..total)
                    .take(NETWORK_ROWS)
                    .enumerate()
                {
                    let row = UiRect::new(list.x, list.y + visible as f32 * 30.0, list.w, 28.0);
                    let (name, label) = if index == 0 {
                        ("", "Automática · priorizar cable")
                    } else {
                        let network = &self.stats.networks.rows[index - 1];
                        (
                            network.name.as_str(),
                            CycleArena::alloc_fmt(
                                bump,
                                format_args!(
                                    "{}   {}",
                                    network.name.as_str(),
                                    network.address.as_str()
                                ),
                            ),
                        )
                    };
                    let selected = self.catalogue_network.as_str() == name;
                    if selected || row.contains(input.pointer_pos.0, input.pointer_pos.1) {
                        canvas.fill_rounded_rect(row, 4.0, theme.bg_hover);
                    }
                    canvas.draw_text(
                        text,
                        label,
                        row.inset(5.0),
                        if selected {
                            theme.accent
                        } else {
                            theme.text_primary
                        },
                        theme.font_size - 1.0,
                    );
                    if row.contains(input.pointer_pos.0, input.pointer_pos.1)
                        && input.pointer_just_released
                    {
                        self.catalogue_network = InlineStr::from_str_truncate(name);
                    }
                }
                if total > NETWORK_ROWS {
                    canvas.draw_text(
                        text,
                        "Desplaza para ver más interfaces",
                        UiRect::new(content_x, 496.0, content_w, 20.0),
                        theme.text_secondary,
                        theme.font_size - 3.0,
                    );
                }
            }
            DisplayMode::Target => {
                canvas.draw_text(
                    text,
                    "IP o nombre del Target",
                    UiRect::new(content_x, 320.0, content_w, 26.0),
                    theme.text_primary,
                    theme.font_size,
                );
                let mut field = core_ui::TextInputWidget::new(
                    UiRect::new(content_x, 354.0, content_w, 36.0),
                    "Ej.: 10.10.10.5",
                );
                field.focused = true;
                submitted = field
                    .show(canvas, text, input, theme, bump, &mut self.catalogue_target)
                    .submitted;
                canvas.draw_text(
                    text,
                    "También desde la terminal:",
                    UiRect::new(content_x, 410.0, content_w, 24.0),
                    theme.text_secondary,
                    theme.font_size - 1.0,
                );
                canvas.draw_text_mono(
                    text,
                    "target 10.10.10.5",
                    UiRect::new(content_x, 440.0, content_w, 28.0),
                    theme.accent,
                    theme.font_size,
                    theme.line_height,
                    TextAlign::Left,
                );
            }
        }
        let mut add = ButtonWidget::new(
            UiRect::new(content_x + (content_w - 174.0) * 0.5, h - 72.0, 174.0, 36.0),
            "+ Agregar widget",
        );
        add.variant = core_ui::ButtonVariant::Accent;
        if add.show(canvas, text, input, theme).clicked || submitted {
            self.left_mode = mode;
            self.board_widgets |= widget_board::widget_bit(mode);
            if mode == DisplayMode::Ip {
                self.selected_network = self.catalogue_network;
            }
            if mode == DisplayMode::Target {
                self.target = InlineStr::from_str_truncate(self.catalogue_target.as_str().trim());
                self.stats.target = self.target;
            }
            if self.stats.live_system {
                network::save_mode(mode);
                network::save_widgets(self.board_widgets);
                if mode == DisplayMode::Ip {
                    network::save_selection(self.selected_network);
                }
                if mode == DisplayMode::Target {
                    network::save_target(self.target);
                }
            }
            self.open_widget_board();
            return true;
        }
        true
    }
}
