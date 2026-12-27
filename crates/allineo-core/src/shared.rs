//! Layout of the named shared-memory block written by the app and read by the
//! hook DLL inside the dragged window's process.
//!
//! The app publishes a [`Snapshot`] (the target window plus every edge it can
//! snap to) right before it hooks the target thread, so the hook never has to
//! enumerate windows itself. Writes are protected by a seqlock: `seq` is odd
//! while a write is in progress and its even value doubles as the session id.

use core::ptr::{addr_of, addr_of_mut};
use core::sync::atomic::{AtomicU32, Ordering, fence};

use crate::config::Config;
use crate::geom::{Insets, Rect};
use crate::visible::Edge;

/// Hooks keep this section open for as long as their app runs, across agent restarts and
/// updates. Bump `VERSION` **and** the name whenever the layout changes, so an old hook in a
/// long-running app never reads a newer layout.
pub fn shared_name() -> String {
    format!("Local\\{}.shared.v3", crate::ID)
}
pub const MAGIC: u32 = u32::from_le_bytes(*b"WMAG");
pub const VERSION: u32 = 3;
pub const MAX_EDGES: usize = 1024;
pub const MAX_MONITORS: usize = 16;
pub const MAX_ISLANDS: usize = 64;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MonitorRects {
    pub bounds: Rect,
    pub work: Rect,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    /// HWND of the window being moved/resized.
    pub target_hwnd: u64,
    /// Which drag this belongs to: the same while a snapshot is only brought up to date.
    pub drag: u32,
    /// Outer rect -> visible frame of the target, in physical pixels.
    pub insets: Insets,
    /// Config already scaled to physical pixels for the target's monitor.
    pub config: Config,
    pub edge_count: u32,
    pub monitor_count: u32,
    pub island_count: u32,
    /// What can be seen of the edges of the other windows, top of the z-order first.
    pub edges: [Edge; MAX_EDGES],
    pub monitors: [MonitorRects; MAX_MONITORS],
    /// Islands of a bar that doesn't fill the strip it reserves (see [`crate::bar`]).
    pub islands: [Rect; MAX_ISLANDS],
}

impl Snapshot {
    pub fn empty() -> Self {
        Self {
            target_hwnd: 0,
            drag: 0,
            insets: Insets::default(),
            config: Config::DEFAULT,
            edge_count: 0,
            monitor_count: 0,
            island_count: 0,
            edges: [Edge::default(); MAX_EDGES],
            monitors: [MonitorRects::default(); MAX_MONITORS],
            islands: [Rect::default(); MAX_ISLANDS],
        }
    }

    pub fn edges(&self) -> &[Edge] {
        &self.edges[..(self.edge_count as usize).min(MAX_EDGES)]
    }

    pub fn monitors(&self) -> &[MonitorRects] {
        &self.monitors[..(self.monitor_count as usize).min(MAX_MONITORS)]
    }

    pub fn islands(&self) -> &[Rect] {
        &self.islands[..(self.island_count as usize).min(MAX_ISLANDS)]
    }

    /// Returns false when full.
    pub fn push_edge(&mut self, e: Edge) -> bool {
        let n = self.edge_count as usize;
        if n >= MAX_EDGES {
            return false;
        }
        self.edges[n] = e;
        self.edge_count += 1;
        true
    }

    pub fn push_island(&mut self, r: Rect) -> bool {
        let n = self.island_count as usize;
        if n >= MAX_ISLANDS {
            return false;
        }
        self.islands[n] = r;
        self.island_count += 1;
        true
    }

    pub fn push_monitor(&mut self, m: MonitorRects) -> bool {
        let n = self.monitor_count as usize;
        if n >= MAX_MONITORS {
            return false;
        }
        self.monitors[n] = m;
        self.monitor_count += 1;
        true
    }
}

#[repr(C)]
pub struct SharedBlock {
    pub magic: u32,
    pub version: u32,
    /// Master switch toggled from the tray.
    pub enabled: AtomicU32,
    seq: AtomicU32,
    snapshot: Snapshot,
}

