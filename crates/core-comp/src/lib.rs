#![forbid(unsafe_code)]
#![recursion_limit = "512"]

//! Pure, formally verified compositor core for ArenaDE's `rx-comp`.
//!
//! Contains no Wayland, DRM, or FFI dependencies so all security policies,
//! fail-closed lock state transitions, geometry clamping, and resource quotas
//! can be statically verified with Verus + Z3 and unit-tested without a display.

pub mod verified;

use core_arena::{FixedSlotArena, InlineStr, SlotId};

/// Maximum number of tracked windows in [`CompositorState`].
pub const MAX_WINDOWS: usize = 256;

/// Default maximum surfaces per untrusted client (anti-DoS quota).
pub const DEFAULT_MAX_SURFACES_PER_CLIENT: u32 = 64;

/// Maximum surface dimension (width or height) accepted by the compositor.
pub const MAX_SURFACE_DIM: u32 = 16_384;

/// Trust role assigned to a connected compositor client.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ClientRole {
    /// External Wayland client on the public `wayland-N` socket.
    UntrustedWayland,
    /// Isolated XWayland bridge client.
    XWayland,
    /// Authenticated ArenaDE shell binary (`rx-panel`, `rx-menu`, `rx-bg`, etc.).
    ArenaShell,
    /// Authenticated ArenaDE session locker (`rx-lock` / `rx-dm`).
    ArenaLocker,
    /// Authenticated ArenaDE capture/portal binary (`rx-shot`, `rx-portal`).
    ArenaCapture,
}

impl ClientRole {
    /// Converts the role into its `verified` numeric representation.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::UntrustedWayland => verified::ROLE_UNTRUSTED_WAYLAND,
            Self::XWayland => verified::ROLE_XWAYLAND,
            Self::ArenaShell => verified::ROLE_ARENA_SHELL,
            Self::ArenaLocker => verified::ROLE_ARENA_LOCKER,
            Self::ArenaCapture => verified::ROLE_ARENA_CAPTURE,
        }
    }

    /// Returns `true` if this role represents an external/untrusted client.
    #[must_use]
    pub const fn is_untrusted(self) -> bool {
        matches!(self, Self::UntrustedWayland | Self::XWayland)
    }
}

/// Protocol/IPC capability gated by [`SecurityPolicy`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Capability {
    BasicSurface,
    LayerShell,
    ForeignToplevel,
    Screencopy,
    SessionLock,
    DataControl,
    OutputMgmt,
    VirtualInput,
    ArenaCtrl,
}

impl Capability {
    /// Returns the bitmask constant corresponding to this capability.
    #[must_use]
    pub const fn as_bit(self) -> u32 {
        match self {
            Self::BasicSurface => verified::CAP_BASIC_SURFACE,
            Self::LayerShell => verified::CAP_LAYER_SHELL,
            Self::ForeignToplevel => verified::CAP_FOREIGN_TOPLEVEL,
            Self::Screencopy => verified::CAP_SCREENCOPY,
            Self::SessionLock => verified::CAP_SESSION_LOCK,
            Self::DataControl => verified::CAP_DATA_CONTROL,
            Self::OutputMgmt => verified::CAP_OUTPUT_MGMT,
            Self::VirtualInput => verified::CAP_VIRTUAL_INPUT,
            Self::ArenaCtrl => verified::CAP_ARENA_CTRL,
        }
    }
}

/// Stateless capability policy backed by Verus-verified checks.
pub struct SecurityPolicy;

impl SecurityPolicy {
    /// Returns `true` if `role` is authorized to exercise `cap`.
    #[must_use]
    pub fn can_use(role: ClientRole, cap: Capability) -> bool {
        verified::client_can_use_cap(role.as_u8(), cap.as_bit())
    }
}

/// Session lock state.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum LockState {
    #[default]
    Unlocked,
    Locked,
    DeadFailClosed,
}

impl LockState {
    #[must_use]
    const fn as_u8(self) -> u8 {
        match self {
            Self::Unlocked => verified::LOCK_UNLOCKED,
            Self::Locked => verified::LOCK_LOCKED,
            Self::DeadFailClosed => verified::LOCK_DEAD_FAIL_CLOSED,
        }
    }

    #[must_use]
    const fn from_u8(raw: u8) -> Self {
        match raw {
            verified::LOCK_UNLOCKED => Self::Unlocked,
            verified::LOCK_LOCKED => Self::Locked,
            _ => Self::DeadFailClosed,
        }
    }
}

