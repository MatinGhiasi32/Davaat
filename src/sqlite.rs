//! A thin safe wrapper over SQLite: the one that ships with Windows (winsqlite3.dll), or the system's
//! sqlite3 library elsewhere, which must be built thread-safe (SQLITE_THREADSAFE=1 or 2).

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Component, Path};

#[repr(C)]
struct RawDb(c_void);
#[repr(C)]
struct RawStmt(c_void);

// The same functions for both libraries; only the library and the calling convention differ.
macro_rules! sqlite_functions {
($link:meta, $abi:literal) => {
#[$link]
extern $abi {
    fn sqlite3_open_v2(name: *const c_char, db: *mut *mut RawDb, flags: c_int, vfs: *const c_char) -> c_int;
    fn sqlite3_close_v2(db: *mut RawDb) -> c_int;
    fn sqlite3_errmsg(db: *mut RawDb) -> *const c_char;
    fn sqlite3_extended_result_codes(db: *mut RawDb, on: c_int) -> c_int;
    fn sqlite3_busy_timeout(db: *mut RawDb, ms: c_int) -> c_int;
    fn sqlite3_exec(db: *mut RawDb, sql: *const c_char, cb: *const c_void, arg: *mut c_void, err: *mut *mut c_char) -> c_int;
    fn sqlite3_prepare_v2(db: *mut RawDb, sql: *const c_char, n: c_int, st: *mut *mut RawStmt, tail: *mut *const c_char) -> c_int;
    fn sqlite3_finalize(st: *mut RawStmt) -> c_int;
    fn sqlite3_reset(st: *mut RawStmt) -> c_int;
    fn sqlite3_clear_bindings(st: *mut RawStmt) -> c_int;
    fn sqlite3_bind_parameter_count(st: *mut RawStmt) -> c_int;
    fn sqlite3_step(st: *mut RawStmt) -> c_int;
    fn sqlite3_bind_int64(st: *mut RawStmt, i: c_int, v: i64) -> c_int;
    fn sqlite3_bind_double(st: *mut RawStmt, i: c_int, v: f64) -> c_int;
    fn sqlite3_bind_null(st: *mut RawStmt, i: c_int) -> c_int;
    fn sqlite3_bind_blob64(st: *mut RawStmt, i: c_int, p: *const c_void, n: u64, free: isize) -> c_int;
    fn sqlite3_bind_text(st: *mut RawStmt, i: c_int, p: *const c_char, n: c_int, free: isize) -> c_int;
    fn sqlite3_column_type(st: *mut RawStmt, i: c_int) -> c_int;
    fn sqlite3_column_int64(st: *mut RawStmt, i: c_int) -> i64;
    fn sqlite3_column_double(st: *mut RawStmt, i: c_int) -> f64;
    fn sqlite3_column_blob(st: *mut RawStmt, i: c_int) -> *const c_void;
    fn sqlite3_column_text(st: *mut RawStmt, i: c_int) -> *const c_char;
    fn sqlite3_column_bytes(st: *mut RawStmt, i: c_int) -> c_int;
}
};
}
#[cfg(windows)]
sqlite_functions!(link(name = "winsqlite3", kind = "raw-dylib"), "system");
#[cfg(not(windows))]
sqlite_functions!(link(name = "sqlite3"), "C");
#[cfg(not(windows))]
extern "C" {
    fn sqlite3_threadsafe() -> c_int;
}

// Unlike the other SQLite functions, sqlite3_db_config is variadic (C calling convention).
type Configure = unsafe extern "C" fn(*mut RawDb, c_int, ...) -> c_int;

#[cfg(not(windows))]
fn configure() -> Option<Configure> {
    extern "C" {
        fn sqlite3_db_config(db: *mut RawDb, op: c_int, ...) -> c_int;
    }
    Some(sqlite3_db_config)
}

// A missing optional export must not stop NightInk from starting. winsqlite3 is already
// imported by this program, so it stays loaded. Do not search for or load any DLL.
#[cfg(windows)]
fn configure() -> Option<Configure> {
    #[link(name = "kernel32", kind = "raw-dylib")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *const c_void;
    }
    let name: Vec<_> = "winsqlite3.dll\0".encode_utf16().collect();
    // SAFETY: both names are terminated; the function type is SQLite's public C API.
    unsafe {
        let module = GetModuleHandleW(name.as_ptr());
        if module.is_null() { return None; }
        let address = GetProcAddress(module, c"sqlite3_db_config".as_ptr());
        if address.is_null() { return None; }
        Some(std::mem::transmute::<*const c_void, Configure>(address))
    }
}

