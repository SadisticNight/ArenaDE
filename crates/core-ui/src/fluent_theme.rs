//! Unified Windows 11 Fluent Dark/Light desktop window chrome generator.
//!
//! Single Rust source of truth for `labwc` (`themerc` + 46x36 vector caption SVGs +
//! `environment`), GTK3/GTK4 (`arenade-fluent.css` + SVGs + `gtk.css` import), and
//! Firefox (`userChrome.css` + `user.js`).

use std::path::Path;

use crate::canvas::SurfaceCanvas;
use crate::config::{ArenaConfig, BrowserAppearance};
use crate::theme::{ColorRgba, UiRect};

/// Design tokens for unified Windows 11 Fluent window decorations across SSD and CSD apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FluentWindowTokens {
    pub theme_name: &'static str,
    pub corner_radius: u32,
    pub btn_width: u32,
    pub btn_height: u32,
    pub title_active_bg: &'static str,
    pub title_inactive_bg: &'static str,
    pub border_active: &'static str,
    pub border_inactive: &'static str,
    pub fg_active: &'static str,
    pub fg_inactive: &'static str,
    pub icon_inactive: &'static str,
    pub hover_bg: &'static str,
    pub hover_inactive_bg: &'static str,
    pub close_hover_bg: &'static str,
    pub menu_bg: &'static str,
    pub menu_active_bg: &'static str,
    pub menu_border: &'static str,
}

impl FluentWindowTokens {
    /// Windows 11 Fluent Dark palette matching `rx-terminal`.
    pub const fn dark() -> Self {
        Self {
            theme_name: "ArenaDE-Fluent-Dark",
            corner_radius: 8,
            btn_width: 46,
            btn_height: 36,
            title_active_bg: "#201e1f",
            title_inactive_bg: "#181718",
            border_active: "#3a3638",
            border_inactive: "#2a2728",
            fg_active: "#FFFFFF",
            fg_inactive: "#9A9A9A",
            icon_inactive: "#8A8A8A",
            hover_bg: "#2F2F2F",
            hover_inactive_bg: "#2A2A2A",
            close_hover_bg: "#C42B1C",
            menu_bg: "#2C2C2C",
            menu_active_bg: "#383838",
            menu_border: "#3E3E3E",
        }
    }

    /// Windows 11 Fluent Light palette.
    pub const fn light() -> Self {
        Self {
            theme_name: "ArenaDE-Fluent-Light",
            corner_radius: 8,
            btn_width: 46,
            btn_height: 36,
            title_active_bg: "#F3F3F3",
            title_inactive_bg: "#E8E8E8",
            border_active: "#CCCCCC",
            border_inactive: "#DCDCDC",
            fg_active: "#1A1A1A",
            fg_inactive: "#666666",
            icon_inactive: "#666666",
            hover_bg: "#E5E5E5",
            hover_inactive_bg: "#DCDCDC",
            close_hover_bg: "#C42B1C",
            menu_bg: "#F9F9F9",
            menu_active_bg: "#E5E5E5",
            menu_border: "#D0D0D0",
        }
    }

    /// Selects dark or light Fluent tokens from [`ArenaConfig`].
    pub fn from_config(cfg: &ArenaConfig) -> Self {
        if cfg.theme.is_dark {
            Self::dark()
        } else {
            Self::light()
        }
    }
}

/// Caption button glyph variants supported by `labwc`, GTK, and Firefox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptionIcon {
    Iconify,
    Max,
    MaxToggled,
    Close,
}

impl CaptionIcon {
    const ALL: [Self; 4] = [Self::Iconify, Self::Max, Self::MaxToggled, Self::Close];

    const fn stem(self) -> &'static str {
        match self {
            Self::Iconify => "iconify",
            Self::Max => "max",
            Self::MaxToggled => "max_toggled",
            Self::Close => "close",
        }
    }
}

fn caption_svg_inner(icon: CaptionIcon, bg: Option<&str>, fg: &str) -> String {
    let rect = match bg {
        Some(c) => format!(r#"<rect width="46" height="36" fill="{c}"/>"#),
        None => String::new(),
    };
    let glyph = match icon {
        CaptionIcon::Iconify => format!(
            r#"<line x1="18" y1="18.5" x2="28" y2="18.5" stroke="{fg}" stroke-width="1.2" stroke-linecap="square"/>"#
        ),
        CaptionIcon::Max => format!(
            r#"<rect x="18.5" y="13.5" width="9" height="9" rx="0.8" fill="none" stroke="{fg}" stroke-width="1.2"/>"#
        ),
        CaptionIcon::MaxToggled => format!(
            r#"<path d="M20.5 13.5 V12.2 A0.8 0.8 0 0 1 21.3 11.4 H28.7 A0.8 0.8 0 0 1 29.5 12.2 V19.6 A0.8 0.8 0 0 1 28.7 20.4 H27.4" fill="none" stroke="{fg}" stroke-width="1.2"/><rect x="17.5" y="14.5" width="8.5" height="8.5" rx="0.8" fill="none" stroke="{fg}" stroke-width="1.2"/>"#
        ),
        CaptionIcon::Close => format!(
            r#"<path d="M18.5 13.5 L27.5 22.5 M27.5 13.5 L18.5 22.5" stroke="{fg}" stroke-width="1.2" stroke-linecap="square"/>"#
        ),
    };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 46 36" width="46" height="36">{rect}{glyph}</svg>"#
    )
}

/// Renders a crisp 46x36 Windows 11 Fluent vector SVG for a caption button.
pub fn render_caption_svg(icon: CaptionIcon, bg: Option<&str>, fg: &str) -> String {
    let mut s = caption_svg_inner(icon, bg, fg);
    s.push('\n');
    s
}

fn svg_data_uri(icon: CaptionIcon, fg: &str) -> String {
    let raw = caption_svg_inner(icon, None, fg);
    let mut out = String::with_capacity(raw.len() + 48);
    out.push_str("data:image/svg+xml,");
    for b in raw.bytes() {
        match b {
            b'#' => out.push_str("%23"),
            b'<' => out.push_str("%3C"),
            b'>' => out.push_str("%3E"),
            b'"' => out.push('\''),
            _ => out.push(b as char),
        }
    }
    out
}

/// Renders a `labwc 0.20+` compatible `themerc` file from `tokens`.
pub fn render_labwc_themerc(tokens: &FluentWindowTokens) -> String {
    format!(
        "\
# ArenaDE Windows 11 Fluent theme for labwc 0.20+ (generated by core_ui::fluent_theme)

border.width: 1
padding.height: 8
window.titlebar.padding.width: 0
window.titlebar.padding.height: 0
window.button.width: {bw}
window.button.height: {bh}
window.button.spacing: 0
window.button.hover.bg.color: {hover}
window.button.hover.bg.corner-radius: 0

window.active.border.color: {ba}
window.inactive.border.color: {bi}

window.active.title.bg: Solid
window.active.title.bg.color: {ta}
window.inactive.title.bg: Solid
window.inactive.title.bg.color: {ti}

window.active.label.text.color: {fa}
window.inactive.label.text.color: {fi}
window.label.text.justify: Left

window.active.button.unpressed.image.color: {fa}
window.inactive.button.unpressed.image.color: {ii}
window.active.button.close.unpressed.image.color: {fa}
window.inactive.button.close.unpressed.image.color: {ii}

window.active.shadow.size: 24
window.active.shadow.color: #00000070
window.inactive.shadow.size: 16
window.inactive.shadow.color: #00000040

menu.border.width: 1
menu.border.color: {mb}
menu.items.bg: Solid
menu.items.bg.color: {mbg}
menu.items.text.color: {fa}
menu.items.active.bg: Solid
menu.items.active.bg.color: {mabg}
menu.items.active.text.color: {fa}
menu.separator.color: {ba}
menu.separator.width: 1
menu.separator.padding.width: 6
menu.separator.padding.height: 4

osd.bg: Solid
osd.bg.color: {mbg}
osd.border.width: 1
osd.border.color: {mb}
osd.label.text.color: {fa}
",
        bw = tokens.btn_width,
        bh = tokens.btn_height,
        hover = tokens.hover_bg,
        ba = tokens.border_active,
        bi = tokens.border_inactive,
        ta = tokens.title_active_bg,
        ti = tokens.title_inactive_bg,
        fa = tokens.fg_active,
        fi = tokens.fg_inactive,
        ii = tokens.icon_inactive,
        mb = tokens.menu_border,
        mbg = tokens.menu_bg,
        mabg = tokens.menu_active_bg,
    )
}

