#![forbid(unsafe_code)]

mod expression;
mod model;

use core_arena::{ArenaString, Bump, CycleArena};
use core_ui::{
    run_xdg_app, ButtonWidget, ContextMenuItem, InputState, PopupMenuWidget, SurfaceCanvas,
    TextAlign, TextEngine, Theme, UiRect, XdgAppHandler, XdgWindowConfig,
};

use expression::Error;
use model::{number, Calculator, HISTORY_LEN};

const WIDTH: u32 = 364;
const HEIGHT: u32 = 616;
const HEADER_HEIGHT: f32 = 48.0;
const INPUT_HEIGHT: f32 = 74.0;
const KEYPAD_HEIGHT: f32 = 254.0;
const HISTORY_ROW: f32 = 36.0;

#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Mode,
    Options,
    Constants,
    Functions,
}

impl Menu {
    fn choices(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Mode => &[("Básico", "")],
            Self::Options => &[("Limpiar historial", "")],
            Self::Constants => &[
                ("π    Pi", "pi"),
                ("e    Número de Euler", "e"),
                ("0x   Hexadecimal", "0x"),
                ("0o   Octal", "0o"),
                ("0b   Binario", "0b"),
            ],
            Self::Functions => &[
                ("√    Raíz cuadrada", "sqrt("),
                ("∛    Raíz cúbica", "cbrt("),
                ("abs  Valor absoluto", "abs("),
                ("sin  Seno (grados)", "sin("),
                ("cos  Coseno (grados)", "cos("),
                ("tan  Tangente (grados)", "tan("),
                ("ln   Logaritmo natural", "ln("),
                ("log  Logaritmo decimal", "log("),
            ],
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Insert(&'static str, bool),
    Clear,
    Delete,
    Parentheses,
    Solve,
    Open(Menu),
}

use Action::{Clear, Delete, Insert, Open, Parentheses, Solve};

const KEYS: [[(&str, Action); 5]; 5] = [
    [
        ("C", Clear),
        ("xʸ", Insert("^", true)),
        ("√", Insert("sqrt(", false)),
        ("÷", Insert("/", true)),
        ("mod", Insert(" mod ", true)),
    ],
    [
        ("7", Insert("7", false)),
        ("8", Insert("8", false)),
        ("9", Insert("9", false)),
        ("×", Insert("*", true)),
        ("%", Insert("%", true)),
    ],
    [
        ("4", Insert("4", false)),
        ("5", Insert("5", false)),
        ("6", Insert("6", false)),
        ("−", Insert("-", true)),
        ("( )", Parentheses),
    ],
    [
        ("1", Insert("1", false)),
        ("2", Insert("2", false)),
        ("3", Insert("3", false)),
        ("+", Insert("+", true)),
        ("=", Solve),
    ],
    [
        ("0", Insert("0", false)),
        (",", Insert(".", false)),
        ("π ▾", Open(Menu::Constants)),
        ("f(x) ▾", Open(Menu::Functions)),
        ("", Solve),
    ],
];

#[derive(Default)]
struct App {
    calc: Calculator,
    menu: Option<Menu>,
    history_offset: usize,
    recalled: Option<usize>,
    focused: bool,
}

impl App {
    fn action(&mut self, action: Action) {
        self.recalled = None;
        match action {
            Insert(token, chain) => self.calc.insert(token, chain),
            Clear => self.calc.clear(),
            Delete => self.calc.delete(true),
            Parentheses => self.calc.parentheses(),
            Solve => {
                if self.calc.solve() {
                    self.history_offset = 0;
                }
            }
            Open(menu) => self.menu = (self.menu != Some(menu)).then_some(menu),
        }
    }

    fn keyboard(&mut self, input: &InputState) {
        match input.captured_shortcut.as_str() {
            "Control+Z" => self.calc.undo(),
            "Control+Shift+Z" | "Control+Y" => self.calc.redo(),
            "Control+L" => self.calc.clear(),
            "Home" => self.calc.move_cursor(0),
            "End" => self.calc.move_cursor(self.calc.entry.shown().len()),
            _ => {}
        }
        if input.mod_ctrl || input.mod_alt || input.mod_super {
            return;
        }
        if input.key_left || input.key_right {
            let cursor = if matches!(self.calc.entry.result, Some(Ok(_))) {
                self.calc.entry.shown().len()
            } else {
                self.calc.entry.cursor
            };
            self.calc.move_cursor(if input.key_left {
                cursor.saturating_sub(1)
            } else {
                cursor + 1
            });
        }
        if input.key_backspace {
            self.action(Delete);
        }
        if input.key_delete {
            self.recalled = None;
            self.calc.delete(false);
        }
        for ch in input.typed_text.as_str().chars() {
            let ascii = match ch {
                '=' => {
                    self.action(Solve);
                    continue;
                }
                '×' => '*',
                '÷' => '/',
                '−' => '-',
                ',' => '.',
                'π' => {
                    self.action(Insert("pi", false));
                    continue;
                }
                '√' => {
                    self.action(Insert("sqrt(", false));
                    continue;
                }
                ' '
                | '0'..='9'
                | 'a'..='z'
                | 'A'..='Z'
                | '.'
                | '+'
                | '-'
                | '*'
                | '/'
                | '^'
                | '('
                | ')'
                | '%'
                | '!' => ch,
                _ => continue,
            };
            self.recalled = None;
            self.calc.insert(
                ascii.encode_utf8(&mut [0; 4]),
                matches!(ascii, '+' | '-' | '*' | '/' | '^' | '%' | '!'),
            );
        }
        if input.key_enter {
            self.action(Solve);
        }
    }

    fn toolbar(
        &mut self,
        paint: &mut Paint<'_>,
        rect: UiRect,
        input: &InputState,
    ) -> Option<UiRect> {
        let y = rect.y + 8.0;
        let button = |x, w| UiRect::new(x, y, w, 32.0);
        if paint.button(
            "↶",
            button(12.0, 34.0),
            input,
            KeyStyle::Quiet,
            self.calc.can_undo(),
        ) {
            self.calc.undo();
        }
        if paint.button(
            "↷",
            button(54.0, 34.0),
            input,
            KeyStyle::Quiet,
            self.calc.can_redo(),
        ) {
            self.calc.redo();
        }
        let mut anchor = None;
        for (label, menu, hit) in [
            ("… ▾", Menu::Mode, button(95.0, 52.0)),
            ("☰", Menu::Options, button(154.0, 35.0)),
        ] {
            if paint.button(label, hit, input, KeyStyle::Quiet, true) {
                self.action(Open(menu));
            }
            if self.menu == Some(menu) {
                anchor = Some(hit);
            }
        }
        anchor
    }

    fn keypad(
        &mut self,
        paint: &mut Paint<'_>,
        rect: UiRect,
        input: &InputState,
    ) -> Option<UiRect> {
        let gap = 4.0;
        let w = (rect.w - 4.0 * gap) / 5.0;
        let h = (rect.h - 4.0 * gap) / 5.0;
        let mut menu_anchor = None;
        for (row, keys) in KEYS.iter().enumerate() {
            for (col, &(label, action)) in keys.iter().enumerate() {
                if label.is_empty() {
                    continue;
                }
                let key = UiRect::new(
                    rect.x + col as f32 * (w + gap),
                    rect.y + row as f32 * (h + gap),
                    w,
                    h,
                );
                let (key, style) = match action {
                    Solve => (
                        UiRect::new(key.x, key.y, w, 2.0 * h + gap),
                        KeyStyle::Accent,
                    ),
                    Open(menu) => {
                        if self.menu == Some(menu) {
                            menu_anchor = Some(key);
                        }
                        (key, KeyStyle::Quiet)
                    }
                    _ => (key, KeyStyle::Standard),
                };
                if paint.button(label, key, input, style, true) {
                    self.action(action);
                    if matches!(action, Open(_)) {
                        menu_anchor = Some(key);
                    }
                }
            }
        }
        menu_anchor
    }

    fn history(&mut self, paint: &mut Paint<'_>, rect: UiRect, input: &InputState, bump: &Bump) {
        let inside = input
            .valid_pointer_pos()
            .is_some_and(|(x, y)| rect.contains(x, y));
        let visible = (rect.h / HISTORY_ROW) as usize;
        let limit = self.calc.history.len().saturating_sub(visible);
        if inside && input.scroll_delta_y != 0.0 {
            if input.scroll_delta_y < 0.0 {
                self.history_offset = (self.history_offset + 1).min(limit);
            } else {
                self.history_offset = self.history_offset.saturating_sub(1);
            }
        }
        if (input.key_up || input.key_down) && !self.calc.history.is_empty() {
            let index = match self.recalled {
                Some(previous) if input.key_up => (previous + 1).min(self.calc.history.len() - 1),
                Some(previous) => previous.saturating_sub(1),
                None => 0,
            };
            if let Some(row) = self.calc.newest(index) {
                self.calc.recall(row.expression);
                self.recalled = Some(index);
                if index < self.history_offset {
                    self.history_offset = index;
                } else if index >= self.history_offset + visible {
                    self.history_offset = index + 1 - visible;
                }
            }
        }
        self.history_offset = self.history_offset.min(limit);
        for index in 0..visible {
            let Some(row) = self.calc.newest(self.history_offset + index) else {
                break;
            };
            let item = UiRect::new(
                rect.x,
                rect.y + rect.h - (index + 1) as f32 * HISTORY_ROW,
                rect.w,
                HISTORY_ROW,
            );
            if input
                .valid_pointer_pos()
                .is_some_and(|(x, y)| item.contains(x, y))
            {
                paint.canvas.fill_rect(item, paint.theme.bg_hover);
                if input.pointer_just_released {
                    self.calc.recall(row.expression);
                    self.recalled = Some(self.history_offset + index);
                }
            }
            paint.canvas.fill_rect(
                UiRect::new(item.x, item.y, item.w, 1.0),
                paint.theme.separator,
            );
            let inner = UiRect::new(item.x + 14.0, item.y, item.w - 28.0, item.h);
            let (expression, tail) = inner.split_left(inner.w * 0.59);
            let (equals, result) = tail.split_left(26.0);
            paint.label(
                localized(row.expression.as_str(), bump),
                expression,
                17.0,
                TextAlign::Left,
            );
            paint.label("=", equals, 17.0, TextAlign::Center);
            let value = number(row.value, true);
            paint.canvas.draw_text_aligned_bold(
                paint.text,
                localized(value.as_str(), bump),
                result,
                paint.theme.text_primary,
                17.0,
                24.0,
                TextAlign::Right,
            );
        }
    }

    fn display(&mut self, paint: &mut Paint<'_>, rect: UiRect, input: &InputState, bump: &Bump) {
        let (entry, tools) = rect.split_left(rect.w - 29.0);
        let (entry, status) = entry.split_top(32.0);
        let caption = match self.calc.entry.result {
            Some(Err(Error::Syntax)) => "Expresión incompleta o inválida",
            Some(Err(Error::DivisionByZero)) => "División por cero",
            Some(Err(Error::Domain)) => "Operación fuera de dominio",
            Some(Err(Error::Range)) => "Resultado fuera de rango",
            _ => "",
        };
        if paint.button(
            "⌫",
            UiRect::new(tools.x, tools.y, tools.w, 32.0),
            input,
            KeyStyle::Plain,
            !self.calc.entry.expression.is_empty(),
        ) {
            self.action(Delete);
        }
        paint.muted(caption, status, 13.0, TextAlign::Left);

        let shown = self.calc.entry.shown();
        let shown = shown.as_str();
        let editing = !matches!(self.calc.entry.result, Some(Ok(_)));
        let font = 20.0;
        let advance = font * 0.602;
        let count = shown.len() as f32;
        let cursor = self.calc.entry.cursor as f32;
        let offset = if editing {
            (cursor * advance - entry.w + 3.0).max(0.0)
        } else {
            0.0
        };
        let origin = entry.x - offset;
        if let Some((x, y)) = input.valid_pointer_pos() {
            if input.pointer_just_released && entry.contains(x, y) {
                let at = ((x - origin) / advance).round().clamp(0.0, count) as usize;
                self.calc.move_cursor(at);
            }
        }
        let value = localized(shown, bump);
        if editing {
            paint.canvas.draw_text_aligned_clipped(
                paint.text,
                value,
                UiRect::new(
                    origin,
                    entry.y,
                    (count * advance + 20.0).max(entry.w),
                    entry.h,
                ),
                entry,
                if shown.is_empty() {
                    paint.theme.text_secondary
                } else {
                    paint.theme.text_primary
                },
                font,
                27.0,
                TextAlign::Left,
            );
        } else {
            paint.canvas.draw_text_aligned_bold(
                paint.text,
                value,
                entry,
                paint.theme.text_primary,
                font,
                27.0,
                TextAlign::Left,
            );
        }
        if editing && self.focused {
            let x = (origin + self.calc.entry.cursor as f32 * advance)
                .clamp(entry.x, entry.x + entry.w - 1.0);
            paint
                .canvas
                .fill_rect(UiRect::new(x, entry.y + 6.0, 1.0, 20.0), paint.theme.accent);
        }
    }

    fn popup(&mut self, paint: &mut Paint<'_>, menu: Menu, anchor: UiRect, input: &InputState) {
        let choices = menu.choices();
        let mut labels = [ContextMenuItem::item(""); 8];
        for (slot, (label, _)) in labels.iter_mut().zip(choices) {
            *slot = ContextMenuItem::item(label);
        }
        let items = &labels[..choices.len()];
        let height = PopupMenuWidget::preferred_height(items, 27.0);
        let header = matches!(menu, Menu::Mode | Menu::Options);
        let width = if header { 184.0 } else { 244.0 };
        let y = if header {
            anchor.y + anchor.h + 2.0
        } else {
            anchor.y - height - 3.0
        };
        let rect = UiRect::new((anchor.x + anchor.w - width).max(8.0), y, width, height);
        let mut widget = PopupMenuWidget::new(rect, items);
        widget.row_height = 27.0;
        if let Some(index) = widget
            .show(paint.canvas, paint.text, input, paint.theme)
            .activated_index
        {
            match menu {
                Menu::Mode => {}
                Menu::Options => {
                    self.calc.clear_history();
                    self.history_offset = 0;
                    self.recalled = None;
                }
                Menu::Constants | Menu::Functions => self.calc.insert(choices[index].1, false),
            }
            self.menu = None;
        } else if input.pointer_just_released
            && !rect.contains(input.pointer_pos.0, input.pointer_pos.1)
        {
            self.menu = None;
        }
    }
}

struct Paint<'a> {
    canvas: &'a mut SurfaceCanvas,
    text: &'a mut TextEngine,
    theme: &'a Theme,
}

#[derive(Clone, Copy)]
enum KeyStyle {
    Standard,
    Quiet,
    Plain,
    Accent,
}

impl Paint<'_> {
    fn button(
        &mut self,
        label: &str,
        rect: UiRect,
        input: &InputState,
        style: KeyStyle,
        enabled: bool,
    ) -> bool {
        let mut palette = *self.theme;
        if matches!(style, KeyStyle::Plain) {
            let hovered = enabled
                && input
                    .valid_pointer_pos()
                    .is_some_and(|(x, y)| rect.contains(x, y));
            if hovered {
                self.canvas.fill_rounded_rect(rect, 5.0, palette.bg_hover);
            }
            self.canvas.draw_text_aligned(
                self.text,
                label,
                rect,
                if enabled {
                    palette.text_primary
                } else {
                    palette.text_secondary
                },
                16.0,
                22.0,
                TextAlign::Center,
            );
            return hovered && input.pointer_just_released;
        }
        palette.font_size = if matches!(style, KeyStyle::Quiet) {
            14.0
        } else {
            17.0
        };
        palette.line_height = palette.font_size + 7.0;
        palette.widget_gradient = None;
        palette.border_radius = 5.0;
        let mut button = ButtonWidget::new(rect, label);
        button.disabled = !enabled;
        if matches!(style, KeyStyle::Accent) {
            button.variant = core_ui::ButtonVariant::Accent;
        }
        button.show(self.canvas, self.text, input, &palette).clicked
    }

