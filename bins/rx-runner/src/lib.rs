#![forbid(unsafe_code)]

//! `rx-runner`: fast `.desktop` launcher, history, inline calculator, and quick commands.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

use core_arena::{ArenaVec, Bump, CycleArena, FixedSlotArena, InlineStr};
use core_ui::{
    run_xdg_app, InputState, ListItem, ListWidget, RectWidget, SurfaceCanvas, TextEngine,
    TextInputWidget, Theme, UiRect, XdgAppHandler, XdgWindowConfig,
};

#[derive(Copy, Clone, Debug)]
struct DesktopEntrySlot {
    name: InlineStr<64>,
    exec: InlineStr<128>,
    comment: InlineStr<64>,
}

#[derive(Clone, Debug)]
enum RunnerAction {
    Exec(InlineStr<128>),
    CopyResult(InlineStr<64>),
    OpenUrl(InlineStr<128>),
}

fn parse_desktop_content(content: &str) -> Option<DesktopEntrySlot> {
    parse_desktop_at(content, None)
}

fn parse_desktop_at(content: &str, path: Option<&std::path::Path>) -> Option<DesktopEntrySlot> {
    let mut in_main_section = false;
    let mut name = InlineStr::<64>::new();
    let mut raw_exec = None;
    let mut icon = "";
    let mut comment = InlineStr::<64>::new();
    let mut is_app = true;
    let mut hidden = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_main_section = line == "[Desktop Entry]";
            continue;
        }
        if !in_main_section {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Name" if name.is_empty() => name = InlineStr::from_str_truncate(val.trim()),
            "Icon" => icon = val.trim(),
            "Exec" if raw_exec.is_none() => raw_exec = Some(val.trim()),
            "Comment" if comment.is_empty() => {
                comment = InlineStr::from_str_truncate(val.trim());
            }
            "Type" => is_app = val.trim() == "Application",
            "NoDisplay" | "Hidden" if val.trim().eq_ignore_ascii_case("true") => hidden = true,
            _ => {}
        }
    }

    if !is_app || hidden || name.is_empty() {
        return None;
    }
    let argv = core_ui::applications::desktop_exec(raw_exec?, name.as_str(), icon, path)?;
    let encoded = core_ui::security::encode_command(&argv)?;
    let exec = InlineStr::from_str_truncate(&encoded);
    if exec.as_str() != encoded {
        return None;
    }
    Some(DesktopEntrySlot {
        name,
        exec,
        comment,
    })
}

fn index_desktop_dirs(dirs: &[&Path], arena: &mut FixedSlotArena<DesktopEntrySlot, 1024>) {
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for item in entries.flatten() {
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Ok(text) = core_ui::security::read_text(&path, core_ui::security::DESKTOP_LIMIT)
            else {
                continue;
            };
            if let Some(slot) = parse_desktop_at(&text, Some(&path)) {
                if arena.insert(slot).is_none() {
                    return;
                }
            }
        }
    }
}

fn history_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("arenade/runner_history.txt"));
        }
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".local/state/arenade/runner_history.txt"))
}

fn load_history(out: &mut FixedSlotArena<InlineStr<128>, 16>) {
    out.clear();
    let Some(path) = history_path() else {
        return;
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return;
    };
    for line in raw.lines() {
        let t = line.trim();
        if !t.is_empty() && out.insert(InlineStr::from_str_truncate(t)).is_none() {
            break;
        }
    }
}

fn save_history_entry(cmd: &str) {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return;
    }
    let Some(path) = history_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut lines: Vec<String> = Vec::with_capacity(16);
    lines.push(trimmed.to_string());
    if let Ok(existing) = std::fs::read_to_string(&path) {
        for line in existing.lines() {
            let t = line.trim();
            if !t.is_empty() && t != trimmed && lines.len() < 16 {
                lines.push(t.to_string());
            }
        }
    }
    let _ = std::fs::write(path, lines.join("\n") + "\n");
}

