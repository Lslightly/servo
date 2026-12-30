/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Opt-in Linux x86_64 QuickJS experiment. Separate Text and HTMLDivElement pages.
//! Page ownership is independent of documents and all JS tracing is unchanged.
use std::alloc::{Layout, alloc, dealloc};
use std::cell::{Cell, RefCell};
use std::ptr::{NonNull, with_exposed_provenance_mut};
use std::sync::LazyLock;
use std::thread::{ThreadId, current};
use std::time::Instant;

use parking_lot::Mutex;
use rustc_hash::{FxHashMap, FxHashSet};

const TRACE: bool = option_env!("LL_TRACE").is_some();
const TEXT: usize = 168;
const DIV: usize = 312;
const PAGE: usize = 4096;
const BATCH: usize = 16;
fn mask(size: usize) -> u32 {
    (1 << (PAGE / size)) - 1
}
const LAYOUT: Layout = match Layout::from_size_align(PAGE, PAGE) {
    Ok(layout) => layout,
    Err(_) => panic!("bad page layout"),
};

unsafe extern "C" {
    fn servo_ll_install(observer: extern "C" fn(i32, *mut std::ffi::c_void));
    fn servo_ll_runtime() -> *mut std::ffi::c_void;
    fn servo_ll_rc() -> i32;
    fn servo_ll_collecting() -> i32;
}
#[derive(PartialEq)]
enum Mode {
    Box,
    Pool,
    Aware,
}
static MODE: LazyLock<Mode> = LazyLock::new(|| match std::env::var("LL_MODE").as_deref() {
    Ok("pool") => Mode::Pool,
    Ok("aware") => Mode::Aware,
    _ => Mode::Box,
});
// Keep the published batch path for same-binary comparisons.
static DISCARD: LazyLock<bool> =
    LazyLock::new(|| std::env::var("LL_BACKING").as_deref() == Ok("discard"));
static SPLIT: LazyLock<bool> =
    LazyLock::new(|| *DISCARD || std::env::var("LL_BACKING").as_deref() == Ok("split"));
static BATCHED: LazyLock<bool> =
    LazyLock::new(|| *SPLIT || std::env::var("LL_BACKING").as_deref() == Ok("batch"));
static FRAGMENTS: LazyLock<bool> =
    LazyLock::new(|| *SPLIT && std::env::var("LL_SCOPE").as_deref() == Ok("fragment"));
const CACHE_LIMIT: usize = 128; // per lane, including unused tails

static DIRECT: LazyLock<bool> =
    LazyLock::new(|| std::env::var("LL_BACKING").as_deref() == Ok("mmap"));

// Linux x86_64 has 4096-byte base pages. Keep the backing choice immutable
// for the process, including pending releases after QuickJS cycle collection.
fn allocate_page() -> *mut u8 {
    if !*DIRECT && !*BATCHED {
        return unsafe { alloc(LAYOUT) };
    }
    let p = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            if *BATCHED { PAGE * BATCH } else { PAGE },
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if p == libc::MAP_FAILED {
        return std::ptr::null_mut();
    }
    if p.is_null() {
        unsafe { libc::munmap(p, if *BATCHED { PAGE * BATCH } else { PAGE }) };
    }
    p.cast()
}

/// # Safety
/// The page came from allocate_page and has no occupied or dropping slots.
unsafe fn free_pages(base: usize, count: usize) {
    let raw = with_exposed_provenance_mut::<u8>(base);
    if *DIRECT || *BATCHED {
        assert_eq!(unsafe { libc::munmap(raw.cast(), count * PAGE) }, 0);
    } else {
        assert_eq!(count, 1);
        unsafe { dealloc(raw, LAYOUT) };
    }
}

static STATS: LazyLock<bool> = LazyLock::new(|| std::env::var_os("LL_STATS").is_some());
pub fn enabled() -> bool {
    !cfg!(feature = "lazy-binding") && *MODE != Mode::Box
}

