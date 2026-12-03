//! Raw SQLite reads for the hottest queries.
//!
//! sqlx copies every column of every row (`sqlite3_value_dup`) on its connection thread, and
//! the request thread later frees those copies: on score-heavy pages that allocation and the
//! cross-thread frees were ~15% of the CPU. A read here runs on the calling thread against a
//! pooled connection with cached statements and decodes straight from the statement, so a
//! column costs a pointer read and the only allocations are the decoded values. Writes, and
//! reads that aren't hot, stay with sqlx.
//!
//! A query blocks the calling (async) thread while it runs, so only bounded, indexed reads
//! belong here: point lookups and short index range scans, not anything that sorts a table.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_int};
use std::path::Path;
use std::ptr::{NonNull, null_mut};

use anyhow::{Context, Result, bail};
use libsqlite3_sys as ffi;
use parking_lot::Mutex;

pub struct Reader {
    path: CString,
    idle: Mutex<Vec<Conn>>,
}

impl Reader {
    pub fn new(path: &Path) -> Result<Self> {
        let path = CString::new(path.as_os_str().as_encoded_bytes()).context("database path contains a NUL byte")?;
        let reader = Self { path, idle: Mutex::new(Vec::new()) };
        // Fail at startup rather than on the first request.
        let conn = reader.open()?;
        reader.idle.lock().push(conn);
        Ok(reader)
    }

    /// Runs `f` with a connection of its own inside one read transaction: every query `f`
    /// makes sees the same snapshot, and the WAL read lock (a mutex and shared-memory locks) is
    /// taken once instead of per query.
    pub fn with<T>(&self, f: impl FnOnce(&mut Conn) -> Result<T>) -> Result<T> {
        let mut conn = self.take()?;
        let result = conn.query("BEGIN", &[], |_| Ok(())).and_then(|_| f(&mut conn));
        // Also after an error, so the connection goes back without an open snapshot; one that
        // can't end its transaction is closed instead.
        let end = conn.query("COMMIT", &[], |_| Ok(()));
        if end.is_ok() {
            self.idle.lock().push(conn);
        }
        let value = result?;
        end?;
        Ok(value)
    }

    /// One query on a pooled connection; see [`Conn::query`]. A lone statement is its own
    /// transaction, so this skips [`Self::with`]'s.
    pub fn query<T>(&self, sql: &'static str, args: &[Arg<'_>], f: impl FnMut(&Row<'_>) -> Result<T>) -> Result<Vec<T>> {
        let mut conn = self.take()?;
        let result = conn.query(sql, args, f);
        self.idle.lock().push(conn);
        result
    }

    fn take(&self) -> Result<Conn> {
        let conn = self.idle.lock().pop();
        match conn {
            Some(conn) => Ok(conn),
            None => self.open(),
        }
    }

    fn open(&self) -> Result<Conn> {
        let mut db = null_mut();
        // NOMUTEX: a connection is only ever used by the thread that took it from the pool.
        let flags = ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_NOMUTEX | ffi::SQLITE_OPEN_EXRESCODE;
        // SAFETY: `path` is NUL-terminated; `db` receives a handle (closed on every path below).
        let rc = unsafe { ffi::sqlite3_open_v2(self.path.as_ptr(), &mut db, flags, std::ptr::null()) };
        let Some(db) = NonNull::new(db) else { bail!("sqlite3_open_v2: out of memory") };
        let conn = Conn { db, stmts: HashMap::new() };
        if rc != ffi::SQLITE_OK {
            bail!("opening {}: {}", self.path.to_string_lossy(), conn.error());
        }
        // Read-write open with query_only rather than a read-only open: a read-only connection
        // can't create the WAL index files if every other connection has closed them.
        // SAFETY: valid handle and NUL-terminated SQL.
        unsafe { ffi::sqlite3_busy_timeout(db.as_ptr(), 10_000) };
        conn.exec(c"PRAGMA query_only = 1; PRAGMA mmap_size = 268435456;")?;
        Ok(conn)
    }
}

pub struct Conn {
    db: NonNull<ffi::sqlite3>,
    /// Prepared statements by the address of their `&'static` SQL.
    stmts: HashMap<usize, NonNull<ffi::sqlite3_stmt>>,
}

// SAFETY: the handle and its statements are used by one thread at a time (the pool hands a
// connection to one caller), which SQLite's multi-thread mode allows.
unsafe impl Send for Conn {}

impl Drop for Conn {
    fn drop(&mut self) {
        // SAFETY: each statement belongs to this connection and is finalized once, before it.
        unsafe {
            for stmt in self.stmts.values() {
                ffi::sqlite3_finalize(stmt.as_ptr());
            }
            ffi::sqlite3_close(self.db.as_ptr());
        }
    }
}

#[derive(Clone, Copy)]
pub enum Arg<'a> {
    Int(i64),
    Text(&'a str),
    Null,
}

impl From<i64> for Arg<'_> {
    fn from(v: i64) -> Self {
        Arg::Int(v)
    }
}

impl<'a> From<&'a str> for Arg<'a> {
    fn from(v: &'a str) -> Self {
        Arg::Text(v)
    }
}

impl<'a, T: Into<Arg<'a>>> From<Option<T>> for Arg<'a> {
    fn from(v: Option<T>) -> Self {
        v.map_or(Arg::Null, Into::into)
    }
}