// --- Zero-dependency recursive-descent calculator ---
struct CalcParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> CalcParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_expr(&mut self) -> Option<f64> {
        let mut lhs = self.parse_term()?;
        while let Some(op) = self.peek() {
            if op == b'+' || op == b'-' {
                self.pos += 1;
                let rhs = self.parse_term()?;
                lhs = if op == b'+' { lhs + rhs } else { lhs - rhs };
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut lhs = self.parse_power()?;
        while let Some(op) = self.peek() {
            if op == b'*' || op == b'/' || op == b'%' {
                self.pos += 1;
                let rhs = self.parse_power()?;
                lhs = match op {
                    b'*' => lhs * rhs,
                    b'/' => {
                        if rhs == 0.0 {
                            return None;
                        }
                        lhs / rhs
                    }
                    b'%' => {
                        if rhs == 0.0 {
                            return None;
                        }
                        lhs % rhs
                    }
                    _ => unreachable!(),
                };
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_unary()?;
        if self.peek() == Some(b'^') {
            self.pos += 1;
            let exp = self.parse_power()?;
            return Some(base.powf(exp));
        }
        Some(base)
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(b'+') => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(b'-') => {
                self.pos += 1;
                self.parse_unary().map(|v| -v)
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Option<f64> {
        self.skip_ws();
        if self.peek() == Some(b'(') {
            self.pos += 1;
            let val = self.parse_expr()?;
            if self.peek() != Some(b')') {
                return None;
            }
            self.pos += 1;
            return Some(val);
        }
        let start = self.pos;
        if self.pos + 2 < self.bytes.len()
            && self.bytes[self.pos] == b'0'
            && (self.bytes[self.pos + 1] == b'x' || self.bytes[self.pos + 1] == b'X')
        {
            self.pos += 2;
            let hex_start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_hexdigit() {
                self.pos += 1;
            }
            if self.pos == hex_start {
                return None;
            }
            let s = std::str::from_utf8(&self.bytes[hex_start..self.pos]).ok()?;
            return u64::from_str_radix(s, 16).ok().map(|v| v as f64);
        }
        let mut has_digit = false;
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_digit() || self.bytes[self.pos] == b'.')
        {
            if self.bytes[self.pos].is_ascii_digit() {
                has_digit = true;
            }
            self.pos += 1;
        }
        if !has_digit {
            return None;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        s.parse::<f64>().ok()
    }
}

fn eval_calculator(query: &str) -> Option<InlineStr<64>> {
    let trimmed = query.trim();
    let expr = trimmed.strip_prefix('=').unwrap_or(trimmed).trim();
    if expr.is_empty() {
        return None;
    }
    // Require either leading '=' or an operator/paren so plain words/numbers don't trigger noise.
    let explicit = trimmed.starts_with('=');
    let has_op = expr
        .bytes()
        .any(|b| matches!(b, b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'('));
    if !explicit && !has_op {
        return None;
    }
    let mut parser = CalcParser {
        bytes: expr.as_bytes(),
        pos: 0,
    };
    let val = parser.parse_expr()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() || !val.is_finite() {
        return None;
    }
    let formatted = if (val - val.round()).abs() < 1e-9 && val.abs() < 1e15 {
        format!("{}", val.round() as i64)
    } else {
        let s = format!("{val:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    Some(InlineStr::from_str_truncate(&formatted))
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.len() > hb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}

const QUICK_COMMANDS: &[(&str, &str, &str)] = &[
    (
        "Monitor de procesos (rx-tasks)",
        "rx-tasks",
        "Monitor de procesos y RAM",
    ),
    (
        "Visor de imágenes (rx-image)",
        "rx-image",
        "Visor de imágenes ligero",
    ),
    ("Archivos (rx-fm)", "rx-fm", "Gestor de archivos"),
    ("Captura de pantalla", "rx-shot", "Diálogo de captura"),
    (
        "Captura de área (Wayland)",
        "rx-shot --area",
        "Seleccionar región en pantalla",
    ),
    (
        "Centro de ajustes",
        "rx-settings",
        "Configuración de ArenaDE",
    ),
    ("Bloquear pantalla", "rx-lock", "Bloqueo de sesión"),
    (
        "Salir / Apagar",
        "rx-leave",
        "Cerrar sesión, reiniciar o apagar",
    ),
];

struct RunnerApp {
    entries: Box<FixedSlotArena<DesktopEntrySlot, 1024>>,
    history: FixedSlotArena<InlineStr<128>, 16>,
    query: InlineStr<64>,
    selected_idx: usize,
    scroll_offset: usize,
    chosen_action: Rc<RefCell<Option<RunnerAction>>>,
}

impl RunnerApp {
    fn new(
        entries: Box<FixedSlotArena<DesktopEntrySlot, 1024>>,
        history: FixedSlotArena<InlineStr<128>, 16>,
        chosen_action: Rc<RefCell<Option<RunnerAction>>>,
    ) -> Self {
        Self {
            entries,
            history,
            query: InlineStr::new(),
            selected_idx: 0,
            scroll_offset: 0,
            chosen_action,
        }
    }
}

impl XdgAppHandler for RunnerApp {
    fn frame(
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
        canvas.clear_window(theme.bg_window);
        let root = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(root, theme.bg_window, theme.border).draw_surface(canvas, theme);

        let inner = root.inset(12.0);
        let (input_r, rest) = inner.split_top(34.0);
        let (_, list_r) = rest.split_top(10.0);

        let input_res = TextInputWidget {
            rect: input_r,
            placeholder: "App, comando (>cmd), cálculo (=2+2), web (?query)...",
            password_mode: false,
            focused: true,
        }
        .show(canvas, text, input, theme, bump, &mut self.query);

        if input_res.changed {
            self.selected_idx = 0;
            self.scroll_offset = 0;
        }

        let q = self.query.as_str().trim();
        let mut list_items: ArenaVec<ListItem<'_>> = ArenaVec::new_in(bump);
        let mut actions: ArenaVec<RunnerAction> = ArenaVec::new_in(bump);

        // 1. Calculator match
        if let Some(calc_res) = eval_calculator(q) {
            let primary = CycleArena::alloc_fmt(bump, format_args!("= {}", calc_res.as_str()));
            list_items.push(ListItem {
                primary,
                secondary: Some("Calculadora (Enter para copiar)"),
            });
            actions.push(RunnerAction::CopyResult(calc_res));
        }

        // 2. Direct shell prefix (>cmd or !cmd)
        if let Some(shell_cmd) = q.strip_prefix('>').or_else(|| q.strip_prefix('!')) {
            let cmd_trim = shell_cmd.trim();
            if !cmd_trim.is_empty() {
                let primary = CycleArena::alloc_fmt(bump, format_args!("Ejecutar: {cmd_trim}"));
                list_items.push(ListItem {
                    primary,
                    secondary: Some("Comando rápido de shell"),
                });
                actions.push(RunnerAction::Exec(InlineStr::from_str_truncate(cmd_trim)));
            }
        }

        // 2b. Unified desktop command palette (:cmd)
        if let Some(cmd_q) = q.strip_prefix(':') {
            let cq = cmd_q.trim();
            for spec in core_ui::commands::DESKTOP_COMMANDS {
                if cq.is_empty()
                    || contains_ascii_ci(spec.id, cq)
                    || contains_ascii_ci(spec.label, cq)
                    || contains_ascii_ci(spec.description, cq)
                    || contains_ascii_ci(spec.exec, cq)
                {
                    let secondary = CycleArena::alloc_fmt(
                        bump,
                        format_args!(":{} — {}", spec.id, spec.description),
                    );
                    list_items.push(ListItem {
                        primary: spec.label,
                        secondary: Some(secondary),
                    });
                    actions.push(RunnerAction::Exec(InlineStr::from_str_truncate(spec.exec)));
                }
            }
        }

        // 3. Web search (? query) or direct URL
        if let Some(search_q) = q.strip_prefix('?') {
            let sq = search_q.trim();
            if !sq.is_empty() {
                let primary = CycleArena::alloc_fmt(bump, format_args!("Buscar en web: {sq}"));
                let url = CycleArena::alloc_fmt(
                    bump,
                    format_args!("https://duckduckgo.com/?q={}", sq.replace(' ', "+")),
                );
                list_items.push(ListItem {
                    primary,
                    secondary: Some("Abrir en navegador"),
                });
                actions.push(RunnerAction::OpenUrl(InlineStr::from_str_truncate(url)));
            }
        } else if q.starts_with("http://") || q.starts_with("https://") {
            let primary = CycleArena::alloc_fmt(bump, format_args!("Abrir URL: {q}"));
            list_items.push(ListItem {
                primary,
                secondary: Some("Navegador"),
            });
            actions.push(RunnerAction::OpenUrl(InlineStr::from_str_truncate(q)));
        }

        // 4. Recent history
        for (_, hist) in self.history.iter() {
            if contains_ascii_ci(hist.as_str(), q) {
                let primary = CycleArena::alloc_str(bump, hist.as_str());
                list_items.push(ListItem {
                    primary,
                    secondary: Some("[Reciente]"),
                });
                actions.push(RunnerAction::Exec(*hist));
            }
        }

        // 5. Built-in quick commands
        if !q.starts_with(':') {
            for &(name, cmd, desc) in QUICK_COMMANDS {
                if contains_ascii_ci(name, q) || contains_ascii_ci(cmd, q) {
                    list_items.push(ListItem {
                        primary: name,
                        secondary: Some(desc),
                    });
                    actions.push(RunnerAction::Exec(InlineStr::from_str_truncate(cmd)));
                }
            }
        }

        // 6. .desktop applications
        for (_, entry) in self.entries.iter() {
            if contains_ascii_ci(entry.name.as_str(), q)
                || contains_ascii_ci(entry.comment.as_str(), q)
                || contains_ascii_ci(entry.exec.as_str(), q)
            {
                let primary = CycleArena::alloc_str(bump, entry.name.as_str());
                let secondary = if entry.comment.is_empty() {
                    None
                } else {
                    Some(CycleArena::alloc_str(bump, entry.comment.as_str()))
                };
                list_items.push(ListItem { primary, secondary });
                actions.push(RunnerAction::Exec(entry.exec));
            }
        }

        // 7. Unified desktop command catalog (fallback after .desktop apps)
        if !q.starts_with(':') {
            for spec in core_ui::commands::DESKTOP_COMMANDS {
                if QUICK_COMMANDS.iter().any(|&(_, cmd, _)| cmd == spec.exec) {
                    continue;
                }
                if contains_ascii_ci(spec.id, q)
                    || contains_ascii_ci(spec.label, q)
                    || contains_ascii_ci(spec.description, q)
                {
                    list_items.push(ListItem {
                        primary: spec.label,
                        secondary: Some(spec.description),
                    });
                    actions.push(RunnerAction::Exec(InlineStr::from_str_truncate(spec.exec)));
                }
            }
        }

        let list_res = ListWidget {
            rect: list_r,
            items: &list_items,
            row_height: 30.0,
            focused: true,
        }
        .show(
            canvas,
            text,
            input,
            theme,
            &mut self.selected_idx,
            &mut self.scroll_offset,
        );

        if let Some(idx) = list_res.activated_index {
            if let Some(act) = actions.get(idx).cloned() {
                *self.chosen_action.borrow_mut() = Some(act);
                return false;
            }
        } else if input_res.submitted && !q.is_empty() && actions.is_empty() {
            *self.chosen_action.borrow_mut() =
                Some(RunnerAction::Exec(InlineStr::from_str_truncate(q)));
            return false;
        }

        true
    }
}

fn spawn_command(cmd: &str) {
    let trimmed = cmd.trim();
    if trimmed == "rx-lock" || trimmed == "rx-dm" || trimmed == "kruel-dm" {
        let _ = core_ui::config::spawn_screen_locker();
        return;
    }
    let Some(args) = core_ui::security::split_command(cmd) else {
        return;
    };
    let _ = Command::new(&args[0])
        .args(&args[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn copy_text_to_clipboard(text: &str) {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        if let Ok(mut child) = Command::new("wl-copy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            return;
        }
    }
    if let Ok(mut child) = Command::new("xclip")
        .args(["-selection", "clipboard"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(text.as_bytes());
        }
        let _ = child.wait();
    }
}

fn run_self_test() {
    assert_eq!(eval_calculator("=2+3*4").unwrap().as_str(), "14");
    assert_eq!(eval_calculator("(10+5)/3").unwrap().as_str(), "5");
    assert_eq!(eval_calculator("0xff + 1").unwrap().as_str(), "256");

    let mut entries = Box::new(FixedSlotArena::<DesktopEntrySlot, 1024>::new());
    let sample =
        "[Desktop Entry]\nType=Application\nName=QTerminal\nComment=Terminal\nExec=qterminal %U\n";
    let slot = parse_desktop_content(sample).unwrap();
    assert_eq!(slot.exec.as_str(), "qterminal");
    let _ = entries.insert(slot);

    let history = FixedSlotArena::<InlineStr<128>, 16>::new();
    let chosen = Rc::new(RefCell::new(None));
    let mut app = RunnerApp::new(entries, history, chosen.clone());
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(540, 360).unwrap();
    let mut text = TextEngine::new();
    let theme = Theme::lxqt_dark();

    let mut input = InputState::new();
    input.typed_text.push_str_truncate("term");
    input.key_enter = true;
    let keep = arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
    assert!(!keep);
    match chosen.borrow().as_ref().unwrap() {
        RunnerAction::Exec(cmd) => assert_eq!(cmd.as_str(), "qterminal"),
        other => panic!("unexpected action: {other:?}"),
    }
    println!("rx-runner self-test ok");
}

pub fn run_main() {
    if core_arena::applet_args().any(|a| a == "--self-test") {
        run_self_test();
        return;
    }

    let mut entries = Box::new(FixedSlotArena::<DesktopEntrySlot, 1024>::new());
    let home = std::env::var("HOME").unwrap_or_default();
    let local_apps = format!("{home}/.local/share/applications");
    let local_flatpak = format!("{home}/.local/share/flatpak/exports/share/applications");
    let dirs = [
        Path::new(&local_apps),
        Path::new(&local_flatpak),
        Path::new("/usr/local/share/applications"),
        Path::new("/usr/share/applications"),
        Path::new("/var/lib/flatpak/exports/share/applications"),
    ];
    index_desktop_dirs(&dirs, &mut entries);

    let mut history = FixedSlotArena::<InlineStr<128>, 16>::new();
    load_history(&mut history);

    let chosen_action = Rc::new(RefCell::new(None));
    let app = RunnerApp::new(entries, history, chosen_action.clone());
    let cfg = XdgWindowConfig {
        title: "Ejecutar — ArenaDE",
        app_id: "rx-runner",
        width: 540,
        height: 360,
        resizable: false,
    };

    if let Err(err) = run_xdg_app(cfg, app) {
        eprintln!("rx-runner: Wayland error: {err}");
        std::process::exit(1);
    }
    let act_opt = chosen_action.borrow_mut().take();
    if let Some(act) = act_opt {
        match act {
            RunnerAction::Exec(cmd) => {
                save_history_entry(cmd.as_str());
                spawn_command(cmd.as_str());
            }
            RunnerAction::CopyResult(res) => {
                copy_text_to_clipboard(res.as_str());
                println!("{}", res.as_str());
            }
            RunnerAction::OpenUrl(url) => {
                let _ = Command::new("xdg-open")
                    .arg(url.as_str())
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_parser_strips_placeholders_and_ignores_hidden_or_actions() {
        let raw = "\
[Desktop Entry]
Type=Application
Name=Editor
Comment=Text editor
Exec=featherpad %F

[Desktop Action NewWindow]
Name=New Window
Exec=featherpad --standalone
";
        let parsed = parse_desktop_content(raw).unwrap();
        assert_eq!(parsed.name.as_str(), "Editor");
        assert_eq!(parsed.exec.as_str(), "featherpad");
        assert_eq!(parsed.comment.as_str(), "Text editor");

        let hidden = "[Desktop Entry]\nType=Application\nName=Hidden\nExec=foo\nNoDisplay=true\n";
        assert!(parse_desktop_content(hidden).is_none());
    }

    #[test]
    fn calculator_evaluates_arithmetic_and_hex() {
        assert_eq!(eval_calculator("= 2^10").unwrap().as_str(), "1024");
        assert_eq!(eval_calculator("(100 - 25) / 3").unwrap().as_str(), "25");
        assert_eq!(eval_calculator("10 % 3").unwrap().as_str(), "1");
        assert!(eval_calculator("firefox").is_none());
    }

    #[test]
    fn arena_filter_selects_matching_entry_and_activates() {
        let mut entries = Box::new(FixedSlotArena::<DesktopEntrySlot, 1024>::new());
        let _ = entries.insert(
            parse_desktop_content(
                "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\n",
            )
            .unwrap(),
        );
        let _ = entries.insert(
            parse_desktop_content(
                "[Desktop Entry]\nType=Application\nName=Alacritty\nExec=alacritty\n",
            )
            .unwrap(),
        );

        let history = FixedSlotArena::<InlineStr<128>, 16>::new();
        let chosen = Rc::new(RefCell::new(None));
        let mut app = RunnerApp::new(entries, history, chosen.clone());
        let mut arena = CycleArena::new();
        let mut canvas = SurfaceCanvas::new(540, 360).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();

        let mut input = InputState::new();
        input.typed_text.push_str_truncate("ALA");
        input.key_enter = true;
        let cont = arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
        assert!(!cont);
        match chosen.borrow().as_ref().unwrap() {
            RunnerAction::Exec(cmd) => assert_eq!(cmd.as_str(), "alacritty"),
            other => panic!("unexpected action: {other:?}"),
        };
    }
}