// Only numeric allocation identities cross the lock, never DOM references.
// The process index also prevents a foreign-thread lookup from falling through
// to Box. Each page and its partial-list entry belong to one script thread.
struct Page {
    owner: ThreadId,
    runtime: usize,
    size: usize,
    lane: usize,
    index: usize,
    live: u32,
    dropping: u32,
}
static PAGES: LazyLock<Mutex<FxHashMap<usize, Page>>> = LazyLock::new(Default::default);
// In split modes the owner keeps the slot bitmaps locally. Publish membership
// once per active page for memory reporters and to reject foreign finalizers.
// No registry lock spans an OS mapping operation or a destructor.
fn registry(base: usize) -> &'static Mutex<FxHashSet<usize>> {
    static SHARDS: LazyLock<[Mutex<FxHashSet<usize>>; 32]> = LazyLock::new(Default::default);
    &SHARDS[(base / PAGE) % SHARDS.len()]
}

#[derive(Default)]
struct State {
    local: FxHashMap<usize, Page>,
    candidates: [Vec<usize>; 4],
    advised: usize,
    advice_calls: usize,
    advice_failed: usize,
    advice_ns: u128,
    mapped: usize,
    unmapped: usize,
    reused: usize,
    bypass: usize,
    drop_ns: u128,
    drop_calls: usize,
    partial: [Vec<usize>; 4],
    runtime: usize,
    spare: [Vec<usize>; 4],
    maps: usize,
    unmaps: usize,
    map_ns: u128,
    unmap_ns: u128,
    divs: usize,
    div_drops: usize,
    div_pool: usize,
    div_hot: usize,
    shutdown: bool,
    retired: Vec<usize>,
    parents: FxHashMap<usize, (u64, u8)>,
    epoch: u64,
    depth: usize,
    start: Option<Instant>,
    gc_ns: u128,
    longest: u128,
    requested: [usize; 2],
    pooled: usize,
    freed: usize,
    hot: usize,
    held: usize,
    peak: usize,
    texts: usize,
    drops: usize,
}
thread_local! {
    static CONTEXT: Cell<usize> = const { Cell::new(0) };
    static START: Instant = Instant::now();
    static SEQ: Cell<u64> = const { Cell::new(0) };
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
    static STATE: RefCell<State> = RefCell::new(State::default());
}
pub struct Fragment(usize);
impl Drop for Fragment {
    fn drop(&mut self) {
        CONTEXT.set(self.0);
    }
}
// Numeric context only. Never dereference it or use it as a parent link.
pub fn fragment<T>(target: &T, is_div: impl FnOnce() -> bool) -> Fragment {
    let key = std::ptr::from_ref(target).addr();
    // Start history at the first actual fragment parse in selective mode.
    // Only Div has a matching history removal in freed().
    if enabled() && *MODE == Mode::Aware && *FRAGMENTS && is_div() {
        install();
        STATE.with_borrow_mut(|s| {
            if s.parents.len() < 4096 &&
                s.depth == 0 &&
                unsafe { servo_ll_rc() == 0 && servo_ll_collecting() == 0 }
            {
                s.parents.entry(key).or_insert((s.epoch, 0));
            }
        });
    }
    Fragment(CONTEXT.replace(key))
}
pub fn context(parsed: bool) -> usize {
    if parsed { CONTEXT.get() } else { 0 }
}
pub fn runtime(cx: &js::context::JSContext) -> usize {
    // SAFETY: the immutable context belongs to this thread.
    unsafe { js::rust::wrappers2::JS_GetRuntime(cx).addr() }
}
fn install() {
    if !INSTALLED.replace(true) {
        // The C observer is thread-local and only performs bookkeeping.
        unsafe { servo_ll_install(gc) };
    }
}
fn log(args: std::fmt::Arguments) {
    let seq = SEQ.get() + 1;
    SEQ.set(seq);
    eprintln!(
        "L {:?} {seq} {} {args}",
        current().id(),
        START.with(|s| s.elapsed().as_nanos())
    );
}

extern "C" fn gc(kind: i32, runtime: *mut std::ffi::c_void) {
    if TRACE {
        log(format_args!("G {kind} {}", runtime.addr()));
    }
    STATE.with_borrow_mut(|s| {
        if s.runtime != 0 && s.runtime != runtime.addr() {
            return;
        }
        // A foreign GC's entry was ignored above, but its finalizer can
        // shut down the owning runtime and clear s.runtime before returning.
        // In that case there is no corresponding collection to finish.
        if kind == 0 && s.runtime == 0 && s.depth == 0 {
            return;
        }
        if kind != 0 {
            if kind == 3 {
                s.shutdown = true;
            }
            if s.depth == 0 && *STATS {
                s.start = Some(Instant::now());
            }
            s.depth += 1;
        } else {
            s.depth -= 1;
            if s.depth == 0 {
                s.epoch += 1;
                // No pool allocations while QuickJS can still visit dead edges.
                s.flush();
                if s.shutdown && s.held == 0 {
                    s.runtime = 0;
                    s.requested = [0; 2];
                    s.shutdown = false;
                    s.parents.clear();
                }
                if let Some(start) = s.start.take() {
                    let elapsed = start.elapsed().as_nanos();
                    s.gc_ns += elapsed;
                    s.longest = s.longest.max(elapsed);
                }
            }
        }
    });
}