/// Events driving [`LockMachine`] transitions.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum LockEvent {
    LockRequest,
    UnlockAuth,
    LockerCrash,
    LockerRespawn,
}

impl LockEvent {
    #[must_use]
    const fn as_u8(self) -> u8 {
        match self {
            Self::LockRequest => verified::EVT_LOCK_REQUEST,
            Self::UnlockAuth => verified::EVT_UNLOCK_AUTH,
            Self::LockerCrash => verified::EVT_LOCKER_CRASH,
            Self::LockerRespawn => verified::EVT_LOCKER_RESPAWN,
        }
    }
}

/// Fail-closed session lock state machine.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct LockMachine {
    state: LockState,
}

impl LockMachine {
    /// Creates a new [`LockMachine`] in the [`LockState::Unlocked`] state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: LockState::Unlocked,
        }
    }

    /// Returns the current lock state.
    #[must_use]
    pub const fn state(self) -> LockState {
        self.state
    }

    /// Applies `event` and returns the resulting [`LockState`].
    pub fn apply(&mut self, event: LockEvent) -> LockState {
        let next = verified::lock_transition(self.state.as_u8(), event.as_u8());
        self.state = LockState::from_u8(next);
        self.state
    }

    /// Returns `true` if input may be delivered to `role` in the current lock state.
    #[must_use]
    pub fn can_deliver_input(self, role: ClientRole) -> bool {
        verified::can_deliver_input(self.state.as_u8(), role.as_u8())
    }

    /// Returns `true` if surfaces belonging to `role` may be presented in the current lock state.
    #[must_use]
    pub fn can_present_surface(self, role: ClientRole) -> bool {
        verified::can_present_surface(self.state.as_u8(), role.as_u8())
    }
}

/// Axis-aligned integer rectangle for surface geometry and damage tracking.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// Returns a copy of this rectangle with dimensions clamped into `[1, max_w]` and `[1, max_h]`.
    #[must_use]
    pub fn clamped(self, max_w: u32, max_h: u32) -> Self {
        let w_cap = if max_w == 0 { 1 } else { max_w };
        let h_cap = if max_h == 0 { 1 } else { max_h };
        Self {
            x: self.x,
            y: self.y,
            width: verified::clamp_surface_dim(self.width, w_cap),
            height: verified::clamp_surface_dim(self.height, h_cap),
        }
    }

    /// Returns `true` if `self` and `other` have non-zero area overlap.
    #[must_use]
    pub fn has_overlap(&self, other: &Self) -> bool {
        verified::intersect_damage_1d(self.x, self.width, other.x, other.width) > 0
            && verified::intersect_damage_1d(self.y, self.height, other.y, other.height) > 0
    }

    /// Computes usable 2D output area after subtracting edge struts.
    #[must_use]
    pub fn usable_after_struts(
        total_w: u32,
        total_h: u32,
        left: u32,
        right: u32,
        top: u32,
        bottom: u32,
    ) -> Self {
        let width = verified::usable_area_after_struts(total_w, left, right);
        let height = verified::usable_area_after_struts(total_h, top, bottom);
        Self {
            x: i32::try_from(left).unwrap_or(i32::MAX),
            y: i32::try_from(top).unwrap_or(i32::MAX),
            width,
            height,
        }
    }
}

/// Metadata for a tracked compositor window stored inside [`FixedSlotArena`].
#[derive(Copy, Clone, Debug)]
pub struct WindowEntry {
    pub client_id: u32,
    pub role: ClientRole,
    pub app_id: InlineStr<128>,
    pub title: InlineStr<128>,
    pub geometry: Rect,
    pub sensitive: bool,
}

/// Fixed-capacity compositor window and security state.
#[derive(Debug)]
pub struct CompositorState {
    windows: FixedSlotArena<WindowEntry, MAX_WINDOWS>,
    focused: Option<SlotId>,
    lock: LockMachine,
    max_surfaces_per_client: u32,
}

impl Default for CompositorState {
    fn default() -> Self {
        Self::new()
    }
}

impl CompositorState {
    /// Creates an empty [`CompositorState`] with default anti-DoS quotas.
    #[must_use]
    pub fn new() -> Self {
        Self {
            windows: FixedSlotArena::new(),
            focused: None,
            lock: LockMachine::new(),
            max_surfaces_per_client: DEFAULT_MAX_SURFACES_PER_CLIENT,
        }
    }

