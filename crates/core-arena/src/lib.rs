#![forbid(unsafe_code)]

//! Arena memory management primitives for ArenaDE.
//!
//! Provides two complementary memory models:
//! - [`CycleArena`]: frame/event-scoped bump allocation backed by `bumpalo`, reset every cycle
//!   with automatic high-water mark trimming so temporary spikes do not bloat resident RAM.
//! - [`FixedSlotArena`] & [`InlineStr`]: fixed-capacity, heap-churn-free persistent state with
//!   generational [`SlotId`] handles.

use core::fmt::{self, Write as _};
use core::hash::{Hash, Hasher};
use core::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};

pub use bumpalo;
pub use bumpalo::collections::{String as ArenaString, Vec as ArenaVec};
pub use bumpalo::{format as arena_format, Bump};

/// Default initial bump capacity per cycle (64 KiB).
pub const DEFAULT_CYCLE_CAPACITY: usize = 64 * 1024;

/// Default retained memory cap after which the bump arena is re-created (256 KiB).
pub const DEFAULT_MAX_RETAINED_BYTES: usize = 256 * 1024;

/// Per-frame / per-event linear arena wrapper around [`bumpalo::Bump`].
///
/// Ephemeral allocations live only for the duration of a single [`CycleArena::scope`] call.
/// When a cycle finishes, the arena resets in O(chunks), or drops back down to
/// `default_capacity` if retained chunks exceeded `max_retained_bytes`.
#[derive(Debug)]
pub struct CycleArena {
    bump: Bump,
    default_capacity: usize,
    max_retained_bytes: usize,
}

impl CycleArena {
    /// Creates a [`CycleArena`] using [`DEFAULT_CYCLE_CAPACITY`] and [`DEFAULT_MAX_RETAINED_BYTES`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacities(DEFAULT_CYCLE_CAPACITY, DEFAULT_MAX_RETAINED_BYTES)
    }

    /// Creates a [`CycleArena`] with custom initial and maximum retained capacities in bytes.
    #[must_use]
    pub fn with_capacities(default_capacity: usize, max_retained_bytes: usize) -> Self {
        let cap = default_capacity.max(256);
        let max_ret = max_retained_bytes.max(cap);
        Self {
            bump: Bump::with_capacity(cap),
            default_capacity: cap,
            max_retained_bytes: max_ret,
        }
    }

    /// Executes a frame or event cycle against the linear bump allocator and resets it afterwards.
    pub fn scope<F, R>(&mut self, f: F) -> R
    where
        F: for<'a> FnOnce(&'a Bump) -> R,
    {
        let result = f(&self.bump);
        self.end_cycle();
        result
    }

    /// Resets the arena for the next cycle, shrinking back to `default_capacity` if a spike
    /// pushed allocated chunk memory above `max_retained_bytes`.
    pub fn end_cycle(&mut self) {
        if self.bump.allocated_bytes() > self.max_retained_bytes {
            self.bump = Bump::with_capacity(self.default_capacity);
        } else {
            self.bump.reset();
        }
    }

    /// Returns a reference to the underlying bump allocator for manual cycle control.
    #[must_use]
    pub fn bump(&self) -> &Bump {
        &self.bump
    }

    /// Returns the total bytes currently held in bump chunks (including overhead).
    #[must_use]
    pub fn allocated_bytes(&self) -> usize {
        self.bump.allocated_bytes()
    }

    /// Copies a string slice into the provided bump allocator.
    #[must_use]
    pub fn alloc_str<'a>(bump: &'a Bump, s: &str) -> &'a str {
        bump.alloc_str(s)
    }

    /// Formats `args` directly into the provided bump allocator without intermediate heap strings.
    #[must_use]
    pub fn alloc_fmt<'a>(bump: &'a Bump, args: fmt::Arguments<'_>) -> &'a str {
        let mut s = bumpalo::collections::String::new_in(bump);
        let _ = s.write_fmt(args);
        s.into_bump_str()
    }
}

impl Default for CycleArena {
    fn default() -> Self {
        Self::new()
    }
}

/// Generational handle referencing an item inside a [`FixedSlotArena`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct SlotId {
    index: u16,
    generation: u16,
}

impl SlotId {
    /// Returns the slot index within the arena.
    #[must_use]
    pub const fn index(self) -> u16 {
        self.index
    }

    /// Returns the slot generation tag at insertion time.
    #[must_use]
    pub const fn generation(self) -> u16 {
        self.generation
    }
}

enum SlotState<T> {
    Occupied(T),
    Vacant { next_free: Option<u16> },
}

struct Slot<T> {
    generation: u16,
    state: SlotState<T>,
}