// On Unix a separate File::open/close could release another SQLite handle's process-wide
// locks. Read via SQLite's own handle instead. Only the public prefixes are needed here.
#[cfg(unix)]
pub(crate) fn starts_with(path: &Path, page: &[u8]) -> Result<bool> {
    #[repr(C)]
    struct File { methods: *const Methods }
    #[repr(C)]
    struct Methods {
        version: c_int,
        close: unsafe extern "C" fn(*mut File) -> c_int,
        read: unsafe extern "C" fn(*mut File, *mut c_void, c_int, i64) -> c_int,
    }
    extern "C" {
        fn sqlite3_file_control(db: *mut RawDb, name: *const c_char, op: c_int, arg: *mut c_void) -> c_int;
    }
    let Ok(len) = c_int::try_from(page.len()) else { return Ok(false) };
    let db = Db::open_unchanged(path)?;
    let mut file: *mut File = std::ptr::null_mut();
    let mut bytes = vec![0u8; page.len()];
    // SAFETY: SQLITE_FCNTL_FILE_POINTER (7) gives the live sqlite3_file of main. While db
    // is alive and exclusively ours, xRead can fill the page-sized buffer at offset zero.
    unsafe {
        let rc = sqlite3_file_control(db.0, c"main".as_ptr(), 7, (&raw mut file).cast());
        if rc != 0 || file.is_null() || (*file).methods.is_null() { return Ok(false); }
        let read = (*(*file).methods).read;
        Ok(read(file, bytes.as_mut_ptr().cast(), len, 0) == 0 && bytes == page)
    }
}

#[cfg(not(unix))]
pub(crate) fn starts_with(path: &Path, page: &[u8]) -> Result<bool> {
    use std::io::Read;
    let mut bytes = vec![0; page.len()];
    Ok(std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut bytes)).is_ok() && bytes == page)
}

const ROW: c_int = 100;
const DONE: c_int = 101;
const TRANSIENT: isize = -1;

#[derive(Debug, Clone)]
pub struct Error {
    /// SQLite's extended code, which has the plain one in its lowest byte. Negative if it is not from SQLite.
    pub code: i32,
    pub message: String,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

pub enum Arg<'a> {
    Null,
    Int(i64),
    Real(f64),
    Text(&'a str),
    Blob(&'a [u8]),
}
impl From<i64> for Arg<'_> {
    fn from(v: i64) -> Self {
        Arg::Int(v)
    }
}
impl From<f64> for Arg<'_> {
    fn from(v: f64) -> Self {
        Arg::Real(v)
    }
}
impl From<Option<i64>> for Arg<'_> {
    fn from(v: Option<i64>) -> Self {
        v.map_or(Arg::Null, Arg::Int)
    }
}
impl<'a> From<&'a str> for Arg<'a> {
    fn from(v: &'a str) -> Self {
        Arg::Text(v)
    }
}
impl<'a> From<&'a [u8]> for Arg<'a> {
    fn from(v: &'a [u8]) -> Self {
        Arg::Blob(v)
    }
}

pub struct Db(*mut RawDb);
// SAFETY: a connection may move to another thread, but only one thread uses it at a time: Db is not Sync.
// Even that needs an SQLite built thread-safe. `open` is the only way to make a Db and checks it, except on
// Windows, where winsqlite3 is part of the system and is taken to be thread-safe.
unsafe impl Send for Db {}

/// `built` is what sqlite3_threadsafe() returns. 0 means SQLite was built without any locking, so two
/// connections on two threads could corrupt its shared state.
#[cfg(not(windows))]
fn need_thread_safe(built: c_int) -> Result<()> {
    if built == 0 {
        return Err(Error { code: -1, message: "this system's SQLite was built without thread safety".into() });
    }
    Ok(())
}

fn refuse(path: &Path, why: &str) -> Error {
    Error { code: -1, message: format!("cannot use the path {path:?}: {why}") }
}