    /// Returns a reference to the session lock state machine.
    #[must_use]
    pub const fn lock_machine(&self) -> &LockMachine {
        &self.lock
    }

    /// Returns a mutable reference to the session lock state machine.
    pub fn lock_machine_mut(&mut self) -> &mut LockMachine {
        &mut self.lock
    }

    /// Returns the number of tracked windows.
    #[must_use]
    pub const fn window_count(&self) -> usize {
        self.windows.len()
    }

    /// Counts how many windows currently belong to `client_id`.
    #[must_use]
    pub fn client_window_count(&self, client_id: u32) -> u32 {
        let mut count: u32 = 0;
        for (_, entry) in self.windows.iter() {
            if entry.client_id == client_id {
                count = count.saturating_add(1);
            }
        }
        count
    }

    /// Registers a new window if the client is within its anti-DoS surface quota.
    pub fn add_window(
        &mut self,
        client_id: u32,
        role: ClientRole,
        app_id: &str,
        title: &str,
        geometry: Rect,
        sensitive: bool,
    ) -> Option<SlotId> {
        let current = self.client_window_count(client_id);
        if !verified::client_within_quota(current, self.max_surfaces_per_client) {
            return None;
        }
        let mut app_buf = InlineStr::<128>::new();
        app_buf.set(app_id);
        let mut title_buf = InlineStr::<128>::new();
        title_buf.set(title);

        let entry = WindowEntry {
            client_id,
            role,
            app_id: app_buf,
            title: title_buf,
            geometry: geometry.clamped(MAX_SURFACE_DIM, MAX_SURFACE_DIM),
            sensitive,
        };
        let slot = self.windows.insert(entry)?;
        self.focused = Some(slot);
        Some(slot)
    }

    /// Removes a window and clears focus if it was focused.
    pub fn remove_window(&mut self, slot: SlotId) -> Option<WindowEntry> {
        let removed = self.windows.remove(slot)?;
        if self.focused == Some(slot) {
            self.focused = self.windows.iter().next().map(|(id, _)| id);
        }
        Some(removed)
    }

    /// Sets keyboard focus to `slot` if it exists and is permitted by [`LockMachine`].
    pub fn focus_window(&mut self, slot: SlotId) -> bool {
        let Some(entry) = self.windows.get(slot) else {
            return false;
        };
        if !self.lock.can_deliver_input(entry.role) {
            return false;
        }
        self.focused = Some(slot);
        true
    }

    /// Returns the currently focused window handle, if any.
    #[must_use]
    pub const fn focused_window(&self) -> Option<SlotId> {
        self.focused
    }

    /// Returns a reference to the window entry for `slot`.
    #[must_use]
    pub fn get_window(&self, slot: SlotId) -> Option<&WindowEntry> {
        self.windows.get(slot)
    }

    /// Marks or unmarks a window as sensitive (excluded from screen capture/previews).
    pub fn set_window_sensitive(&mut self, slot: SlotId, sensitive: bool) -> bool {
        let Some(entry) = self.windows.get_mut(slot) else {
            return false;
        };
        entry.sensitive = sensitive;
        true
    }