/// Fixed-capacity persistent slot arena with generational handles and an intrusive free list.
///
/// Guarantees zero dynamic heap allocations for slot storage and prevents ABA stale-handle bugs.
pub struct FixedSlotArena<T, const N: usize> {
    slots: [Slot<T>; N],
    free_head: Option<u16>,
    len: usize,
}

impl<T, const N: usize> FixedSlotArena<T, N> {
    /// Creates an empty fixed-capacity slot arena.
    ///
    /// # Panics
    /// Panics if `N > u16::MAX as usize`.
    #[must_use]
    pub fn new() -> Self {
        assert!(
            N <= u16::MAX as usize,
            "FixedSlotArena capacity exceeds u16::MAX"
        );
        let slots = core::array::from_fn(|i| Slot {
            generation: 1,
            state: SlotState::Vacant {
                next_free: if i + 1 < N {
                    Some((i + 1) as u16)
                } else {
                    None
                },
            },
        });
        Self {
            slots,
            free_head: if N > 0 { Some(0) } else { None },
            len: 0,
        }
    }

    /// Inserts `value` into the first free slot, returning `None` if the arena is full.
    pub fn insert(&mut self, value: T) -> Option<SlotId> {
        let idx = self.free_head?;
        let slot = &mut self.slots[idx as usize];
        let next_free = match slot.state {
            SlotState::Vacant { next_free } => next_free,
            SlotState::Occupied(_) => unreachable!("free list pointed to occupied slot"),
        };
        self.free_head = next_free;
        slot.state = SlotState::Occupied(value);
        self.len += 1;
        Some(SlotId {
            index: idx,
            generation: slot.generation,
        })
    }

    /// Returns a shared reference to the value identified by `id`, or `None` if stale/removed.
    #[must_use]
    pub fn get(&self, id: SlotId) -> Option<&T> {
        let slot = self.slots.get(id.index as usize)?;
        if slot.generation != id.generation {
            return None;
        }
        match &slot.state {
            SlotState::Occupied(val) => Some(val),
            SlotState::Vacant { .. } => None,
        }
    }

    /// Returns a mutable reference to the value identified by `id`, or `None` if stale/removed.
    #[must_use]
    pub fn get_mut(&mut self, id: SlotId) -> Option<&mut T> {
        let slot = self.slots.get_mut(id.index as usize)?;
        if slot.generation != id.generation {
            return None;
        }
        match &mut slot.state {
            SlotState::Occupied(val) => Some(val),
            SlotState::Vacant { .. } => None,
        }
    }

    /// Removes and returns the value identified by `id`, invalidating prior handles to this slot.
    pub fn remove(&mut self, id: SlotId) -> Option<T> {
        let slot = self.slots.get_mut(id.index as usize)?;
        if slot.generation != id.generation || !matches!(slot.state, SlotState::Occupied(_)) {
            return None;
        }
        let prev = core::mem::replace(
            &mut slot.state,
            SlotState::Vacant {
                next_free: self.free_head,
            },
        );
        slot.generation = slot.generation.wrapping_add(1);
        if slot.generation == 0 {
            slot.generation = 1;
        }
        self.free_head = Some(id.index);
        self.len -= 1;
        match prev {
            SlotState::Occupied(val) => Some(val),
            SlotState::Vacant { .. } => unreachable!(),
        }
    }

    /// Iterates over all occupied `(SlotId, &T)` pairs in slot order.
    pub fn iter(&self) -> impl Iterator<Item = (SlotId, &T)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| match &slot.state {
                SlotState::Occupied(val) => Some((
                    SlotId {
                        index: i as u16,
                        generation: slot.generation,
                    },
                    val,
                )),
                SlotState::Vacant { .. } => None,
            })
    }

    /// Iterates over all occupied `(SlotId, &mut T)` pairs in slot order.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (SlotId, &mut T)> {
        self.slots
            .iter_mut()
            .enumerate()
            .filter_map(|(i, slot)| match &mut slot.state {
                SlotState::Occupied(val) => Some((
                    SlotId {
                        index: i as u16,
                        generation: slot.generation,
                    },
                    val,
                )),
                SlotState::Vacant { .. } => None,
            })
    }

    /// Returns the number of currently occupied slots.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if no slots are occupied.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the fixed maximum capacity `N`.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        N
    }

    /// Removes all occupied slots and advances generations so every previous [`SlotId`] becomes invalid.
    pub fn clear(&mut self) {
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if matches!(slot.state, SlotState::Occupied(_)) {
                slot.generation = slot.generation.wrapping_add(1);
                if slot.generation == 0 {
                    slot.generation = 1;
                }
            }
            slot.state = SlotState::Vacant {
                next_free: if i + 1 < N {
                    Some((i + 1) as u16)
                } else {
                    None
                },
            };
        }
        self.free_head = if N > 0 { Some(0) } else { None };
        self.len = 0;
    }
}

