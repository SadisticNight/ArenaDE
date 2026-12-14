# ArenaDE — Architecture, Design System & AI Agent Rules

> **Target Agent Context (Antigravity / LLM Coding Rules):**
> This document is the single source of truth for **ArenaDE**, a lightweight, zero-framework Linux desktop environment written in **100% Safe Rust**, rendered via CPU 2D rasterization (`tiny-skia` + `cosmic-text`) into Wayland shared memory buffers (`wl_shm`), using explicit arena memory management and targeting **`kwin_wayland`** as the primary compositor.

---

## 1. Hard Technical Constraints (Non-Negotiable)

1. **Zero `unsafe` Code:**
   - Every crate and binary in the workspace **MUST** keep `#![forbid(unsafe_code)]` at the top of `lib.rs` / `main.rs`.
   - Never introduce raw pointers, `transmute`, or manual FFI blocks.
2. **Zero UI Frameworks & Zero Heavy Runtimes:**
   - **FORBIDDEN:** Qt, GTK, Slint, Iced, Egui, Winit, WebView/HTML/CSS, `tokio`, `fontconfig`, `serde`/`toml` crates (use our zero-dependency parsers in `core-ui::config`).
   - **ALLOWED STACK:** `smithay-client-toolkit`, `wayland-client`, `wayland-protocols`, `wayland-protocols-plasma`, `tiny-skia`, `cosmic-text`, `zbus` (blocking / `async-io` + `blocking`), `ksni`, `bumpalo`, `libc` (safe wrappers only when strictly required), `portable-pty` (PTY safe API, default features disabled), `vt100` (bounded terminal emulation).
3. **Arena-First Memory Model (`core-arena`):**
   - **Hot-path / Per-frame allocations:** MUST use `CycleArena` (`bumpalo::Bump`). After warmup, rendering 100+ consecutive frames **MUST NOT** grow `CycleArena` retained memory (`0 bytes` heap growth in steady state).
   - **Persistent bounded state:** MUST use `FixedSlotArena<T, N>` with generational `SlotId` and stack-allocated `InlineStr<N>`. Avoid unbounded `Vec` or `HashMap` growth in long-running daemons (`rx-panel`, `rx-notify`, `rx-session`).
4. **Extreme Release Profile:**
   - Maintain `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"`, and `-C target-cpu=native`.
   - Never embed large binary assets (fonts, PNGs) into executables; load system fonts from `/usr/share/fonts/` at startup.

---

## 2. Wayland & `kwin_wayland` Protocol Rules

ArenaDE targets **`kwin_wayland`** natively while maintaining fallback compatibility with `wlroots` compositors (`labwc`, `niri`, `sway`).

1. **Surface Placement & Roles (`core-ui::wayland`):**
   - **`kwin_wayland` does NOT implement `zwlr_layer_shell_v1`.**
   - Always probe globals in this order:
     1. **`org_kde_plasma_shell` (`plasma_shell`):** Primary method on `kwin_wayland`. Create an `xdg_toplevel` surface, bind `org_kde_plasma_surface`, and assign role + position:
        - `rx-panel`: `Role::Panel` + `PanelBehavior::AlwaysVisible` + explicit `(x, y)` bottom/top coordinates.
        - `rx-notify`: `Role::Notification` + explicit top-right `(x, y)` coordinates.
        - `rx-bg`: `Role::Desktop` + full output dimensions.
     2. **`zwlr_layer_shell_v1`:** Fallback for `labwc` / `wlroots` compositors (`Layer::Top`, `Layer::Overlay`, `Layer::Background`).
     3. **Plain `xdg_toplevel`:** Last-resort fallback for modal dialogs (`rx-runner`, `rx-leave`, `rx-polkit`, `rx-fm`, `rx-shot`).
2. **Window List Tracking (`rx-panel`):**
   - On `kwin_wayland`, bind **`org_kde_plasma_window_management`** to list open windows, read titles/app_ids, and trigger `set_state(Active)` on taskbar click.
   - Keep `ext_foreign_toplevel_list_v1` as fallback for non-KDE compositors.
