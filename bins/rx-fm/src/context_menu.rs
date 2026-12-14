#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use core_arena::{Bump, InlineStr};
use core_ui::{
    draw_fluent_icon, run_xdg_app_csd, ArenaConfig, ButtonVariant, ButtonWidget, FluentIcon,
    IconCache, InputState, SurfaceCanvas, TextAlign, TextEngine, TextInputWidget, Theme, UiRect,
    WakeHandle, WindowCommand, XdgAppHandler, XdgWindowConfig,
};

use crate::theme_win11::FmPalette;
use crate::FmApp;
pub(crate) use core_ui::context_menu::ContextMenu;

pub(crate) fn can_rotate(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ["png", "jpg", "jpeg", "bmp"]
                .iter()
                .any(|supported| ext.eq_ignore_ascii_case(supported))
        })
}

pub(crate) fn rotate_image(path: &std::path::Path, clockwise: bool) -> Result<(), String> {
    let run = || -> Result<(), Box<dyn std::error::Error>> {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.file_type().is_file() || !can_rotate(path) {
            return Err("No es una imagen compatible".into());
        }
        let mut reader = image::ImageReader::open(path)?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let source = reader.decode()?;
        let rotated = if clockwise {
            source.rotate90()
        } else {
            source.rotate270()
        };
        let parent = path.parent().ok_or("Ruta sin directorio")?;
        let mut pending = tempfile::NamedTempFile::new_in(parent)?;
        rotated.write_to(pending.as_file_mut(), image::ImageFormat::from_path(path)?)?;
        pending.as_file().set_permissions(metadata.permissions())?;
        pending.persist(path)?;
        Ok(())
    };
    run().map_err(|error| error.to_string())
}

impl FmApp {
    pub(crate) fn launch_context_extension(&mut self, index: usize) {
        let dir = self.tab().cwd.clone();
        self.launch_context_extension_in(index, &dir);
    }

    pub(crate) fn launch_context_extension_in(&mut self, index: usize, dir: &std::path::Path) {
        let argv = self
            .context_menu
            .extensions
            .iter()
            .map(|(_, e)| e)
            .nth(index)
            .and_then(|extension| {
                core_ui::applications::desktop_exec(
                    extension.exec.as_str(),
                    extension.app_name.as_str(),
                    "",
                    Some(std::path::Path::new(extension.desktop_path.as_str())),
                )
            });
        if let Some(argv) = argv {
            if let Some((program, args)) = argv.split_first() {
                if let Err(error) = std::process::Command::new(program)
                    .args(args)
                    .current_dir(dir)
                    .spawn()
                {
                    self.set_status(&error.to_string());
                }
            }
        }
    }