impl<T, const N: usize> Default for FixedSlotArena<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: fmt::Debug, const N: usize> fmt::Debug for FixedSlotArena<T, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FixedSlotArena")
            .field("len", &self.len)
            .field("capacity", &N)
            .finish()
    }
}

/// Fixed-capacity UTF-8 string stored inline on the stack / inside a [`FixedSlotArena`].
///
/// Designed for desktop metadata (app titles, SSIDs, battery labels, user input) with zero heap
/// allocations and UTF-8 char-boundary-safe truncation.
#[derive(Copy, Clone)]
pub struct InlineStr<const N: usize> {
    bytes: [u8; N],
    len: u16,
}

impl<const N: usize> InlineStr<N> {
    /// Creates an empty [`InlineStr`].
    ///
    /// # Panics
    /// Panics if `N > u16::MAX as usize`.
    #[must_use]
    pub const fn new() -> Self {
        assert!(
            N <= u16::MAX as usize,
            "InlineStr capacity exceeds u16::MAX"
        );
        Self {
            bytes: [0; N],
            len: 0,
        }
    }

    /// Constructs an [`InlineStr`] from `s`, truncating cleanly on a UTF-8 boundary if `s.len() > N`.
    #[must_use]
    pub fn from_str_truncate(s: &str) -> Self {
        let mut out = Self::new();
        out.push_str_truncate(s);
        out
    }

    /// Returns the active UTF-8 slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize])
            .expect("InlineStr invariant violated: invalid UTF-8")
    }

    /// Appends as much of `s` as fits within `N` bytes without splitting a UTF-8 codepoint.
    pub fn push_str_truncate(&mut self, s: &str) {
        let used = self.len as usize;
        let rem = N.saturating_sub(used);
        if rem == 0 || s.is_empty() {
            return;
        }
        let mut end = s.len().min(rem);
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        if end > 0 {
            self.bytes[used..used + end].copy_from_slice(&s.as_bytes()[..end]);
            self.len = (used + end) as u16;
        }
    }

    /// Appends a single Unicode scalar if enough capacity remains.
    pub fn push_char(&mut self, ch: char) -> bool {
        let ch_len = ch.len_utf8();
        let used = self.len as usize;
        if used + ch_len > N {
            return false;
        }
        ch.encode_utf8(&mut self.bytes[used..]);
        self.len = (used + ch_len) as u16;
        true
    }

    /// Removes and returns the last Unicode scalar, if non-empty.
    pub fn pop_char(&mut self) -> Option<char> {
        let ch = self.as_str().chars().next_back()?;
        self.len -= ch.len_utf8() as u16;
        Some(ch)
    }

    /// Clears the string without zeroing the entire buffer.
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Returns the length in bytes.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len as usize
    }

    /// Returns `true` if the string has zero bytes.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the fixed byte capacity `N`.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        N
    }
}

impl<const N: usize> Default for InlineStr<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> PartialEq for InlineStr<N> {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl<const N: usize> Eq for InlineStr<N> {}

impl<const N: usize> PartialOrd for InlineStr<N> {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<const N: usize> Ord for InlineStr<N> {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl<const N: usize> Hash for InlineStr<N> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl<const N: usize> fmt::Debug for InlineStr<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl<const N: usize> fmt::Display for InlineStr<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.as_str(), f)
    }
}

impl<const N: usize> Deref for InlineStr<N> {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl<const N: usize> AsRef<str> for InlineStr<N> {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl<const N: usize> From<&str> for InlineStr<N> {
    fn from(s: &str) -> Self {
        Self::from_str_truncate(s)
    }
}

impl<const N: usize> fmt::Write for InlineStr<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.push_str_truncate(s);
        Ok(())
    }
}

static SUBCOMMAND_DISPATCH: AtomicBool = AtomicBool::new(false);

/// Marks whether the multi-call `arenade` binary was invoked as `arenade <applet> ...`
/// so [`applet_args`] skips both `argv[0]` and `argv[1]`.
pub fn set_subcommand_dispatch(enabled: bool) {
    SUBCOMMAND_DISPATCH.store(enabled, Ordering::Relaxed);
}

