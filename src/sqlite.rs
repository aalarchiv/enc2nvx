// SPDX-License-Identifier: AGPL-3.0-or-later
//! The few calls of SQLite that reading an MBTiles file needs.  The library is there anyway: PROJ
//! needs it, too.
#![allow(unsafe_code)]

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::ptr;

// links the SQLite that is compiled in
#[cfg(feature = "bundled")]
extern crate libsqlite3_sys as _;

#[cfg_attr(not(feature = "bundled"), link(name = "sqlite3"))]
extern "C" {
    fn sqlite3_open_v2(
        name: *const c_char,
        db: *mut *mut c_void,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
    fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        sql: *const c_char,
        len: c_int,
        stmt: *mut *mut c_void,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut c_void, at: c_int, v: i64) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
    fn sqlite3_column_count(stmt: *mut c_void) -> c_int;
    fn sqlite3_column_type(stmt: *mut c_void, col: c_int) -> c_int;
    fn sqlite3_column_blob(stmt: *mut c_void, col: c_int) -> *const c_void;
    fn sqlite3_column_bytes(stmt: *mut c_void, col: c_int) -> c_int;
}

const OK: c_int = 0;
const ROW: c_int = 100;
const DONE: c_int = 101;
const NULL: c_int = 5;
const OPEN_READONLY: c_int = 1;
const OPEN_FULLMUTEX: c_int = 0x10000;

/// An open database file, for reading only.
pub(crate) struct Db(*mut c_void);

// SAFETY: the connection is opened with OPEN_FULLMUTEX: SQLite itself lets one thread at a time
// work on it.  (The text of an error may be that of another thread, never a wild pointer: all
// callers hold a lock around their calls.)
unsafe impl Send for Db {}

/// A row: every column as bytes (numbers as their decimal text), None for NULL.
pub(crate) type Row = Vec<Option<Vec<u8>>>;

impl Db {
    pub(crate) fn open(path: &Path) -> Result<Db, String> {
        let name = path.to_str().ok_or("its name is no Unicode text")?;
        let name = CString::new(name).map_err(|e| e.to_string())?;
        let mut db = Db(ptr::null_mut());
        // SAFETY: `name` lives through the call, `db.0` takes the handle, which SQLite sets even
        // after an error (it is closed by Drop then).
        let rc = unsafe {
            sqlite3_open_v2(
                name.as_ptr(),
                &mut db.0,
                OPEN_READONLY | OPEN_FULLMUTEX,
                ptr::null(),
            )
        };
        if rc == OK {
            Ok(db)
        } else {
            Err(db.error())
        }
    }

    fn error(&self) -> String {
        if self.0.is_null() {
            return "out of memory".into();
        }
        // SAFETY: the handle is live; the text is copied before the next call on it.
        unsafe { CStr::from_ptr(sqlite3_errmsg(self.0)) }
            .to_string_lossy()
            .into_owned()
    }

    /// The first `most` rows of a query with whole numbers for its parameters.
    pub(crate) fn rows(
        &mut self,
        sql: &str,
        args: &[i64],
        most: usize,
    ) -> Result<Vec<Row>, String> {
        let text = CString::new(sql).map_err(|e| e.to_string())?;
        let mut stmt = ptr::null_mut();
        // SAFETY: the handle is live, `text` ends with a NUL and lives through the call.
        let rc =
            unsafe { sqlite3_prepare_v2(self.0, text.as_ptr(), -1, &mut stmt, ptr::null_mut()) };
        if rc != OK {
            return Err(self.error());
        }
        let mut out = Vec::new();
        let mut rc = OK;
        for (k, v) in (1..).zip(args) {
            // SAFETY: `stmt` is a live statement; SQLite checks the number of the parameter.
            rc = rc.max(unsafe { sqlite3_bind_int64(stmt, k, *v) });
        }
        while rc == OK && out.len() < most {
            // SAFETY: `stmt` is live; the columns are read only after ROW, and their bytes are
            // copied before the next step.  A blob pointer is null for 0 bytes.
            unsafe {
                match sqlite3_step(stmt) {
                    ROW => out.push(
                        (0..sqlite3_column_count(stmt))
                            .map(|c| {
                                if sqlite3_column_type(stmt, c) == NULL {
                                    return None;
                                }
                                let p = sqlite3_column_blob(stmt, c).cast::<u8>();
                                let n = sqlite3_column_bytes(stmt, c);
                                Some(if p.is_null() || n <= 0 {
                                    Vec::new()
                                } else {
                                    std::slice::from_raw_parts(p, n as usize).to_vec()
                                })
                            })
                            .collect(),
                    ),
                    DONE => break,
                    e => rc = e,
                }
            }
        }
        let result = if rc == OK { Ok(out) } else { Err(self.error()) };
        // SAFETY: `stmt` came from prepare and is not used afterwards.
        unsafe { sqlite3_finalize(stmt) };
        result
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        // SAFETY: every statement is finalised in `rows`; closing a null handle does nothing.
        unsafe { sqlite3_close(self.0) };
    }
}
