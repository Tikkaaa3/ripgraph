//! Process-wide settings belong to the executable. Library callers own their allocators.
use libmimalloc_sys as mi;
use rusqlite::ffi;
use std::ffi::{c_int, c_void};

#[global_allocator]
static HEAP: mimalloc::MiMalloc = mimalloc::MiMalloc;

unsafe extern "C" fn alloc(n: c_int) -> *mut c_void {
    mi::mi_malloc(n as usize)
}

unsafe extern "C" fn realloc(p: *mut c_void, n: c_int) -> *mut c_void {
    mi::mi_realloc(p, n as usize)
}

unsafe extern "C" fn size(p: *mut c_void) -> c_int {
    mi::mi_usable_size(p).min(c_int::MAX as usize) as c_int
}

unsafe extern "C" fn roundup(n: c_int) -> c_int {
    c_int::try_from(mi::mi_good_size(n as usize)).unwrap_or(n)
}

unsafe extern "C" fn ready(_: *mut c_void) -> c_int {
    ffi::SQLITE_OK
}

pub fn init() {
    // SAFETY: called once at CLI startup before either library is used or any
    // worker starts. SQLite copies the table and all callbacks use the same heap.
    unsafe {
        assert_eq!(
            ffi::sqlite3_config(ffi::SQLITE_CONFIG_MEMSTATUS, 0 as c_int),
            ffi::SQLITE_OK
        );
        tree_sitter::set_allocator(
            Some(mi::mi_malloc),
            Some(mi::mi_calloc),
            Some(mi::mi_realloc),
            Some(mi::mi_free),
        );
        if std::env::var_os("RIPGRAPH_GRID_SYSTEM_SQLITE").is_some() {
            return;
        }
        let mut methods = ffi::sqlite3_mem_methods {
            xMalloc: Some(alloc),
            xFree: Some(mi::mi_free),
            xRealloc: Some(realloc),
            xSize: Some(size),
            xRoundup: Some(roundup),
            xInit: Some(ready),
            xShutdown: None,
            pAppData: std::ptr::null_mut(),
        };
        assert_eq!(
            ffi::sqlite3_config(ffi::SQLITE_CONFIG_MALLOC, &mut methods as *mut _),
            ffi::SQLITE_OK
        );
    }
}