    fn label(&mut self, label: &str, rect: UiRect, size: f32, align: TextAlign) {
        self.canvas.draw_text_aligned(
            self.text,
            label,
            rect,
            self.theme.text_primary,
            size,
            size + 6.0,
            align,
        );
    }

    fn muted(&mut self, label: &str, rect: UiRect, size: f32, align: TextAlign) {
        self.canvas.draw_text_aligned(
            self.text,
            label,
            rect,
            self.theme.text_secondary,
            size,
            size + 6.0,
            align,
        );
    }
}

fn localized<'a>(value: &str, bump: &'a Bump) -> &'a str {
    let mut shown = ArenaString::with_capacity_in(value.len() * 3, bump);
    for ch in value.chars() {
        shown.push(match ch {
            '.' => ',',
            '*' => '×',
            '/' => '÷',
            '-' => '−',
            _ => ch,
        });
    }
    shown.into_bump_str()
}

impl XdgAppHandler for App {
    fn on_focus_change(&mut self, focused: bool) -> bool {
        self.focused = focused;
        true
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        let open_menu = self.menu.is_some();
        if input.key_escape {
            if !open_menu {
                return false;
            }
            self.menu = None;
        }
        if input.focus_lost {
            self.focused = false;
        } else if input.pointer_just_pressed || input.key_enter || !input.typed_text.is_empty() {
            self.focused = true;
        }
        let empty_input = InputState {
            pointer_left: true,
            ..InputState::default()
        };
        let content_input = if open_menu { &empty_input } else { input };
        self.keyboard(content_input);

        canvas.clear_window(theme.bg_window);
        let root = UiRect::new(0.0, 0.0, canvas.width() as f32, canvas.height() as f32);
        let (toolbar, body) = root.split_top(HEADER_HEIGHT);
        let (history, body) = body.split_top((body.h - INPUT_HEIGHT - KEYPAD_HEIGHT).max(0.0));
        let (entry, keys) = body.split_top(INPUT_HEIGHT);
        let mut paint = Paint {
            canvas,
            text,
            theme,
        };
        paint.canvas.fill_rect(toolbar, theme.bg_panel);
        paint.canvas.fill_rect(history, theme.bg_widget);
        for y in [history.y, entry.y] {
            paint
                .canvas
                .fill_rect(UiRect::new(root.x, y, root.w, 1.0), theme.separator);
        }
        let header_anchor = self.toolbar(&mut paint, toolbar, content_input);
        let key_anchor = self.keypad(&mut paint, keys.inset(12.0), content_input);
        self.history(&mut paint, history, content_input, bump);
        self.display(&mut paint, entry.inset(12.0), content_input, bump);
        if let (Some(menu), Some(anchor)) = (self.menu, header_anchor.or(key_anchor)) {
            self.popup(
                &mut paint,
                menu,
                anchor,
                if open_menu { input } else { &empty_input },
            );
        }
        true
    }
}