3. **Nested Testing Command (Single Window, Isolated D-Bus):**
   ```bash
   WAYLAND_DISPLAY= dbus-run-session kwin_wayland --no-lockscreen --width 1280 --height 720 --socket wayland-2 --exit-with-session ~/.local/bin/arenade-start
   ```

---

## 3. Visual Design System (Kali Dark / Classic LXQt Flat 2D)

All UI widgets drawn with `tiny-skia` and `cosmic-text` must adhere strictly to this visual language so every binary feels like a cohesive desktop:

### 3.1 Color Palette (Defaults from `~/.config/arenade/config.toml`)
| Token | Hex | RGBA (`u8`) | Usage |
| :--- | :--- | :--- | :--- |
| `bg_primary` | `#0F141C` | `(15, 20, 28, 255)` | Window & panel base background |
| `bg_secondary` | `#161D27` | `(22, 29, 39, 255)` | Input fields, list rows, inactive task buttons |
| `bg_hover` | `#1F2937` | `(31, 41, 55, 255)` | Hovered buttons and list items |
| `bg_active` | `#1D4ED8` | `(29, 78, 216, 255)` | Active window tab, primary action focus |
| `accent` | `#3B82F6` | `(59, 130, 246, 255)` | Selection border, progress bars, cursor |
| `border` | `#263244` | `(38, 50, 68, 255)` | `1px` crisp structural borders |
| `text_primary` | `#E5E7EB` | `(229, 231, 235, 255)` | Primary labels, clock, active titles |
| `text_muted` | `#9CA3AF` | `(156, 163, 175, 255)` | Secondary descriptions, paths, hints |
| `danger` | `#DC2626` | `(220, 38, 38, 255)` | Shutdown/Reboot confirm, critical battery |

### 3.2 Geometry & Layout Metrics
- **Aesthetic:** Crisp, flat, technical 2D. **No blur shaders, no drop-shadow gradients, no rounded pill corners.**
- **Corner Radius:** `0px` on panels/menus; maximum `2px` on standalone modal dialogs (`rx-leave`, `rx-polkit`).
- **Borders:** Always `1.0px` solid (`border` token) aligned to half-pixel centers (`x + 0.5`) in `tiny-skia` for razor-sharp lines.
- **Spacing Grid:** Base unit `4px` (`4px`, `8px`, `12px`, `16px`).
- **Panel Height:** `32px` fixed (`panel_height` in `config.toml`), widget inner height `24px` (`4px` vertical padding).
- **Typography:**
  - Primary font: `HackNerdFont-Regular.ttf` (`Hack Nerd Font`, fallback: `Hack-Regular.ttf`, `JetBrainsMonoNerdFont-Regular.ttf`, `DejaVuSansMono.ttf`).
  - Panel & list font size: `13.0px` (line height `18.0px`).
  - Modal title font size: `14.0px`; secondary/hint text: `11.5px`.

### 3.3 Core Widgets (`core-ui`)
Build all interfaces exclusively from these four primitives:
1. `RectWidget`: Solid background + optional `1px` border.
2. `ButtonWidget`: `RectWidget` + centered/left-aligned label + `hovered` / `active` state.
3. `TextInputWidget`: `RectWidget` + text buffer + solid `2px` vertical caret + `password_mode` (`*` masking).
4. `ListWidget`: Fixed-row-height scrollable/filterable list (`26px` per row) with keyboard `Up`/`Down`/`Enter`/`Escape` navigation.

---

## 4. Workspace Map

```text
ArenaDE/
├── ARCHITECTURE.md           # This specification (read before every change)
├── Cargo.toml                # Workspace & extreme release profile
├── crates/
│   ├── core-arena/           # CycleArena, FixedSlotArena<T, N>, InlineStr<N>
│   └── core-ui/              # Wayland runners, tiny-skia widgets, config.toml parser
└── bins/
    ├── rx-session/           # Supervisor with exponential backoff (250ms..5000ms)
    ├── rx-bg/                # Desktop background surface (0% idle CPU)
    ├── rx-panel/             # Bottom taskbar, launcher trigger, window list, clock
    ├── rx-notify/            # org.freedesktop.Notifications D-Bus daemon + popups
    ├── rx-runner/            # .desktop app indexer & instant filter launcher
    ├── rx-leave/             # Lock / Suspend / Reboot / Poweroff modal
    ├── rx-polkit/            # org.freedesktop.PolicyKit1 authentication agent
    ├── rx-power/             # UPower battery monitor & lid suspend daemon
    ├── rx-net/               # NetworkManager D-Bus + ksni systray applet
    ├── rx-audio/             # PipeWire/PulseAudio volume control + ksni applet
    ├── rx-shot/              # Wayland screenshot utility
    ├── rx-fm/                # Minimal keyboard-driven file manager
    └── rx-config/            # CLI/UI config inspector & theme reloader
```

