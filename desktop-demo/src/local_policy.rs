//! Fail-closed lexical policy shared with native CPU tests. No I/O or Windows path emulation.
pub(crate) const HOME: &str = "NightInkCpuDemoV1";
pub(crate) const NAME: &str = "notes.db";
pub(crate) const MARKER: &str = "nightink-demo-owner.v1";
pub(crate) const BACKUPS: &str = "backups";
const BACKUP_LOCK: &str = "nightink-backup.lock";

pub(crate) const WAL: &str = "notes.db-wal";
pub(crate) const SHM: &str = "notes.db-shm";
pub(crate) const JOURNAL: &str = "notes.db-journal";
pub(crate) const EDITOR_SENTINEL: &str = "notes.db-editor";

/// Checked metadata only. A present zero-length file is evidence, not absence. The marker and
/// backup directory are required separately; `has_backup_entries` includes empty lock files.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LibrarySet {
    pub(crate) main: Option<u64>,
    pub(crate) wal: Option<u64>,
    pub(crate) shm: Option<u64>,
    pub(crate) journal: Option<u64>,
    pub(crate) editor_sentinel: Option<u64>,
    pub(crate) has_backup_entries: bool,
}

impl LibrarySet {
    pub(crate) fn record(&mut self, name: &str, bytes: u64) -> Result<(), &'static str> {
        let slot = match name {
            NAME => &mut self.main,
            WAL => &mut self.wal,
            SHM => &mut self.shm,
            JOURNAL => &mut self.journal,
            EDITOR_SENTINEL => &mut self.editor_sentinel,
            _ => return Err("Unexpected item in the demo directory; no SQLite open attempted"),
        };
        if slot.is_some() {
            return Err("Inconsistent demo directory listing; no SQLite open attempted");
        }
        *slot = Some(bytes);
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Startup {
    Create,
    OpenExisting,
}

/// Apply only after validating entries while holding the cooperating demo's marker lock. Fresh
/// means this invocation actually created the directory, never just that no main was found.
/// Opening an existing main delegates the intact set to Store's normal checks, not a repair.
pub(crate) fn startup(created_directory: bool, set: &LibrarySet) -> Result<Startup, &'static str> {
    if created_directory {
        return if *set == LibrarySet::default() {
            Ok(Startup::Create)
        } else {
            Err("New demo directory is not pristine; keep all files together. No SQLite open attempted.")
        };
    }
    if set.main.is_some_and(|size| size > 0) {
        return Ok(Startup::OpenExisting);
    }
    Err("Existing demo directory has a missing or empty notes.db. Keep it and all sidecars/backups intact, even after an interrupted first start. No SQLite open attempted.")
}