impl State {
    fn spare_count(&self) -> usize {
        self.spare.iter().map(Vec::len).sum()
    }
    fn flush(&mut self) {
        // Only the outermost completed GC reaches here. Never retain a cache
        // past the last live page or shutdown. Do not re-advise cached pages.
        let keep = *DISCARD && !self.shutdown && !self.local.is_empty();
        for lane in 0..4 {
            let pending = &mut self.candidates[lane];
            let spare = &mut self.spare[lane];
            if !keep {
                self.retired.append(spare);
                self.retired.append(pending);
                continue;
            }
            pending.sort_unstable();
            while let Some(mut base) = pending.pop() {
                let mut count = 1;
                while pending.last().is_some_and(|p| *p + PAGE == base) {
                    base = pending.pop().unwrap();
                    count += 1;
                }
                // Prefer unmapping an entire large run to splitting it at the budget.
                if spare.len() + count <= CACHE_LIMIT {
                    let start = (*STATS).then(Instant::now);
                    // SAFETY: each page is private anonymous memory, retired
                    // exactly once after all occupied slots finished dropping.
                    let ok = unsafe {
                        libc::madvise(
                            with_exposed_provenance_mut(base),
                            count * PAGE,
                            libc::MADV_DONTNEED,
                        )
                    } == 0;
                    self.advice_calls += 1;
                    if let Some(start) = start {
                        self.advice_ns += start.elapsed().as_nanos();
                    }
                    if ok {
                        self.advised += count;
                        spare.extend((0..count).rev().map(|i| base + i * PAGE));
                        continue;
                    }
                    self.advice_failed += 1;
                }
                self.retired.extend((0..count).map(|i| base + i * PAGE));
            }
        }
        if *BATCHED {
            self.retired.sort_unstable();
        }
        while let Some(mut base) = self.retired.pop() {
            let mut count = 1;
            while *BATCHED && self.retired.last().is_some_and(|p| *p + PAGE == base) {
                base = self.retired.pop().unwrap();
                count += 1;
            }
            self.unmap(base, count);
        }
    }
    fn unmap(&mut self, base: usize, count: usize) {
        let start = (*STATS).then(Instant::now);
        // SAFETY: all slots in this range have returned from their destructors.
        unsafe { free_pages(base, count) };
        self.held -= count;
        self.unmapped += count;
        self.unmaps += 1;
        if let Some(start) = start {
            self.unmap_ns += start.elapsed().as_nanos();
        }
    }
    fn reserve(&mut self, parent: usize, size: usize, rt: usize) -> Option<*mut u8> {
        if rt == 0 ||
            self.depth != 0 ||
            self.shutdown ||
            unsafe { servo_ll_rc() != 0 || servo_ll_collecting() != 0 } ||
            (self.runtime != 0 && self.runtime != rt)
        {
            return None;
        }
        // One owning runtime per thread. Other runtimes stay on Box until shutdown.
        self.runtime = rt;
        let ty = usize::from(size == DIV);
        self.requested[ty] += 1;
        if self.requested[ty] <= PAGE / size {
            return None;
        }
        let hot = self
            .parents
            .get(&parent)
            .is_some_and(|&(born, removes)| born < self.epoch && removes >= 2);
        let lane = 2 * ty + usize::from(hot);
        let open = &mut self.partial[lane];
        let mut global;
        let pages = if *SPLIT {
            &mut self.local
        } else {
            global = PAGES.lock();
            &mut *global
        };
        let spare = &mut self.spare[if *SPLIT { lane } else { 0 }];
        let base = if let Some(&base) = open.last() {
            base
        } else {
            let base = if let Some(base) = spare.pop() {
                self.reused += 1;
                base
            } else {
                let start = (*STATS).then(Instant::now);
                let raw = allocate_page();
                if raw.is_null() {
                    return None;
                }
                if let Some(start) = start {
                    self.map_ns += start.elapsed().as_nanos();
                }
                self.maps += 1;
                let base = raw.expose_provenance();
                let count = if *BATCHED { BATCH } else { 1 };
                self.mapped += count;
                spare.extend((1..count).rev().map(|i| base + PAGE * i));
                self.held += count;
                self.peak = self.peak.max(self.held);
                base
            };
            assert!(
                pages
                    .insert(
                        base,
                        Page {
                            owner: current().id(),
                            runtime: rt,
                            size,
                            lane,
                            index: open.len(),
                            live: 0,
                            dropping: 0
                        }
                    )
                    .is_none()
            );
            if *SPLIT {
                assert!(registry(base).lock().insert(base));
            }
            open.push(base);

            base
        };
        let page = pages.get_mut(&base).unwrap();
        assert_eq!((page.runtime, page.size), (rt, size));
        let slot = page.live.trailing_ones();
        assert!((slot as usize) < PAGE / size);
        page.live |= 1 << slot;
        if page.live == mask(page.size) {
            open.pop();
        }
        self.pooled += 1;
        self.hot += lane % 2;
        self.div_pool += ty;
        self.div_hot += ty * (lane % 2);
        Some(with_exposed_provenance_mut(base + slot as usize * size))
    }
}