/// `path` spelled so that SQLite takes it for a file with exactly that name, or an error. Never a changed name.
/// Looks only at the spelling; [`file_name`] also looks at the disk.
///
/// SQLite reads some names as something other than a file: "" is a temporary database, ":memory:" is one in
/// memory, and "file:..." can be a URI (some builds, Ubuntu's for one, do that without being asked). An empty
/// path is refused. The others only matter at the start of a name, so a relative path gets "./" in front,
/// which means the same file and is never special.
pub(crate) fn exact_name(path: &Path) -> Result<CString> {
    if path.as_os_str().is_empty() {
        return Err(refuse(path, "it is empty"));
    }
    // SQLite drops a separator or a "." at the end and would open "notes.db" for "notes.db/". `Path` hides
    // them too, so this looks at the path as it was written.
    let last = path.as_os_str().as_encoded_bytes().rsplit(|b| std::path::is_separator(*b as char)).next();
    if matches!(last, Some(b"" | b"." | b"..")) || path.file_name().is_none() {
        return Err(refuse(path, "it does not end in a file name"));
    }
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str());
    // Elsewhere SQLite wants UTF-8, which cannot express every name.
    #[cfg(not(unix))]
    let bytes = path.to_str().ok_or_else(|| refuse(path, "it is not valid Unicode"))?.as_bytes();
    let mut name = vec![];
    if !matches!(path.components().next(), Some(Component::Prefix(_) | Component::RootDir)) {
        name.extend(b"./");
    }
    name.extend(bytes);
    CString::new(name).map_err(|_| refuse(path, "it contains a zero byte"))
}

/// The name to give SQLite for the file `path`, which need not exist yet, in a folder that does. A link must
/// lead to a file that exists.
///
/// SQLite removes "x/.." from a path as text, also when there is no folder x, and then opens some other file.
/// It does the same with where a link leads. So both are first looked up in the file system, where such a path
/// leads nowhere.
pub(crate) fn file_name(path: &Path) -> Result<CString> {
    let name = exact_name(path)?;
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    match std::fs::metadata(folder) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return Err(refuse(path, "it is not inside a folder")),
        Err(e) => return Err(refuse(path, &format!("its folder cannot be used: {e}"))),
    }
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(name),
        Ok(m) if m.is_symlink() => match std::fs::metadata(path) {
            Ok(m) if m.is_file() => Ok(name),
            Ok(_) => Err(refuse(path, "it is a link to something that is not a file")),
            Err(e) => Err(refuse(path, &format!("it is a link that leads nowhere: {e}"))),
        },
        Ok(_) => Err(refuse(path, "it is not a file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(name),
        Err(e) => Err(refuse(path, &format!("it cannot be looked up: {e}"))),
    }
}

/// SQLite only says "unable to open database file" when a path is longer than it can handle (about 500 bytes on
/// Linux), so this says it.
fn too_long(e: Error, path: &Path) -> Error {
    let n = std::path::absolute(path).map_or(0, |p| p.as_os_str().len());
    if e.code & 0xff != 14 || n < 500 {
        return e;
    }
    refuse(path, &format!("it is {n} bytes long, which is too long for SQLite ({e})"))
}

impl Db {
    /// Private, filesystem-free connection for scalar SQLite functions.
    pub(crate) fn open_memory() -> Result<Db> {
        // READWRITE | CREATE. Do not send this special name through file_name.
        Db::open_with(Path::new(":memory:"), c":memory:", 0x2 | 0x4)
    }

    /// Opens the database in the file `path`, making it if needed. It is always a file, whatever its name.
    pub fn open(path: &Path) -> Result<Db> {
        // READWRITE | CREATE
        Db::open_with(path, &file_name(path)?, 0x2 | 0x4)
    }

    /// Like `open`, but fails if there is no such file.
    pub fn open_existing(path: &Path) -> Result<Db> {
        Db::open_with(path, &file_name(path)?, 0x2)
    }

    /// READONLY with normal SQLite locking: includes committed WAL data during editing.
    pub(crate) fn open_reader(path: &Path) -> Result<Db> {
        Db::open_with(path, &file_name(path)?, 0x1)
    }

