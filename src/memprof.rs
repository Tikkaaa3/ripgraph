//! Diagnostic memory accounting (`--features memprof`). Never enabled in release builds.
//! Tracks live and per-stage peak Rust heap bytes plus SQLite's own allocator, so each
//! `[ripgraph timings]` line can attribute private commit to its owner.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};

pub struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);
static LIVE_N: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

#[inline]
fn add(n: isize) {
    let now = LIVE.fetch_add(n, Relaxed) + n;
    PEAK.fetch_max(now, Relaxed);
    trace(n);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = System.alloc(l);
        if !p.is_null() {
            add(l.size() as isize);
            LIVE_N.fetch_add(1, Relaxed);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = System.alloc_zeroed(l);
        if !p.is_null() {
            add(l.size() as isize);
            LIVE_N.fetch_add(1, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l);
        add(-(l.size() as isize));
        LIVE_N.fetch_sub(1, Relaxed);
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let q = System.realloc(p, l, n);
        if !q.is_null() {
            add(n as isize - l.size() as isize);
        }
        q
    }
}

#[cfg(windows)]
fn private_bytes() -> (usize, usize) {
    #[repr(C)]
    struct Pmc {
        cb: u32,
        faults: u32,
        peak_ws: usize,
        ws: usize,
        a: usize,
        b: usize,
        c: usize,
        d: usize,
        pagefile: usize,
        peak_pagefile: usize,
        private: usize,
    }
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(h: isize, p: *mut Pmc, cb: u32) -> i32;
    }
    let mut m: Pmc = unsafe { std::mem::zeroed() };
    m.cb = std::mem::size_of::<Pmc>() as u32;
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb) };
    (m.private, m.peak_pagefile)
}

#[cfg(not(windows))]
fn private_bytes() -> (usize, usize) {
    (0, 0)
}

/// `heap_live/heap_peak` cover the Rust heap since the previous mark; `sqlite_*` cover SQLite.
pub fn stage_fields() -> String {
    let live = LIVE.load(Relaxed);
    let peak = PEAK.swap(live, Relaxed);
    let (sq_live, sq_peak) = unsafe {
        (
            rusqlite::ffi::sqlite3_memory_used(),
            rusqlite::ffi::sqlite3_memory_highwater(1),
        )
    };
    let (private, peak_private) = private_bytes();
    let mb = |v: f64| v / 1048576.0;
    let (ha, hc) = heap_summary();
    format!(" winheap_alloc_mb={:.1} winheap_commit_mb={:.1}", ha as f64 / 1048576.0, hc as f64 / 1048576.0) + &ts_fields() + &format!(
        " heap_live_mb={:.1} heap_peak_mb={:.1} sqlite_live_mb={:.1} sqlite_peak_mb={:.1} private_mb={:.1} peak_private_mb={:.1}",
        mb(live as f64),
        mb(peak as f64),
        mb(sq_live as f64),
        mb(sq_peak as f64),
        mb(private as f64),
        mb(peak_private as f64)
    ) + &take_sample() + &(if std::env::var_os("RG_HEAPWALK").is_some() { heap_walk() } else { String::new() })
}

/// Committed bytes of the calling thread's stack (pages never decommit, so this is its peak).
#[cfg(windows)]
pub fn stack_committed() -> usize {
    #[repr(C)]
    struct Mbi {
        base: usize,
        alloc_base: usize,
        alloc_protect: u32,
        partition: u16,
        size: usize,
        state: u32,
        protect: u32,
        typ: u32,
    }
    extern "system" {
        fn VirtualQuery(a: *const u8, m: *mut Mbi, n: usize) -> usize;
    }
    let probe = 0u8;
    let mut m: Mbi = unsafe { std::mem::zeroed() };
    unsafe { VirtualQuery(&probe, &mut m, std::mem::size_of::<Mbi>()) };
    let alloc = m.alloc_base;
    let mut addr = alloc;
    let mut committed = 0;
    loop {
        let mut r: Mbi = unsafe { std::mem::zeroed() };
        if unsafe { VirtualQuery(addr as *const u8, &mut r, std::mem::size_of::<Mbi>()) } == 0 || r.alloc_base != alloc {
            break;
        }
        if r.state == 0x1000 {
            committed += r.size;
        }
        addr = r.base + r.size;
    }
    committed
}

