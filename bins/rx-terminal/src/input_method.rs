#![forbid(unsafe_code)]

use core_arena::InlineStr;
use core_ui::wayland::smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym};
use core_ui::{ImePreedit, InputState};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ComposeOutcome {
    Swallowed,
    PassThrough,
    Composed(InlineStr<16>),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum DeadAccent {
    Acute,
    Grave,
    Circumflex,
    Tilde,
    Diaeresis,
    Cedilla,
    Ring,
    Caron,
    Macron,
    Breve,
    Dot,
    DoubleAcute,
    Ogonek,
}

impl DeadAccent {
    fn from_keysym(keysym: Keysym) -> Option<Self> {
        match keysym {
            Keysym::dead_acute => Some(Self::Acute),
            Keysym::dead_grave => Some(Self::Grave),
            Keysym::dead_circumflex => Some(Self::Circumflex),
            Keysym::dead_tilde => Some(Self::Tilde),
            Keysym::dead_diaeresis => Some(Self::Diaeresis),
            Keysym::dead_cedilla => Some(Self::Cedilla),
            Keysym::dead_abovering => Some(Self::Ring),
            Keysym::dead_caron => Some(Self::Caron),
            Keysym::dead_macron => Some(Self::Macron),
            Keysym::dead_breve => Some(Self::Breve),
            Keysym::dead_abovedot => Some(Self::Dot),
            Keysym::dead_doubleacute => Some(Self::DoubleAcute),
            Keysym::dead_ogonek => Some(Self::Ogonek),
            _ => None,
        }
    }

    fn preview(self) -> &'static str {
        match self {
            Self::Acute => "´",
            Self::Grave => "`",
            Self::Circumflex => "^",
            Self::Tilde => "~",
            Self::Diaeresis => "¨",
            Self::Cedilla => "¸",
            Self::Ring => "°",
            Self::Caron => "ˇ",
            Self::Macron => "¯",
            Self::Breve => "˘",
            Self::Dot => "˙",
            Self::DoubleAcute => "˝",
            Self::Ogonek => "˛",
        }
    }

    fn standalone(self) -> char {
        match self {
            Self::Acute => '\'',
            Self::Grave => '`',
            Self::Circumflex => '^',
            Self::Tilde => '~',
            Self::Diaeresis => '"',
            Self::Cedilla => ',',
            Self::Ring => '°',
            Self::Caron => 'ˇ',
            Self::Macron => '¯',
            Self::Breve => '˘',
            Self::Dot => '˙',
            Self::DoubleAcute => '"',
            Self::Ogonek => '˛',
        }
    }

    fn combine(self, base: char) -> Option<char> {
        match (self, base) {
            (Self::Acute, 'a') => Some('á'),
            (Self::Acute, 'e') => Some('é'),
            (Self::Acute, 'i') => Some('í'),
            (Self::Acute, 'o') => Some('ó'),
            (Self::Acute, 'u') => Some('ú'),
            (Self::Acute, 'y') => Some('ý'),
            (Self::Acute, 'c') => Some('ć'),
            (Self::Acute, 'n') => Some('ń'),
            (Self::Acute, 's') => Some('ś'),
            (Self::Acute, 'z') => Some('ź'),
            (Self::Acute, 'A') => Some('Á'),
            (Self::Acute, 'E') => Some('É'),
            (Self::Acute, 'I') => Some('Í'),
            (Self::Acute, 'O') => Some('Ó'),
            (Self::Acute, 'U') => Some('Ú'),
            (Self::Acute, 'Y') => Some('Ý'),
            (Self::Acute, 'C') => Some('Ć'),
            (Self::Acute, 'N') => Some('Ń'),
            (Self::Acute, 'S') => Some('Ś'),
            (Self::Acute, 'Z') => Some('Ź'),
            (Self::Acute, ' ') => Some('´'),

            (Self::Grave, 'a') => Some('à'),
            (Self::Grave, 'e') => Some('è'),
            (Self::Grave, 'i') => Some('ì'),
            (Self::Grave, 'o') => Some('ò'),
            (Self::Grave, 'u') => Some('ù'),
            (Self::Grave, 'A') => Some('À'),
            (Self::Grave, 'E') => Some('È'),
            (Self::Grave, 'I') => Some('Ì'),
            (Self::Grave, 'O') => Some('Ò'),
            (Self::Grave, 'U') => Some('Ù'),
            (Self::Grave, ' ') => Some('`'),

            (Self::Circumflex, 'a') => Some('â'),
            (Self::Circumflex, 'e') => Some('ê'),
            (Self::Circumflex, 'i') => Some('î'),
            (Self::Circumflex, 'o') => Some('ô'),
            (Self::Circumflex, 'u') => Some('û'),
            (Self::Circumflex, 'A') => Some('Â'),
            (Self::Circumflex, 'E') => Some('Ê'),
            (Self::Circumflex, 'I') => Some('Î'),
            (Self::Circumflex, 'O') => Some('Ô'),
            (Self::Circumflex, 'U') => Some('Û'),
            (Self::Circumflex, ' ') => Some('^'),

            (Self::Tilde, 'a') => Some('ã'),
            (Self::Tilde, 'n') => Some('ñ'),
            (Self::Tilde, 'o') => Some('õ'),
            (Self::Tilde, 'A') => Some('Ã'),
            (Self::Tilde, 'N') => Some('Ñ'),
            (Self::Tilde, 'O') => Some('Õ'),
            (Self::Tilde, ' ') => Some('~'),

            (Self::Diaeresis, 'a') => Some('ä'),
            (Self::Diaeresis, 'e') => Some('ë'),
            (Self::Diaeresis, 'i') => Some('ï'),
            (Self::Diaeresis, 'o') => Some('ö'),
            (Self::Diaeresis, 'u') => Some('ü'),
            (Self::Diaeresis, 'y') => Some('ÿ'),
            (Self::Diaeresis, 'A') => Some('Ä'),
            (Self::Diaeresis, 'E') => Some('Ë'),
            (Self::Diaeresis, 'I') => Some('Ï'),
            (Self::Diaeresis, 'O') => Some('Ö'),
            (Self::Diaeresis, 'U') => Some('Ü'),
            (Self::Diaeresis, 'Y') => Some('Ÿ'),
            (Self::Diaeresis, ' ') => Some('¨'),

            (Self::Cedilla, 'c') => Some('ç'),
            (Self::Cedilla, 'C') => Some('Ç'),
            (Self::Cedilla, 's') => Some('ş'),
            (Self::Cedilla, 'S') => Some('Ş'),
            (Self::Cedilla, ' ') => Some('¸'),

            (Self::Ring, 'a') => Some('å'),
            (Self::Ring, 'A') => Some('Å'),
            (Self::Ring, 'u') => Some('ů'),
            (Self::Ring, 'U') => Some('Ů'),
            (Self::Ring, ' ') => Some('°'),

            (Self::Caron, 'c') => Some('č'),
            (Self::Caron, 'C') => Some('Č'),
            (Self::Caron, 's') => Some('š'),
            (Self::Caron, 'S') => Some('Š'),
            (Self::Caron, 'z') => Some('ž'),
            (Self::Caron, 'Z') => Some('Ž'),
            (Self::Caron, 'r') => Some('ř'),
            (Self::Caron, 'R') => Some('Ř'),
            (Self::Caron, 'e') => Some('ě'),
            (Self::Caron, 'E') => Some('Ě'),

            (Self::Macron, 'a') => Some('ā'),
            (Self::Macron, 'e') => Some('ē'),
            (Self::Macron, 'i') => Some('ī'),
            (Self::Macron, 'o') => Some('ō'),
            (Self::Macron, 'u') => Some('ū'),

            (Self::Breve, 'a') => Some('ă'),
            (Self::Breve, 'g') => Some('ğ'),
            (Self::Breve, 'G') => Some('Ğ'),

            (Self::Dot, 'z') => Some('ż'),
            (Self::Dot, 'Z') => Some('Ż'),
            (Self::Dot, 'c') => Some('ċ'),

            (Self::DoubleAcute, 'o') => Some('ő'),
            (Self::DoubleAcute, 'O') => Some('Ő'),
            (Self::DoubleAcute, 'u') => Some('ű'),
            (Self::DoubleAcute, 'U') => Some('Ű'),

            (Self::Ogonek, 'a') => Some('ą'),
            (Self::Ogonek, 'e') => Some('ę'),
            (Self::Ogonek, 'A') => Some('Ą'),
            (Self::Ogonek, 'E') => Some('Ę'),
            _ => None,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum PendingCompose {
    None,
    Dead(DeadAccent),
    MultiWait,
    MultiFirst(char),
}

#[derive(Copy, Clone, Debug)]
pub(super) struct ComposeState {
    pending: PendingCompose,
}

impl Default for ComposeState {
    fn default() -> Self {
        Self {
            pending: PendingCompose::None,
        }
    }
}

fn is_modifier_keysym(keysym: Keysym) -> bool {
    matches!(
        keysym,
        Keysym::Control_L
            | Keysym::Control_R
            | Keysym::Alt_L
            | Keysym::Alt_R
            | Keysym::Shift_L
            | Keysym::Shift_R
            | Keysym::Super_L
            | Keysym::Super_R
            | Keysym::Meta_L
            | Keysym::Meta_R
            | Keysym::ISO_Level3_Shift
            | Keysym::ISO_Level5_Shift
            | Keysym::Caps_Lock
            | Keysym::Num_Lock
    )
}

fn keysym_base_char(event: &KeyEvent) -> Option<char> {
    if let Some(ch) = event.keysym.key_char() {
        if !ch.is_control() {
            return Some(ch);
        }
    }
    event
        .utf8
        .as_deref()
        .and_then(|s| s.chars().next())
        .filter(|c| !c.is_control())
}

fn compose_pair(a: char, b: char) -> Option<char> {
    match (a, b) {
        ('\'', c) | (c, '\'') => DeadAccent::Acute.combine(c),
        ('`', c) | (c, '`') => DeadAccent::Grave.combine(c),
        ('^', c) | (c, '^') => DeadAccent::Circumflex.combine(c),
        ('~', c) | (c, '~') => DeadAccent::Tilde.combine(c),
        ('"', c) | (c, '"') => DeadAccent::Diaeresis.combine(c),
        (',', 'c') | ('c', ',') => Some('ç'),
        (',', 'C') | ('C', ',') => Some('Ç'),
        ('s', 's') => Some('ß'),
        ('a', 'e') => Some('æ'),
        ('A', 'E') => Some('Æ'),
        ('o', 'e') => Some('œ'),
        ('O', 'E') => Some('Œ'),
        ('o', 'a') | ('a', 'o') => Some('å'),
        ('O', 'A') | ('A', 'O') => Some('Å'),
        ('o', '/') | ('/', 'o') => Some('ø'),
        ('O', '/') | ('/', 'O') => Some('Ø'),
        ('=', 'e') | ('e', '=') | ('=', 'E') | ('E', '=') => Some('€'),
        ('-', 'L') | ('L', '-') => Some('£'),
        ('=', 'Y') | ('Y', '=') => Some('¥'),
        ('<', '<') => Some('«'),
        ('>', '>') => Some('»'),
        ('?', '?') => Some('¿'),
        ('!', '!') => Some('¡'),
        ('-', '>') => Some('→'),
        ('<', '-') => Some('←'),
        ('<', '=') => Some('≤'),
        ('>', '=') => Some('≥'),
        ('!', '=') => Some('≠'),
        ('+', '-') => Some('±'),
        ('o', 'o') => Some('°'),
        ('.', '.') => Some('…'),
        ('-', '-') => Some('—'),
        _ => None,
    }
}

fn xkb_already_composed(event: &KeyEvent) -> bool {
    let Some(utf8) = event.utf8.as_deref() else {
        return false;
    };
    if utf8.is_empty() {
        return false;
    }
    if let Some(ch) = event.keysym.key_char() {
        let mut buf = [0u8; 4];
        return ch.encode_utf8(&mut buf) != utf8;
    }
    false
}

impl ComposeState {
    pub fn clear(&mut self) {
        self.pending = PendingCompose::None;
    }

    pub fn preedit(&self) -> &str {
        match self.pending {
            PendingCompose::None => "",
            PendingCompose::Dead(accent) => accent.preview(),
            PendingCompose::MultiWait | PendingCompose::MultiFirst(_) => "·",
        }
    }

    pub fn handle_key(&mut self, event: &KeyEvent, input: &InputState) -> ComposeOutcome {
        if is_modifier_keysym(event.keysym) {
            return ComposeOutcome::PassThrough;
        }
        if !input.mod_ctrl && !input.mod_alt && !input.mod_super {
            if let Some(accent) = DeadAccent::from_keysym(event.keysym) {
                if let PendingCompose::Dead(prev) = self.pending {
                    self.pending = PendingCompose::None;
                    if prev == accent {
                        let mut out = InlineStr::new();
                        out.push_str_truncate(accent.preview());
                        return ComposeOutcome::Composed(out);
                    }
                }
                self.pending = PendingCompose::Dead(accent);
                return ComposeOutcome::Swallowed;
            }
            if event.keysym == Keysym::Multi_key {
                self.pending = PendingCompose::MultiWait;
                return ComposeOutcome::Swallowed;
            }
        }

        if self.pending == PendingCompose::None {
            return ComposeOutcome::PassThrough;
        }

        if matches!(event.keysym, Keysym::Escape | Keysym::BackSpace) {
            self.pending = PendingCompose::None;
            return ComposeOutcome::Swallowed;
        }

        if input.mod_ctrl || input.mod_alt || input.mod_super {
            self.pending = PendingCompose::None;
            return ComposeOutcome::PassThrough;
        }

        // If sctk/libxkbcommon already composed this key via XCompose, pass it through unchanged.
        if xkb_already_composed(event) {
            self.pending = PendingCompose::None;
            return ComposeOutcome::PassThrough;
        }

        let Some(ch) = keysym_base_char(event) else {
            self.pending = PendingCompose::None;
            return ComposeOutcome::PassThrough;
        };

        match self.pending {
            PendingCompose::None => ComposeOutcome::PassThrough,
            PendingCompose::Dead(accent) => {
                self.pending = PendingCompose::None;
                let mut out = InlineStr::new();
                if let Some(composed) = accent.combine(ch) {
                    out.push_char(composed);
                } else {
                    out.push_char(accent.standalone());
                    out.push_char(ch);
                }
                ComposeOutcome::Composed(out)
            }
            PendingCompose::MultiWait => {
                self.pending = PendingCompose::MultiFirst(ch);
                ComposeOutcome::Swallowed
            }
            PendingCompose::MultiFirst(first) => {
                self.pending = PendingCompose::None;
                let mut out = InlineStr::new();
                if let Some(composed) = compose_pair(first, ch) {
                    out.push_char(composed);
                    ComposeOutcome::Composed(out)
                } else {
                    ComposeOutcome::Swallowed
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct InputMethodState {
    pub ime_preedit: ImePreedit,
    pub compose: ComposeState,
}

impl InputMethodState {
    pub fn active_preedit(&self) -> (&str, Option<(usize, usize)>) {
        if !self.ime_preedit.text.is_empty() {
            let text = self.ime_preedit.text.as_str();
            let range = if self.ime_preedit.cursor_begin >= 0 && self.ime_preedit.cursor_end >= 0 {
                let b = (self.ime_preedit.cursor_begin as usize).min(text.len());
                let e = (self.ime_preedit.cursor_end as usize).min(text.len());
                Some((b, e.max(b)))
            } else {
                None
            };
            (text, range)
        } else {
            let text = self.compose.preedit();
            if text.is_empty() {
                ("", None)
            } else {
                (text, Some((text.len(), text.len())))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(keysym: Keysym, utf8: Option<&str>) -> KeyEvent {
        KeyEvent {
            time: 0,
            raw_code: 0,
            keysym,
            utf8: utf8.map(str::to_owned),
        }
    }

    #[test]
    fn dead_key_composes_without_duplicating_xkb_output() {
        let mut compose = ComposeState::default();
        let input = InputState::new();

        assert_eq!(
            compose.handle_key(&ev(Keysym::dead_acute, None), &input),
            ComposeOutcome::Swallowed
        );
        assert_eq!(compose.preedit(), "´");
        assert_eq!(
            compose.handle_key(&ev(Keysym::a, Some("a")), &input),
            ComposeOutcome::Composed(InlineStr::from_str_truncate("á"))
        );
        assert_eq!(compose.preedit(), "");

        // When XKB already resolved the composed UTF-8 string, do not double-compose.
        assert_eq!(
            compose.handle_key(&ev(Keysym::dead_tilde, None), &input),
            ComposeOutcome::Swallowed
        );
        assert_eq!(
            compose.handle_key(&ev(Keysym::n, Some("ñ")), &input),
            ComposeOutcome::PassThrough
        );
        assert_eq!(compose.preedit(), "");
    }

    #[test]
    fn multi_key_composes_pairs_and_escape_cancels() {
        let mut compose = ComposeState::default();
        let input = InputState::new();

        assert_eq!(
            compose.handle_key(&ev(Keysym::Multi_key, None), &input),
            ComposeOutcome::Swallowed
        );
        assert_eq!(compose.preedit(), "·");
        assert_eq!(
            compose.handle_key(&ev(Keysym::Shift_L, None), &input),
            ComposeOutcome::PassThrough
        );
        assert_eq!(
            compose.handle_key(&ev(Keysym::asciitilde, Some("~")), &input),
            ComposeOutcome::Swallowed
        );
        assert_eq!(
            compose.handle_key(&ev(Keysym::n, Some("n")), &input),
            ComposeOutcome::Composed(InlineStr::from_str_truncate("ñ"))
        );

        assert_eq!(
            compose.handle_key(&ev(Keysym::dead_circumflex, None), &input),
            ComposeOutcome::Swallowed
        );
        assert_eq!(
            compose.handle_key(&ev(Keysym::Escape, None), &input),
            ComposeOutcome::Swallowed
        );
        assert_eq!(compose.preedit(), "");
    }
}