    pub(crate) fn open_context_settings(&mut self, extensions: bool) {
        self.context_settings_request = Some(extensions);
        self.schedule_redraw();
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OpenWithApp {
    pub id: core_arena::InlineStr<96>,
    pub name: core_arena::InlineStr<64>,
    pub desktop_path: core_arena::InlineStr<192>,
    pub exec: core_arena::InlineStr<192>,
    pub icon: core_arena::InlineStr<96>,
    pub is_default: bool,
    pub is_suggested: bool,
}

pub(crate) fn guess_mime_type(path: &std::path::Path) -> core_arena::InlineStr<96> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    let mime = match ext.as_deref() {
        Some("txt" | "log" | "md" | "markdown" | "rst" | "ini" | "cfg" | "conf") => "text/plain",
        Some(
            "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "h" | "cpp" | "hpp" | "go" | "java"
            | "sh" | "bash" | "zsh",
        ) => "text/plain",
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("yaml" | "yml") => "application/yaml",
        Some("toml") => "application/toml",
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("csv") => "text/csv",
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("ai" | "eps" | "ps") => "application/postscript",
        Some("psd") => "image/vnd.adobe.photoshop",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("flac") => "audio/flac",
        Some("m4a" | "aac") => "audio/mp4",
        Some("mp4" | "m4v") => "video/mp4",
        Some("mkv") => "video/x-matroska",
        Some("webm") => "video/webm",
        Some("avi") => "video/x-msvideo",
        Some("mov") => "video/quicktime",
        Some("zip") => "application/zip",
        Some("7z") => "application/x-7z-compressed",
        Some("tar") => "application/x-tar",
        Some("gz" | "tgz") => "application/gzip",
        Some("xz") => "application/x-xz",
        Some("rar") => "application/vnd.rar",
        Some("doc") => "application/msword",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xls") => "application/vnd.ms-excel",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("ppt") => "application/vnd.ms-powerpoint",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("odt") => "application/vnd.oasis.opendocument.text",
        Some("ods") => "application/vnd.oasis.opendocument.spreadsheet",
        Some("desktop") => "application/x-desktop",
        _ => "",
    };
    core_arena::InlineStr::from_str_truncate(mime)
}

pub(crate) fn default_desktop_for_mime(mime: &str) -> Option<core_arena::InlineStr<96>> {
    if mime.is_empty() {
        return None;
    }
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let mut candidates = Vec::new();
    if let Some(ref h) = home {
        candidates.push(h.join(".config/mimeapps.list"));
        candidates.push(h.join(".local/share/applications/mimeapps.list"));
    }
    candidates.push(std::path::PathBuf::from(
        "/usr/share/applications/mimeapps.list",
    ));

    for list_path in candidates {
        let Ok(raw) = std::fs::read_to_string(&list_path) else {
            continue;
        };
        let mut in_default = false;
        for line in raw.lines().map(str::trim) {
            if line.starts_with('[') && line.ends_with(']') {
                in_default = line == "[Default Applications]";
            } else if in_default {
                if let Some((k, v)) = line.split_once('=') {
                    if k.trim() == mime {
                        if let Some(first) = v.split(';').map(str::trim).find(|s| !s.is_empty()) {
                            return Some(core_arena::InlineStr::from_str_truncate(first));
                        }
                    }
                }
            }
        }
    }
    None
}

pub(crate) fn discover_open_with_apps(
    path: &std::path::Path,
) -> (core_arena::InlineStr<96>, Vec<OpenWithApp>) {
    let mime = guess_mime_type(path);
    let mime_str = mime.as_str();
    let super_mime = mime_str.split_once('/').map(|(t, _)| format!("{t}/*"));
    let default_id = default_desktop_for_mime(mime_str);

    let mut seen_ids = std::collections::HashSet::new();
    let mut apps = Vec::new();

    for dir in core_ui::applications::application_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("desktop") || !p.is_file() {
                continue;
            }
            let Some(file_name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !seen_ids.insert(file_name.to_string()) {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&p) else {
                continue;
            };
            let mut in_main = false;
            let mut name = "";
            let mut exec = "";
            let mut icon = "";
            let mut mimes = "";
            let mut is_app = false;
            let mut hidden = false;
            for line in raw.lines().map(str::trim) {
                if line.starts_with('[') && line.ends_with(']') {
                    in_main = line == "[Desktop Entry]";
                } else if in_main {
                    if let Some((k, v)) = line.split_once('=') {
                        let v = v.trim();
                        match k.trim() {
                            "Type" => is_app = v == "Application",
                            "Name" if name.is_empty() => name = v,
                            "Exec" if exec.is_empty() => exec = v,
                            "Icon" if icon.is_empty() => icon = v,
                            "MimeType" if mimes.is_empty() => mimes = v,
                            "NoDisplay" | "Hidden" if v.eq_ignore_ascii_case("true") => {
                                hidden = true;
                            }
                            _ => {}
                        }
                    }
                }
            }
            if !is_app || hidden || name.is_empty() || exec.is_empty() {
                continue;
            }
            let is_default = default_id.as_ref().is_some_and(|d| d.as_str() == file_name);
            let is_suggested = !mime_str.is_empty()
                && mimes
                    .split(';')
                    .map(str::trim)
                    .any(|m| m == mime_str || super_mime.as_deref().is_some_and(|sm| m == sm));
            apps.push(OpenWithApp {
                id: core_arena::InlineStr::from_str_truncate(file_name),
                name: core_arena::InlineStr::from_str_truncate(name),
                desktop_path: core_arena::InlineStr::from_str_truncate(&p.to_string_lossy()),
                exec: core_arena::InlineStr::from_str_truncate(exec),
                icon: core_arena::InlineStr::from_str_truncate(icon),
                is_default,
                is_suggested,
            });
        }
    }