/// A slot owns a fully initialized DOM value until JS_SetReservedSlot publishes it.
pub struct Slot<T> {
    pub(crate) ptr: NonNull<T>,
    pub(crate) published: bool,
}
impl<T> Drop for Slot<T> {
    fn drop(&mut self) {
        if !self.published {
            let p = self.ptr.as_ptr();
            assert!(claim_inner(p, false));
            // No wrapper owns this object on pre-publication unwind.
            unsafe {
                p.drop_in_place();
                release(p);
                freed(p);
            }
        }
    }
}

pub fn try_text<T, D>(
    value: T,
    doc: &D,
    parent: usize,
    site: usize,
    rt: usize,
) -> Result<Slot<T>, T> {
    try_slot(value, doc, parent, site, rt, TEXT, "T")
}
pub fn try_div<T, D>(
    value: T,
    doc: &D,
    parent: usize,
    site: usize,
    rt: usize,
) -> Result<Slot<T>, T> {
    try_slot(value, doc, parent, site, rt, DIV, "D")
}
fn try_slot<T, D>(
    value: T,
    doc: &D,
    parent: usize,
    site: usize,
    rt: usize,
    size: usize,
    kind: &str,
) -> Result<Slot<T>, T> {
    if !enabled() || size_of::<T>() != size || align_of::<T>() != 8 {
        return Err(value);
    }
    install();
    if *FRAGMENTS && (size != DIV || site == 0 || parent == 0) {
        if *STATS {
            STATE.with_borrow_mut(|s| s.bypass += 1);
        }
        return Err(value);
    }
    let Some(raw) = STATE.with_borrow_mut(|s| s.reserve(parent, size, rt)) else {
        return Err(value);
    };
    let ptr = NonNull::new(raw.cast::<T>()).unwrap();
    // The page is aligned to 4096 and the reserved typed slot is disjoint.
    unsafe {
        ptr.write(value);
    }
    let slot = Slot {
        ptr,
        published: false,
    };
    allocated(unsafe { ptr.as_ref() }, doc, parent, site, kind);
    Ok(slot)
}
pub(crate) fn contains<T>(p: *const T) -> bool {
    let base = p.addr() & !(PAGE - 1);
    enabled() &&
        if *SPLIT {
            registry(base).lock().contains(&base)
        } else {
            PAGES.lock().contains_key(&base)
        }
}
fn location<T>(p: *const T) -> (usize, u32) {
    let size = size_of::<T>();
    let off = p.addr() % PAGE;
    assert!(off.is_multiple_of(size) && off / size < PAGE / size);
    (p.addr() - off, 1 << (off / size))
}
pub(crate) fn claim<T>(p: *const T) -> bool {
    claim_inner(p, true)
}
fn claim_inner<T>(p: *const T, published: bool) -> bool {
    if !enabled() {
        return false;
    }
    let base = p.addr() & !(PAGE - 1);
    if *SPLIT {
        return STATE.with_borrow_mut(|s| {
            if let Some(page) = s.local.get_mut(&base) {
                return claim_slot(page, p, published);
            }
            // Only these layouts are eligible. Do not let a foreign slot
            // take the Box path, including during rollback.
            if matches!(size_of::<T>(), DIV | TEXT) {
                assert!(!registry(base).lock().contains(&base));
            }
            false
        });
    }
    PAGES
        .lock()
        .get_mut(&base)
        .is_some_and(|page| claim_slot(page, p, published))
}
fn claim_slot<T>(page: &mut Page, p: *const T, published: bool) -> bool {
    assert_eq!(page.owner, current().id());
    assert_eq!(page.size, size_of::<T>());
    if published {
        assert_eq!(page.runtime, unsafe { servo_ll_runtime() }.addr());
    }
    let (_, bit) = location(p);
    assert_ne!(page.live & bit, 0);
    assert_eq!(page.dropping & bit, 0);
    page.dropping |= bit;
    true
}