// Private-commit trace: every Rust heap op after which PrivateUsage changed.
pub static TRACE_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static ALL_OPS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TRACE_N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static LAST_PRIV: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const TN: usize = 16384;
static mut TRACE: [(usize, isize, isize, usize, i64); TN] = [(0, 0, 0, 0, 0); TN];

#[inline]
fn trace(op: isize) {
    if !TRACE_ON.load(Relaxed) {
        return;
    }
    let seq = SEQ.fetch_add(1, Relaxed);
    let (p, _) = private_bytes();
    if LAST_PRIV.swap(p, Relaxed) != p || ALL_OPS.load(Relaxed) {
        let i = TRACE_N.fetch_add(1, Relaxed);
        if i < TN {
            unsafe { TRACE[i] = (seq, op, LIVE.load(Relaxed), p, rusqlite::ffi::sqlite3_memory_used()) };
        }
    }
}

pub fn dump_trace() {
    let n = TRACE_N.load(Relaxed).min(TN);
    for i in 0..n {
        let (seq, op, live, p, sq) = unsafe { TRACE[i] };
        eprintln!("[ptrace] {seq} {op} {live} {p} {sq}");
    }
}

pub fn ckpt(name: &str) {
    let (p, _) = private_bytes();
    eprintln!("[ckpt] {name} {} heap_live={} heap_peak={}", p / 1024, LIVE.load(Relaxed), PEAK.load(Relaxed));
    if std::env::var("RG_PAUSE_AT").ok().as_deref() == Some(name) {
        eprintln!("[ckpt] paused");
        std::thread::sleep(std::time::Duration::from_secs(8));
    }
}

// Tree-sitter's C allocations, counted through `tree_sitter::set_allocator` (sizes via `_msize`).
static TS_LIVE: AtomicIsize = AtomicIsize::new(0);
static TS_PEAK: AtomicIsize = AtomicIsize::new(0);
extern "C" {
    fn malloc(n: usize) -> *mut std::ffi::c_void;
    fn calloc(n: usize, s: usize) -> *mut std::ffi::c_void;
    fn realloc(p: *mut std::ffi::c_void, n: usize) -> *mut std::ffi::c_void;
    fn free(p: *mut std::ffi::c_void);
    fn _msize(p: *mut std::ffi::c_void) -> usize;
}
fn ts_add(n: isize) {
    let now = TS_LIVE.fetch_add(n, Relaxed) + n;
    TS_PEAK.fetch_max(now, Relaxed);
}
unsafe extern "C" fn ts_malloc(n: usize) -> *mut std::ffi::c_void {
    let p = malloc(n);
    if !p.is_null() {
        ts_add(_msize(p) as isize);
    }
    p
}
unsafe extern "C" fn ts_calloc(n: usize, s: usize) -> *mut std::ffi::c_void {
    let p = calloc(n, s);
    if !p.is_null() {
        ts_add(_msize(p) as isize);
    }
    p
}
unsafe extern "C" fn ts_realloc(p: *mut std::ffi::c_void, n: usize) -> *mut std::ffi::c_void {
    let old = if p.is_null() { 0 } else { _msize(p) as isize };
    let q = realloc(p, n);
    if !q.is_null() {
        ts_add(_msize(q) as isize - old);
    } else if n == 0 {
        ts_add(-old);
    }
    q
}
unsafe extern "C" fn ts_free(p: *mut std::ffi::c_void) {
    if !p.is_null() {
        ts_add(-(_msize(p) as isize));
    }
    free(p)
}
pub fn install_ts_allocator() {
    unsafe {
        tree_sitter::set_allocator(Some(tree_sitter::Allocator {
            malloc: ts_malloc,
            calloc: ts_calloc,
            realloc: ts_realloc,
            free: ts_free,
        }))
    };
}
pub fn ts_fields() -> String {
    let live = TS_LIVE.load(Relaxed);
    let peak = TS_PEAK.swap(live, Relaxed);
    format!(" ts_live_mb={:.1} ts_peak_mb={:.1}", live as f64 / 1048576.0, peak as f64 / 1048576.0)
}