/// Renders GTK3 & GTK4 CSD stylesheet (`arenade-fluent.css`) from `tokens`.
pub fn render_gtk_fluent_css(tokens: &FluentWindowTokens) -> String {
    let r = tokens.corner_radius;
    let r_inner = r.saturating_sub(1);
    format!(
        "\
/* ArenaDE Windows 11 Fluent CSD Chrome for GTK3 & GTK4 (generated by core_ui::fluent_theme) */

window.csd,
window.csd decoration {{
  border-radius: {r}px;
  border: 1px solid {ba};
}}

window.csd:backdrop,
window.csd:backdrop decoration {{
  border-color: {bi};
}}

window.csd.maximized,
window.csd.maximized decoration,
window.csd.fullscreen,
window.csd.fullscreen decoration {{
  border-radius: 0px;
  border: none;
}}

headerbar,
.titlebar {{
  background-color: {ta};
  background-image: none;
  border-bottom: none;
  color: {fa};
  min-height: {bh}px;
  padding-top: 0px;
  padding-bottom: 0px;
  padding-right: 0px;
  border-top-left-radius: {r}px;
  border-top-right-radius: {r}px;
  box-shadow: none;
}}

headerbar:backdrop,
.titlebar:backdrop {{
  background-color: {ti};
  color: {fi};
}}

window.maximized headerbar,
window.maximized .titlebar,
window.fullscreen headerbar,
window.fullscreen .titlebar {{
  border-top-left-radius: 0px;
  border-top-right-radius: 0px;
}}

headerbar button.titlebutton,
.titlebar button.titlebutton,
windowcontrols > button {{
  min-width: {bw}px;
  min-height: {bh}px;
  margin: 0px;
  padding: 0px;
  border: none;
  border-radius: 0px;
  box-shadow: none;
  background-color: transparent;
  background-image: none;
  background-repeat: no-repeat;
  background-position: center;
  background-size: {bw}px {bh}px;
  -gtk-icon-source: none;
}}

headerbar button.titlebutton image,
.titlebar button.titlebutton image,
windowcontrols > button image {{
  opacity: 0;
  color: transparent;
}}

headerbar button.titlebutton:hover,
.titlebar button.titlebutton:hover,
windowcontrols > button:hover {{
  background-color: {hover};
}}

headerbar button.titlebutton.minimize,
.titlebar button.titlebutton.minimize,
windowcontrols > button.minimize {{
  background-image: url(\"fluent/iconify-active.svg\");
}}

headerbar button.titlebutton.minimize:backdrop,
.titlebar button.titlebutton.minimize:backdrop,
windowcontrols > button.minimize:backdrop {{
  background-image: url(\"fluent/iconify-inactive.svg\");
}}

headerbar button.titlebutton.maximize,
.titlebar button.titlebutton.maximize,
windowcontrols > button.maximize {{
  background-image: url(\"fluent/max-active.svg\");
}}

headerbar button.titlebutton.maximize:backdrop,
.titlebar button.titlebutton.maximize:backdrop,
windowcontrols > button.maximize:backdrop {{
  background-image: url(\"fluent/max-inactive.svg\");
}}

window.maximized headerbar button.titlebutton.maximize,
window.maximized .titlebar button.titlebutton.maximize,
window.maximized windowcontrols > button.maximize {{
  background-image: url(\"fluent/max_toggled-active.svg\");
}}

window.maximized headerbar button.titlebutton.maximize:backdrop,
window.maximized .titlebar button.titlebutton.maximize:backdrop,
window.maximized windowcontrols > button.maximize:backdrop {{
  background-image: url(\"fluent/max_toggled-inactive.svg\");
}}

headerbar button.titlebutton.close,
.titlebar button.titlebutton.close,
windowcontrols > button.close {{
  background-image: url(\"fluent/close-active.svg\");
  border-top-right-radius: {r_inner}px;
}}

headerbar button.titlebutton.close:backdrop,
.titlebar button.titlebutton.close:backdrop,
windowcontrols > button.close:backdrop {{
  background-image: url(\"fluent/close-inactive.svg\");
}}

headerbar button.titlebutton.close:hover,
.titlebar button.titlebutton.close:hover,
windowcontrols > button.close:hover {{
  background-color: {ch};
  background-image: url(\"fluent/close-active.svg\");
  border-top-right-radius: {r_inner}px;
}}

window.maximized headerbar button.titlebutton.close,
window.maximized .titlebar button.titlebutton.close,
window.maximized windowcontrols > button.close,
window.maximized headerbar button.titlebutton.close:hover,
window.maximized .titlebar button.titlebutton.close:hover,
window.maximized windowcontrols > button.close:hover {{
  border-top-right-radius: 0px;
}}
",
        bw = tokens.btn_width,
        bh = tokens.btn_height,
        ba = tokens.border_active,
        bi = tokens.border_inactive,
        ta = tokens.title_active_bg,
        ti = tokens.title_inactive_bg,
        fa = tokens.fg_active,
        fi = tokens.fg_inactive,
        hover = tokens.hover_bg,
        ch = tokens.close_hover_bg,
    )
}

/// Renders Firefox `chrome/userChrome.css` from `tokens`.
pub fn render_firefox_user_chrome(tokens: &FluentWindowTokens) -> String {
    let min_act = svg_data_uri(CaptionIcon::Iconify, tokens.fg_active);
    let max_act = svg_data_uri(CaptionIcon::Max, tokens.fg_active);
    let res_act = svg_data_uri(CaptionIcon::MaxToggled, tokens.fg_active);
    let cls_act = svg_data_uri(CaptionIcon::Close, tokens.fg_active);

    let min_in = svg_data_uri(CaptionIcon::Iconify, tokens.icon_inactive);
    let max_in = svg_data_uri(CaptionIcon::Max, tokens.icon_inactive);
    let res_in = svg_data_uri(CaptionIcon::MaxToggled, tokens.icon_inactive);
    let cls_in = svg_data_uri(CaptionIcon::Close, tokens.icon_inactive);

    format!(
        "\
/* ArenaDE Windows 11 Fluent Titlebar & Caption Buttons for Firefox (generated by core_ui::fluent_theme) */

#navigator-toolbox,
#TabsToolbar {{
  background-color: {ta} !important;
  background-image: none !important;
}}

:root:-moz-window-inactive #navigator-toolbox,
:root:-moz-window-inactive #TabsToolbar {{
  background-color: {ti} !important;
}}

.titlebar-buttonbox-container,
.titlebar-buttonbox {{
  margin: 0 !important;
  padding: 0 !important;
  align-items: stretch !important;
}}

.titlebar-button {{
  appearance: none !important;
  -moz-default-appearance: none !important;
  width: {bw}px !important;
  min-width: {bw}px !important;
  height: {bh}px !important;
  min-height: {bh}px !important;
  margin: 0 !important;
  padding: 0 !important;
  border: none !important;
  border-radius: 0 !important;
  box-shadow: none !important;
  background-color: transparent !important;
  background-repeat: no-repeat !important;
  background-position: center !important;
  background-size: {bw}px {bh}px !important;
}}

.titlebar-button image,
.titlebar-button > .toolbarbutton-icon {{
  list-style-image: none !important;
  display: none !important;
}}

.titlebar-min {{
  background-image: url(\"{min_act}\") !important;
}}

.titlebar-max {{
  background-image: url(\"{max_act}\") !important;
}}

.titlebar-restore {{
  background-image: url(\"{res_act}\") !important;
}}

.titlebar-close {{
  background-image: url(\"{cls_act}\") !important;
}}

:root:-moz-window-inactive .titlebar-min {{
  background-image: url(\"{min_in}\") !important;
}}

:root:-moz-window-inactive .titlebar-max {{
  background-image: url(\"{max_in}\") !important;
}}

:root:-moz-window-inactive .titlebar-restore {{
  background-image: url(\"{res_in}\") !important;
}}

:root:-moz-window-inactive .titlebar-close {{
  background-image: url(\"{cls_in}\") !important;
}}

.titlebar-button:hover {{
  background-color: {hover} !important;
}}

.titlebar-close:hover {{
  background-color: {ch} !important;
  background-image: url(\"{cls_act}\") !important;
}}
",
        ta = tokens.title_active_bg,
        ti = tokens.title_inactive_bg,
        bw = tokens.btn_width,
        bh = tokens.btn_height,
        hover = tokens.hover_bg,
        ch = tokens.close_hover_bg,
    )
}

/// Idempotently ensures `import_line` exists in a CSS file.
pub fn ensure_css_import(existing: &str, import_line: &str) -> String {
    if existing.lines().any(|l| l.trim() == import_line.trim()) {
        return existing.to_string();
    }
    let mut out = existing.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(import_line.trim());
    out.push('\n');
    out
}

/// Idempotently sets `KEY=VALUE` in an environment file such as `labwc/environment`.
pub fn ensure_env_key(existing: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();
    let target = format!("{key}={value}");
    let mut found = false;
    for line in &mut lines {
        if let Some((k, _)) = line.split_once('=') {
            if k.trim() == key {
                *line = target.clone();
                found = true;
                break;
            }
        }
    }
    if !found {
        lines.push(target);
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn write_if_changed(path: &Path, content: &str) -> Result<(), String> {
    if let Ok(prev) = std::fs::read_to_string(path) {
        if prev == content {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    std::fs::write(path, content).map_err(|e| format!("write {}: {e}", path.display()))
}

fn write_svg_set(
    dir: &Path,
    tokens: &FluentWindowTokens,
    include_hover: bool,
) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    for icon in CaptionIcon::ALL {
        let stem = icon.stem();
        write_if_changed(
            &dir.join(format!("{stem}-active.svg")),
            &render_caption_svg(icon, None, tokens.fg_active),
        )?;
        write_if_changed(
            &dir.join(format!("{stem}-inactive.svg")),
            &render_caption_svg(icon, None, tokens.icon_inactive),
        )?;
        if include_hover {
            let hover_bg = if icon == CaptionIcon::Close {
                tokens.close_hover_bg
            } else {
                tokens.hover_bg
            };
            let hover_in_bg = if icon == CaptionIcon::Close {
                tokens.close_hover_bg
            } else {
                tokens.hover_inactive_bg
            };
            write_if_changed(
                &dir.join(format!("{stem}_hover-active.svg")),
                &render_caption_svg(icon, Some(hover_bg), "#FFFFFF"),
            )?;
            write_if_changed(
                &dir.join(format!("{stem}_hover-inactive.svg")),
                &render_caption_svg(icon, Some(hover_in_bg), "#FFFFFF"),
            )?;
        }
    }
    Ok(())
}

fn xml_escape_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn insert_before_labwc_close(xml: &str, block: &str) -> String {
    if let Some(root_end) = xml
        .rfind("</labwc_config>")
        .or_else(|| xml.rfind("</openbox_config>"))
    {
        let close_tag = &xml[root_end..];
        let prefix = xml[..root_end].trim_end();
        format!("{prefix}\n{block}\n{close_tag}")
    } else {
        format!("<?xml version=\"1.0\"?>\n<labwc_config>\n{block}\n</labwc_config>\n")
    }
}

fn is_valid_labwc_rc_xml(xml: &str) -> bool {
    let has_root = matches!(
        (xml.find("<labwc_config"), xml.rfind("</labwc_config>")),
        (Some(open), Some(close)) if open < close
    ) || matches!(
        (xml.find("<openbox_config"), xml.rfind("</openbox_config>")),
        (Some(open), Some(close)) if open < close
    );
    if !has_root {
        return false;
    }
    for tag in [
        "theme",
        "keyboard",
        "windowRules",
        "core",
        "desktops",
        "libinput",
    ] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        if let Some(start) = xml.find(&open) {
            let Some(rel_end) = xml[start..].find(&close) else {
                return false;
            };
            if rel_end == 0 {
                return false;
            }
        }
    }
    true
}

fn replace_or_insert_labwc_block(xml: &str, tag: &str, block: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    if let Some(start) = xml.find(&open) {
        if let Some(rel_end) = xml[start..].find(&close) {
            let line_start = xml[..start].rfind('\n').map_or(0, |i| i + 1);
            let end = start + rel_end + close.len();
            let mut out = String::with_capacity(xml.len() + block.len());
            out.push_str(&xml[..line_start]);
            out.push_str(block);
            out.push_str(&xml[end..]);
            return out;
        }
    }
    for self_close in [format!("<{tag}/>"), format!("<{tag} />")] {
        if let Some(start) = xml.find(&self_close) {
            let line_start = xml[..start].rfind('\n').map_or(0, |i| i + 1);
            let end = start + self_close.len();
            let mut out = String::with_capacity(xml.len() + block.len());
            out.push_str(&xml[..line_start]);
            out.push_str(block);
            out.push_str(&xml[end..]);
            return out;
        }
    }
    insert_before_labwc_close(xml, block)
}

/// Ensures the Fluent theme and compositor decorations are available for applications
/// without their own window controls, preserving unrelated user configuration.
pub fn ensure_labwc_rc_xml(
    existing: &str,
    tokens: &FluentWindowTokens,
    font_family: &str,
) -> String {
    let mut xml = if existing.trim().is_empty() || !is_valid_labwc_rc_xml(existing) {
        String::from("<?xml version=\"1.0\"?>\n<labwc_config>\n</labwc_config>\n")
    } else {
        existing.to_string()
    };

    if !xml.contains("<core>") && !xml.contains("<core ") {
        xml = insert_before_labwc_close(
            &xml,
            "  <core>\n    <decoration>server</decoration>\n  </core>",
        );
    }

    let font = if font_family.trim().is_empty() {
        "Sans"
    } else {
        font_family.trim()
    };
    let font_escaped = xml_escape_attr(font);
    let theme_block = format!(
        "  <theme>\n    <name>{}</name>\n    <cornerRadius>{}</cornerRadius>\n    <keepBorder>no</keepBorder>\n    <dropShadows>yes</dropShadows>\n    <titlebar>\n      <layout>icon:iconify,max,close</layout>\n      <showTitle>yes</showTitle>\n    </titlebar>\n    <font name=\"{font_escaped}\" size=\"11\" />\n  </theme>",
        tokens.theme_name, tokens.corner_radius
    );
    xml = replace_or_insert_labwc_block(&xml, "theme", &theme_block);

    // Migrate only the decoration policy and exact rules written by older ArenaDE
    // versions. Application names alone cannot tell us whether CSD is implemented.
    if let Some(start) = xml.find("<core>") {
        if let Some(end) = xml[start..].find("</core>") {
            let core = &xml[start..start + end];
            let core = if core.contains("<decoration>") {
                core.replace(
                    "<decoration>client</decoration>",
                    "<decoration>server</decoration>",
                )
            } else {
                format!("{core}    <decoration>server</decoration>\n")
            };
            xml.replace_range(start..start + end, &core);
        }
    }
    for selector in [
        "title=\"*Mozilla Firefox*\"",
        "identifier=\"*firefox*\"",
        "identifier=\"*chromium*\"",
        "identifier=\"*chrome*\"",
        "identifier=\"*brave*\"",
        "identifier=\"*vivaldi*\"",
        "identifier=\"*code*\"",
        "identifier=\"*discord*\"",
        "identifier=\"*obsidian*\"",
        "identifier=\"*spotify*\"",
    ] {
        let legacy = format!(
            "<windowRule {selector} serverDecoration=\"no\"><action name=\"SetDecorations\" decorations=\"none\" /></windowRule>"
        );
        let compact = |text: &str| {
            text.chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
        };
        let legacy = compact(&legacy);
        let mut offset = 0;
        while let Some(start) = xml[offset..].find("<windowRule ") {
            let start = offset + start;
            let Some(end) = xml[start..].find("</windowRule>") else {
                break;
            };
            let end = start + end + "</windowRule>".len();
            if compact(&xml[start..end]) == legacy {
                xml.replace_range(start..end, "");
                offset = start;
            } else {
                offset = start + "<windowRule ".len();
            }
        }
    }

    // Browsers manage their own titlebar, tabs-in-titlebar, and caption buttons (CSD).
    let has_browser_csd_rule = |haystack: &str, ident: &str| -> bool {
        let needle = format!("identifier=\"{ident}\"");
        let mut offset = 0;
        while let Some(pos) = haystack[offset..].find("<windowRule ") {
            let start = offset + pos;
            let Some(end_rel) = haystack[start..].find('>') else {
                break;
            };
            let tag = &haystack[start..=start + end_rel];
            if tag.contains(&needle) && tag.contains("serverDecoration=\"no\"") {
                return true;
            }
            offset = start + "<windowRule ".len();
        }
        false
    };
    let mut missing_browser_rules = String::new();
    for ident in [
        "*firefox*",
        "*chromium*",
        "*chrome*",
        "*brave*",
        "*vivaldi*",
        "*microsoft-edge*",
        "*opera*",
        "*librewolf*",
        "*zen*",
    ] {
        if !has_browser_csd_rule(&xml, ident) {
            use core::fmt::Write as _;
            let _ = writeln!(
                missing_browser_rules,
                "    <windowRule identifier=\"{ident}\" serverDecoration=\"no\" />"
            );
        }
    }
    if !missing_browser_rules.is_empty() {
        if let Some(close_pos) = xml.find("</windowRules>") {
            let prefix = xml[..close_pos].trim_end();
            let suffix = &xml[close_pos..];
            xml = format!("{prefix}\n{missing_browser_rules}  {suffix}");
        } else if let Some(self_close) = xml.find("<windowRules/>").or_else(|| xml.find("<windowRules />")) {
            let tag_len = if xml[self_close..].starts_with("<windowRules/>") {
                "<windowRules/>".len()
            } else {
                "<windowRules />".len()
            };
            let block = format!("<windowRules>\n{missing_browser_rules}  </windowRules>");
            xml.replace_range(self_close..self_close + tag_len, &block);
        } else {
            let block = format!("  <windowRules>\n{missing_browser_rules}  </windowRules>");
            xml = insert_before_labwc_close(&xml, &block);
        }
    }

    if !xml.contains("<keyboard>") && !xml.contains("<keyboard/>") {
        let kb = "\
  <keyboard>
    <default/>
    <keybind key=\"Super_L\" onRelease=\"yes\">
      <action name=\"Execute\" command=\"rx-menu\"/>
    </keybind>
    <keybind key=\"Super_R\" onRelease=\"yes\">
      <action name=\"Execute\" command=\"rx-menu\"/>
    </keybind>
    <keybind key=\"Print\">
      <action name=\"Execute\" command=\"rx-shot\"/>
    </keybind>
    <keybind key=\"C-A-t\">
      <action name=\"Execute\" command=\"rx-terminal\"/>
    </keybind>
    <keybind key=\"W-z\">
      <action name=\"Execute\" command=\"rx-snap\"/>
    </keybind>
  </keyboard>";
        xml = insert_before_labwc_close(&xml, kb);
    }

    if !xml.ends_with('\n') {
        xml.push('\n');
    }
    xml
}

/// CSS follows Firefox's live theme attribute: no watcher or preference polling.
fn render_firefox_appearance(
    tokens: &FluentWindowTokens,
    cfg: &ArenaConfig,
    config_dir: &Path,
) -> String {
    if cfg.browser_appearance == BrowserAppearance::Own {
        return format!("{FIREFOX_CSS_MARKER}\n/* Browser appearance is owned by the user. */\n");
    }
    let mut css = render_firefox_user_chrome(tokens);
    if cfg.window_material.kind.uses_texture() {
        let uri = crate::materials::material_uri(&config_dir.join("arenade/materials/mica.png"));
        let c = cfg.theme.bg_window;
        let alpha = f32::from(cfg.window_material.opacity.min(100)) / 100.0;
        use std::fmt::Write;
        let _ = writeln!(css,
            "\n/* Arena shared CPU titlebar material */\n#navigator-toolbox,\n:root:-moz-window-inactive #navigator-toolbox {{\n  background-image: linear-gradient(rgba({}, {}, {}, {alpha:.2}), rgba({}, {}, {}, {alpha:.2})), url(\"{uri}\") !important;\n  background-size: cover !important;\n}}\n#TabsToolbar,\n:root:-moz-window-inactive #TabsToolbar {{\n  background-color: transparent !important;\n  background-image: none !important;\n}}", c.r, c.g, c.b, c.r, c.g, c.b);
    }
    if cfg.browser_appearance == BrowserAppearance::Automatic {
        // All our selectors, including inactive states and caption buttons, must
        // stop matching when a WebExtension theme becomes effective. lwtheme
        // also covers themes consisting only of colors (without a header image).
        let mut scoped = String::with_capacity(css.len() + 2048);
        for line in css.lines() {
            if line.starts_with(":root") {
                scoped.push_str(&line.replacen(":root", ":root:not([lwtheme])", 1));
            } else {
                if line.starts_with(['#', '.']) {
                    scoped.push_str(":root:not([lwtheme]) ");
                }
                scoped.push_str(line);
            }
            scoped.push('\n');
        }
        css = scoped;
    }
    css
}

const FIREFOX_CSS_MARKER: &str = "/* ArenaDE Windows 11 Fluent Titlebar & Caption Buttons for Firefox (generated by core_ui::fluent_theme) */";

// Older versions wrote their generated CSS directly into userChrome.css. Remove
// that known block, preserving anything the user appended before or after it.
fn detach_legacy_firefox_css(existing: &str) -> String {
    let Some(start) = existing.find(FIREFOX_CSS_MARKER) else {
        return existing.into();
    };
    let Some(last_rule) = existing[start..].find(".titlebar-close:hover {") else {
        return existing.into();
    };
    let Some(close) = existing[start + last_rule..].find('}') else {
        return existing.into();
    };
    let mut end = start + last_rule + close + 1;
    let tail = existing[end..].trim_start();
    let material_marker = "/* Arena shared CPU titlebar material */";
    if tail.starts_with(material_marker) {
        let offset = existing[end..].len() - tail.len();
        let mut rule_end = end + offset + material_marker.len();
        // The legacy material block contained exactly two rules.
        for _ in 0..2 {
            let Some(close) = existing[rule_end..].find('}') else {
                return existing.into();
            };
            rule_end += close + 1;
        }
        end = rule_end;
    }
    format!("{}{}", &existing[..start], &existing[end..])
}

fn has_firefox_pref(text: &str, key: &str) -> bool {
    text.lines().any(|line| {
        let Some(rest) = line.trim_start().strip_prefix("user_pref") else {
            return false;
        };
        let Some(rest) = rest.trim_start().strip_prefix('(') else {
            return false;
        };
        let rest = rest.trim_start();
        let Some(quote @ ('"' | '\'')) = rest.chars().next() else {
            return false;
        };
        let Some((name, _)) = rest[1..].split_once(quote) else {
            return false;
        };
        name == key
    })
}

fn read_optional_text(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("read {}: {error}", path.display())),
    }
}

fn write_browser_text(path: &Path, previous: &str, next: &str) -> Result<(), String> {
    if previous == next {
        return Ok(());
    }
    let backup = path.with_extension("arenade-appearance.bak");
    if path.is_file() && !backup.exists() {
        std::fs::copy(path, backup)
            .map_err(|error| format!("backup {}: {error}", path.display()))?;
    }
    let parent = path
        .parent()
        .ok_or("browser file has no parent directory")?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    if path.is_file() {
        temp.as_file()
            .set_permissions(
                std::fs::metadata(path)
                    .map_err(|error| error.to_string())?
                    .permissions(),
            )
            .map_err(|error| error.to_string())?;
    }
    use std::io::Write;
    temp.write_all(next.as_bytes())
        .map_err(|error| error.to_string())?;
    temp.persist(path).map_err(|error| error.to_string())?;
    Ok(())
}

fn sync_firefox_profile(path: &Path, css: &str, mode: BrowserAppearance) -> Result<(), String> {
    let chrome_dir = path.join("chrome");
    let css_path = chrome_dir.join("userChrome.css");
    let previous = read_optional_text(&css_path)?;
    let generated_path = chrome_dir.join("arenade-fluent.css");
    let old_generated = read_optional_text(&generated_path)?;
    let owned = previous.contains(FIREFOX_CSS_MARKER) || old_generated.contains(FIREFOX_CSS_MARKER);
    let cleaned = detach_legacy_firefox_css(&previous);
    let cleaned = cleaned
        .lines()
        .filter(|line| line.trim() != "@import 'arenade-fluent.css';")
        .collect::<Vec<_>>()
        .join("\n");
    let next = format!(
        "@import 'arenade-fluent.css';\n{cleaned}{}",
        if cleaned.is_empty() { "" } else { "\n" }
    );
    write_if_changed(&generated_path, css)?;
    write_browser_text(&css_path, &previous, &next)?;

    if path.join("lock").symlink_metadata().is_ok()
        || path.join("parent.lock").symlink_metadata().is_ok()
    {
        eprintln!(
            "ArenaDE: Firefox en uso; preferencias iniciales pendientes para {}",
            path.display()
        );
        return Ok(());
    }
    let user_path = path.join("user.js");
    let user_previous = read_optional_text(&user_path)?;
    let mut user_next = user_previous.clone();
    let migration_marker = path.join(".arenade-browser-appearance-v1");
    let csd_marker = path.join(".arenade-browser-csd-v2");
    let initialized = read_optional_text(&migration_marker)?.starts_with("initialized");
    let release_legacy = owned && !migration_marker.exists();
    if release_legacy {
        // Release only the exact assignments written by older ArenaDE. Their
        // effective values in prefs.js and unrelated user.js entries survive.
        user_next = user_previous
            .lines()
            .filter(|line| {
                !matches!(line.trim(),
            "user_pref(\"browser.tabs.inTitlebar\", 0);" |
            "user_pref(\"toolkit.legacyUserProfileCustomizations.stylesheets\", true);"
        )
            })
            .collect::<Vec<_>>()
            .join("\n");
        if !user_next.is_empty() {
            user_next.push('\n');
        }
    }
    let prefs_path = path.join("prefs.js");
    let prefs_previous = read_optional_text(&prefs_path)?;
    let mut prefs_next = prefs_previous.clone();
    // Migrate profiles previously seeded with browser.tabs.inTitlebar = 0 back to
    // browser-managed CSD (1) once, then leave subsequent user choices untouched.
    if migration_marker.exists() && !csd_marker.exists() {
        let had_trailing_nl = prefs_next.ends_with('\n');
        let mut migrated = prefs_next
            .lines()
            .map(|line| {
                if line.trim() == "user_pref(\"browser.tabs.inTitlebar\", 0);" {
                    "user_pref(\"browser.tabs.inTitlebar\", 1);"
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        if had_trailing_nl && !migrated.is_empty() {
            migrated.push('\n');
        }
        prefs_next = migrated;
    }
    // Seed defaults once, without user.js overrides that would undo later GUI
    // changes every time Firefox starts. A user's explicit 0/false is respected.
    if !initialized && (mode != BrowserAppearance::Own || release_legacy) {
        for (key, value) in [
            ("browser.tabs.inTitlebar", "1"),
            (
                "toolkit.legacyUserProfileCustomizations.stylesheets",
                "true",
            ),
        ] {
            let legacy_assignment = format!("user_pref(\"{key}\", {value});");
            if mode == BrowserAppearance::Own
                && !user_previous
                    .lines()
                    .any(|line| line.trim() == legacy_assignment)
            {
                continue;
            }
            if !has_firefox_pref(&user_next, key) && !has_firefox_pref(&prefs_next, key) {
                if !prefs_next.is_empty() && !prefs_next.ends_with('\n') {
                    prefs_next.push('\n');
                }
                use std::fmt::Write;
                let _ = writeln!(prefs_next, "user_pref(\"{key}\", {value});");
            }
        }
    }
    write_browser_text(&prefs_path, &prefs_previous, &prefs_next)?;
    write_browser_text(&user_path, &user_previous, &user_next)?;
    write_if_changed(
        &migration_marker,
        if initialized || mode != BrowserAppearance::Own {
            "initialized; legacy overrides released; preferences belong to the user.\n"
        } else {
            "legacy overrides released; preferences belong to the user.\n"
        },
    )?;
    write_if_changed(
        &csd_marker,
        "Browser-managed CSD titlebar preference belongs to the user.\n",
    )
}

// Firefox can register profiles outside its default directory (profiles.ini).
fn firefox_profiles(home: &Path) -> Vec<std::path::PathBuf> {
    let mut profiles = Vec::new();
    for root in [
        home.join(".mozilla/firefox"),
        home.join("snap/firefox/common/.mozilla/firefox"),
        home.join(".var/app/org.mozilla.firefox/.mozilla/firefox"),
    ] {
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir()
                    && (path.join("prefs.js").is_file() || path.join("user.js").is_file())
                {
                    profiles.push(path);
                }
            }
        }
        let ini = std::fs::read_to_string(root.join("profiles.ini")).unwrap_or_default();
        for section in ini.split('[').skip(1) {
            let Some((name, body)) = section.split_once(']') else {
                continue;
            };
            if !name.starts_with("Profile") {
                continue;
            }
            let mut path = None;
            let mut relative = true;
            for line in body.lines() {
                if let Some((key, value)) = line.split_once('=') {
                    match key.trim() {
                        "Path" => path = Some(value.trim()),
                        "IsRelative" => relative = value.trim() != "0",
                        _ => {}
                    }
                }
            }
            if let Some(path) = path.filter(|path| !path.is_empty()) {
                let path = if relative {
                    root.join(path)
                } else {
                    std::path::PathBuf::from(path)
                };
                if path.is_dir() {
                    profiles.push(path);
                }
            }
        }
    }
    profiles.sort();
    profiles.dedup();
    profiles
}

/// Synchronizes the ArenaDE Fluent theme (`labwc`, GTK3, GTK4, and Firefox) from Rust tokens.
pub fn sync_fluent_theme_in(
    home_dir: &Path,
    config_dir: &Path,
    cfg: &ArenaConfig,
) -> Result<(), String> {
    let tokens = FluentWindowTokens::from_config(cfg);
    let themerc = render_labwc_themerc(&tokens);

    // 1. labwc theme + openbox-3 fallback + themerc-override
    let theme_root = home_dir.join(".local/share/themes").join(tokens.theme_name);
    let labwc_theme_dir = theme_root.join("labwc");
    let openbox_theme_dir = theme_root.join("openbox-3");
    write_if_changed(&labwc_theme_dir.join("themerc"), &themerc)?;
    write_svg_set(&labwc_theme_dir, &tokens, true)?;
    write_if_changed(&openbox_theme_dir.join("themerc"), &themerc)?;
    write_if_changed(&config_dir.join("labwc/themerc-override"), &themerc)?;

    // 2. labwc/environment & labwc/rc.xml
    let env_path = config_dir.join("labwc/environment");
    let env_prev = std::fs::read_to_string(&env_path).unwrap_or_default();
    let env_next = ensure_env_key(&env_prev, "MOZ_ENABLE_WAYLAND", "1");
    let env_next = ensure_env_key(&env_next, "MOZ_GTK_TITLEBAR_DECORATION", "client");
    let cursor_theme = cfg.cursor_theme.as_str().trim();
    let env_next = if !cursor_theme.is_empty() {
        ensure_env_key(&env_next, "XCURSOR_THEME", cursor_theme)
    } else {
        env_next
    };
    let cursor_size = cfg.cursor_size.clamp(12, 96).to_string();
    let env_next = ensure_env_key(&env_next, "XCURSOR_SIZE", &cursor_size);
    write_if_changed(&env_path, &env_next)?;

    let rc_path = config_dir.join("labwc/rc.xml");
    let rc_prev = std::fs::read_to_string(&rc_path).unwrap_or_default();
    if !rc_prev.trim().is_empty() && !is_valid_labwc_rc_xml(&rc_prev) {
        let _ = write_if_changed(&config_dir.join("labwc/rc.xml.broken.bak"), &rc_prev);
    }
    let rc_next = ensure_labwc_rc_xml(&rc_prev, &tokens, cfg.font_family.as_str());
    write_if_changed(&rc_path, &rc_next)?;

    // 3. GTK3 & GTK4 CSD stylesheets + vector SVGs
    let gtk_css_body = render_gtk_fluent_css(&tokens);
    for sub in ["gtk-3.0", "gtk-4.0"] {
        let gtk_dir = config_dir.join(sub);
        write_if_changed(&gtk_dir.join("arenade-fluent.css"), &gtk_css_body)?;
        write_svg_set(&gtk_dir.join("fluent"), &tokens, false)?;
        let main_css_path = gtk_dir.join("gtk.css");
        let main_prev = std::fs::read_to_string(&main_css_path).unwrap_or_default();
        let main_next = ensure_css_import(&main_prev, "@import 'arenade-fluent.css';");
        write_if_changed(&main_css_path, &main_next)?;
    }

    // 4. Browser content appearance is independent of compositor decorations.
    let chrome_css = render_firefox_appearance(&tokens, cfg, config_dir);
    for path in firefox_profiles(home_dir) {
        sync_firefox_profile(&path, &chrome_css, cfg.browser_appearance)?;
    }

    crate::browser_frame::sync_brave_frames(config_dir, cfg.browser_appearance)?;
    Ok(())
}

fn round_corner_pair(canvas: &mut SurfaceCanvas, radius: f32, top: bool) {
    let w = canvas.width() as i32;
    let h = canvas.height() as i32;
    if w < 16 || h < 8 || radius <= 0.5 {
        return;
    }
    let r_ceil = (radius.ceil() as i32 + 1).min(w / 2).min(h);
    let data = canvas.pixmap_mut().data_mut();
    let stride = w as usize * 4;
    let (y0, y1, cy) = if top {
        (0, r_ceil, radius)
    } else {
        (h - r_ceil, h, h as f32 - radius)
    };
    let corners = [(0, r_ceil, radius), (w - r_ceil, w, w as f32 - radius)];

    for (x_start, x_end, cx) in corners {
        for py in y0..y1 {
            let dy = (py as f32 + 0.5 - cy).abs();
            for px in x_start..x_end {
                let dx = (px as f32 + 0.5 - cx).abs();
                let dist = dx.hypot(dy) - radius;
                if dist >= 0.5 {
                    let off = py as usize * stride + px as usize * 4;
                    data[off] = 0;
                    data[off + 1] = 0;
                    data[off + 2] = 0;
                    data[off + 3] = 0;
                } else if dist > -0.5 {
                    let cov = (0.5 - dist).clamp(0.0, 1.0);
                    let off = py as usize * stride + px as usize * 4;
                    data[off] = (f32::from(data[off]) * cov).round() as u8;
                    data[off + 1] = (f32::from(data[off + 1]) * cov).round() as u8;
                    data[off + 2] = (f32::from(data[off + 2]) * cov).round() as u8;
                    data[off + 3] = (f32::from(data[off + 3]) * cov).round() as u8;
                }
            }
        }
    }
}

/// Applies crisp anti-aliased Windows 11 rounded outer window corners and a 1px border.
pub fn apply_rounded_window_corners(
    canvas: &mut SurfaceCanvas,
    radius: f32,
    border_color: ColorRgba,
) {
    let w = canvas.width() as i32;
    let h = canvas.height() as i32;
    if w < 16 || h < 16 || radius <= 0.5 {
        return;
    }
    canvas.stroke_rounded_rect(
        UiRect::new(0.5, 0.5, w as f32 - 1.0, h as f32 - 1.0),
        radius,
        1.0,
        border_color,
    );
    round_corner_pair(canvas, radius, true);
    round_corner_pair(canvas, radius, false);
}

/// Applies rounded outer corners and a 1px border across a split caption (`top`) and body (`bottom`).
pub fn apply_rounded_top_bottom_corners(
    top: &mut SurfaceCanvas,
    bottom: &mut SurfaceCanvas,
    radius: f32,
    border_color: ColorRgba,
) {
    let w = top.width().min(bottom.width()) as f32;
    let top_h = top.height() as f32;
    let total_h = top_h + bottom.height() as f32;
    if w < 16.0 || total_h < 16.0 || radius <= 0.5 {
        return;
    }
    top.stroke_rounded_rect(
        UiRect::new(0.5, 0.5, w - 1.0, total_h - 1.0),
        radius,
        1.0,
        border_color,
    );
    bottom.stroke_rounded_rect(
        UiRect::new(0.5, -top_h + 0.5, w - 1.0, total_h - 1.0),
        radius,
        1.0,
        border_color,
    );
    round_corner_pair(top, radius, true);
    round_corner_pair(bottom, radius, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_fluent_theme_generates_all_targets_and_is_idempotent() {
        let tmp = std::env::temp_dir().join(format!("arenade_fluent_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let cfg_dir = tmp.join(".config");
        let ff_profile = tmp.join(".mozilla/firefox/test.default-esr");
        std::fs::create_dir_all(&ff_profile).unwrap();
        std::fs::write(ff_profile.join("prefs.js"), "// test\n").unwrap();
        std::fs::write(ff_profile.join("user.js"), "user_pref(\"privacy.donottrackheader.enabled\", true);\nuser_pref(\"browser.tabs.inTitlebar\", 1);\nuser_pref(\"browser.tabs.inTitlebar\", 2);\n").unwrap();
        std::fs::create_dir_all(ff_profile.join("chrome")).unwrap();
        std::fs::write(
            ff_profile.join("chrome/userChrome.css"),
            "/* custom */\n#urlbar { color: red; }\n",
        )
        .unwrap();
        std::fs::create_dir_all(cfg_dir.join("gtk-3.0")).unwrap();
        std::fs::write(cfg_dir.join("gtk-3.0/gtk.css"), "@import 'colors.css';\n").unwrap();

        let cfg = ArenaConfig::default();
        sync_fluent_theme_in(&tmp, &cfg_dir, &cfg).unwrap();

        let labwc_dir = tmp.join(".local/share/themes/ArenaDE-Fluent-Dark/labwc");
        assert!(labwc_dir.join("themerc").is_file());
        assert!(labwc_dir.join("close-active.svg").is_file());
        assert!(labwc_dir.join("close_hover-active.svg").is_file());
        assert!(labwc_dir.join("max_toggled_hover-inactive.svg").is_file());
        assert!(cfg_dir.join("labwc/themerc-override").is_file());

        let env = std::fs::read_to_string(cfg_dir.join("labwc/environment")).unwrap();
        assert!(env.contains("MOZ_ENABLE_WAYLAND=1"));
        assert!(env.contains("MOZ_GTK_TITLEBAR_DECORATION=client"));
        assert!(env.contains("XCURSOR_THEME=capitaine-cursors"));
        assert!(env.contains("XCURSOR_SIZE=24"));

        let rc_xml = std::fs::read_to_string(cfg_dir.join("labwc/rc.xml")).unwrap();
        assert!(rc_xml.contains("<name>ArenaDE-Fluent-Dark</name>"));
        assert!(rc_xml.contains("<decoration>server</decoration>"));
        assert!(rc_xml.contains(r#"<windowRule identifier="*brave*" serverDecoration="no" />"#));
        assert!(rc_xml.contains(r#"<windowRule identifier="*firefox*" serverDecoration="no" />"#));
        assert!(!rc_xml.contains("SetDecorations"));

        let gtk3_css = std::fs::read_to_string(cfg_dir.join("gtk-3.0/gtk.css")).unwrap();
        assert!(gtk3_css.contains("@import 'colors.css';"));
        assert!(gtk3_css.contains("@import 'arenade-fluent.css';"));
        assert!(cfg_dir.join("gtk-4.0/arenade-fluent.css").is_file());
        assert!(cfg_dir.join("gtk-4.0/fluent/close-active.svg").is_file());

        let user_js = std::fs::read_to_string(ff_profile.join("user.js")).unwrap();
        assert!(!user_js.contains("toolkit.legacyUserProfileCustomizations.stylesheets"));
        assert!(user_js.contains("user_pref(\"browser.tabs.inTitlebar\", 1);"));
        assert!(user_js.contains("user_pref(\"browser.tabs.inTitlebar\", 2);"));
        let prefs_js = std::fs::read_to_string(ff_profile.join("prefs.js")).unwrap();
        assert!(prefs_js
            .contains("user_pref(\"toolkit.legacyUserProfileCustomizations.stylesheets\", true);"));
        assert!(user_js.contains("user_pref(\"privacy.donottrackheader.enabled\", true);"));
        let custom_css = std::fs::read_to_string(ff_profile.join("chrome/userChrome.css")).unwrap();
        assert_eq!(
            custom_css,
            "@import 'arenade-fluent.css';\n/* custom */\n#urlbar { color: red; }\n"
        );
        let user_chrome =
            std::fs::read_to_string(ff_profile.join("chrome/arenade-fluent.css")).unwrap();
        assert!(user_chrome.contains(".titlebar-button"));
        assert!(user_chrome.contains("Arena shared CPU titlebar material"));
        assert!(user_chrome.contains("mica.png"));
        assert!(user_chrome.contains("#C42B1C"));

        // Second pass must be idempotent (no duplicate lines).
        sync_fluent_theme_in(&tmp, &cfg_dir, &cfg).unwrap();
        let gtk3_css_2 = std::fs::read_to_string(cfg_dir.join("gtk-3.0/gtk.css")).unwrap();
        assert_eq!(gtk3_css_2.matches("arenade-fluent.css").count(), 1);
        let user_js_2 = std::fs::read_to_string(ff_profile.join("user.js")).unwrap();
        assert_eq!(user_js_2, user_js);
        let env_2 = std::fs::read_to_string(cfg_dir.join("labwc/environment")).unwrap();
        assert_eq!(env_2.matches("MOZ_GTK_TITLEBAR_DECORATION=").count(), 1);
        assert_eq!(env_2.matches("XCURSOR_THEME=").count(), 1);
        assert_eq!(env_2.matches("XCURSOR_SIZE=").count(), 1);
        let rc_xml_2 = std::fs::read_to_string(cfg_dir.join("labwc/rc.xml")).unwrap();
        assert_eq!(rc_xml_2.matches("<theme>").count(), 1);
        assert_eq!(rc_xml, rc_xml_2);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn automatic_firefox_scopes_every_rule_to_windows_without_custom_themes() {
        let cfg = ArenaConfig::default();
        let css =
            render_firefox_appearance(&FluentWindowTokens::dark(), &cfg, Path::new("/tmp/test"));
        let mut selectors = 0;
        for line in css.lines().filter(|line| line.starts_with(['#', '.', ':'])) {
            assert!(
                line.starts_with(":root:not([lwtheme])"),
                "ungated rule: {line}"
            );
            selectors += 1;
        }
        assert!(selectors > 10);
        assert!(css.contains("mica.png"));
        let mut cfg = cfg;
        cfg.browser_appearance = BrowserAppearance::Arena;
        let css =
            render_firefox_appearance(&FluentWindowTokens::dark(), &cfg, Path::new("/tmp/test"));
        assert!(!css.contains("not([lwtheme])"));
        cfg.browser_appearance = BrowserAppearance::Own;
        let css =
            render_firefox_appearance(&FluentWindowTokens::dark(), &cfg, Path::new("/tmp/test"));
        assert!(!css.contains("!important"));
        assert!(!css.contains("mica.png"));
    }

    #[test]
    fn firefox_releases_legacy_overrides_and_preserves_later_user_choices() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path();
        let chrome = profile.join("chrome");
        std::fs::create_dir_all(&chrome).unwrap();
        let custom_css = "/* my theme */\n#urlbar { color: red !important; }\n";
        let legacy = render_firefox_user_chrome(&FluentWindowTokens::dark());
        std::fs::write(
            chrome.join("userChrome.css"),
            format!("{legacy}{custom_css}"),
        )
        .unwrap();
        std::fs::write(profile.join("user.js"), "user_pref(\"browser.tabs.inTitlebar\", 0);\nuser_pref(\"toolkit.legacyUserProfileCustomizations.stylesheets\", true);\nuser_pref(\"privacy.donottrackheader.enabled\", true);\n").unwrap();
        // A newer user choice in prefs.js must survive releasing the old override.
        let prefs = "user_pref(\"browser.tabs.inTitlebar\", 1);\nuser_pref(\"toolkit.legacyUserProfileCustomizations.stylesheets\", false);\n";
        std::fs::write(profile.join("prefs.js"), prefs).unwrap();
        sync_firefox_profile(profile, "/* automatic */\n", BrowserAppearance::Automatic).unwrap();
        assert_eq!(
            std::fs::read_to_string(profile.join("prefs.js")).unwrap(),
            prefs
        );
        assert!(std::fs::read_to_string(chrome.join("userChrome.css"))
            .unwrap()
            .contains(custom_css));
        assert!(!std::fs::read_to_string(chrome.join("userChrome.css"))
            .unwrap()
            .contains(".titlebar-close:hover"));
        assert!(!std::fs::read_to_string(profile.join("user.js"))
            .unwrap()
            .contains("inTitlebar"));
        // Do not mistake a later identical-looking user assignment for our legacy defaults.
        std::fs::write(
            profile.join("user.js"),
            "user_pref(\"browser.tabs.inTitlebar\", 0);\n",
        )
        .unwrap();
        sync_firefox_profile(profile, "/* own */\n", BrowserAppearance::Own).unwrap();
        assert!(std::fs::read_to_string(profile.join("user.js"))
            .unwrap()
            .contains("inTitlebar"));
        assert_eq!(
            std::fs::read_to_string(profile.join("prefs.js")).unwrap(),
            prefs
        );
    }

    #[test]
    fn fresh_firefox_seeds_defaults_in_prefs_instead_of_permanent_user_overrides() {
        let tmp = tempfile::tempdir().unwrap();
        sync_firefox_profile(
            tmp.path(),
            "/* automatic */\n",
            BrowserAppearance::Automatic,
        )
        .unwrap();
        let path = tmp.path().join("prefs.js");
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("user_pref(\"browser.tabs.inTitlebar\", 1);"));
        assert!(tmp.path().join(".arenade-browser-csd-v2").is_file());
        std::fs::write(&path, "user_pref(\"browser.tabs.inTitlebar\", 0);\n").unwrap();
        sync_firefox_profile(
            tmp.path(),
            "/* automatic */\n",
            BrowserAppearance::Automatic,
        )
        .unwrap();
        let prefs = std::fs::read_to_string(&path).unwrap();
        assert!(prefs.contains("user_pref(\"browser.tabs.inTitlebar\", 0);"));
        assert!(!prefs.contains("user_pref(\"browser.tabs.inTitlebar\", 1);"));
        // Firefox omits preferences reset to their defaults. Absence after
        // initialization is a user choice too, not an invitation to reseed.
        std::fs::write(&path, "// reset by the browser\n").unwrap();
        sync_firefox_profile(
            tmp.path(),
            "/* automatic */\n",
            BrowserAppearance::Automatic,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "// reset by the browser\n"
        );
    }

    #[test]
    fn legacy_v1_firefox_profile_migrates_in_titlebar_to_csd_once() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(".arenade-browser-appearance-v1"),
            "initialized; legacy overrides released; preferences belong to the user.\n",
        )
        .unwrap();
        let prefs_path = tmp.path().join("prefs.js");
        std::fs::write(&prefs_path, "user_pref(\"browser.tabs.inTitlebar\", 0);\n").unwrap();
        sync_firefox_profile(
            tmp.path(),
            "/* automatic */\n",
            BrowserAppearance::Automatic,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&prefs_path).unwrap(),
            "user_pref(\"browser.tabs.inTitlebar\", 1);\n"
        );
        assert!(tmp.path().join(".arenade-browser-csd-v2").is_file());
        // Subsequent user choice is preserved.
        std::fs::write(&prefs_path, "user_pref(\"browser.tabs.inTitlebar\", 0);\n").unwrap();
        sync_firefox_profile(
            tmp.path(),
            "/* automatic */\n",
            BrowserAppearance::Automatic,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&prefs_path).unwrap(),
            "user_pref(\"browser.tabs.inTitlebar\", 0);\n"
        );
    }

    #[test]
    fn firefox_discovers_external_and_snap_profiles_without_touching_other_directories() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = home.path().join(".mozilla/firefox");
        std::fs::create_dir_all(root.join("cache")).unwrap();
        std::fs::write(
            root.join("profiles.ini"),
            format!(
                "[Profile0]\nIsRelative=0\nPath={}\n",
                outside.path().display()
            ),
        )
        .unwrap();
        let snap = home
            .path()
            .join("snap/firefox/common/.mozilla/firefox/example.default");
        std::fs::create_dir_all(&snap).unwrap();
        std::fs::write(snap.join("prefs.js"), "").unwrap();
        let profiles = firefox_profiles(home.path());
        assert!(profiles.contains(&outside.path().to_path_buf()));
        assert!(profiles.contains(&snap));
        assert_eq!(profiles.len(), 2);
    }

    #[test]
    fn labwc_migrates_legacy_rules_without_removing_custom_rules() {
        let existing = r#"<labwc_config>
<core><decoration>client</decoration><gap>7</gap></core>
<windowRules>
<windowRule identifier="*brave*" serverDecoration="no">
  <action name="SetDecorations" decorations="none" />
</windowRule>
<windowRule title="*Mozilla Firefox*" serverDecoration="no"><action name="SetDecorations" decorations="none" /></windowRule>
<windowRule identifier="*code*" serverDecoration="no"><action name="SetDecorations" decorations="none" /></windowRule>
<windowRule identifier="custom" serverDecoration="no" />
<windowRule identifier="*brave*"><action name="MoveToDesktop" to="2" /></windowRule>
</windowRules>
</labwc_config>"#;
        let tokens = FluentWindowTokens::dark();
        let updated = ensure_labwc_rc_xml(existing, &tokens, "Sans");
        assert!(updated.contains("<decoration>server</decoration><gap>7</gap>"));
        assert!(!updated.contains("SetDecorations"));
        assert!(updated.contains(r#"<windowRule identifier="*brave*" serverDecoration="no" />"#));
        assert!(updated.contains(r#"<windowRule identifier="*firefox*" serverDecoration="no" />"#));
        assert!(!updated.contains(r#"identifier="*code*"#));
        assert!(updated.contains(r#"identifier="custom" serverDecoration="no""#));
        assert!(updated.contains(r#"name="MoveToDesktop" to="2""#));
        assert_eq!(updated, ensure_labwc_rc_xml(&updated, &tokens, "Sans"));
    }

    #[test]
    fn ensure_labwc_rc_xml_preserves_keyboard_and_libinput() {
        let existing = "\
<?xml version=\"1.0\"?>
<labwc_config>
  <theme/>
  <keyboard>
    <default/>
  </keyboard>
  <libinput>
    <device category=\"touchpad\">
      <tap>yes</tap>
    </device>
  </libinput>
</labwc_config>
";
        let tokens = FluentWindowTokens::dark();
        let updated = ensure_labwc_rc_xml(existing, &tokens, "Hack Nerd Font");
        assert!(updated.contains("<name>ArenaDE-Fluent-Dark</name>"));
        assert!(updated.contains("<font name=\"Hack Nerd Font\" size=\"11\" />"));
        assert!(updated.contains("<keyboard>\n    <default/>\n  </keyboard>"));
        assert!(updated.contains("<tap>yes</tap>"));
        assert_eq!(updated.matches("<theme>").count(), 1);
    }

    #[test]
    fn ensure_labwc_rc_xml_repairs_broken_xml_and_adds_wayland_shortcuts() {
        let broken = "<labwc_config>\n  <keyboard>\n    <keybind key=\"Print\">\n";
        let tokens = FluentWindowTokens::dark();
        let repaired = ensure_labwc_rc_xml(broken, &tokens, "Sans");
        assert!(is_valid_labwc_rc_xml(&repaired));
        assert!(repaired.contains("<name>ArenaDE-Fluent-Dark</name>"));
        assert!(repaired.contains("<decoration>server</decoration>"));
        assert!(repaired.contains(r#"key="Print""#));
        assert!(repaired.contains(r#"command="rx-shot""#));
    }
}