/// # Safety
/// The calling thread claimed this slot and finished dropping its value.
pub(crate) unsafe fn release<T>(p: *const T) {
    let (base, bit) = location(p);
    STATE.with_borrow_mut(|s| {
        let mut global;
        let pages = if *SPLIT {
            &mut s.local
        } else {
            global = PAGES.lock();
            &mut *global
        };
        let page = pages.get_mut(&base).unwrap();
        assert_ne!(page.dropping & bit, 0);
        let open = &mut s.partial[page.lane];
        if page.live == mask(page.size) {
            page.index = open.len();
            open.push(base);
        }
        page.live ^= bit;
        page.dropping ^= bit;
        s.freed += 1;
        if page.live == 0 {
            let lane = page.lane;
            let index = page.index;
            assert_eq!(open.swap_remove(index), base);
            if let Some(next) = open.get(index) {
                pages.get_mut(next).unwrap().index = index;
            }
            pages.remove(&base);
            if *SPLIT {
                assert!(registry(base).lock().remove(&base));
            }
            let spare = &mut s.spare[if *SPLIT { lane } else { 0 }];
            if s.depth != 0 {
                if *DISCARD {
                    s.candidates[lane].push(base);
                } else {
                    s.retired.push(base);
                }
            } else if *BATCHED && spare.len() < BATCH {
                spare.push(base);
            } else {
                s.unmap(base, 1);
            }
        }
    });
}

