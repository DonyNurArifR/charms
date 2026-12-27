//! Heap accounting for the benchmark suite. Shared by the suite example and the library's test build, through
//! `#[path]` includes, so that there is one implementation. Compiled only with the `bench-heap` feature. Normal
//! builds, tests and latency runs use the system allocator and never see this file.
//!
//! The counters are signed. Memory allocated before the counter was installed and freed afterwards then reduces the
//! running total rather than wrapping it, and every reported value is a difference between two readings, so that
//! offset cancels. The counting can be switched off for the whole process (`set_counting(false)`) to measure the
//! allocator's own overhead; the switch must be set before the measured work starts and not changed during it,
//! because an allocation made while counting is on and freed while it is off would leave the total out of balance.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};

/// Attribution sites for allocations. Each allocation is charged to the site current on its thread when it is made,
/// and a free is charged back to that same site. Sites nest: `enter` restores the previous one when its guard drops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
#[allow(dead_code)]
pub enum Site {
    Other = 0,
    StageAdd,
    Commit,
    IndexSync,
    LogSync,
    Delete,
    Search,
    CompactBuild,
    CompactSwap,
    Catalog,
    Prepare,
    DocStage,
    IndexStage,
}

const SITES: usize = 13;
const SITE_NAMES: [&str; SITES] = [
    "other",
    "stage_add",
    "commit",
    "index_sync",
    "log_sync",
    "delete",
    "search",
    "compact_build",
    "compact_swap",
    "catalog",
    "prepare",
    "doc_stage",
    "index_stage",
];

/// Bytes reserved in front of every allocation to record its site. The allocation counted by the counters is the
/// requested size; this header is not counted.
const HEADER: usize = 8;

pub struct Counting;

static COUNTING: AtomicBool = AtomicBool::new(true);
static HEAP: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static SITE_LIVE: [AtomicIsize; SITES] = [const { AtomicIsize::new(0) }; SITES];
static SITE_AT_PEAK: [AtomicIsize; SITES] = [const { AtomicIsize::new(0) }; SITES];

thread_local! {
    // Const-initialised and without a destructor, so reading it inside the allocator never allocates.
    static CURRENT: Cell<usize> = const { Cell::new(0) };
}

/// Guard returned by `enter`. Dropping it restores the site that was current before.
#[allow(dead_code)]
pub struct SiteGuard {
    prev: usize,
}

impl Drop for SiteGuard {
    fn drop(&mut self) {
        CURRENT.with(|c| c.set(self.prev));
    }
}

/// Makes `site` the current attribution site on this thread until the guard is dropped.
#[allow(dead_code)]
pub fn enter(site: Site) -> SiteGuard {
    let prev = CURRENT.with(|c| c.replace(site as usize));
    SiteGuard { prev }
}

/// Enables or disables the counting for the process. Call before the measured work starts.
pub fn set_counting(on: bool) {
    COUNTING.store(on, Ordering::SeqCst);
}

/// Whether counting is on for this process.
#[allow(dead_code)]
pub fn counting() -> bool {
    COUNTING.load(Ordering::Relaxed)
}

/// Bytes currently allocated, as counted. The absolute value includes allocations made before the counter was
/// active; use differences.
pub fn current() -> isize {
    HEAP.load(Ordering::Relaxed)
}

/// The highest value of `current` since the last `reset_peak`.
pub fn peak() -> isize {
    PEAK.load(Ordering::Relaxed)
}

/// Starts a new peak at the current level, and records the live bytes of each site as the level at the new peak.
pub fn reset_peak() {
    PEAK.store(HEAP.load(Ordering::Relaxed), Ordering::Relaxed);
    for i in 0..SITES {
        SITE_AT_PEAK[i].store(SITE_LIVE[i].load(Ordering::Relaxed), Ordering::Relaxed);
    }
}

/// Live bytes of each site at the moment of the highest level since the last `reset_peak`. The per-site values are
/// read one at a time while other threads allocate, so they are approximate; their sum is close to `peak()`.
#[allow(dead_code)]
pub fn site_bytes_at_peak() -> Vec<(&'static str, isize)> {
    (0..SITES)
        .map(|i| (SITE_NAMES[i], SITE_AT_PEAK[i].load(Ordering::Relaxed)))
        .collect()
}

/// Live bytes of each site now. Compare with `site_bytes_at_peak` to separate growth that is kept from a transient.
#[allow(dead_code)]
pub fn site_bytes_now() -> Vec<(&'static str, isize)> {
    (0..SITES)
        .map(|i| (SITE_NAMES[i], SITE_LIVE[i].load(Ordering::Relaxed)))
        .collect()
}

/// Allocation calls (allocations and reallocations) counted so far.
pub fn allocations() -> u64 {
    ALLOCS.load(Ordering::Relaxed)
}

