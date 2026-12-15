//! Configure SQLite before opening the first CLI connection.
use rusqlite::ffi;

pub fn init() {
    // SAFETY: called once at startup, before SQLite or any worker starts.
    unsafe {
        assert_eq!(
            ffi::sqlite3_config(ffi::SQLITE_CONFIG_MEMSTATUS, cfg!(feature = "memprof") as std::ffi::c_int),
            ffi::SQLITE_OK
        );
    }
}