    apps.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| b.is_suggested.cmp(&a.is_suggested))
            .then_with(|| {
                a.name
                    .as_str()
                    .to_ascii_lowercase()
                    .cmp(&b.name.as_str().to_ascii_lowercase())
            })
    });
    (mime, apps)
}

pub(crate) fn launch_open_with_app(
    app: &OpenWithApp,
    file: &std::path::Path,
    set_default_mime: Option<&str>,
) {
    let Some(argv) = core_ui::applications::desktop_exec(
        app.exec.as_str(),
        app.name.as_str(),
        app.icon.as_str(),
        Some(std::path::Path::new(app.desktop_path.as_str())),
    ) else {
        return;
    };
    let Some((program, args)) = argv.split_first() else {
        return;
    };
    let program = program.clone();
    let args = args.to_vec();
    let file = file.to_path_buf();
    let app_id = app.id.as_str().to_string();
    let mime = set_default_mime
        .filter(|m| !m.is_empty())
        .map(str::to_string);

    std::thread::spawn(move || {
        if let Some(m) = mime {
            let _ = std::process::Command::new("xdg-mime")
                .args(["default", &app_id, &m])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        let _ = std::process::Command::new(&program)
            .args(&args)
            .arg(&file)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    });
}

#[derive(Clone, Copy)]
pub(crate) enum OpenWithRow {
    Header(&'static str),
    App(usize),
    ChooseOnPc,
}

pub(crate) fn build_open_with_rows(apps: &[OpenWithApp], out: &mut Vec<OpenWithRow>) {
    out.clear();
    let mut added_def = false;
    let mut added_sug = false;
    let mut added_more = false;
    for (idx, app) in apps.iter().enumerate() {
        if app.is_default {
            if !added_def {
                out.push(OpenWithRow::Header("Aplicación predeterminada"));
                added_def = true;
            }
            out.push(OpenWithRow::App(idx));
        }
    }
    for (idx, app) in apps.iter().enumerate() {
        if !app.is_default && app.is_suggested {
            if !added_sug {
                out.push(OpenWithRow::Header("Aplicaciones sugeridas"));
                added_sug = true;
            }
            out.push(OpenWithRow::App(idx));
        }
    }
    for (idx, app) in apps.iter().enumerate() {
        if !app.is_default && !app.is_suggested {
            if !added_more {
                out.push(OpenWithRow::Header("Más opciones"));
                added_more = true;
            }
            out.push(OpenWithRow::App(idx));
        }
    }
    out.push(OpenWithRow::ChooseOnPc);
}

pub(crate) fn step_open_with_selection(
    mut selected_idx: usize,
    mut scroll: usize,
    app_count: usize,
    rows: &[OpenWithRow],
    visible_rows: usize,
    input: &InputState,
) -> (usize, usize) {
    if app_count == 0 {
        return (0, 0);
    }
    selected_idx = selected_idx.min(app_count - 1);
    let mut moved = false;
    if input.key_down {
        selected_idx = (selected_idx + 1).min(app_count - 1);
        moved = true;
    } else if input.key_up {
        selected_idx = selected_idx.saturating_sub(1);
        moved = true;
    } else {
        match input.captured_shortcut.as_str() {
            "Home" => {
                selected_idx = 0;
                moved = true;
            }
            "End" => {
                selected_idx = app_count - 1;
                moved = true;
            }
            "Page_Down" => {
                selected_idx = (selected_idx + visible_rows).min(app_count - 1);
                moved = true;
            }
            "Page_Up" => {
                selected_idx = selected_idx.saturating_sub(visible_rows);
                moved = true;
            }
            _ => {}
        }
    }
    if moved {
        if let Some(row_pos) = rows
            .iter()
            .position(|row| matches!(row, OpenWithRow::App(i) if *i == selected_idx))
        {
            if row_pos <= 1 {
                scroll = 0;
            } else if row_pos < scroll {
                scroll = row_pos;
            } else if row_pos >= scroll + visible_rows {
                scroll = row_pos + 1 - visible_rows;
            }
        }
    }
    (selected_idx, scroll)
}

struct OpenWithWindow {
    path: std::path::PathBuf,
    title: core_arena::InlineStr<128>,
    mime: core_arena::InlineStr<96>,
    apps: Vec<OpenWithApp>,
    rows: Vec<OpenWithRow>,
    icon_cache: IconCache,
    selected_idx: usize,
    scroll: usize,
    last_click: Option<(usize, Instant)>,
    custom_mode: bool,
    custom_cmd: InlineStr<256>,
    pending_cmd: Option<WindowCommand>,
}

impl OpenWithWindow {
    fn new(path: std::path::PathBuf) -> Self {
        let cfg = ArenaConfig::load_or_default();
        let (mime, apps) = discover_open_with_apps(&path);
        let mut rows = Vec::with_capacity(apps.len() + 4);
        build_open_with_rows(&apps, &mut rows);
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let title = if ext.is_empty() {
            InlineStr::from_str_truncate("Selecciona una aplicación para abrir este archivo")
        } else {
            let mut s = InlineStr::<128>::from_str_truncate(
                "Selecciona una aplicación para abrir este archivo .",
            );
            s.push_str_truncate(ext);
            s
        };
        Self {
            path,
            title,
            mime,
            apps,
            rows,
            icon_cache: IconCache::new_background(cfg.icon_theme.as_str()),
            selected_idx: 0,
            scroll: 0,
            last_click: None,
            custom_mode: false,
            custom_cmd: InlineStr::new(),
            pending_cmd: None,
        }
    }

    fn launch_selected(&self, set_default: bool) {
        if let Some(app) = self.apps.get(self.selected_idx) {
            let mime = if set_default {
                Some(self.mime.as_str())
            } else {
                None
            };
            launch_open_with_app(app, &self.path, mime);
        }
    }

    fn launch_custom(&self) {
        let mut parts = self.custom_cmd.as_str().split_whitespace();
        let Some(program) = parts.next() else {
            return;
        };
        let program = program.to_string();
        let args: Vec<String> = parts.map(str::to_string).collect();
        let file = self.path.clone();
        std::thread::spawn(move || {
            let _ = std::process::Command::new(&program)
                .args(&args)
                .arg(&file)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        });
    }
}

impl XdgAppHandler for OpenWithWindow {
    fn set_waker(&mut self, waker: WakeHandle) {
        self.icon_cache.set_waker(waker);
    }

    fn poll_background(&mut self) -> bool {
        self.icon_cache.poll()
    }

    fn on_config_reload(&mut self, cfg: &ArenaConfig) {
        self.icon_cache.set_theme(cfg.icon_theme.as_str());
    }

    fn take_window_command(&mut self) -> Option<WindowCommand> {
        self.pending_cmd.take()
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            if self.custom_mode {
                self.custom_mode = false;
                return true;
            }
            return false;
        }
        let palette = FmPalette::from_theme(theme);
        canvas.clear_window(palette.flyout_bg);

        let win_w = canvas.width() as f32;
        let win_h = canvas.height() as f32;
        let close_r = UiRect::new(win_w - 40.0, 12.0, 28.0, 28.0);
        let close_hov = close_r.contains(input.pointer_pos.0, input.pointer_pos.1);

        if input.pointer_just_pressed
            && input.pointer_pos.1 < 58.0
            && !close_r.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            self.pending_cmd = Some(WindowCommand::StartMove);
        }

        if close_hov {
            canvas.fill_rounded_rect(close_r, 5.0, palette.row_hover_bg);
            if input.pointer_just_released {
                return false;
            }
        }
        draw_fluent_icon(
            canvas,
            FluentIcon::CloseX,
            UiRect::new(close_r.x + 6.0, close_r.y + 6.0, 16.0, 16.0),
            palette.text_secondary,
            palette.accent,
        );

        canvas.draw_text_system_sans(
            text,
            self.title.as_str(),
            UiRect::new(20.0, 16.0, (win_w - 68.0).max(40.0), 38.0),
            palette.text_primary,
            15.0,
            20.0,
            TextAlign::Left,
        );

        let btn_y = win_h - 48.0;
        let btn_w = ((win_w - 44.0) * 0.5).floor();
        let always_r = UiRect::new(16.0, btn_y, btn_w, 32.0);
        let once_r = UiRect::new(always_r.right() + 12.0, btn_y, btn_w, 32.0);

        if self.custom_mode {
            canvas.draw_text_system_sans(
                text,
                "Ejecutable o comando en el equipo",
                UiRect::new(20.0, 74.0, (win_w - 40.0).max(40.0), 22.0),
                palette.text_secondary,
                12.5,
                18.0,
                TextAlign::Left,
            );
            let inp_r = UiRect::new(20.0, 104.0, (win_w - 40.0).max(40.0), 36.0);
            let inp_res = TextInputWidget {
                rect: inp_r,
                placeholder: "ej. gimp, code, /usr/bin/vlc",
                password_mode: false,
                focused: true,
            }
            .show(canvas, text, input, theme, bump, &mut self.custom_cmd);

            let has_cmd = !self.custom_cmd.as_str().trim().is_empty();
            if (inp_res.submitted || input.key_enter) && has_cmd {
                self.launch_custom();
                return false;
            }
            if (ButtonWidget {
                rect: always_r,
                label: "Cancelar",
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: false,
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                self.custom_mode = false;
            }
            if (ButtonWidget {
                rect: once_r,
                label: "Solo una vez",
                variant: ButtonVariant::Accent,
                focused: false,
                disabled: !has_cmd,
            })
            .show(canvas, text, input, theme)
            .clicked
                && has_cmd
            {
                self.launch_custom();
                return false;
            }
            core_ui::fluent_theme::apply_rounded_window_corners(canvas, 8.0, palette.flyout_border);
            return true;
        }

        let list_r = UiRect::new(16.0, 64.0, (win_w - 32.0).max(40.0), (win_h - 130.0).max(40.0));
        let row_h = 44.0;
        let visible_rows = (list_r.h / row_h).floor().max(1.0) as usize;
        let max_scroll = self.rows.len().saturating_sub(visible_rows);

        let (next_sel, next_scroll) = step_open_with_selection(
            self.selected_idx,
            self.scroll,
            self.apps.len(),
            &self.rows,
            visible_rows,
            input,
        );
        self.selected_idx = next_sel;
        self.scroll = next_scroll;

        if list_r.contains(input.pointer_pos.0, input.pointer_pos.1)
            && input.scroll_delta_y.abs() > 0.1
        {
            if input.scroll_delta_y < 0.0 {
                self.scroll = (self.scroll + 2).min(max_scroll);
            } else {
                self.scroll = self.scroll.saturating_sub(2);
            }
        }
        self.scroll = self.scroll.min(max_scroll);

        if input.key_enter && self.selected_idx < self.apps.len() {
            self.launch_selected(false);
            return false;
        }

        if self.apps.is_empty() && self.rows.len() <= 1 {
            canvas.draw_text_system_sans(
                text,
                "No se encontraron aplicaciones instaladas",
                UiRect::new(list_r.x, list_r.y, list_r.w, (list_r.h - 48.0).max(24.0)),
                palette.text_secondary,
                12.5,
                18.0,
                TextAlign::Center,
            );
        }

        let end = (self.scroll + visible_rows).min(self.rows.len());
        for (vis_i, row) in self.rows[self.scroll..end].iter().enumerate() {
            let rr = UiRect::new(
                list_r.x,
                list_r.y + vis_i as f32 * row_h,
                list_r.w,
                row_h - 4.0,
            );
            match *row {
                OpenWithRow::Header(hdr) => {
                    canvas.draw_text_system_sans(
                        text,
                        hdr,
                        UiRect::new(rr.x + 8.0, rr.y + 8.0, rr.w - 16.0, rr.h - 8.0),
                        palette.text_secondary,
                        11.5,
                        16.0,
                        TextAlign::Left,
                    );
                }
                OpenWithRow::App(app_idx) => {
                    let is_sel = self.selected_idx == app_idx;
                    let hov = rr.contains(input.pointer_pos.0, input.pointer_pos.1);
                    if is_sel {
                        canvas.fill_rounded_rect(rr, 5.0, palette.row_selected_bg);
                        canvas.fill_rounded_rect(
                            UiRect::new(rr.x + 2.0, rr.y + (rr.h - 18.0) * 0.5, 3.0, 18.0),
                            1.5,
                            palette.accent,
                        );
                    } else if hov {
                        canvas.fill_rounded_rect(rr, 5.0, palette.row_hover_bg);
                    }
                    if hov && input.pointer_just_released {
                        let now = Instant::now();
                        let is_double = self.last_click.is_some_and(|(prev, ts)| {
                            prev == app_idx && now.duration_since(ts) < Duration::from_millis(400)
                        });
                        self.selected_idx = app_idx;
                        self.last_click = Some((app_idx, now));
                        if is_double {
                            self.launch_selected(false);
                            return false;
                        }
                    }
                    if let Some(app) = self.apps.get(app_idx) {
                        let ic_r = UiRect::new(
                            rr.x + 14.0,
                            rr.y + (rr.h - 24.0) * 0.5,
                            24.0,
                            24.0,
                        );
                        if !self.icon_cache.draw_icon(
                            canvas,
                            app.icon.as_str(),
                            ic_r,
                            palette.text_primary,
                        ) {
                            let fb_r = UiRect::new(
                                rr.x + 18.0,
                                rr.y + (rr.h - 16.0) * 0.5,
                                16.0,
                                16.0,
                            );
                            draw_fluent_icon(
                                canvas,
                                FluentIcon::Extensions,
                                fb_r,
                                palette.text_primary,
                                palette.accent,
                            );
                        }
                        canvas.draw_text_system_sans(
                            text,
                            app.name.as_str(),
                            UiRect::new(rr.x + 48.0, rr.y, rr.w - 58.0, rr.h),
                            palette.text_primary,
                            13.0,
                            18.0,
                            TextAlign::Left,
                        );
                    }
                }
                OpenWithRow::ChooseOnPc => {
                    let hov = rr.contains(input.pointer_pos.0, input.pointer_pos.1);
                    if hov {
                        canvas.fill_rounded_rect(rr, 5.0, palette.row_hover_bg);
                    }
                    canvas.draw_text_system_sans(
                        text,
                        "Elegir una aplicación en el equipo",
                        UiRect::new(rr.x + 12.0, rr.y, rr.w - 24.0, rr.h),
                        palette.accent,
                        13.0,
                        18.0,
                        TextAlign::Left,
                    );
                    if hov && input.pointer_just_released {
                        self.custom_mode = true;
                        self.custom_cmd.clear();
                    }
                }
            }
        }

        let has_sel = self.selected_idx < self.apps.len();

        let always_res = ButtonWidget {
            rect: always_r,
            label: "Siempre",
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: !has_sel,
        }
        .show(canvas, text, input, theme);
        if always_res.clicked && has_sel {
            self.launch_selected(true);
            return false;
        }

        let once_res = ButtonWidget {
            rect: once_r,
            label: "Solo una vez",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !has_sel,
        }
        .show(canvas, text, input, theme);
        if once_res.clicked && has_sel {
            self.launch_selected(false);
            return false;
        }

        core_ui::fluent_theme::apply_rounded_window_corners(canvas, 8.0, palette.flyout_border);
        true
    }
}

pub(crate) fn run_open_with_window(path: std::path::PathBuf) {
    let cfg = XdgWindowConfig {
        title: "Abrir con",
        app_id: "rx-fm-open-with",
        width: 420,
        height: 500,
        resizable: false,
    };
    if let Err(err) = run_xdg_app_csd(cfg, OpenWithWindow::new(path)) {
        eprintln!("[rx-fm] open-with window error: {err}");
    }
}

pub(crate) fn is_desktop_file(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("desktop"))
}

