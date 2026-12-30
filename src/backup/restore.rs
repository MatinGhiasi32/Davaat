//! Read-only browser for published local snapshots. These are blocking calls for
//! the desktop's read worker, never the input, editor or Store writer thread.
//! Nothing here opens a snapshot as an editor or applies schema upgrades.
use super::*;
use crate::library::MAX_ORDERED_SIBLINGS;
use crate::model::{Id, Kind};
use crate::store::{
    copy::source_node,
    copy::{Budget, Sheet, TOO_MUCH},
    read_identity,
};
use std::collections::HashSet;
use std::sync::Arc;

type Read<T> = std::result::Result<T, &'static str>;
const BAD: &str = "The backup is damaged or incomplete.";
const BUSY: &str = "Backup busy. Try again shortly.";
const GONE: &str = "The backup changed. Open it again.";
const FORMAT: &str = "This backup format is not supported.";

#[derive(Clone, Debug)]
pub struct Day {
    path: PathBuf,
    library: PathBuf,
    identity: String,
    stamp: i64,
    pub name: String,
    pub time: String,
    pub short: String,
    pub unavailable: Option<&'static str>,
}

// SQLite already supplies the platform local calendar, including DST. Use the
// snapshot stamp, not the day on which somebody copied the file to this disk.
fn labels(db: &Db, stamp: i64) -> Result<(String, String, String)> {
    let mut st=db.prepare("WITH d(t) AS (SELECT datetime(? / 1000,'unixepoch','localtime'))
        SELECT strftime('%Y',t),strftime('%m',t),strftime('%d',t),strftime('%w',t),strftime('%H:%M',t),
        strftime('%Y','now','localtime'),julianday(date('now','localtime'))-julianday(date(t)) FROM d")?;
    st.bind(&[stamp.into()])?;
    if !st.next()? || !(1..=12).contains(&st.int(1)) {
        return Err(error(BAD.into()));
    }
    let month = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ][st.int(1) as usize - 1];
    let weekday = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ][st.int(3) as usize];
    let year = if st.int(0) == st.int(5) {
        String::new()
    } else {
        format!(" {}", st.int(0))
    };
    let day = st.int(2);
    let name = match st.int(6) {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => format!("{weekday} {day} {month}{year}"),
    };
    Ok((name, st.text(4), format!("{day} {}{year}", &month[..3])))
}

fn open(day: &Day) -> Read<Db> {
    require_standalone(&day.path).map_err(|_| BAD)?;
    let db = Db::open_unchanged(&day.path).map_err(|_| BAD)?;
    let (_, version) = owner(&db).map_err(|_| BAD)?;
    if !(1..=VERSION).contains(&version) {
        return Err(FORMAT);
    }
    if read_identity(&db).map_err(|_| BAD)? != day.identity {
        return Err(GONE);
    }
    // A recovered file can be a private stage rescued before marking OR a
    // separate, closed branch of this library. Neither needs file_name. Require
    // the same identity; keep daily attribution exactly as strict as rotation.
    if !has_stamp(&day.path, RECOVERED) {
        let name = name_of(&day.library).map_err(|_| BAD)?;
        if db
            .int(
                "SELECT 1 FROM identity WHERE origin=?",
                &[name.as_slice().into()],
            )
            .map_err(|_| BAD)?
            .is_none()
        {
            return Err(GONE);
        }
    }
    Ok(db)
}