/// Bytes requested by counted allocation calls so far.
pub fn allocated_bytes() -> u64 {
    ALLOC_BYTES.load(Ordering::Relaxed)
}

#[inline]
fn add(site: usize, size: usize) {
    let now = HEAP.fetch_add(size as isize, Ordering::Relaxed) + size as isize;
    SITE_LIVE[site].fetch_add(size as isize, Ordering::Relaxed);
    if PEAK.fetch_max(now, Ordering::Relaxed) < now {
        for i in 0..SITES {
            SITE_AT_PEAK[i].store(SITE_LIVE[i].load(Ordering::Relaxed), Ordering::Relaxed);
        }
    }
    ALLOCS.fetch_add(1, Ordering::Relaxed);
    ALLOC_BYTES.fetch_add(size as u64, Ordering::Relaxed);
}

#[inline]
fn sub(site: usize, size: usize) {
    HEAP.fetch_sub(size as isize, Ordering::Relaxed);
    SITE_LIVE[site].fetch_sub(size as isize, Ordering::Relaxed);
}

/// The layout actually allocated: the requested one with the header in front. The alignment is at least the
/// header's, so the pointer returned to the caller stays aligned.
#[inline]
fn wrapped(layout: Layout) -> Option<Layout> {
    let size = layout.size().checked_add(HEADER)?;
    Layout::from_size_align(size, layout.align().max(HEADER)).ok()
}

#[inline]
fn current_site() -> usize {
    CURRENT.with(|c| c.get())
}

// Set BENCH_BIG_ALLOC_MB=n to print a backtrace for each allocation of n MiB or more (at most 40). Capturing a
// backtrace allocates, so a thread-local flag stops the trace from tracing itself.
static BIG_LIMIT: AtomicU64 = AtomicU64::new(u64::MAX);
static BIG_SEEN: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static IN_TRACE: Cell<bool> = const { Cell::new(false) };
}

/// Sets the threshold, in bytes, for the large-allocation trace. `None` turns it off.
#[allow(dead_code)]
pub fn set_big_alloc_trace(bytes: Option<u64>) {
    BIG_LIMIT.store(bytes.unwrap_or(u64::MAX), Ordering::Relaxed);
}

#[inline]
fn trace_big(kind: &str, site: usize, size: usize) {
    if (size as u64) < BIG_LIMIT.load(Ordering::Relaxed) || IN_TRACE.with(|f| f.get()) {
        return;
    }
    if BIG_SEEN.fetch_add(1, Ordering::Relaxed) >= 40 {
        return;
    }
    IN_TRACE.with(|f| f.set(true));
    let bt = std::backtrace::Backtrace::force_capture().to_string();
    let frames: Vec<&str> = bt
        .lines()
        .filter(|l| l.contains("charms") || l.contains("turbovec"))
        .take(6)
        .collect();
    eprintln!(
        "BIG {kind} site={} size={:.1}MB\n    {}",
        SITE_NAMES[site],
        size as f64 / 1e6,
        frames.join("\n    ")
    );
    IN_TRACE.with(|f| f.set(false));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let Some(w) = wrapped(layout) else {
            return std::ptr::null_mut();
        };
        let base = unsafe { System.alloc(w) };
        if base.is_null() {
            return base;
        }
        let site = current_site();
        unsafe { (base as *mut usize).write(site) };
        if COUNTING.load(Ordering::Relaxed) {
            add(site, layout.size());
            trace_big("alloc", site, layout.size());
        }
        unsafe { base.add(HEADER) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let Some(w) = wrapped(layout) else {
            return std::ptr::null_mut();
        };
        let base = unsafe { System.alloc_zeroed(w) };
        if base.is_null() {
            return base;
        }
        let site = current_site();
        unsafe { (base as *mut usize).write(site) };
        if COUNTING.load(Ordering::Relaxed) {
            add(site, layout.size());
        }
        unsafe { base.add(HEADER) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let base = unsafe { ptr.sub(HEADER) };
        let site = unsafe { (base as *const usize).read() };
        if COUNTING.load(Ordering::Relaxed) {
            sub(site, layout.size());
        }
        let w = wrapped(layout).expect("layout was valid when allocated");
        unsafe { System.dealloc(base, w) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let base = unsafe { ptr.sub(HEADER) };
        let site = unsafe { (base as *const usize).read() };
        let old = wrapped(layout).expect("layout was valid when allocated");
        let Ok(new) = Layout::from_size_align(new_size + HEADER, old.align()) else {
            return std::ptr::null_mut();
        };
        let moved = unsafe { System.realloc(base, old, new.size()) };
        if moved.is_null() {
            return moved;
        }
        if COUNTING.load(Ordering::Relaxed) {
            // The new block is counted before the old one is released, so the peak includes both, as it does
            // while both exist in the allocator.
            add(site, new_size);
            trace_big("realloc", site, new_size);
            sub(site, layout.size());
        }
        unsafe { moved.add(HEADER) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;