pub(crate) fn print_file(path: &std::path::Path) {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let _ = std::process::Command::new("lpr")
            .arg(&path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    });
}

pub(crate) fn is_wallpaper_image(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ["png", "jpg", "jpeg", "webp", "bmp"]
                .iter()
                .any(|supported| ext.eq_ignore_ascii_case(supported))
        })
}

pub(crate) fn set_desktop_wallpaper(path: &std::path::Path) -> Result<(), String> {
    let mut cfg = ArenaConfig::load_or_default();
    cfg.wallpaper_png = InlineStr::from_str_truncate(&path.to_string_lossy());
    core_ui::gtk_theme::resolve_wallpaper_theme(&mut cfg);
    cfg.save()?;
    let _ = core_ui::sync::sync_desktop_appearance(&cfg);
    Ok(())
}

pub(crate) fn is_executable_file(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() {
        return false;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("appimage" | "sh" | "bash" | "run" | "bin" | "desktop" | "exe" | "bat") => true,
        Some(
            "txt" | "log" | "md" | "markdown" | "rst" | "ini" | "cfg" | "conf" | "json" | "xml"
            | "yaml" | "yml" | "toml" | "html" | "htm" | "css" | "csv" | "pdf" | "png" | "jpg"
            | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "ico" | "ai" | "eps" | "ps" | "psd"
            | "mp3" | "wav" | "ogg" | "flac" | "m4a" | "aac" | "mp4" | "m4v" | "mkv" | "webm"
            | "avi" | "mov" | "zip" | "7z" | "tar" | "gz" | "tgz" | "xz" | "rar" | "doc"
            | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "rs" | "py" | "js"
            | "ts" | "tsx" | "jsx" | "c" | "h" | "cpp" | "hpp" | "go" | "java",
        ) => false,
        _ => (meta.permissions().mode() & 0o111) != 0,
    }
}

