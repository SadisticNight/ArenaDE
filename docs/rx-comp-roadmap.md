# `rx-comp`: Roadmap de Compositor Propio para ArenaDE

Este documento define el plan por fases para construir **`rx-comp`**, el compositor Wayland + XWayland propio de ArenaDE.

## Objetivos de diseño

1. **Paridad 1:1 primero, extensiones después**: mantener funcionando los 37 binarios `rx-*` actuales sin reescrituras masivas, eliminando la dependencia de `labwc` y las diferencias entre versiones de distribuciones (Ubuntu `labwc 0.9.3` vs Kali `labwc 0.20.3`).
2. **Ultraligero**: renderizado estrictamente *event-driven* con *damage tracking* (0% CPU en reposo), estado persistente en `FixedSlotArena` / `InlineStr` y cero asignaciones dinámicas en bucles críticos.
3. **Ciberseguridad fuerte**:
   - **Frontera de doble socket**:
     - Socket público (`wayland-N`): para aplicaciones externas (Firefox, Chrome, Electron, GTK, Qt). Solo expone protocolos base seguros.
     - Socket privilegiado (`arenade-ctrl.sock`, `0600` + verificación `SO_PEERCRED`): exclusivo para binarios de ArenaDE (`rx-panel`, `rx-menu`, `rx-shot`, `rx-clip`, `rx-lock`, `rx-snap`, `rx-display`, `rx-portal`).
   - **XWayland bajo demanda y contenido**: soporte para Burp Suite / Java / X11 sin exponer teclado global de sesiones Wayland ni permitir lectura silenciosa de portapapeles en segundo plano; configurable en modo `--no-xwayland`.
   - **Bloqueo fail-closed (`LockState`)**: si `rx-lock` cae mientras la sesión está bloqueada, el compositor mantiene la pantalla bloqueada en negro y bloquea todo input/superficie externa.
   - **Trusted Path e integridad visual**: indicadores dibujados por el compositor (captura activa, prompts privilegiados) y bloqueo de captura para ventanas marcadas como sensibles.
   - **Verificación formal con Verus + Z3**: invariantes críticos de ACL, `LockState`, cuotas anti-DoS y geometría probados matemáticamente en `crates/core-comp/src/verified.rs`.

## Protocolos necesarios para paridad 1:1

- **Base pública (`wayland-N`)**: `wl_compositor`, `wl_shm`, `wl_seat`, `wl_output`, `wl_data_device`, `xdg_wm_base`, `wp_viewporter`, `xdg_output`, `linux-dmabuf`, `Xwayland` (aislado).
- **Privilegiados (protegidos por ACL de `core-comp`)**: `wlr-layer-shell`, `wlr-foreign-toplevel-management`, `wlr-screencopy` / `ext-image-copy-capture`, `ext-session-lock`, `ext-data-control`, `wlr-output-management`, `wlr-gamma-control`, `text-input-v3`, `keyboard-shortcuts-inhibit`.

---

## Fases

### Fase 0 — Núcleo puro y verificado (`crates/core-comp`)
- **Entregables**:
  - Crate `crates/core-comp` (`#![forbid(unsafe_code)]`, sin dependencias de FFI/Wayland/Smithay).
  - `src/verified.rs` registrado en `scripts/verify-verus.sh` con pruebas Verus + Z3 para:
    - ACL de roles y capacidades (`UntrustedWayland` / `XWayland` nunca acceden a capacidades privilegiadas).
    - Máquina de estados `LockState` (*fail-closed* ante caída del locker o estado inválido).
    - Geometría segura, cálculo de área útil tras *struts*, intersección de *damage* sin overflow y cuotas por cliente anti-DoS.
  - Wrappers tipados y `CompositorState` sobre `core-arena::FixedSlotArena`.
- **Criterio de cierre**: `./scripts/verify-verus.sh`, `cargo clippy` y `cargo test` en CI pasando con 0 `unsafe` y 0 warnings.

### Fase 1 — `rx-comp` arrancable (MVP DRM/KMS + nested/headless)
- **Entregables**:
  - Binario `bins/rx-comp` sobre `smithay` con backend DRM/KMS + `libinput` + `libseat` (sin root) y backend nested/headless para desarrollo y CI.
  - Loop estrictamente *event-driven* con *damage tracking*.
  - Protocolos base + `wlr-layer-shell` para arrancar `rx-bg`, `rx-panel`, `rx-menu`, `rx-notify`, `rx-runner`, `rx-leave` y `rx-terminal`.
- **Criterio de cierre**: sesión mínima arrancable desde TTY y modo nested/headless estable.

### Fase 2 — Paridad 1:1 completa + apps externas (`linux-dmabuf` + `Xwayland`)
- **Entregables**:
  - `zwp_linux_dmabuf_v1` + renderer GLES2 minimalista (con fallback software/SHM para VMs).
  - `Xwayland` bajo demanda con aislamiento de teclado y portapapeles.
  - Protocolos privilegiados restantes (`wlr-foreign-toplevel`, `screencopy`/`ext-image-copy-capture`, `ext-session-lock`, `ext-data-control`, `wlr-output-management`, `wlr-gamma-control`, `text-input-v3`, `keyboard-shortcuts-inhibit`) protegidos por la ACL de `core-comp`.
- **Criterio de cierre**: paridad funcional 1:1 con el escritorio actual en `ARENADE_WM=rx-comp`, incluyendo Firefox, Chrome y Burp Suite.

### Fase 3 — Canal nativo extensible (`arenade-ctrl.sock`) y Hardening avanzado
- **Entregables**:
  - Socket privilegiado `arenade-ctrl.sock` (`0600`, autenticado por `SO_PEERCRED`) para extensiones propias de ArenaDE sin depender de estándares Wayland (posicionamiento exacto, previews directas, atajos globales, tiling/snapping).
  - *Trusted Path* dibujado por `rx-comp` (indicador de captura activa, marco de confianza para `rx-sudo`/`rx-polkit`/`rx-askpass`, *Secure Attention Key*).
  - Exclusión de ventanas sensibles en capturas/previews, `wp-security-context-v1`, `PR_SET_NO_NEW_PRIVS`, `PR_SET_DUMPABLE=0`, modo `--no-xwayland`.
- **Criterio de cierre**: extensiones nativas funcionando y verificación de políticas de aislamiento.

### Fase 4 — Integración definitiva y retiro de `labwc`
- **Entregables**:
  - `rx-comp` como compositor por defecto en `rx-session`, `rx-dm`, `dist/arenade-start` y `scripts/install.sh` (Ubuntu y Kali).
  - Tests headless automáticos en CI (arranque, ACL de sockets, `LockState` fail-closed, 0 crecimiento de arenas tras warmup).
  - Limpieza de workarounds heredados de `labwc 0.9.3` / `0.20.3`.
- **Criterio de cierre**: pipeline completo en CI verde y sesión diaria en Ubuntu/Kali sin `labwc`.