pub fn allocated<T, D>(node: &T, doc: &D, parent: usize, site: usize, kind: &str) {
    if TRACE || enabled() || *STATS {
        install();
    }
    if enabled() && *MODE == Mode::Aware && kind == "D" && !*FRAGMENTS {
        STATE.with_borrow_mut(|s| {
            if s.parents.len() < 32768 {
                s.parents
                    .insert(std::ptr::from_ref(node).addr(), (s.epoch, 0));
            }
        });
    }
    if *STATS && kind == "D" {
        STATE.with_borrow_mut(|s| s.divs += 1);
    }
    if *STATS && kind == "T" {
        STATE.with_borrow_mut(|s| s.texts += 1);
    }
    if TRACE {
        log(format_args!(
            "+ {kind} {:p} {:p} {parent} {site} {} {} {}",
            node,
            doc,
            size_of::<T>(),
            align_of::<T>(),
            {
                let base = std::ptr::from_ref(node).addr() & !(PAGE - 1);
                if *SPLIT {
                    STATE.with_borrow(|s| s.local.get(&base).map_or(0, |p| p.lane + 1))
                } else {
                    PAGES.lock().get(&base).map_or(0, |p| p.lane + 1)
                }
            }
        ));
    }
}
pub fn freed<T>(addr: *const T) {
    let name = std::any::type_name::<T>();
    let div = name.ends_with("::htmldivelement::HTMLDivElement");
    let text = name.ends_with("::characterdata::text::Text");
    if div && enabled() && *MODE == Mode::Aware {
        STATE.with_borrow_mut(|s| {
            s.parents.remove(&addr.addr());
        });
    }
    if div && *STATS {
        STATE.with_borrow_mut(|s| s.div_drops += 1);
    }
    if text && *STATS {
        STATE.with_borrow_mut(|s| s.drops += 1);
    }
    if TRACE &&
        (text ||
            div ||
            name.ends_with("::htmlspanelement::HTMLSpanElement") ||
            name.ends_with("::document::Document"))
    {
        log(format_args!("- {addr:p} {}", unsafe { servo_ll_rc() }));
    }
}
pub fn insert<T>(child: &T, parent: &T, before: Option<&T>) {
    if TRACE {
        log(format_args!(
            "A {child:p} {parent:p} {}",
            before.map_or(0, |v| std::ptr::from_ref(v).addr())
        ));
    }
}
pub fn edge<T, D>(kind: &str, child: &T, parent: &D) {
    if kind == "R" && enabled() && *MODE == Mode::Aware {
        STATE.with_borrow_mut(|s| {
            if let Some((_, r)) = s.parents.get_mut(&std::ptr::from_ref(parent).addr()) {
                *r = r.saturating_add(1);
            }
        });
    }
    if TRACE {
        log(format_args!("{kind} {child:p} {parent:p}"));
    }
}
pub fn read<T>(node: &T) {
    if TRACE {
        log(format_args!("V {node:p}"));
    }
}
pub fn marker(message: &str) {
    if TRACE {
        log(format_args!("M {message}"));
    }
    if !*STATS {
        return;
    }
    if message == "LL_begin" {
        STATE.with_borrow_mut(|s| s.longest = 0);
    }
    let time = START.with(|s| s.elapsed().as_nanos());
    STATE.with_borrow(|s| {
        let capacity = if *SPLIT {
            s.local.capacity()
        } else {
            PAGES.lock().capacity()
        };
        eprintln!(
            "LLSTAT {message} {time} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
            s.epoch,
            s.gc_ns,
            s.longest,
            s.texts,
            s.drops,
            s.pooled,
            s.freed,
            s.hot,
            s.held,
            s.peak,
            s.parents.len(),
            s.parents.capacity(),
            capacity,
            size_of::<Page>(),
            size_of::<State>(),
            s.partial.iter().map(Vec::capacity).sum::<usize>() +
                s.retired.capacity() +
                s.spare
                    .iter()
                    .chain(&s.candidates)
                    .map(Vec::capacity)
                    .sum::<usize>()
        );
    });
    STATE.with_borrow(|s| {
        eprintln!(
            "LLDIV {message} {} {} {} {} {} {} {} {} {} {}",
            s.divs,
            s.div_drops,
            s.div_pool,
            s.div_hot,
            s.maps,
            s.unmaps,
            s.map_ns,
            s.unmap_ns,
            s.spare_count(),
            s.runtime
        );
    });
    STATE.with_borrow(|s| {
        assert_eq!(s.mapped - s.unmapped, s.held);
        if *SPLIT && s.depth == 0 {
            assert_eq!(s.local.len() + s.spare_count(), s.held);
        }
        eprintln!(
            "LLEX {message} {} {} {} {} {} {} {} {} {} {} {}",
            s.mapped,
            s.unmapped,
            s.advice_calls,
            s.advised,
            s.advice_failed,
            s.advice_ns,
            s.reused,
            s.bypass,
            s.drop_ns,
            s.drop_calls,
            monotonic_ns()
        );
    });
    if std::env::var_os("LL_MEM").is_some() {
        if let Ok(data) = std::fs::read_to_string("/proc/self/smaps_rollup") {
            for line in data.lines().filter(|l| {
                l.starts_with("Rss:") || l.starts_with("Pss:") || l.starts_with("Private_Dirty:")
            }) {
                eprintln!("LLMEM {message} {line}");
            }
        }
    }
}

// Align independent /proc samples with marker boundaries on Linux.
fn monotonic_ns() -> u64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) },
        0
    );
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

// A separate, opt-in run measures inclusive concrete Div finalization.
pub(crate) struct FinalizeTimer(Instant);
pub(crate) fn time_finalize<T>() -> Option<FinalizeTimer> {
    static PROFILE: LazyLock<bool> = LazyLock::new(|| std::env::var_os("LL_PROFILE").is_some());
    (*PROFILE && std::any::type_name::<T>().ends_with("::htmldivelement::HTMLDivElement"))
        .then(|| FinalizeTimer(Instant::now()))
}
impl Drop for FinalizeTimer {
    fn drop(&mut self) {
        let ns = self.0.elapsed().as_nanos();
        STATE.with_borrow_mut(|s| {
            s.drop_ns += ns;
            s.drop_calls += 1;
        });
    }
}