pub(crate) fn component(s: &str) -> bool {
    if !(1..=64).contains(&s.len())
        || s.starts_with(' ')
        || s.ends_with(['.', ' '])
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'.' | b'-' | b'_'))
    {
        return false;
    }
    let stem = s
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(stem.as_str(), "" | "CON" | "PRN" | "AUX" | "NUL")
        && !(stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

/// The default and current location must agree, before any filesystem query on them. Only a
/// conventional per-user LocalAppData is supported; noncanonical spellings and renamed profiles
/// whose location doesn't fit this narrow policy are intentionally refused.
pub(crate) fn select(current: &str, default: &str, requested: &str) -> Option<String> {
    if current != default || current.len() > 150 {
        return None;
    }
    let components: Vec<_> = current.split('\\').take(6).collect();
    let [drive, "Users", user, "AppData", "Local"] = components.as_slice() else {
        return None;
    };
    let bytes = drive.as_bytes();
    if bytes.len() != 2 || !bytes[0].is_ascii_uppercase() || bytes[1] != b':' || !component(user) {
        return None;
    }
    let expected = format!("{current}\\{HOME}\\{NAME}");
    (requested == expected).then_some(expected)
}

pub(crate) fn device_mapping(s: &str) -> bool {
    let Some(suffix) = s.strip_prefix(r"\Device\HarddiskVolume") else {
        return false;
    };
    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn backup_name(name: &str) -> bool {
    if name == BACKUP_LOCK {
        return true;
    }
    let base = ["-wal", "-shm", "-journal"]
        .iter()
        .find_map(|s| name.strip_suffix(s))
        .unwrap_or(name);
    // The known suffix itself is safe; the real 65-byte .part-journal name must survive this check.
    if !component(base) {
        return false;
    }
    if let Some(hex) = base
        .strip_prefix("nightink-unfinished-")
        .and_then(|n| n.strip_suffix(".part"))
    {
        return hex.len() == 32 && hex.bytes().all(|c| c.is_ascii_hexdigit());
    }
    let Some(db) = base.strip_suffix(".db") else {
        return false;
    };
    let stamp = if let Some(date) = db
        .strip_prefix("notes-")
        .or_else(|| db.strip_prefix("recovered-"))
    {
        date
    } else if let Some((version, date)) = db
        .strip_prefix("before-upgrade-from-")
        .and_then(|n| n.split_once('-'))
    {
        if version.is_empty() || !version.bytes().all(|u| u.is_ascii_digit()) {
            return false;
        }
        date
    } else {
        return false;
    };
    stamp.len() == 14 && stamp.bytes().all(|c| c.is_ascii_digit())
}

pub(crate) fn exact_handle_path(actual: &str, volume: &str, expected_tail: &str) -> bool {
    // The real volume's root can also be spelled as the bare volume GUID by the handle API.
    if expected_tail.is_empty()
        && volume
            .strip_suffix('\\')
            .is_some_and(|v| actual.eq_ignore_ascii_case(v))
    {
        return true;
    }
    actual
        .get(..volume.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(volume))
        && actual.get(volume.len()..) == Some(expected_tail)
}

/// The marker also binds to the original app directory, not a copied folder/name.
pub(crate) fn marker(volume: &str, serial: u32, file_hi: u32, file_lo: u32) -> String {
    format!(
        "NightInk isolated CPU demo v1\n{}\n{serial:08x}{file_hi:08x}{file_lo:08x}\n",
        volume.to_ascii_lowercase()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_private_library_lexical_gate() {
        let known = r"C:\Users\Demo User\AppData\Local";
        let ok = format!(r"{known}\{HOME}\{NAME}");
        assert_eq!(select(known, known, &ok).as_deref(), Some(ok.as_str()));
        for bad in [
            "C:notes.db",
            r"\\server\share\notes.db",
            r"\\?\C:\notes.db",
            r"\\.\C:\notes.db",
            &format!("{ok}:stream"),
            &ok.replace("notes.db", "..\\notes.db"),
            &ok.replace("notes.db", "notes.db."),
            &ok.replace('\\', "/"),
            &ok.to_ascii_lowercase(),
            &ok.replace(HOME, "OneDrive"),
            &ok.replace(NAME, "other.db"),
        ] {
            assert!(select(known, known, bad).is_none(), "{bad}");
        }
        for redirected in [
            r"C:\Shared\Local",
            r"C:\Users\Demo\OneDrive\Local",
            r"D:\Profiles\Demo\AppData\Local",
            r"C:\Users\CON.txt\AppData\Local",
            r"C:\Users\Name.\AppData\Local",
            r"C:\Users\Demo\APPDAT~1\Local",
        ] {
            assert!(select(
                redirected,
                redirected,
                &format!(r"{redirected}\{HOME}\{NAME}")
            )
            .is_none());
            assert!(select(redirected, known, &ok).is_none());
        }
        assert!(device_mapping(r"\Device\HarddiskVolume15"));
        for mapping in [
            r"\Device\Mup\share",
            r"\??\C:\substituted",
            r"\Device\HarddiskVolume",
            r"\Device\HarddiskVolume1\folder",
        ] {
            assert!(!device_mapping(mapping));
        }
        for ambiguous in [
            ".",
            "..",
            "LOCK:stream",
            "nul.txt",
            " LPT1",
            "COM1 .db",
            "notes.db ",
            "local~1",
            "other.db",
            "notes-12.db",
        ] {
            assert!(!backup_name(ambiguous));
        }
        for name in [
            BACKUP_LOCK,
            "notes-20261225044500.db",
            "recovered-20261225044500.db",
            "before-upgrade-from-2-20261225044500.db-journal",
            "nightink-unfinished-abcdef0123456789abcdef0123456789.part",
            "nightink-unfinished-abcdef0123456789abcdef0123456789.part-journal",
        ] {
            assert!(backup_name(name), "{name}");
        }
        assert_eq!((MARKER, BACKUPS), ("nightink-demo-owner.v1", "backups"));
    }
    #[test]
    fn bootstrap_matrix_needs_positive_freshness_or_a_nonempty_existing_main() {
        let sizes = [None, Some(0), Some(45_056)];
        let mut covering = 0;
        for main in sizes {
            for wal in sizes {
                for shm in sizes {
                    for journal in sizes {
                        for sentinel in [false, true] {
                            for backup in [false, true] {
                                for fresh in [false, true] {
                                    let set = LibrarySet {
                                        main,
                                        wal,
                                        shm,
                                        journal,
                                        editor_sentinel: sentinel.then_some(0),
                                        has_backup_entries: backup,
                                    };
                                    let expected = match (fresh, main) {
                                        (false, Some(n)) if n > 0 => Some(Startup::OpenExisting),
                                        (true, None)
                                            if wal.is_none()
                                                && shm.is_none()
                                                && journal.is_none()
                                                && !sentinel
                                                && !backup =>
                                        {
                                            Some(Startup::Create)
                                        }
                                        _ => None,
                                    };
                                    assert_eq!(
                                        startup(fresh, &set).ok(),
                                        expected,
                                        "fresh={fresh}: {set:?}"
                                    );
                                    covering += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(covering, 648);
        let mut set = LibrarySet::default();
        assert!(set.record(WAL, 0).is_ok());
        assert_eq!(set.wal, Some(0));
        assert!(set.record(WAL, 0).is_err());
        assert!(set.record("unrecognized", 0).is_err());
    }

    #[test]
    fn final_handle_requires_exact_volume_and_tail_and_marker_is_directory_bound() {
        let volume = r"\\?\Volume{12345678-4321-1234-3210-abcdef012345}\";
        let tail = r"Users\Demo\AppData\Local\NightInkCpuDemoV1\notes.db";
        assert!(exact_handle_path(&format!("{volume}{tail}"), volume, tail));
        assert!(exact_handle_path(volume, volume, ""));
        assert!(exact_handle_path(
            volume.strip_suffix('\\').unwrap(),
            volume,
            ""
        ));
        assert!(!exact_handle_path(
            volume.strip_suffix('\\').unwrap(),
            volume,
            tail
        ));
        assert!(exact_handle_path(
            &format!("{}{tail}", volume.to_ascii_uppercase()),
            volume,
            tail
        ));
        for other in [
            format!("{volume}{tail}-wal"),
            format!("{volume}\\{tail}"),
            format!("{volume}{}", tail.to_ascii_lowercase()),
            format!("{}{tail}", volume.replace("abcd", "abce")),
            format!(r"C:\{tail}"),
        ] {
            assert!(!exact_handle_path(&other, volume, tail));
        }
        assert_ne!(marker(volume, 9, 0, 40), marker(volume, 9, 0, 41));
        assert_ne!(marker(volume, 9, 0, 40), marker(volume, 8, 0, 40));
        assert_eq!(
            marker(volume, 9, 0, 40),
            marker(&volume.to_ascii_uppercase(), 9, 0, 40)
        );
    }
}