impl Conn {
    /// Runs `sql` with `args` bound to `?1`, `?2`, … and returns `f` of every row.
    pub fn query<T>(&mut self, sql: &'static str, args: &[Arg<'_>], mut f: impl FnMut(&Row<'_>) -> Result<T>) -> Result<Vec<T>> {
        let stmt = self.prepare(sql)?;
        let mut out = Vec::new();
        let result = (|| {
            for (i, arg) in args.iter().enumerate() {
                let i = i as c_int + 1;
                // SAFETY: `stmt` is live; SQLITE_STATIC text stays borrowed until the reset and
                // clear below, before `args` can go away.
                let rc = unsafe {
                    match *arg {
                        Arg::Int(v) => ffi::sqlite3_bind_int64(stmt.as_ptr(), i, v),
                        Arg::Text(v) => ffi::sqlite3_bind_text64(
                            stmt.as_ptr(),
                            i,
                            v.as_ptr().cast(),
                            v.len() as u64,
                            ffi::SQLITE_STATIC(),
                            ffi::SQLITE_UTF8 as u8,
                        ),
                        Arg::Null => ffi::sqlite3_bind_null(stmt.as_ptr(), i),
                    }
                };
                if rc != ffi::SQLITE_OK {
                    bail!("binding parameter {i} of {sql:?}: {}", self.error());
                }
            }
            loop {
                // SAFETY: `stmt` is live and fully bound.
                match unsafe { ffi::sqlite3_step(stmt.as_ptr()) } {
                    ffi::SQLITE_ROW => out.push(f(&Row { stmt, _conn: std::marker::PhantomData })?),
                    ffi::SQLITE_DONE => return Ok(()),
                    _ => bail!("{sql:?}: {}", self.error()),
                }
            }
        })();
        // SAFETY: `stmt` is live. Resetting ends the read transaction; clearing drops the
        // borrowed text.
        unsafe {
            ffi::sqlite3_reset(stmt.as_ptr());
            ffi::sqlite3_clear_bindings(stmt.as_ptr());
        }
        result.map(|()| out)
    }

    fn prepare(&mut self, sql: &'static str) -> Result<NonNull<ffi::sqlite3_stmt>> {
        let key = sql.as_ptr() as usize;
        if let Some(&stmt) = self.stmts.get(&key) {
            return Ok(stmt);
        }
        let mut stmt = null_mut();
        // SAFETY: valid handle; `sql` is passed with its length, so needs no NUL.
        let rc = unsafe {
            ffi::sqlite3_prepare_v3(
                self.db.as_ptr(),
                sql.as_ptr().cast(),
                sql.len() as c_int,
                ffi::SQLITE_PREPARE_PERSISTENT,
                &mut stmt,
                null_mut(),
            )
        };
        match NonNull::new(stmt) {
            Some(stmt) if rc == ffi::SQLITE_OK => {
                self.stmts.insert(key, stmt);
                Ok(stmt)
            }
            _ => bail!("preparing {sql:?}: {}", self.error()),
        }
    }

    fn exec(&self, sql: &CStr) -> Result<()> {
        // SAFETY: valid handle and NUL-terminated SQL; no callback.
        let rc = unsafe { ffi::sqlite3_exec(self.db.as_ptr(), sql.as_ptr(), None, null_mut(), null_mut()) };
        if rc != ffi::SQLITE_OK {
            bail!("{sql:?}: {}", self.error());
        }
        Ok(())
    }

    fn error(&self) -> String {
        // SAFETY: valid handle; SQLite returns a NUL-terminated message it owns.
        unsafe { CStr::from_ptr(ffi::sqlite3_errmsg(self.db.as_ptr())) }.to_string_lossy().into_owned()
    }
}

/// The current row of a running query. Values are read in place; text borrows the statement.
pub struct Row<'s> {
    stmt: NonNull<ffi::sqlite3_stmt>,
    _conn: std::marker::PhantomData<&'s mut Conn>,
}

impl Row<'_> {
    pub fn int(&self, i: c_int) -> i64 {
        // SAFETY: the statement is on a row; an out-of-range column reads as NULL (0).
        unsafe { ffi::sqlite3_column_int64(self.stmt.as_ptr(), i) }
    }

    pub fn real(&self, i: c_int) -> f64 {
        // SAFETY: as in `int`.
        unsafe { ffi::sqlite3_column_double(self.stmt.as_ptr(), i) }
    }

    pub fn is_null(&self, i: c_int) -> bool {
        // SAFETY: as in `int`.
        unsafe { ffi::sqlite3_column_type(self.stmt.as_ptr(), i) == ffi::SQLITE_NULL }
    }

    pub fn opt_int(&self, i: c_int) -> Option<i64> {
        (!self.is_null(i)).then(|| self.int(i))
    }

    /// Text (NULL reads as empty), valid until the next row.
    pub fn text(&self, i: c_int) -> Result<&str> {
        // SAFETY: `column_text` before `column_bytes`, as SQLite requires for the length to
        // describe the returned pointer; both stay valid until the statement moves on, which
        // the borrow of `self` prevents.
        let bytes = unsafe {
            let ptr = ffi::sqlite3_column_text(self.stmt.as_ptr(), i);
            if ptr.is_null() {
                return Ok("");
            }
            std::slice::from_raw_parts(ptr, ffi::sqlite3_column_bytes(self.stmt.as_ptr(), i) as usize)
        };
        std::str::from_utf8(bytes).with_context(|| format!("column {i} is not UTF-8"))
    }

    pub fn opt_text(&self, i: c_int) -> Result<Option<&str>> {
        if self.is_null(i) { Ok(None) } else { self.text(i).map(Some) }
    }
}