/// Committed vs allocated bytes summed over every process heap (`HeapSummary`).
#[cfg(windows)]
pub fn heap_summary() -> (usize, usize) {
    #[repr(C)]
    struct HeapSummaryS {
        cb: u32,
        allocated: usize,
        committed: usize,
        reserved: usize,
        max_reserve: usize,
    }
    extern "system" {
        fn GetProcessHeaps(n: u32, heaps: *mut isize) -> u32;
        fn HeapSummary(h: isize, flags: u32, s: *mut HeapSummaryS) -> i32;
    }
    let mut heaps = [0isize; 64];
    let n = unsafe { GetProcessHeaps(64, heaps.as_mut_ptr()) }.min(64) as usize;
    let (mut a, mut c) = (0, 0);
    for &h in &heaps[..n] {
        let mut s = HeapSummaryS { cb: std::mem::size_of::<HeapSummaryS>() as u32, allocated: 0, committed: 0, reserved: 0, max_reserve: 0 };
        if unsafe { HeapSummary(h, 0, &mut s) } != 0 {
            a += s.allocated;
            c += s.committed;
        }
    }
    (a, c)
}

// Sampler: breakdown at the moment of the highest private bytes since the previous stage mark.
static SAMPLE: std::sync::Mutex<(usize, String)> = std::sync::Mutex::new((0, String::new()));
pub fn start_sampler() {
    if std::env::var_os("RG_SAMPLE").is_none() {
        return;
    }
    std::thread::spawn(|| loop {
        let (p, _) = private_bytes();
        let best = SAMPLE.lock().unwrap().0;
        if p > best + (512 << 10) || p > best && best == 0 {
            let (ha, hc) = heap_summary();
            let sq = unsafe { rusqlite::ffi::sqlite3_memory_used() };
            let (mut pc, mut pc_hw, mut mc, mut mc_hw) = (0i64, 0i64, 0i64, 0i64);
            unsafe {
                rusqlite::ffi::sqlite3_status64(rusqlite::ffi::SQLITE_STATUS_PAGECACHE_OVERFLOW, &mut pc, &mut pc_hw, 0);
                rusqlite::ffi::sqlite3_status64(rusqlite::ffi::SQLITE_STATUS_MALLOC_COUNT, &mut mc, &mut mc_hw, 0);
            }
            let mb = |v: f64| v / 1048576.0;
            let s = format!(
                " PK[private={:.1} rust={:.1} ts={:.1} sqlite={:.1} heap_alloc={:.1} heap_commit={:.1} rust_blocks_k={} sq_pcache={:.1} sq_blocks_k={}]",
                mb(p as f64), mb(LIVE.load(Relaxed) as f64), mb(TS_LIVE.load(Relaxed) as f64),
                mb(sq as f64), mb(ha as f64), mb(hc as f64), LIVE_N.load(Relaxed) / 1000, mb(pc as f64), mc / 1000
            );
            let s = if std::env::var_os("RG_PEAKSPLIT").is_some() { s + &commit_split() } else { s };
            *SAMPLE.lock().unwrap() = (p, s);
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    });
}
pub fn take_sample() -> String {
    let mut g = SAMPLE.lock().unwrap();
    let s = std::mem::take(&mut g.1);
    g.0 = 0;
    s
}

pub fn ts_live() -> isize {
    TS_LIVE.load(Relaxed)
}

/// Diagnostic (RG_HEAPWALK): split private commit into heap regions (busy, overhead, free),
/// heap large blocks and other private memory.
#[cfg(windows)]
pub fn heap_walk() -> String {
    #[repr(C)]
    struct Entry {
        data: *mut u8,
        cb_data: u32,
        cb_overhead: u8,
        region_index: u8,
        flags: u16,
        u: [u64; 3],
    }
    #[repr(C)]
    struct Mbi {
        base: usize,
        alloc_base: usize,
        alloc_protect: u32,
        partition: u16,
        size: usize,
        state: u32,
        protect: u32,
        typ: u32,
    }
    extern "system" {
        fn GetProcessHeaps(n: u32, out: *mut isize) -> u32;
        fn HeapWalk(h: isize, e: *mut Entry) -> i32;
        fn HeapLock(h: isize) -> i32;
        fn HeapUnlock(h: isize) -> i32;
        fn VirtualQuery(addr: usize, mbi: *mut Mbi, len: usize) -> usize;
    }
    let mut heaps = [0isize; 64];
    let n = unsafe { GetProcessHeaps(64, heaps.as_mut_ptr()) } as usize;
    let (mut region_commit, mut busy_n, mut busy_b, mut ovh, mut free_n, mut free_b, mut big_n, mut big_b) = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut sizes: Vec<(u32, u64)> = Vec::new();
    let (mut fhist, mut fhistb) = ([0u64; 8], [0u64; 8]);
    for &h in &heaps[..n.min(64)] {
        unsafe { HeapLock(h) };
        let mut e: Entry = unsafe { std::mem::zeroed() };
        while unsafe { HeapWalk(h, &mut e) } != 0 {
            if e.flags & 1 != 0 {
                let committed = (e.u[0] & 0xffff_ffff) as u64;
                region_commit += committed;
                ranges.push((e.data as usize, e.data as usize + committed as usize));
            } else if e.flags & 2 != 0 {
            } else if e.flags & 4 != 0 {
                let a = e.data as usize;
                if ranges.iter().any(|&(s, t)| a >= s && a < t) {
                    busy_n += 1;
                    busy_b += e.cb_data as u64;
                    ovh += e.cb_overhead as u64;
                    sizes.push((e.cb_data, 1));
                } else {
                    big_n += 1;
                    big_b += e.cb_data as u64;
                }
            } else {
                free_n += 1;
                free_b += e.cb_data as u64;
                let s = e.cb_data;
                let k = match s { 0..=64 => 0, 65..=256 => 1, 257..=1024 => 2, 1025..=4096 => 3, 4097..=16384 => 4, 16385..=65536 => 5, 65537..=1048576 => 6, _ => 7 };
                fhist[k] += 1;
                fhistb[k] += s as u64;
            }
        }
        unsafe { HeapUnlock(h) };
    }
    let fh: Vec<String> = (0..8).map(|k| format!("{}k/{:.1}M", fhist[k] / 1000, fhistb[k] as f64 / 1048576.0)).collect();
    // Size-class histogram of busy blocks inside regions.
    let mut hist = [0u64; 8];
    let mut histb = [0u64; 8];
    for (s, _) in &sizes {
        let k = match *s { 0..=16 => 0, 17..=32 => 1, 33..=64 => 2, 65..=128 => 3, 129..=512 => 4, 513..=4096 => 5, 4097..=65536 => 6, _ => 7 };
        hist[k] += 1;
        histb[k] += *s as u64;
    }
    let mut private_commit = 0u64;
    let mut addr = 0usize;
    let mut m: Mbi = unsafe { std::mem::zeroed() };
    while unsafe { VirtualQuery(addr, &mut m, std::mem::size_of::<Mbi>()) } != 0 {
        if m.state == 0x1000 && m.typ == 0x20000 {
            private_commit += m.size as u64;
        }
        addr = m.base + m.size;
        if addr == 0 { break; }
    }
    let mb = |v: u64| v as f64 / 1048576.0;
    let h: Vec<String> = (0..8).map(|k| format!("{}k/{:.0}M", hist[k] / 1000, mb(histb[k]))).collect();
    format!(
        " HW[heaps={} vprivate={:.1} region_commit={:.1} busy={:.1} busy_k={} ovh={:.1} free={:.1} free_k={} big={:.1} big_n={} other={:.1} hist(<=16,32,64,128,512,4K,64K,>)={} free_hist(<=64,256,1K,4K,16K,64K,1M,>)={}]",
        n, mb(private_commit), mb(region_commit), mb(busy_b), busy_n / 1000, mb(ovh), mb(free_b), free_n / 1000, mb(big_b), big_n,
        mb(private_commit.saturating_sub(region_commit + big_b)), h.join(","), fh.join(",")
    )
}

/// Diagnostic: exact split of committed private memory into heap regions (live data, block
/// overhead, the committed rest = free/fragmented), heap large blocks and other memory.
#[cfg(windows)]
pub fn commit_split() -> String {
    #[repr(C)]
    struct Entry {
        data: *mut u8,
        cb_data: u32,
        cb_overhead: u8,
        region_index: u8,
        flags: u16,
        u: [u64; 3],
    }
    #[repr(C)]
    struct Mbi {
        base: usize,
        alloc_base: usize,
        alloc_protect: u32,
        partition: u16,
        size: usize,
        state: u32,
        protect: u32,
        typ: u32,
    }
    extern "system" {
        fn GetProcessHeaps(n: u32, out: *mut isize) -> u32;
        fn HeapWalk(h: isize, e: *mut Entry) -> i32;
        fn HeapLock(h: isize) -> i32;
        fn HeapUnlock(h: isize) -> i32;
        fn VirtualQuery(addr: usize, mbi: *mut Mbi, len: usize) -> usize;
        fn GetProcessHeap() -> isize;
    }
    let mut heaps = [0isize; 64];
    let n = unsafe { GetProcessHeaps(64, heaps.as_mut_ptr()) } as usize;
    let mut regions: Vec<(usize, usize)> = Vec::new();
    let mut busy: Vec<(usize, usize, usize)> = Vec::new();
    let mut per_heap: Vec<String> = Vec::new();
    let proc_heap = unsafe { GetProcessHeap() };
    for (hi, &h) in heaps[..n.min(64)].iter().enumerate() {
        if h == proc_heap {
            per_heap.push(format!("proc=h{}", hi));
        }
        unsafe { HeapLock(h) };
        let mut e: Entry = unsafe { std::mem::zeroed() };
        while unsafe { HeapWalk(h, &mut e) } != 0 {
            if e.flags & 1 != 0 {
                regions.push((e.u[1] as usize, e.u[2] as usize));
            } else if e.flags & 4 != 0 {
                busy.push((e.data as usize, e.cb_data as usize, e.cb_overhead as usize));
                if e.cb_data as usize >= 1 << 20 {
                    let head = unsafe { std::slice::from_raw_parts(e.data as *const u8, 96) };
                    let txt: String = head.iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '.' }).collect();
                    let words: Vec<String> = head.chunks(8).take(6).map(|c| format!("{:016x}", u64::from_le_bytes(c.try_into().unwrap()))).collect();
                    per_heap.push(format!("h{}:{}K txt={} words={}", hi, e.cb_data >> 10, txt, words.join(" ")));
                }
            }
        }
        unsafe { HeapUnlock(h) };
    }
    regions.sort_unstable();
    let in_region = |a: usize| {
        let i = regions.partition_point(|r| r.0 <= a);
        i > 0 && a < regions[i - 1].1
    };
    let (mut rbusy, mut rovh, mut rn, mut large, mut ln) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut large_ranges: Vec<(usize, usize)> = Vec::new();
    for &(a, sz, ovh) in &busy {
        if in_region(a) {
            rbusy += sz;
            rovh += ovh;
            rn += 1;
        } else {
            large += sz;
            ln += 1;
            large_ranges.push((a & !0xfff, a + sz));
        }
    }
    large_ranges.sort_unstable();
    let in_large = |a: usize| {
        let i = large_ranges.partition_point(|r| r.0 <= a);
        i > 0 && a < large_ranges[i - 1].1
    };
    let (mut c_region, mut c_large, mut c_other) = (0usize, 0usize, 0usize);
    let mut addr = 0usize;
    let mut m: Mbi = unsafe { std::mem::zeroed() };
    while unsafe { VirtualQuery(addr, &mut m, std::mem::size_of::<Mbi>()) } != 0 {
        if m.state == 0x1000 && m.typ == 0x20000 {
            let mut p = m.base;
            while p < m.base + m.size {
                if in_region(p) {
                    c_region += 4096;
                } else if in_large(p) {
                    c_large += 4096;
                } else {
                    c_other += 4096;
                }
                p += 4096;
            }
        }
        addr = m.base + m.size;
        if addr == 0 {
            break;
        }
    }
    let mb = |v: usize| v as f64 / 1048576.0;
    format!(
        " CS[region_commit={:.1} region_busy={:.1} region_ovh={:.1} region_free={:.1} region_blocks_k={} large_commit={:.1} large={:.1} large_n={} other={:.1} large_kb={:?} heaps={:?}]",
        mb(c_region), mb(rbusy), mb(rovh), mb(c_region.saturating_sub(rbusy + rovh)), rn / 1000, mb(c_large), mb(large), ln, mb(c_other),
        { let mut v: Vec<usize> = large_ranges.iter().map(|r| (r.1 - r.0) >> 10).collect(); v.sort_unstable_by(|a, b| b.cmp(a)); v.truncate(8); v }, per_heap
    )
}