pub fn dates(library: &Path) -> Read<Vec<Day>> {
    let dir = library.with_file_name("backups");
    if matches!(dir.try_exists(), Ok(false)) {
        return Ok(vec![]);
    }
    // A read may create the shared (empty) backup lock, never a 129th
    // directory entry that would block this desktop at the next launch.
    if !dir.join(LOCK_FILE).try_exists().map_err(|_| BUSY)?
        && fs::read_dir(&dir).map_err(|_| BUSY)?.take(128).count() >= 128
    {
        return Err(BUSY);
    }
    let _lock = lock(&dir).map_err(|_| BUSY)?;
    let live = Db::open_reader(library).map_err(|_| BUSY)?;
    let identity = read_identity(&live).map_err(|_| BUSY)?;
    let mut days = vec![];
    for path in files_in(&dir).map_err(|_| BUSY)? {
        let rescued = has_stamp(&path, RECOVERED);
        if !rescued && !has_stamp(&path, DAILY) {
            continue;
        }
        let stamp = path
            .file_stem()
            .and_then(|n| n.to_str()?.split_once('-')?.1.parse().ok())
            .ok_or(BAD)?;
        let (name, mut time, short) = labels(&live, stamp).map_err(|_| BAD)?;
        if rescued {
            time.push_str(" · Separate copy");
        }
        let mut day = Day {
            path,
            stamp,
            name,
            time,
            short,
            library: library.to_owned(),
            identity: identity.clone(),
            unavailable: None,
        };
        match open(&day) {
            Err(GONE) => continue,
            Err(reason) => day.unavailable = Some(reason),
            Ok(_) => (),
        }
        days.push(day);
    }
    days.sort_by_key(|d| std::cmp::Reverse(d.stamp));
    Ok(days)
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: Id,
    pub name: String,
    pub color: [u8; 3],
    pub level: i64,
    pub note: Option<&'static str>,
    pub count: usize,
}
#[derive(Clone, Debug)]
pub struct Browse {
    day: Day,
    fingerprint: u64,
    modified: SystemTime,
}
impl Day {
    pub fn browse(&self) -> Read<Browse> {
        let _lock = lock(&self.library.with_file_name("backups")).map_err(|_| BUSY)?;
        let db = open(self)?;
        if text(&db, "PRAGMA integrity_check").map_err(|_| BAD)? != "ok" {
            return Err(BAD);
        }
        // Bound each list independently of the size of the library. Full
        // compatibility checks run once at preparation, before any mutation.
        let modified = self
            .path
            .metadata()
            .and_then(|m| m.modified())
            .map_err(|_| BAD)?;
        Ok(Browse {
            day: self.clone(),
            fingerprint: fingerprint(&self.path).map_err(|_| BAD)?,
            modified,
        })
    }
}
impl Browse {
    /// A named level, never the whole tree. `more` is true if there is another window.
    pub fn window(&self, parent: Option<Id>, offset: usize) -> Read<(Vec<Entry>, bool)> {
        let _lock = lock(&self.day.library.with_file_name("backups")).map_err(|_| BUSY)?;
        let db = open(&self.day)?;
        if self.day.path.metadata().and_then(|m| m.modified()).ok() != Some(self.modified) {
            return Err(GONE);
        }
        let live = Db::open_reader(&self.day.library).map_err(|_| BUSY)?;
        let kind = match parent
            .map(|i| source_node(&db, i))
            .transpose()
            .map_err(|_| BAD)?
            .map(|n| n.kind)
        {
            None => Kind::Notebook,
            Some(Kind::Notebook) => Kind::Section,
            Some(Kind::Section) => Kind::Page,
            _ => return Err(BAD),
        };
        let mut st=db.prepare("SELECT id FROM node WHERE parent IS ? AND deleted IS NULL ORDER BY pos,id LIMIT 65 OFFSET ?").map_err(|_|BAD)?;
        st.bind(&[
            parent.into(),
            i64::try_from(offset).map_err(|_| BAD)?.into(),
        ])
        .map_err(|_| BAD)?;
        let mut status = live
            .prepare("SELECT parent,deleted,kind,created FROM node WHERE id=?")
            .map_err(|_| BUSY)?;
        let mut out = vec![];
        while st.next().map_err(|_| BAD)? {
            if out.len() == 64 {
                return Ok((out, true));
            }
            let n = source_node(&db, st.int(0)).map_err(|_| BAD)?;
            if n.kind != kind {
                return Err(BAD);
            }
            let mut note = None;
            let mut id = n.id;
            for _ in 0..3 {
                status.bind(&[id.into()]).map_err(|_| BUSY)?;
                if !status.next().map_err(|_| BUSY)? {
                    note = Some("Not in your notes now");
                    break;
                }
                // Related files may have spent the same ID block on unrelated
                // nodes. Kind and created are stable on rename, move and edits.
                // Compare only the row itself; after a move the live parent is
                // the one to check for deletion, not the snapshot parent.
                if id == n.id {
                    if status.int(2) != n.kind.code() || status.int(3) != n.created {
                        note = Some("Not in your notes now");
                        break;
                    }
                    if n.created <= 0 {
                        note = Some("Check this copy");
                        break;
                    }
                }
                if status.opt_int(1).is_some() {
                    note = Some("In the recycle bin");
                    break;
                }
                let Some(p) = status.opt_int(0) else { break };
                id = p;
            }
            // Equal timestamps are a hint, not an identity guarantee in a fork.
            if note.is_none() && has_stamp(&self.day.path, RECOVERED) {
                note = Some("Check this copy");
            }
            let count = if kind == Kind::Page {
                0
            } else {
                db.int(
                    "SELECT count(*) FROM node WHERE parent=? AND deleted IS NULL",
                    &[n.id.into()],
                )
                .map_err(|_| BAD)?
                .ok_or(BAD)? as usize
            };
            let mut name = n.name;
            name.truncate(name.floor_char_boundary(256.min(name.len())));
            out.push(Entry {
                id: n.id,
                name,
                color: n.color,
                level: n.level,
                note,
                count,
            });
        }
        Ok((out, false))
    }
}