---

## 5. Mandatory Verification Workflow for Every Edit

Before reporting any task as complete, the AI agent **MUST** execute and verify:

1. **Compile & Lint Check:**
   ```bash
   cargo clippy --workspace --all-targets -- -D warnings
   ```
2. **Unit & Arena Steady-State Tests:**
   ```bash
   cargo test --workspace
   ```
3. **Release Build & Install:**
   ```bash
   cargo build --workspace --release && cp target/release/rx-* ~/.local/bin/
   ```
4. **Live `kwin_wayland` Verification (for any UI/Wayland change):**
   - Launch nested `kwin_wayland` and confirm the modified binary renders visibly, handles input events, and exits cleanly without panic or D-Bus restart loops.
   - Check binary sizes (`ls -lh target/release/rx-*`) to ensure no accidental dependency bloat was introduced.

---

## 6. Suite Satélite: Decisión de Paridad LXQt vs `rx-*`

Para cubrir la experiencia completa del escritorio LXQt sin reinventar editores complejos ni emuladores de terminal, ArenaDE adopta una estrategia híbrida sincronizada vía `core-ui::sync` (KWin SSD + `kdeglobals` + `qt5ct`/`qt6ct` + `gtk-3.0`/`gtk-4.0`):

| Aplicación LXQt | Decisión | Justificación Técnica y Ruta de Integración |
| :--- | :--- | :--- |
| **pcmanfm-qt** | **Reemplazado por `rx-fm`** | Gestor de archivos nativo Wayland en Safe Rust con pestañas, barra lateral (lugares + marcadores GTK + dispositivos UDisks2), CRUD completo, papelera XDG (`~/.local/share/Trash`), toggle `Ctrl+H` y propiedades. |
| **screengrab** | **Reemplazado por `rx-shot`** | Selector interactivo nativo Wayland (`Layer::Overlay`) + captura de pantalla completa/región (`grim`/`maim`/`import`) + portapapeles (`wl-copy`). |
| **lxqt-runner** | **Reemplazado por `rx-runner`** | Lanzador `.desktop` con historial persistente, calculadora inline (`=expr`), comandos rápidos (`>cmd`, `?web`, URLs) y acciones del sistema. |
| **Editor de texto propio** | **Pendiente** | Editor nativo de ArenaDE para apertura y guardado de archivos de texto e integración con el gestor de archivos. FeatherPad sigue disponible durante la transición. |
| **Visor de imágenes** | **`rx-image`** | Visor nativo Wayland registrado como predeterminado mediante las asociaciones MIME de la instalación. |
| **qps** | **Integrado (LXQt)** | Monitor de procesos Qt6 nativo en Wayland; accesible desde `rx-runner` y `rx-menu`. |
| **lxqt-archiver** | **Integrado (LXQt + fallback)** | Integración con `lxqt-archiver` / `xarchiver` + acción `"Extraer aquí"` en `rx-fm` (`tar`/`unzip`). |
| **qterminal** | **Integrado; alternativa nativa inicial `rx-terminal`** | `rx-terminal` ofrece una sesión PTY Wayland con historial acotado, ANSI y copiar/pegar. Configurable con `terminal = "rx-terminal"`; se conservan `qterminal` / `kitty` y la preferencia existente. |

Los atajos se guardan en `$XDG_CONFIG_HOME/arenade/globalkeyshortcuts.conf` (`~/.config/arenade/globalkeyshortcuts.conf` por defecto). ArenaDE importa el archivo anterior si el suyo todavía no existe. Las preferencias de apariencia y sesión se leen de ArenaDE y, donde corresponde, de GTK.