/// Returns the CLI arguments intended for the active applet (skipping `argv[0]`, and
/// `argv[1]` when dispatched via `arenade <applet>`).
pub fn applet_args() -> impl Iterator<Item = String> {
    let skip = if SUBCOMMAND_DISPATCH.load(Ordering::Relaxed) {
        2
    } else {
        1
    };
    std::env::args().skip(skip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycle_arena_resets_and_trims_spikes() {
        let mut arena = CycleArena::with_capacities(1024, 4096);
        let out = arena.scope(|bump| {
            let text = CycleArena::alloc_fmt(bump, format_args!("frame-{}", 42));
            assert_eq!(text, "frame-42");
            let mut items = ArenaVec::new_in(bump);
            items.push(1u32);
            items.push(2u32);
            items.iter().sum::<u32>()
        });
        assert_eq!(out, 3);
        assert!(arena.allocated_bytes() <= 4096);

        // Trigger a spike exceeding max_retained_bytes and confirm end_cycle shrinks back down.
        arena.scope(|bump| {
            let big = bump.alloc_slice_fill_copy(16 * 1024, 0xAAu8);
            assert_eq!(big.len(), 16 * 1024);
        });
        assert!(
            arena.allocated_bytes() <= 4096,
            "expected arena to trim back down, got {}",
            arena.allocated_bytes()
        );
    }

    #[test]
    fn fixed_slot_arena_insert_remove_and_aba_protection() {
        let mut slots: FixedSlotArena<InlineStr<16>, 2> = FixedSlotArena::new();
        assert!(slots.is_empty());
        assert_eq!(slots.capacity(), 2);

        let a = slots.insert(InlineStr::from_str_truncate("alpha")).unwrap();
        let b = slots.insert(InlineStr::from_str_truncate("beta")).unwrap();
        assert!(slots
            .insert(InlineStr::from_str_truncate("gamma"))
            .is_none());
        assert_eq!(slots.len(), 2);
        assert_eq!(slots.get(a).unwrap().as_str(), "alpha");

        // Remove `a` and reuse its physical slot; old handle `a` must stay invalid.
        let removed = slots.remove(a).unwrap();
        assert_eq!(removed.as_str(), "alpha");
        assert!(slots.get(a).is_none());
        assert!(slots.get_mut(a).is_none());
        assert!(slots.remove(a).is_none());

        let c = slots
            .insert(InlineStr::from_str_truncate("charlie"))
            .unwrap();
        assert_eq!(c.index(), a.index());
        assert_ne!(c.generation(), a.generation());
        assert!(slots.get(a).is_none());
        assert_eq!(slots.get(c).unwrap().as_str(), "charlie");

        let collected: Vec<&str> = slots.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(collected, vec!["charlie", "beta"]);

        slots.clear();
        assert!(slots.is_empty());
        assert!(slots.get(b).is_none());
        assert!(slots.get(c).is_none());
    }

    #[test]
    fn inline_str_utf8_truncation_editing_and_equality() {
        // "áéí" is 6 bytes (2 bytes per char). With N=5, only "áé" (4 bytes) fits cleanly.
        let s: InlineStr<5> = InlineStr::from_str_truncate("áéí");
        assert_eq!(s.as_str(), "áé");
        assert_eq!(s.len(), 4);

        let mut edit: InlineStr<8> = InlineStr::from_str_truncate("abc");
        assert_eq!(edit.pop_char(), Some('c'));
        assert_eq!(edit.as_str(), "ab");
        assert!(edit.push_char('🦀')); // 4 bytes -> total 6 bytes
        assert!(!edit.push_char('🦀')); // would exceed 8 bytes
        assert_eq!(edit.as_str(), "ab🦀");

        // Mutated trailing garbage after pop_char must not break PartialEq.
        let mut a: InlineStr<8> = InlineStr::from_str_truncate("hello");
        a.pop_char();
        let b: InlineStr<8> = InlineStr::from_str_truncate("hell");
        assert_eq!(a, b);
    }
}

/// Returns the theme avatar filename for the current Linux distribution.
pub fn system_avatar_name() -> &'static str {
    let release = std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    distro_avatar_name(&release)
}

fn distro_avatar_name(os_release: &str) -> &'static str {
    let id = os_release.lines().find_map(|line| {
        let (key, value) = line.trim().split_once('=')?;
        (key == "ID").then(|| value.trim().trim_matches(['"', '\'']))
    });

    match id {
        Some("kali") => "kali.png",
        Some("ubuntu") => "ubuntu.png",
        _ => "arenade.png",
    }
}

#[test]
fn selects_avatar_for_exact_distribution_id() {
    assert_eq!(distro_avatar_name("ID=kali"), "kali.png");
    assert_eq!(distro_avatar_name("ID=\"ubuntu\""), "ubuntu.png");
    assert_eq!(
        distro_avatar_name("ID=linuxmint\nID_LIKE=ubuntu"),
        "arenade.png"
    );
    assert_eq!(distro_avatar_name(""), "arenade.png");
}