    /// On Unix closing a separate file descriptor could release the editor's
    /// SQLite locks. Read the main header through this reader's own VFS handle.
    #[cfg(unix)]
    pub(crate) fn main_header(&self, _path: &Path) -> Option<[u8; 100]> {
        #[repr(C)]
        struct File { methods: *const Methods }
        #[repr(C)]
        struct Methods {
            version: c_int,
            close: unsafe extern "C" fn(*mut File) -> c_int,
            read: unsafe extern "C" fn(*mut File, *mut c_void, c_int, i64) -> c_int,
        }
        extern "C" {
            fn sqlite3_file_control(db: *mut RawDb, name: *const c_char, op: c_int, arg: *mut c_void) -> c_int;
        }
        let mut file: *mut File = std::ptr::null_mut();
        let mut header = [0; 100];
        // SAFETY: SQLITE_FCNTL_FILE_POINTER (7) returns the live sqlite3_file.
        // Only the public prefixes are used. The connection is ours throughout
        // xRead and the buffer covers exactly the requested bytes at offset 0.
        unsafe {
            let rc = sqlite3_file_control(self.0, c"main".as_ptr(), 7, (&raw mut file).cast());
            if rc != 0 || file.is_null() || (*file).methods.is_null() { return None; }
            let read = (*(*file).methods).read;
            (read(file, header.as_mut_ptr().cast(), header.len() as c_int, 0) == 0).then_some(header)
        }
    }

    #[cfg(not(unix))]
    pub(crate) fn main_header(&self, path: &Path) -> Option<[u8; 100]> {
        use std::io::Read;
        let mut header = [0; 100];
        std::fs::File::open(path).ok()?.read_exact(&mut header).ok()?;
        Some(header)
    }

    fn no_checkpoint_on_close(&self, disable: bool) -> Result<()> {
        let unsupported = || Error { code: -7, message: "SQLite cannot configure checkpointing on close".into() };
        let config = configure().ok_or_else(unsupported)?;
        let mut enabled: c_int = -1;
        // SAFETY: SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE takes an int followed by an int*.
        let rc = unsafe { config(self.0, 1006, disable as c_int, &raw mut enabled) };
        if rc != 0 || enabled != disable as c_int { return Err(unsupported()); }
        Ok(())
    }

    /// A crash inspection may rebuild the disposable SHM index, but must never checkpoint
    /// on last close, even if a later read or integrity check fails. Configure before any SQL.
    pub(crate) fn checkpoint_reader(path: &Path) -> Result<Db> {
        let db = Self::open_reader(path)?;
        db.no_checkpoint_on_close(true)?;
        db.exec("PRAGMA query_only=ON; BEGIN")?;
        Ok(db)
    }

    /// Only after keeping both inputs. Before any new transaction changes page one, finish
    /// copying its generation to the main file. A second crash must not strand a short file
    /// with a different committed page one. Never retry a failed checkpoint implicitly on close.
    pub(crate) fn finish_checkpoint(path: &Path, bytes: u64) -> Result<Db> {
        let db = Self::open_existing(path)?;
        db.no_checkpoint_on_close(true)?;
        db.exec("PRAGMA synchronous=FULL; SELECT count(*) FROM sqlite_master")?;
        let mut st = db.prepare("PRAGMA main.wal_checkpoint(FULL)")?;
        if !st.next()? || st.opt_int(0) != Some(0) || st.int(1) <= 0 || st.int(2) != st.int(1) || st.next()?
            || !path.metadata().is_ok_and(|m| m.len() == bytes)
        {
            return Err(Error { code: -7, message: "the checkpoint could not finish; close other readers and retry".into() });
        }
        drop(st);
        db.no_checkpoint_on_close(false)?;
        Ok(db)
    }

    /// Opens a file only to read it. Nothing on disk changes: no lock, no "-wal" or "-shm" file next to it. In
    /// return it does not see changes that are still in a "-wal" file, and nobody else may be writing.
    ///
    /// Never read a database with std::fs instead: on Unix, closing any handle to a file drops all the locks this
    /// program has on it, also those of an open `Db`. SQLite takes care of that for its own handles.
    pub fn open_unchanged(path: &Path) -> Result<Db> {
        use std::fmt::Write;
        let mut uri = String::from("file:");
        for b in file_name(path)?.as_bytes() {
            let _ = if b.is_ascii_alphanumeric() { uri.write_char(*b as char) } else { write!(uri, "%{b:02X}") };
        }
        uri.push_str("?immutable=1");
        // READONLY | URI
        Db::open_with(path, &CString::new(uri).expect("zero bytes were refused"), 0x1 | 0x40)
    }