    /// Returns `true` if `requester_role` is allowed to capture `slot`.
    #[must_use]
    pub fn can_capture_window(&self, requester_role: ClientRole, slot: SlotId) -> bool {
        if !SecurityPolicy::can_use(requester_role, Capability::Screencopy) {
            return false;
        }
        if self.lock.state() != LockState::Unlocked {
            return false;
        }
        let Some(entry) = self.windows.get(slot) else {
            return false;
        };
        !entry.sensitive
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untrusted_clients_cannot_access_privileged_capabilities() {
        let privileged = [
            Capability::LayerShell,
            Capability::ForeignToplevel,
            Capability::Screencopy,
            Capability::SessionLock,
            Capability::DataControl,
            Capability::OutputMgmt,
            Capability::VirtualInput,
            Capability::ArenaCtrl,
        ];
        for role in [ClientRole::UntrustedWayland, ClientRole::XWayland] {
            assert!(SecurityPolicy::can_use(role, Capability::BasicSurface));
            for cap in privileged {
                assert!(
                    !SecurityPolicy::can_use(role, cap),
                    "role {role:?} must not use {cap:?}"
                );
            }
        }
    }

    #[test]
    fn privileged_roles_have_expected_capabilities() {
        assert!(SecurityPolicy::can_use(
            ClientRole::ArenaShell,
            Capability::LayerShell
        ));
        assert!(SecurityPolicy::can_use(
            ClientRole::ArenaShell,
            Capability::ArenaCtrl
        ));
        assert!(!SecurityPolicy::can_use(
            ClientRole::ArenaShell,
            Capability::SessionLock
        ));
        assert!(SecurityPolicy::can_use(
            ClientRole::ArenaLocker,
            Capability::SessionLock
        ));
        assert!(SecurityPolicy::can_use(
            ClientRole::ArenaCapture,
            Capability::Screencopy
        ));
    }

    #[test]
    fn lock_machine_is_fail_closed_on_crash() {
        let mut lock = LockMachine::new();
        assert_eq!(lock.state(), LockState::Unlocked);
        assert!(lock.can_deliver_input(ClientRole::UntrustedWayland));

        assert_eq!(lock.apply(LockEvent::LockRequest), LockState::Locked);
        assert!(!lock.can_deliver_input(ClientRole::UntrustedWayland));
        assert!(!lock.can_present_surface(ClientRole::ArenaShell));
        assert!(lock.can_deliver_input(ClientRole::ArenaLocker));
        assert!(lock.can_present_surface(ClientRole::ArenaLocker));

        // Locker crash must keep the session locked in DeadFailClosed.
        assert_eq!(lock.apply(LockEvent::LockerCrash), LockState::DeadFailClosed);
        assert!(!lock.can_deliver_input(ClientRole::ArenaLocker));
        assert!(!lock.can_present_surface(ClientRole::ArenaLocker));

        // UnlockAuth cannot unlock from DeadFailClosed; only Respawn -> Locked -> UnlockAuth.
        assert_eq!(lock.apply(LockEvent::UnlockAuth), LockState::DeadFailClosed);
        assert_eq!(lock.apply(LockEvent::LockerRespawn), LockState::Locked);
        assert_eq!(lock.apply(LockEvent::UnlockAuth), LockState::Unlocked);
    }

    #[test]
    fn sensitive_windows_cannot_be_captured() {
        let mut state = CompositorState::new();
        let normal = state
            .add_window(
                1,
                ClientRole::UntrustedWayland,
                "firefox",
                "Mozilla Firefox",
                Rect {
                    x: 10,
                    y: 20,
                    width: 1280,
                    height: 720,
                },
                false,
            )
            .expect("normal window added");
        let secret = state
            .add_window(
                2,
                ClientRole::ArenaShell,
                "rx-askpass",
                "Password Prompt",
                Rect {
                    x: 100,
                    y: 100,
                    width: 400,
                    height: 200,
                },
                true,
            )
            .expect("sensitive window added");

        assert!(state.can_capture_window(ClientRole::ArenaCapture, normal));
        assert!(!state.can_capture_window(ClientRole::UntrustedWayland, normal));
        assert!(!state.can_capture_window(ClientRole::ArenaCapture, secret));

        assert!(state.set_window_sensitive(normal, true));
        assert!(!state.can_capture_window(ClientRole::ArenaCapture, normal));
    }

    #[test]
    fn client_quota_prevents_window_flood() {
        let mut state = CompositorState::new();
        let rect = Rect {
            x: 0,
            y: 0,
            width: 100,
            height: 100,
        };
        for _ in 0..DEFAULT_MAX_SURFACES_PER_CLIENT {
            assert!(state
                .add_window(42, ClientRole::UntrustedWayland, "spam", "Spam", rect, false)
                .is_some());
        }
        assert!(state
            .add_window(42, ClientRole::UntrustedWayland, "spam", "OverQuota", rect, false)
            .is_none());
    }

    #[test]
    fn geometry_clamping_struts_and_overlap() {
        let clamped = Rect {
            x: -50,
            y: 0,
            width: 0,
            height: 999_999,
        }
        .clamped(1920, 1080);
        assert_eq!(clamped.width, 1);
        assert_eq!(clamped.height, 1080);

        let usable = Rect::usable_after_struts(1920, 1080, 0, 0, 36, 0);
        assert_eq!(
            usable,
            Rect {
                x: 0,
                y: 36,
                width: 1920,
                height: 1044
            }
        );

        let a = Rect {
            x: 0,
            y: 0,
            width: 100,
            height: 100,
        };
        let b = Rect {
            x: 50,
            y: 50,
            width: 100,
            height: 100,
        };
        let c = Rect {
            x: 100,
            y: 0,
            width: 50,
            height: 50,
        };
        assert!(a.has_overlap(&b));
        assert!(!a.has_overlap(&c));
    }
}