pub fn run_main() {
    if core_arena::applet_args().any(|arg| arg == "--self-test") {
        self_test();
        return;
    }
    let window = XdgWindowConfig {
        title: "Calculadora Arena",
        app_id: "rx-calc",
        width: WIDTH,
        height: HEIGHT,
        resizable: true,
    };
    if let Err(error) = run_xdg_app(window, App::default()) {
        eprintln!("rx-calc: Wayland error: {error}");
        std::process::exit(1);
    }
}

fn self_test() {
    use expression::evaluate;
    assert_eq!(evaluate("2+3*4"), Ok(14.0));
    assert_eq!(evaluate("-(2+3)*20%"), Ok(-1.0));
    assert_eq!(evaluate("200+10%"), Ok(220.0));
    assert_eq!(evaluate("2^3^2"), Ok(512.0));
    assert_eq!(evaluate("2(4+3)"), Ok(14.0));
    assert_eq!(evaluate("sqrt(81)+0xF mod 4"), Ok(12.0));
    assert_eq!(evaluate("5!"), Ok(120.0));
    assert_eq!(evaluate("2/(3-3)"), Err(Error::DivisionByZero));
    assert_eq!(evaluate("sqrt(-1)"), Err(Error::Domain));
    assert_eq!(evaluate("2+(3"), Err(Error::Syntax));
    assert_eq!(evaluate("1e308*10"), Err(Error::Range));
    assert_eq!(number(evaluate("0.1+0.2").unwrap(), true).as_str(), "0.3");

    let mut app = App::default();
    let calc = &mut app.calc;
    calc.insert("1.5+2", false);
    assert!(calc.solve());
    calc.insert("*4", true);
    assert!(calc.solve());
    assert_eq!(calc.entry.result, Some(Ok(14.0)));
    calc.undo();
    calc.move_cursor(4);
    calc.delete(false);
    calc.insert("5", false);
    assert!(calc.solve());
    assert_eq!(calc.entry.result, Some(Ok(17.5)));
    calc.undo();
    calc.redo();
    assert_eq!(calc.entry.result, Some(Ok(17.5)));
    for _ in 0..HISTORY_LEN {
        calc.clear();
        calc.insert("5", false);
        assert!(calc.solve());
    }
    assert_eq!(calc.history.len(), HISTORY_LEN);
    assert_eq!(calc.newest(HISTORY_LEN - 1).unwrap().value, 5.0);
    app.menu = Some(Menu::Functions);
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(WIDTH, HEIGHT).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    let theme = core_ui::ArenaConfig::default().theme;
    arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump));
    let baseline = arena.allocated_bytes();
    for _ in 0..100 {
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
}

#[test]
fn arithmetic_editing_history_and_zero_arena_growth() {
    self_test();
}