    fn open_with(path: &Path, name: &CStr, flags: c_int) -> Result<Db> {
        #[cfg(not(windows))]
        need_thread_safe(unsafe { sqlite3_threadsafe() })?;
        let mut p = std::ptr::null_mut();
        // NOMUTEX
        let rc = unsafe { sqlite3_open_v2(name.as_ptr(), &mut p, flags | 0x8000, std::ptr::null()) };
        let db = Db(p);
        if rc != 0 {
            return Err(too_long(db.error(rc), path));
        }
        unsafe {
            sqlite3_extended_result_codes(p, 1);
            sqlite3_busy_timeout(p, 3000);
        }
        Ok(db)
    }

    fn error(&self, code: c_int) -> Error {
        let message = if self.0.is_null() {
            "out of memory".into()
        } else {
            unsafe { CStr::from_ptr(sqlite3_errmsg(self.0)) }.to_string_lossy().into_owned()
        };
        Error { code, message }
    }

    pub fn exec(&self, sql: &str) -> Result<()> {
        let c = CString::new(sql).expect("no NUL in SQL");
        match unsafe { sqlite3_exec(self.0, c.as_ptr(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut()) } {
            0 => Ok(()),
            rc => Err(self.error(rc)),
        }
    }

    pub fn prepare(&self, sql: &str) -> Result<Stmt<'_>> {
        let mut st = std::ptr::null_mut();
        let rc = unsafe { sqlite3_prepare_v2(self.0, sql.as_ptr() as _, sql.len() as c_int, &mut st, std::ptr::null_mut()) };
        if rc != 0 {
            return Err(self.error(rc));
        }
        Ok(Stmt { st, db: self })
    }

    pub fn run(&self, sql: &str, args: &[Arg]) -> Result<()> {
        self.prepare(sql)?.run(args)
    }

    /// Writes a complete, compact copy to a new file. Fails if `path` already has anything in it.
    pub fn copy_to(&self, path: &Path) -> Result<()> {
        let name = file_name(path)?;
        // In a UTF-16 database SQLite would convert the name, and one that is not valid UTF-8 would change.
        // NightInk never makes such a database.
        let encoding = {
            let mut st = self.prepare("PRAGMA encoding")?;
            if st.next()? { st.text(0) } else { String::new() }
        };
        if encoding != "UTF-8" {
            return Err(Error { code: -1, message: format!("only a UTF-8 database can be copied, and this one is {encoding:?}") });
        }
        let mut st = self.prepare("VACUUM INTO ?")?;
        // Bound here and not as Arg::Text, because a file name need not be valid UTF-8.
        let rc = unsafe { sqlite3_bind_text(st.st, 1, name.as_ptr(), -1, TRANSIENT) };
        if rc != 0 {
            return Err(self.error(rc));
        }
        while st.next().map_err(|e| too_long(e, path))? {}
        Ok(())
    }

    /// First column of the first row.
    pub fn int(&self, sql: &str, args: &[Arg]) -> Result<Option<i64>> {
        let mut st = self.prepare(sql)?;
        st.bind(args)?;
        Ok(if st.next()? { st.opt_int(0) } else { None })
    }

    /// Runs `f` in one transaction: all of it is saved, or none of it.
    pub fn transaction<T>(&self, f: impl FnOnce(&Db) -> Result<T>) -> Result<T> {
        self.exec("BEGIN IMMEDIATE")?;
        match f(self).and_then(|v| self.exec("COMMIT").map(|_| v)) {
            Ok(v) => Ok(v),
            Err(e) => {
                let _ = self.exec("ROLLBACK");
                Err(e)
            }
        }
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        unsafe { sqlite3_close_v2(self.0) };
    }
}

pub struct Stmt<'a> {
    st: *mut RawStmt,
    db: &'a Db,
}