fn desktop_entry_exec_argv(path: &std::path::Path) -> Option<Vec<String>> {
    let raw = std::fs::read_to_string(path).ok()?;
    let mut in_main = false;
    let mut name = "";
    let mut exec = "";
    let mut icon = "";
    for line in raw.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            in_main = line == "[Desktop Entry]";
        } else if in_main {
            if let Some((k, v)) = line.split_once('=') {
                let v = v.trim();
                match k.trim() {
                    "Name" if name.is_empty() => name = v,
                    "Exec" if exec.is_empty() => exec = v,
                    "Icon" if icon.is_empty() => icon = v,
                    _ => {}
                }
            }
        }
    }
    if exec.is_empty() {
        return None;
    }
    core_ui::applications::desktop_exec(exec, name, icon, Some(path))
}

pub(crate) fn run_as_administrator(path: &std::path::Path) {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase());
        let mut cmd = core_ui::applet_command("rx-sudo");
        cmd.arg("--");
        if ext.as_deref() == Some("desktop") {
            if let Some(argv) = desktop_entry_exec_argv(&path) {
                if let Some((prog, args)) = argv.split_first() {
                    cmd.arg(prog).args(args);
                } else {
                    return;
                }
            } else {
                return;
            }
        } else if matches!(ext.as_deref(), Some("sh" | "bash")) {
            cmd.arg("/bin/sh").arg(&path);
        } else {
            cmd.arg(&path);
        }
        let _ = cmd
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    });
}

