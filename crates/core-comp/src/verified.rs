#![forbid(unsafe_code)]

//! Formally verified core invariants for `rx-comp` (ACL, fail-closed lock state,
//! bounded geometry, and anti-DoS resource quotas).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(not(verus_keep_ghost))]
macro_rules! verus {
    () => {};
    ($(#[$meta:meta])* pub open spec fn $name:ident ($($args:tt)*) $($rest:tt)*) => {
        verus!(@drop_until_body $($rest)*);
    };
    ($(#[$meta:meta])* open spec fn $name:ident ($($args:tt)*) $($rest:tt)*) => {
        verus!(@drop_until_body $($rest)*);
    };
    ($(#[$meta:meta])* spec fn $name:ident ($($args:tt)*) $($rest:tt)*) => {
        verus!(@drop_until_body $($rest)*);
    };
    ($(#[$meta:meta])* pub proof fn $name:ident ($($args:tt)*) $($rest:tt)*) => {
        verus!(@drop_until_body $($rest)*);
    };
    ($(#[$meta:meta])* proof fn $name:ident ($($args:tt)*) $($rest:tt)*) => {
        verus!(@drop_until_body $($rest)*);
    };
    ($(#[$meta:meta])* pub fn $name:ident ($($args:tt)*) -> ($ret_name:ident : $ret_ty:ty) $($rest:tt)*) => {
        verus!(@emit_fn [$(#[$meta])* pub fn $name ($($args)*) -> $ret_ty] $($rest)*);
    };
    (@drop_until_body { $($body:tt)* } $($rest:tt)*) => {
        verus!($($rest)*);
    };
    (@drop_until_body $tok:tt $($rest:tt)*) => {
        verus!(@drop_until_body $($rest)*);
    };
    (@emit_fn [$($sig:tt)*] { $($body:tt)* } $($rest:tt)*) => {
        $($sig)* { $($body)* }
        verus!($($rest)*);
    };
    (@emit_fn [$($sig:tt)*] $tok:tt $($rest:tt)*) => {
        verus!(@emit_fn [$($sig)*] $($rest)*);
    };
}

// Client roles
pub const ROLE_UNTRUSTED_WAYLAND: u8 = 0;
pub const ROLE_XWAYLAND: u8 = 1;
pub const ROLE_ARENA_SHELL: u8 = 2;
pub const ROLE_ARENA_LOCKER: u8 = 3;
pub const ROLE_ARENA_CAPTURE: u8 = 4;

// Capability bitmasks
pub const CAP_BASIC_SURFACE: u32 = 1;
pub const CAP_LAYER_SHELL: u32 = 2;
pub const CAP_FOREIGN_TOPLEVEL: u32 = 4;
pub const CAP_SCREENCOPY: u32 = 8;
pub const CAP_SESSION_LOCK: u32 = 16;
pub const CAP_DATA_CONTROL: u32 = 32;
pub const CAP_OUTPUT_MGMT: u32 = 64;
pub const CAP_VIRTUAL_INPUT: u32 = 128;
pub const CAP_ARENA_CTRL: u32 = 256;

// Session lock states
pub const LOCK_UNLOCKED: u8 = 0;
pub const LOCK_LOCKED: u8 = 1;
pub const LOCK_DEAD_FAIL_CLOSED: u8 = 2;

// Session lock events
pub const EVT_LOCK_REQUEST: u8 = 0;
pub const EVT_UNLOCK_AUTH: u8 = 1;
pub const EVT_LOCKER_CRASH: u8 = 2;
pub const EVT_LOCKER_RESPAWN: u8 = 3;

verus! {

/// Specification of allowed capability bitmask per client role:
/// - 0 (UntrustedWayland), 1 (XWayland) => 1 (CAP_BASIC_SURFACE only)
/// - 2 (ArenaShell) => 1 | 2 | 4 | 32 | 64 | 128 | 256 = 487
/// - 3 (ArenaLocker) => 1 | 2 | 16 | 256 = 275
/// - 4 (ArenaCapture) => 1 | 4 | 8 | 256 = 269
pub open spec fn spec_role_caps(role: u8) -> u32 {
    if role == 0u8 || role == 1u8 {
        1u32
    } else if role == 2u8 {
        487u32
    } else if role == 3u8 {
        275u32
    } else if role == 4u8 {
        269u32
    } else {
        0u32
    }
}

/// Returns the capability bitmask granted to `role`.
pub fn role_allowed_caps(role: u8) -> (caps: u32)
    ensures
        caps == spec_role_caps(role),
        (role == 0u8 || role == 1u8) ==> caps == 1u32,
        role > 4u8 ==> caps == 0u32,
{
    if role == 0 || role == 1 {
        1
    } else if role == 2 {
        487
    } else if role == 3 {
        275
    } else if role == 4 {
        269
    } else {
        0
    }
}

/// Checks whether `role` is permitted to use `cap` (a non-zero capability bitmask).
///
/// Untrusted Wayland and XWayland clients are strictly restricted to `CAP_BASIC_SURFACE` (1).
pub fn client_can_use_cap(role: u8, cap: u32) -> (allowed: bool)
    ensures
        cap == 0u32 ==> !allowed,
        role > 4u8 ==> !allowed,
        (role == 0u8 || role == 1u8) ==> (allowed <==> cap == 1u32),
{
    if cap == 0 || role > 4 {
        false
    } else if role == 0 || role == 1 {
        cap == 1
    } else {
        let mask = role_allowed_caps(role);
        (mask & cap) == cap
    }
}

/// Proves that untrusted Wayland and XWayland clients only ever hold `CAP_BASIC_SURFACE` (1).
pub proof fn lemma_untrusted_only_basic_surface(role: u8)
    requires
        role == 0u8 || role == 1u8,
    ensures
        spec_role_caps(role) == 1u32,
{
}

/// Fail-closed session lock state transition.
///
/// States: 0 = Unlocked, 1 = Locked, 2 = DeadFailClosed.
/// Events: 0 = LockRequest, 1 = UnlockAuth, 2 = LockerCrash, 3 = LockerRespawn.
pub fn lock_transition(state: u8, event: u8) -> (next: u8)
    ensures
        next <= 2u8,
        (state == 1u8 && event == 2u8) ==> next == 2u8,
        (state == 2u8 && event != 3u8) ==> next == 2u8,
        (state == 2u8 && event == 3u8) ==> next == 1u8,
        state > 2u8 ==> next == 2u8,
{
    if state == 0 {
        if event == 0 {
            1
        } else {
            0
        }
    } else if state == 1 {
        if event == 1 {
            0
        } else if event == 2 {
            2
        } else {
            1
        }
    } else if state == 2 {
        if event == 3 {
            1
        } else {
            2
        }
    } else {
        2
    }
}

/// Returns `true` if input events may be delivered to `client_role` in `lock_state`.
pub fn can_deliver_input(lock_state: u8, client_role: u8) -> (allowed: bool)
    ensures
        lock_state == 0u8 ==> allowed,
        lock_state == 1u8 ==> (allowed <==> client_role == 3u8),
        lock_state >= 2u8 ==> !allowed,
{
    if lock_state == 0 {
        true
    } else if lock_state == 1 {
        client_role == 3
    } else {
        false
    }
}

/// Returns `true` if surface buffers from `client_role` may be presented on screen in `lock_state`.
pub fn can_present_surface(lock_state: u8, client_role: u8) -> (allowed: bool)
    ensures
        lock_state == 0u8 ==> allowed,
        lock_state == 1u8 ==> (allowed <==> client_role == 3u8),
        lock_state >= 2u8 ==> !allowed,
{
    if lock_state == 0 {
        true
    } else if lock_state == 1 {
        client_role == 3
    } else {
        false
    }
}

/// Clamps a surface dimension into `[1, max_dim]`.
pub fn clamp_surface_dim(dim: u32, max_dim: u32) -> (res: u32)
    requires
        max_dim >= 1u32,
    ensures
        1u32 <= res && res <= max_dim,
        dim == 0u32 ==> res == 1u32,
        (dim >= 1u32 && dim <= max_dim) ==> res == dim,
        dim > max_dim ==> res == max_dim,
{
    if dim == 0 {
        1
    } else if dim <= max_dim {
        dim
    } else {
        max_dim
    }
}

/// Computes remaining usable 1D span after subtracting start/end struts without underflow.
pub fn usable_area_after_struts(total: u32, strut_start: u32, strut_end: u32) -> (usable: u32)
    ensures
        usable <= total,
{
    let reserved: u64 = (strut_start as u64) + (strut_end as u64);
    let total64: u64 = total as u64;
    if reserved >= total64 {
        0
    } else {
        (total64 - reserved) as u32
    }
}

/// Checks whether a client's active resource count is strictly below `max_quota`.
pub fn client_within_quota(current: u32, max_quota: u32) -> (allowed: bool)
    ensures
        allowed <==> current < max_quota,
{
    current < max_quota
}

/// Computes 1D overlap length between `[a_pos, a_pos + a_len)` and `[b_pos, b_pos + b_len)`
/// using `i64` arithmetic to prevent signed/unsigned overflow.
pub fn intersect_damage_1d(a_pos: i32, a_len: u32, b_pos: i32, b_len: u32) -> (overlap: u32)
    ensures
        overlap <= a_len && overlap <= b_len,
{
    let a_start: i64 = a_pos as i64;
    let b_start: i64 = b_pos as i64;
    let a_end: i64 = a_start + (a_len as i64);
    let b_end: i64 = b_start + (b_len as i64);

    let start: i64 = if a_start > b_start { a_start } else { b_start };
    let end: i64 = if a_end < b_end { a_end } else { b_end };

    if end <= start {
        0
    } else {
        (end - start) as u32
    }
}

} // verus!