impl SharedBlock {
    /// Initialise the block. Apps that used the hook keep the section (and its contents) alive
    /// across agent restarts, so an existing block keeps counting sessions from where it was:
    /// restarting at 0 would let a hook mistake a new drag for an old one.
    ///
    /// # Safety
    /// `this` must point to a writable mapping of at least `size_of::<SharedBlock>()` bytes.
    pub unsafe fn init(this: *mut SharedBlock) {
        unsafe {
            if (*this).is_valid() {
                (*this).enabled.store(1, Ordering::Release);
                return;
            }
            addr_of_mut!((*this).magic).write_volatile(MAGIC);
            addr_of_mut!((*this).version).write_volatile(VERSION);
            (*this).enabled.store(1, Ordering::Release);
            (*this).seq.store(0, Ordering::Release);
        }
    }

    pub fn is_valid(&self) -> bool {
        // SAFETY: plain reads of fields in a live mapping.
        unsafe { addr_of!(self.magic).read_volatile() == MAGIC && addr_of!(self.version).read_volatile() == VERSION }
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire) != 0
    }

    /// Current session id (even), or `None` while a write is in progress or
    /// before anything has been published.
    pub fn session(&self) -> Option<u32> {
        let s = self.seq.load(Ordering::Acquire);
        (s != 0 && s & 1 == 0).then_some(s)
    }

    /// Cheap peek at the target HWND without copying the whole snapshot.
    pub fn target_hwnd(&self) -> u64 {
        // SAFETY: aligned u64 read from a live mapping; torn reads are
        // caught later by `read`.
        unsafe { addr_of!(self.snapshot.target_hwnd).read_volatile() }
    }

    /// Publish a new snapshot (single writer: the app).
    ///
    /// # Safety
    /// `this` must point to an initialised, writable block.
    pub unsafe fn publish(this: *mut SharedBlock, snap: &Snapshot) -> u32 {
        unsafe {
            let seq = &(*this).seq;
            let s = seq.load(Ordering::Relaxed) & !1;
            seq.store(s.wrapping_add(1), Ordering::Relaxed);
            fence(Ordering::Release);
            addr_of_mut!((*this).snapshot).write_volatile(*snap);
            let next = match s.wrapping_add(2) {
                0 => 2,
                n => n,
            };
            seq.store(next, Ordering::Release);
            next
        }
    }

    /// Consistent copy of the latest snapshot plus its session id.
    pub fn read(&self) -> Option<(u32, Box<Snapshot>)> {
        for _ in 0..8 {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 == 0 {
                return None;
            }
            if s1 & 1 == 1 {
                core::hint::spin_loop();
                continue;
            }
            // SAFETY: volatile copy out of shared memory; validated by the
            // seqlock check below.
            let snap = Box::new(unsafe { addr_of!(self.snapshot).read_volatile() });
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == s1 {
                return Some((s1, snap));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn publish_and_read() {
        let mut storage = Box::new(MaybeUninit::<SharedBlock>::zeroed());
        let block = storage.as_mut_ptr();
        unsafe { SharedBlock::init(block) };
        let shared = unsafe { &*block };
        assert!(shared.is_valid());
        assert!(shared.read().is_none());

        let mut snap = Snapshot::empty();
        snap.target_hwnd = 0x1234;
        let edge = Edge { side: 1, pos: 2, lo: 3, hi: 4 };
        snap.push_edge(edge);
        let id = unsafe { SharedBlock::publish(block, &snap) };

        let (sid, copy) = shared.read().unwrap();
        assert_eq!(sid, id);
        assert_eq!(shared.session(), Some(id));
        assert_eq!(shared.target_hwnd(), 0x1234);
        assert_eq!(copy.edges(), &[edge]);

        let id2 = unsafe { SharedBlock::publish(block, &snap) };
        assert_ne!(id, id2);

        // An agent restart re-initialises the (still alive) block: sessions keep counting.
        unsafe { SharedBlock::init(block) };
        let id3 = unsafe { SharedBlock::publish(block, &snap) };
        assert!(id3 > id2);
    }
}
