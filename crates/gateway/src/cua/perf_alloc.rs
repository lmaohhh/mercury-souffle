//! Feature-only requested-Rust-byte ledger. Timing binaries never compile this module.
//! Always-live accounting handles frees/reallocs of allocations made before a sample.
use std::{alloc::{GlobalAlloc, Layout, System}, sync::{Mutex, MutexGuard, atomic::{AtomicBool, AtomicU64, Ordering::SeqCst}}};
use anyhow::{ensure, Result};
use serde_json::{Value, json};

struct Ledger;
#[global_allocator]
static GLOBAL: Ledger = Ledger;
static ALLOC: AtomicU64 = AtomicU64::new(0);
static REALLOC: AtomicU64 = AtomicU64::new(0);
static FREE: AtomicU64 = AtomicU64::new(0);
static REQUESTED: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static FAULT: AtomicBool = AtomicBool::new(false);
static SAMPLE: Mutex<()> = Mutex::new(());

fn grow(bytes: usize) {
    let before = LIVE.fetch_add(bytes as u64, SeqCst);
    match before.checked_add(bytes as u64) {
        Some(after) => { PEAK.fetch_max(after, SeqCst); }
        None => { FAULT.store(true, SeqCst); }
    }
}

fn shrink(bytes: usize) {
    if LIVE.fetch_sub(bytes as u64, SeqCst) < bytes as u64 { FAULT.store(true, SeqCst); }
}

fn resized(replacement: *mut u8, old: usize, new_size: usize) {
    if !replacement.is_null() {
        if new_size >= old { grow(new_size - old); }
        else { shrink(old - new_size); }
    }
}

unsafe impl GlobalAlloc for Ledger {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC.fetch_add(1, SeqCst);
        REQUESTED.fetch_add(layout.size() as u64, SeqCst);
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() { grow(layout.size()); }
        pointer
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOC.fetch_add(1, SeqCst);
        REQUESTED.fetch_add(layout.size() as u64, SeqCst);
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() { grow(layout.size()); }
        pointer
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        FREE.fetch_add(1, SeqCst);
        shrink(layout.size());
        unsafe { System.dealloc(pointer, layout); }
    }
    unsafe fn realloc(&self, pointer: *mut u8, old: Layout, new_size: usize) -> *mut u8 {
        REALLOC.fetch_add(1, SeqCst);
        REQUESTED.fetch_add(new_size as u64, SeqCst);
        // Native System.realloc, not allocate/copy/free. Internal native transient peak is unobserved.
        let replacement = unsafe { System.realloc(pointer, old, new_size) };
        resized(replacement, old.size(), new_size);
        replacement
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Counts { alloc:u64, realloc:u64, free:u64, requested:u64 }
fn counts() -> Counts { Counts { alloc:ALLOC.load(SeqCst), realloc:REALLOC.load(SeqCst),
    free:FREE.load(SeqCst), requested:REQUESTED.load(SeqCst) } }

pub(super) struct Sample {
    _guard: MutexGuard<'static, ()>,
    start: Counts,
    entry: u64,
    returned: Option<(u64, Counts, u64)>,
}

impl Sample {
    pub(super) fn begin() -> Result<Self> {
        let guard = SAMPLE.lock().map_err(|_| anyhow::anyhow!("allocator sample lock poisoned"))?;
        ensure!(!FAULT.load(SeqCst), "allocator ledger fault before sample");
        let entry = LIVE.load(SeqCst);
        PEAK.store(entry, SeqCst);
        Ok(Self { _guard:guard, start:counts(), entry, returned:None })
    }
    pub(super) fn returned(&mut self) {
        // Freeze counters/peak before any independent output oracle or reporting allocations.
        self.returned = Some((LIVE.load(SeqCst), counts(), PEAK.load(SeqCst)));
    }
    pub(super) fn finish(self) -> Result<Value> {
        // Snapshot before allocating the JSON report itself.
        let after = LIVE.load(SeqCst);
        ensure!(!FAULT.load(SeqCst), "allocator ledger overflow/underflow");
        ensure!(after == self.entry, "requested-Rust-byte ledger does not balance after teardown");
        let (returned,end,peak) = self.returned.ok_or_else(|| anyhow::anyhow!("allocation return boundary missing"))?;
        Ok(json!({"alloc_calls":end.alloc-self.start.alloc,"realloc_calls":end.realloc-self.start.realloc,
            "free_calls":end.free-self.start.free,"total_requested_bytes":end.requested-self.start.requested,
            "entry_live_bytes":self.entry,"return_live_bytes":returned,"after_drop_live_bytes":after,
            "peak_live_bytes":peak,"ledger_balanced":true}))
    }
}

pub(super) fn selftest() -> Result<()> {
    // Run before the benchmark runtime: no concurrent allocator users are accepted as evidence.
    let _guard = SAMPLE.lock().map_err(|_| anyhow::anyhow!("allocator lock poisoned"))?;
    let before = LIVE.load(SeqCst);
    let original = Layout::from_size_align(32, 8)?;
    let pointer = unsafe { GLOBAL.alloc(original) };
    ensure!(!pointer.is_null(), "ledger selftest allocation failed");
    let at_entry = LIVE.load(SeqCst);
    let c = counts();
    let same = LIVE.load(SeqCst);
    ensure!(same == at_entry && counts() == c, "zero-work accounting changed");
    // Allocation predates this accounting snapshot; a later free still subtracts its true size.
    unsafe { GLOBAL.dealloc(pointer, original); }
    ensure!(LIVE.load(SeqCst) == before, "pre-existing free lost its charge");
    let p = unsafe { GLOBAL.alloc(original) };
    ensure!(!p.is_null(), "ledger realloc fixture allocation failed");
    let q = unsafe { GLOBAL.realloc(p, original, 80) };
    ensure!(!q.is_null(), "ledger growth realloc failed");
    ensure!(LIVE.load(SeqCst) == before + 80, "growth realloc size incorrect");
    let r = unsafe { GLOBAL.realloc(q, Layout::from_size_align(80,8)?, 16) };
    ensure!(!r.is_null(), "ledger shrink realloc failed");
    unsafe { GLOBAL.dealloc(r, Layout::from_size_align(16,8)?); }
    ensure!(LIVE.load(SeqCst) == before && !FAULT.load(SeqCst), "realloc/free accounting is unbalanced");
    // Failed reallocation accounting is tested deterministically at the ledger transition boundary.
    // Never request an uncontrolled giant native allocation to force the host allocator to fail.
    let stable = LIVE.load(SeqCst);
    resized(std::ptr::null_mut(), 32, 80);
    ensure!(LIVE.load(SeqCst) == stable, "failed realloc changed live bytes");
    Ok(())
}
