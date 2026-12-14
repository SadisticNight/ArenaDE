#![forbid(unsafe_code)]

use core_ui::Language;

/// Static UI strings for TArena (`rx-terminal`). Zero heap allocations.
pub(super) struct Strings {
    pub no_prev_prompts: &'static str,
    pub end_of_history: &'static str,
    pub input_busy: &'static str,
    pub max_tabs: &'static str,
    pub max_panes: &'static str,
    pub link_opener_busy: &'static str,
    pub paste_limit_error: &'static str,
    pub cli_unknown_arg: &'static str,
    pub cli_exec_requires_prog: &'static str,
    pub cli_pty_error: &'static str,
    pub help_text: &'static str,
}

const ES: Strings = Strings {
    no_prev_prompts: "Sin prompts previos",
    end_of_history: "Al final del historial",
    input_busy: "Entrada ocupada: vuelve a intentarlo",
    max_tabs: "Máximo 16 pestañas",
    max_panes: "Máximo 16 paneles por pestaña",
    link_opener_busy: "Abridor de enlaces ocupado; vuelve a intentarlo",
    paste_limit_error: "Pegado limitado a 8 MiB",
    cli_unknown_arg: "rx-terminal: argumento desconocido",
    cli_exec_requires_prog: "rx-terminal: -e requiere un programa",
    cli_pty_error: "rx-terminal: no se pudo abrir el PTY",
    help_text: "TArena (rx-terminal) [-e PROGRAMA [ARG...]]\nTerminal Wayland en Rust seguro (estilo QTerminal + valores Kitty).\nPestañas: Ctrl+Shift+T/W | Splits: Ctrl+Shift+O (horiz) / Ctrl+Shift+E (vert) | Panel: Alt+Flechas.\nBuscar: Ctrl+Shift+F | Prompts: Ctrl+Shift+Z/X | Zoom ±2: Ctrl+ + / - / 0 (incl. numpad) | Idioma: Ctrl+Shift+F7.\nEdita tu configuración con `tarenaconf` (~/.config/arenade/terminal.conf).",
};

const EN: Strings = Strings {
    no_prev_prompts: "No previous prompts",
    end_of_history: "At end of history",
    input_busy: "Input busy: try again",
    max_tabs: "Maximum 16 tabs",
    max_panes: "Maximum 16 panes per tab",
    link_opener_busy: "Link opener busy; try again",
    paste_limit_error: "Paste limited to 8 MiB",
    cli_unknown_arg: "rx-terminal: unknown argument",
    cli_exec_requires_prog: "rx-terminal: -e requires a program",
    cli_pty_error: "rx-terminal: failed to open PTY",
    help_text: "TArena (rx-terminal) [-e PROGRAM [ARG...]]\nSafe-Rust Wayland terminal (QTerminal UI + Kitty defaults).\nTabs: Ctrl+Shift+T/W | Splits: Ctrl+Shift+O (horiz) / Ctrl+Shift+E (vert) | Panes: Alt+Arrows.\nFind: Ctrl+Shift+F | Prompts: Ctrl+Shift+Z/X | Zoom ±2: Ctrl+ + / - / 0 (incl. numpad) | Language: Ctrl+Shift+F7.\nEdit your config with `tarenaconf` (~/.config/arenade/terminal.conf).",
};

const IA: Strings = Strings {
    no_prev_prompts: "Nulle prompts precedente",
    end_of_history: "Al fin del historia",
    input_busy: "Entrata occupate: essaya de novo",
    max_tabs: "Maximo 16 schedas",
    max_panes: "Maximo 16 pannellos per scheda",
    link_opener_busy: "Apritor de ligamines occupate; essaya de novo",
    paste_limit_error: "Collage limitate a 8 MiB",
    cli_unknown_arg: "rx-terminal: argumento incognite",
    cli_exec_requires_prog: "rx-terminal: -e require un programma",
    cli_pty_error: "rx-terminal: impossibile aperir PTY",
    help_text: "TArena (rx-terminal) [-e PROGRAMMA [ARG...]]\nTerminal Wayland in Rust secur (stilo QTerminal + valores Kitty).\nSchedas: Ctrl+Shift+T/W | Divisiones: Ctrl+Shift+O (horiz) / Ctrl+Shift+E (vert) | Pannellos: Alt+Flechas.\nCercar: Ctrl+Shift+F | Prompts: Ctrl+Shift+Z/X | Zoom ±2: Ctrl+ + / - / 0 (incl. numpad) | Lingua: Ctrl+Shift+F7.\nModifica tu configuration con `tarenaconf` (~/.config/arenade/terminal.conf).",
};

const EO: Strings = Strings {
    no_prev_prompts: "Neniuj antaŭaj komandlinioj",
    end_of_history: "Ĉe la fino de la historio",
    input_busy: "Enigo okupita: provu denove",
    max_tabs: "Maksimume 16 langetoj",
    max_panes: "Maksimume 16 paneloj por langeto",
    link_opener_busy: "Ligilmalfermilo okupita; provu denove",
    paste_limit_error: "Algluo limigita al 8 MiB",
    cli_unknown_arg: "rx-terminal: nekonata argumento",
    cli_exec_requires_prog: "rx-terminal: -e postulas programon",
    cli_pty_error: "rx-terminal: ne eblis malfermi PTY",
    help_text: "TArena (rx-terminal) [-e PROGRAMO [ARG...]]\nSekura Rust-terminalo por Wayland (stilo QTerminal + aprioroj de Kitty).\nLangetoj: Ctrl+Shift+T/W | Dividoj: Ctrl+Shift+O (horiz) / Ctrl+Shift+E (vert) | Paneloj: Alt+Sagoj.\nSerĉi: Ctrl+Shift+F | Komandlinioj: Ctrl+Shift+Z/X | Zomo ±2: Ctrl+ + / - / 0 (inkl. numpad) | Lingvo: Ctrl+Shift+F7.\nRedaktu vian agordon per `tarenaconf` (~/.config/arenade/terminal.conf).",
};

pub(super) const fn strings(lang: Language) -> Strings {
    match lang {
        Language::Es => ES,
        Language::En => EN,
        Language::Ia => IA,
        Language::Eo => EO,
    }
}