#[derive(Clone, Debug)]
pub struct Selection {
    pub book: Id,
    pub section: Option<Id>,
    pub pages: Vec<Id>,
}

pub(crate) struct Continuation {
    pub session: u64,
    pub first: Id,
    pub writes: Box<dyn Iterator<Item = crate::library::LibraryPlan> + Send>,
    pub left: usize,
}
pub(crate) struct Batch {
    // Only the editor worker touches the cursor. Dropping the last handle
    // cancels before the next page, with no pending transaction or open DB.
    pub cursor: std::sync::Mutex<Option<Continuation>>,
    pub started: std::sync::atomic::AtomicBool,
    pub identity: String,
    pub date: String,
    pub book: Option<String>,
    pub sections: Vec<(String, Vec<Sheet>)>,
}
/// An immutable, verified payload. UI controls only carry IDs; the action gets
/// this handle once, after all selected pages have been checked off-thread.
#[derive(Clone)]
pub struct Prepared(pub(crate) Arc<Batch>);
impl PartialEq for Prepared {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl std::fmt::Debug for Prepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Prepared backup pages")
    }
}
impl Prepared {
    pub fn count(&self) -> usize {
        self.0.sections.iter().map(|(_, pages)| pages.len()).sum()
    }
}
impl Browse {
    pub fn prepare(&self, selection: Selection) -> Read<Prepared> {
        let day = &self.day;
        let _lock = lock(&day.library.with_file_name("backups")).map_err(|_| BUSY)?;
        let db = open(day)?;
        if fingerprint(&day.path).map_err(|_| BAD)? != self.fingerprint {
            return Err(GONE);
        }
        check_whole(&day.path).map_err(|_| BAD)?;
        let book = source_node(&db, selection.book).map_err(|_| BAD)?;
        if book.kind != Kind::Notebook || book.parent.is_some() {
            return Err(BAD);
        }
        let mut sections_query=db.prepare("SELECT id FROM node WHERE parent=? AND deleted IS NULL AND (? IS NULL OR id=?) ORDER BY pos,id").map_err(|_|BAD)?;
        sections_query
            .bind(&[
                book.id.into(),
                selection.section.into(),
                selection.section.into(),
            ])
            .map_err(|_| BAD)?;
        let mut budget = Budget::default();
        // A notebook always means all of its living pages. Neither display
        // hints nor a previous tick list can filter it.
        let mut selected: HashSet<_> = if selection.section.is_some() {
            selection.pages.into_iter().collect()
        } else {
            HashSet::new()
        };
        let all = selected.is_empty();
        let mut count = 0;
        let mut sections = vec![];
        while sections_query.next().map_err(|_| BAD)? {
            if sections.len() >= MAX_ORDERED_SIBLINGS {
                return Err(TOO_MUCH);
            }
            let section = source_node(&db, sections_query.int(0)).map_err(|_| BAD)?;
            if section.kind != Kind::Section {
                return Err(BAD);
            }
            let mut query = db
                .prepare(
                    "SELECT id,level FROM node WHERE parent=? AND deleted IS NULL ORDER BY pos,id",
                )
                .map_err(|_| BAD)?;
            query.bind(&[section.id.into()]).map_err(|_| BAD)?;
            let mut pages = vec![];
            let mut ancestors: Vec<(i64, bool)> = vec![];
            while query.next().map_err(|_| BAD)? {
                let (id, level) = (query.int(0), query.int(1));
                if !(0..=2).contains(&level) {
                    return Err(BAD);
                }
                ancestors.retain(|(old, _)| *old < level);
                let take = all || selected.remove(&id);
                let depth = ancestors.iter().filter(|(_, picked)| *picked).count();
                ancestors.push((level, take));
                if !take {
                    continue;
                }
                count += 1;
                if count > MAX_ORDERED_SIBLINGS {
                    return Err(TOO_MUCH);
                }
                let node = source_node(&db, id).map_err(|_| BAD)?;
                let mut sheet = Sheet::read(&db, node, &mut budget).map_err(|e| {
                    if e.message == TOO_MUCH {
                        TOO_MUCH
                    } else {
                        BAD
                    }
                })?;
                sheet.node.level = depth as i64;
                pages.push(sheet);
            }
            sections.push((section.name.clone(), pages));
        }
        if count == 0 || !selected.is_empty() {
            return Err("No pages to bring back.");
        }
        Ok(Prepared(Arc::new(Batch {
            cursor: Default::default(),
            started: Default::default(),
            identity: day.identity.clone(),
            date: day.short.clone(),
            book: selection.section.is_none().then(|| book.name.clone()),
            sections,
        })))
    }
}