pub(crate) fn start_pin_desktop_path(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share"))
        })?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("app");
    let mut slug = String::with_capacity(stem.len().min(32));
    for ch in stem.chars().take(32) {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            slug.push(ch.to_ascii_lowercase());
        } else {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "app" } else { slug };
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in path.to_string_lossy().as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    Some(data_home.join(format!("applications/arenade-pinned-{slug}-{hash:08x}.desktop")))
}

pub(crate) fn is_pinned_to_start(path: &std::path::Path) -> bool {
    start_pin_desktop_path(path).is_some_and(|p| p.is_file())
}

pub(crate) fn toggle_pin_to_start(path: &std::path::Path) -> Result<bool, String> {
    let desktop_path =
        start_pin_desktop_path(path).ok_or_else(|| "No se pudo resolver XDG_DATA_HOME".to_string())?;
    if desktop_path.is_file() {
        std::fs::remove_file(&desktop_path).map_err(|e| e.to_string())?;
        return Ok(false);
    }
    if let Some(parent) = desktop_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Aplicación");
    let escaped = path.to_string_lossy().replace('"', "\\\"");
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    let exec_line = if matches!(ext.as_deref(), Some("sh" | "bash")) {
        format!("/bin/sh \"{escaped}\"")
    } else {
        format!("\"{escaped}\"")
    };
    let content = format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={exec_line}\nIcon=application-x-executable\nTerminal=false\nCategories=Utility;\n"
    );
    std::fs::write(&desktop_path, content).map_err(|e| e.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_rotation_writes_valid_pixels_and_preserves_format() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.png");
        let mut source = image::RgbImage::new(2, 3);
        source.put_pixel(0, 0, image::Rgb([255, 0, 0]));
        source.save(&path).unwrap();
        rotate_image(&path, true).unwrap();
        let rotated = image::open(&path).unwrap().to_rgb8();
        assert_eq!(rotated.dimensions(), (3, 2));
        assert_eq!(rotated.get_pixel(2, 0).0, [255, 0, 0]);
        rotate_image(&path, false).unwrap();
        assert_eq!(image::open(&path).unwrap().to_rgb8(), source);
    }
}
