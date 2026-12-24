//! Reads SQLite's "-wal" file, where the newest changes to a database wait, without SQLite.
//!
//! Opening a database with SQLite is not harmless: closing it again moves the changes from the "-wal" file into
//! the database and deletes that file. Before NightInk knows whose file it is, it must not do that. SQLite
//! never locks the "-wal" file itself, so reading it here disturbs nobody.
//! The format is described in https://www.sqlite.org/fileformat2.html#the_write_ahead_log.

use std::fs::{File, Metadata};
use std::io::{BufReader, Error, ErrorKind, Read, Result};
use std::path::Path;

pub type Header = [u8; 100];

/// The database header according to this "-wal" file. None if there is no such file, or if it holds no complete
/// change to the header, so that the one in the database itself counts. An error if SQLite would not open it.
pub fn header(wal: &Path) -> Result<Option<Header>> {
    let Some(f) = open(wal)? else { return Ok(None) };
    let mut f = BufReader::new(f);
    let mut head = [0; 32];
    if !fill(&mut f, &mut head)? {
        return Ok(None);
    }
    let big_endian = match word(&head, 0) {
        0x377f_0682 => false,
        0x377f_0683 => true,
        _ => return Ok(None),
    };
    let page_size = word(&head, 8) as usize;
    let mut sum = checksum(big_endian, (0, 0), &head[..24]);
    if !page_size.is_power_of_two() || !(512..=65536).contains(&page_size) || sum != (word(&head, 24), word(&head, 28)) {
        return Ok(None);
    }
    if word(&head, 4) != 3_007_000 {
        return Err(Error::new(ErrorKind::InvalidData, "it is in a format that this version cannot read"));
    }
    // Each frame is 24 bytes about a page and then the page. A change counts from the frame that commits it, and
    // the first frame that does not fit the ones before it is where the file really ends.
    let mut frame = vec![0; 24 + page_size];
    let (mut committed, mut pending) = (None, None);
    while fill(&mut f, &mut frame)? {
        sum = checksum(big_endian, sum, &frame[..8]);
        sum = checksum(big_endian, sum, &frame[24..]);
        if frame[8..16] != head[16..24] || word(&frame, 0) == 0 || sum != (word(&frame, 16), word(&frame, 20)) {
            break;
        }
        if word(&frame, 0) == 1 {
            pending = Some(frame[24..124].try_into().unwrap());
        }
        if word(&frame, 4) != 0 {
            committed = pending;
        }
    }
    Ok(committed)
}

/// How every SQLite database begins.
pub(crate) const MAGIC: &[u8] = b"SQLite format 3\0";

/// A look at a file without opening it: None if it is not there, and an error if it is not a plain file with one name.
/// Under a second name, a symbolic or a hard link, it can be part of a library that is in use. On Unix, closing it
/// after reading would drop all locks that this program has on it. (On Windows that is not so, and the standard library
/// cannot count the names.)
pub(crate) fn plain(file: &Path) -> Result<Option<Metadata>> {
    let m = match std::fs::symlink_metadata(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        m => m?,
    };
    if !m.is_file() {
        return Err(Error::new(ErrorKind::InvalidData, "it is a link, a folder or something else that is not a plain file"));
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&m) > 1 {
        return Err(Error::new(ErrorKind::InvalidData, "it has more than one name (hard links)"));
    }
    Ok(Some(m))
}

/// None if it is not there, also if another program has just removed it.
pub(crate) fn open(file: &Path) -> Result<Option<File>> {
    if plain(file)?.is_none() {
        return Ok(None);
    }
    match File::open(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        f => f.map(Some),
    }
}

/// Whether there is a whole database under the name of a "-wal" or "-journal" file. For no other file, because this
/// does not use SQLite: with such a name `Store::open` refuses a library, so no Store has it open.
pub fn is_database(file: &Path) -> Result<bool> {
    let mut start = vec![];
    if let Some(f) = open(file)? {
        f.take(MAGIC.len() as u64).read_to_end(&mut start)?;
    }
    Ok(start == MAGIC)
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

/// False at the end of the file, also if only a part is left.
fn fill(f: &mut impl Read, b: &mut [u8]) -> Result<bool> {
    match f.read_exact(b) {
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => Ok(false),
        r => r.map(|_| true),
    }
}

fn checksum(big_endian: bool, (mut a, mut b): (u32, u32), data: &[u8]) -> (u32, u32) {
    let read = |w: &[u8]| {
        let w = w.try_into().unwrap();
        if big_endian { u32::from_be_bytes(w) } else { u32::from_le_bytes(w) }
    };
    for w in data.chunks_exact(8) {
        a = a.wrapping_add(read(&w[..4])).wrapping_add(b);
        b = b.wrapping_add(read(&w[4..])).wrapping_add(a);
    }
    (a, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::Db;

    /// Makes all checksums right again.
    fn seal(wal: &mut [u8]) {
        let big_endian = word(wal, 0) & 1 == 1;
        let mut sum = checksum(big_endian, (0, 0), &wal[..24]);
        let put = |b: &mut [u8], s: (u32, u32)| b.copy_from_slice(&[s.0.to_be_bytes(), s.1.to_be_bytes()].concat());
        put(&mut wal[24..32], sum);
        for frame in wal[32..].chunks_exact_mut(24 + 4096) {
            sum = checksum(big_endian, checksum(big_endian, sum, &frame[..8]), &frame[24..]);
            put(&mut frame[16..24], sum);
        }
    }

    /// Each of these is one SQLite must agree about, so it is asked too.
    #[test]
    fn unknown_versions_and_page_zero_are_treated_as_sqlite_does() {
        let all = std::path::absolute(std::env::temp_dir()).unwrap();
        std::fs::create_dir_all(&all).unwrap();
        let dir = all.join(format!("nightink-unit-{}-{:?}-wal", std::process::id(), std::time::SystemTime::now()).replace([' ', '{', '}', ':'], ""));
        std::fs::create_dir(&dir).unwrap();
        struct Gone(std::path::PathBuf);
        impl Drop for Gone {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Gone(dir);
        let (main, wal) = (dir.0.join("a"), dir.0.join("a-wal"));
        let db = Db::open(&main).unwrap();
        db.exec("PRAGMA journal_mode=WAL; PRAGMA user_version=1; PRAGMA user_version=2; PRAGMA user_version=3").unwrap();
        let good = std::fs::read(&wal).unwrap();
        let second = 32 + 24 + 4096;
        assert_eq!(good.len(), 32 + 3 * (24 + 4096));
        let change = |at: usize, b: &[u8]| {
            let mut w = good.clone();
            w[at..at + b.len()].copy_from_slice(b);
            seal(&mut w);
            w
        };
        let cases = [
            (good.clone(), Some(3)),
            (change(4, &3_007_001u32.to_be_bytes()), None),
            // Page 0 does not exist, so the file ends there.
            (change(second, &[0; 4]), Some(1)),
        ];
        for (k, (bytes, version)) in cases.into_iter().enumerate() {
            let copy = dir.0.join(format!("copy{k}"));
            let copy_wal = dir.0.join(format!("copy{k}-wal"));
            std::fs::copy(&main, &copy).unwrap();
            std::fs::write(&copy_wal, bytes).unwrap();
            assert_eq!(header(&copy_wal).ok().map(|h| word(&h.unwrap(), 60)), version, "case {k}");
            let theirs = Db::open(&copy).unwrap().int("PRAGMA user_version", &[]);
            assert_eq!(theirs.ok().flatten(), version.map(i64::from), "case {k}, SQLite");
        }
    }
}