impl Stmt<'_> {
    pub fn bind(&mut self, args: &[Arg]) -> Result<()> {
        let wanted = unsafe {
            sqlite3_reset(self.st);
            sqlite3_clear_bindings(self.st);
            sqlite3_bind_parameter_count(self.st)
        };
        assert_eq!(wanted as usize, args.len(), "wrong number of values for a statement");
        for (i, a) in args.iter().enumerate() {
            let i = i as c_int + 1;
            let rc = unsafe {
                match a {
                    Arg::Null => sqlite3_bind_null(self.st, i),
                    Arg::Int(v) => sqlite3_bind_int64(self.st, i, *v),
                    Arg::Real(v) => sqlite3_bind_double(self.st, i, *v),
                    Arg::Text(v) => sqlite3_bind_text(self.st, i, v.as_ptr() as _, v.len() as c_int, TRANSIENT),
                    Arg::Blob(v) => sqlite3_bind_blob64(self.st, i, v.as_ptr() as _, v.len() as u64, TRANSIENT),
                }
            };
            if rc != 0 {
                return Err(self.db.error(rc));
            }
        }
        Ok(())
    }

    /// Moves to the next row; false when there are no more.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<bool> {
        match unsafe { sqlite3_step(self.st) } {
            ROW => Ok(true),
            DONE => Ok(false),
            rc => Err(self.db.error(rc)),
        }
    }

    pub fn run(&mut self, args: &[Arg]) -> Result<()> {
        self.bind(args)?;
        while self.next()? {}
        unsafe { sqlite3_reset(self.st) };
        Ok(())
    }

    pub fn int(&self, i: i32) -> i64 {
        unsafe { sqlite3_column_int64(self.st, i) }
    }
    pub fn opt_int(&self, i: i32) -> Option<i64> {
        (unsafe { sqlite3_column_type(self.st, i) } != 5).then(|| self.int(i))
    }
    pub fn real(&self, i: i32) -> f64 {
        unsafe { sqlite3_column_double(self.st, i) }
    }
    pub fn text(&self, i: i32) -> String {
        unsafe {
            let p = sqlite3_column_text(self.st, i);
            if p.is_null() {
                return String::new();
            }
            let n = sqlite3_column_bytes(self.st, i) as usize;
            String::from_utf8_lossy(std::slice::from_raw_parts(p as *const u8, n)).into_owned()
        }
    }
    /// Borrows the statement exclusively, because reading any column may move the bytes.
    pub fn blob(&mut self, i: i32) -> &[u8] {
        unsafe {
            let p = sqlite3_column_blob(self.st, i);
            if p.is_null() {
                return &[];
            }
            std::slice::from_raw_parts(p as *const u8, sqlite3_column_bytes(self.st, i) as usize)
        }
    }
}

impl Drop for Stmt<'_> {
    fn drop(&mut self) {
        unsafe { sqlite3_finalize(self.st) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_gets_the_exact_name_and_never_a_special_one() {
        let name = |p: &str| exact_name(Path::new(p)).map(|n| n.into_string().unwrap());
        assert_eq!(name("notes.db").unwrap(), "./notes.db");
        assert_eq!(name("../a b/100%.db").unwrap(), "./../a b/100%.db");
        assert_eq!(name(":memory:").unwrap(), "./:memory:");
        assert_eq!(name("file:x?mode=memory").unwrap(), "./file:x?mode=memory");
        assert_eq!(name("/یادداشت/é 📝.db").unwrap(), "/یادداشت/é 📝.db");
        assert!(name("").unwrap_err().message.contains("empty"));
        assert!(name("/a\0b").unwrap_err().message.contains("zero byte"));
        assert!(name("\0").is_err());
        for p in ["/", "a/", "a//", "a/.", "a/./", "a/..", ".", "..", "./"] {
            assert!(name(p).unwrap_err().message.contains("does not end in a file name"), "{p}");
        }
        assert_eq!(name("a/...").unwrap(), "./a/...");
        assert_eq!(name(".notes").unwrap(), "./.notes");
    }

    #[cfg(unix)]
    #[test]
    fn names_that_are_not_text_keep_their_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let raw = b"/caf\xe9/notes-\xff.db";
        assert_eq!(exact_name(Path::new(std::ffi::OsStr::from_bytes(raw))).unwrap().as_bytes(), raw);
    }

    #[cfg(windows)]
    #[test]
    fn drives_are_kept_and_names_that_are_not_text_are_refused() {
        use std::os::windows::ffi::OsStringExt;
        assert_eq!(exact_name(Path::new("C:\\n.db")).unwrap().to_str(), Ok("C:\\n.db"));
        assert_eq!(exact_name(Path::new("C:n.db")).unwrap().to_str(), Ok("C:n.db"));
        let lone_surrogate = std::ffi::OsString::from_wide(&[0x43, 0x3a, 0x5c, 0xd800]);
        assert!(exact_name(Path::new(&lone_surrogate)).unwrap_err().message.contains("not valid Unicode"));
    }

    #[cfg(not(windows))]
    #[test]
    fn an_sqlite_without_thread_safety_is_refused() {
        assert!(need_thread_safe(0).is_err());
        assert!(need_thread_safe(1).is_ok(), "serialized");
        assert!(need_thread_safe(2).is_ok(), "multi-thread");
    }
}
