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

/// Only a conventional per-user LocalAppData spelling can name the default demo library.
/// Lexical success is not authority to touch either the directory or the database.
pub(crate) fn demo_path(current: &str) -> Option<String> {
    if current.len() > 150 {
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
    Some(format!("{current}\\{HOME}\\{NAME}"))
}

/// The default and current location must agree, before any filesystem query on them.
pub(crate) fn select(current: &str, default: &str, requested: &str) -> Option<String> {
    if current != default { return None; }
    let expected = demo_path(current)?;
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
    // Display branding must not create another library or bypass an existing instance.
    #[test]
    fn installed_library_and_locks_keep_their_original_identity() {
        let local = r"C:\Users\Demo\AppData\Local";
        assert_eq!(demo_path(local).as_deref(), Some(r"C:\Users\Demo\AppData\Local\NightInkCpuDemoV1\notes.db"));
        assert_eq!(format!(r"{local}\{HOME}\{BACKUPS}"), r"C:\Users\Demo\AppData\Local\NightInkCpuDemoV1\backups");
        assert_eq!(BACKUP_LOCK, "nightink-backup.lock");
        assert_eq!(crate::backup::LOCK_FILE, BACKUP_LOCK);
        assert_eq!(EDITOR_SENTINEL, "notes.db-editor");
        assert_eq!(MARKER, "nightink-demo-owner.v1");
        assert_eq!(marker("Volume", 1, 2, 3), "NightInk isolated CPU demo v1\nvolume\n000000010000000200000003\n");
        assert!(include_str!("demo_desktop.rs").contains(r#"w!("NightInk.CpuDemo.2")"#));
    }

    #[test]
    fn interrupted_checkpoint_pair_fits_existing_startup_policy() {
        let mut set = LibrarySet::default();
        set.record(NAME, 4096).unwrap();
        for stamp in [0_i64, 1_798_340_064_434, 99_999_999_999_999] {
            let main = format!("recovered-{stamp:014}.db");
            assert!(backup_name(&main) && backup_name(&format!("{main}-wal")));
        }
        set.has_backup_entries = true;
        assert_eq!(startup(false, &set), Ok(Startup::OpenExisting));
        assert!(startup(true, &set).is_err());
    }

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

// Win32 file-object policy over the ordinary access rules already decoded by the adapter.
// A deny never grants authority. We do not try to prove that a foreign allow is cancelled by
// deny ordering, group membership, a token restriction, or mandatory integrity policy.
pub(crate) mod acl {
    pub(crate) const OBJECT_INHERIT: u8 = 0x01;
    pub(crate) const CONTAINER_INHERIT: u8 = 0x02;
    const NO_PROPAGATE: u8 = 0x04;
    const INHERIT_ONLY: u8 = 0x08;
    const INHERITED: u8 = 0x10;
    pub(crate) const TO_DESCENDANTS: u8 = OBJECT_INHERIT | CONTAINER_INHERIT;
    pub(crate) const FILE_ALL: u32 = 0x001f_01ff;
    const FILE_ADD_SUBDIRECTORY: u32 = 0x04;
    const FILE_DELETE_CHILD: u32 = 0x40;
    const FILE_READ: u32 = 0x0012_0089;
    const FILE_WRITE: u32 = 0x0012_0116;
    const FILE_EXECUTE: u32 = 0x0012_00a0;
    const GENERIC_ALL: u32 = 0x1000_0000;
    const GENERIC_EXECUTE: u32 = 0x2000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_READ: u32 = 0x8000_0000;
    // FILE_GENERIC_READ / EXECUTE include READ_CONTROL (read security metadata, not change it)
    // and SYNCHRONIZE as well as read/list, traverse, read EA, and read attributes.
    const READ_ONLY: u32 = FILE_READ | FILE_EXECUTE;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Principal {
        User,
        System,
        Administrators,
        Other,
    }

    impl Principal {
        fn bit(self) -> u8 {
            match self {
                Self::User => 1,
                Self::System => 2,
                Self::Administrators => 4,
                Self::Other => 0,
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Place {
        Ancestor,
        // Native caller must first pin and strictly validate the existing Users directory.
        VolumeRootAfterPinnedUsers,
        Root,
        BackupDirectory,
        PrivateFile,
    }

    // Keep ownership distinct from ACE trustees: the servicing identity is never a Principal.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Owner {
        Ordinary(Principal),
        TrustedInstallerVolumeRoot,
    }

    pub(crate) fn is_trusted_installer_sid(sid: &[u8]) -> bool {
        // Exact S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464.
        // SID revision, count and big-endian NT authority, then six little-endian u32s.
        const HEADER: [u8; 8] = [1, 6, 0, 0, 0, 0, 0, 5];
        const SUBAUTHORITIES: [u32; 6] = [
            80,
            956_008_885,
            3_418_522_649,
            1_831_038_044,
            1_853_292_631,
            2_271_478_464,
        ];
        sid.len() == HEADER.len() + SUBAUTHORITIES.len() * 4
            && sid.starts_with(&HEADER)
            && sid[HEADER.len()..]
                .chunks_exact(4)
                .zip(SUBAUTHORITIES)
                .all(|(bytes, authority)| bytes == authority.to_le_bytes())
    }

    // Called with the full validated descriptor owner's SID, never an ACE SID.
    pub(crate) fn descriptor_owner(place: Place, ordinary: Principal, sid: &[u8]) -> Owner {
        if place == Place::VolumeRootAfterPinnedUsers
            && ordinary == Principal::Other
            && is_trusted_installer_sid(sid)
        {
            Owner::TrustedInstallerVolumeRoot
        } else {
            Owner::Ordinary(ordinary)
        }
    }

    #[derive(Clone, Copy)]
    pub(crate) struct Rule {
        pub(crate) allow: bool,
        pub(crate) trustee: Principal,
        pub(crate) mask: u32,
        pub(crate) flags: u8,
    }

    pub(crate) fn ordinary_ace(ty: u8) -> Result<bool, &'static str> {
        match ty {
            0 => Ok(true),  // ACCESS_ALLOWED_ACE_TYPE
            1 => Ok(false), // ACCESS_DENIED_ACE_TYPE
            _ => Err("Unsupported storage access rule type"),
        }
    }

    fn file_mask(mask: u32) -> Option<u32> {
        let generic = GENERIC_ALL | GENERIC_EXECUTE | GENERIC_WRITE | GENERIC_READ;
        let mut mapped = mask & !generic;
        for (flag, rights) in [
            (GENERIC_ALL, FILE_ALL),
            (GENERIC_EXECUTE, FILE_EXECUTE),
            (GENERIC_WRITE, FILE_WRITE),
            (GENERIC_READ, FILE_READ),
        ] {
            if mask & flag != 0 {
                mapped |= rights;
            }
        }
        (mapped & !FILE_ALL == 0).then_some(mapped)
    }

    pub(crate) fn check(
        place: Place,
        owner: Owner,
        protected: bool,
        rules: &[Rule],
    ) -> Result<(), &'static str> {
        let ancestor_readable = match place {
            Place::Ancestor => Some(READ_ONLY),
            // At this verified boundary, adding unrelated subdirectories grants no authority
            // to mutate the existing Users object; all descendants use the strict policy.
            Place::VolumeRootAfterPinnedUsers => Some(READ_ONLY | FILE_ADD_SUBDIRECTORY),
            _ => None,
        };
        // An untrusted owner could change the ACL even if there were no ordinary allow ACE.
        let accepted_owner = match (place, owner) {
            (Place::VolumeRootAfterPinnedUsers, Owner::TrustedInstallerVolumeRoot) => true,
            (
                Place::Ancestor | Place::VolumeRootAfterPinnedUsers,
                Owner::Ordinary(Principal::User | Principal::System | Principal::Administrators),
            ) => true,
            (
                Place::Root | Place::BackupDirectory | Place::PrivateFile,
                Owner::Ordinary(Principal::User),
            ) => true,
            _ => false,
        };
        if !accepted_owner {
            return Err("Unsupported owner of demo storage or its ancestor");
        }
        if rules.is_empty() || rules.len() > 128 {
            return Err("Storage ACL outside demo policy");
        }
        if ancestor_readable.is_none() && protected != (place == Place::Root) {
            return Err("Unexpected DACL protection on private demo storage");
        }
        let mut trusted = 0;
        for rule in rules {
            let flags = rule.flags;
            if flags & !(TO_DESCENDANTS | NO_PROPAGATE | INHERIT_ONLY | INHERITED) != 0
                || (flags & (NO_PROPAGATE | INHERIT_ONLY) != 0 && flags & TO_DESCENDANTS == 0)
            {
                return Err("Unsupported ACE inheritance flags on demo storage");
            }
            let mask = file_mask(rule.mask).ok_or("Unsupported access mask on demo storage")?;
            if let Some(readable) = ancestor_readable {
                // INHERIT_ONLY does not grant access on this pinned object. We check the actual
                // ACL of each child in the path separately; the app root must stop inheritance.
                if rule.allow
                    && rule.trustee == Principal::Other
                    && flags & INHERIT_ONLY == 0
                    && mask & !readable != 0
                {
                    return Err("Another account or group can modify a demo storage ancestor");
                }
                continue;
            }
            let bit = rule.trustee.bit();
            if bit == 0 {
                return Err("Private demo storage has an ACL entry for another account or group");
            }
            let expected_flags = match place {
                Place::Root => TO_DESCENDANTS,
                Place::BackupDirectory => TO_DESCENDANTS | INHERITED,
                Place::PrivateFile => INHERITED,
                Place::Ancestor | Place::VolumeRootAfterPinnedUsers => unreachable!(),
            };
            // DELETE_CHILD has no meaning on a nondirectory. Accept that bit being absent there.
            let allowed_mask = mask == FILE_ALL
                || (place == Place::PrivateFile && mask == FILE_ALL & !FILE_DELETE_CHILD);
            if !rule.allow || flags != expected_flags || !allowed_mask || trusted & bit != 0 {
                return Err("Private demo storage does not match the protected inheritance policy");
            }
            trusted |= bit;
        }
        if ancestor_readable.is_none() && trusted != 7 {
            return Err("Private demo storage is missing a required owner or system access rule");
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn check(
            place: Place,
            owner: Principal,
            protected: bool,
            rules: &[Rule],
        ) -> Result<(), &'static str> {
            super::check(place, Owner::Ordinary(owner), protected, rules)
        }

        fn rule(trustee: Principal, mask: u32, flags: u8) -> Rule {
            Rule {
                allow: true,
                trustee,
                mask,
                flags,
            }
        }
        fn private(flags: u8) -> [Rule; 3] {
            [
                Principal::User,
                Principal::System,
                Principal::Administrators,
            ]
            .map(|who| rule(who, FILE_ALL, flags))
        }

        // A complete, byte-encoded SID fixture, independent of the production field comparison.
        const SERVICING_SID: [u8; 32] = [
            0x01, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x50, 0x00, 0x00, 0x00, 0xb5, 0x89,
            0xfb, 0x38, 0x19, 0x84, 0xc2, 0xcb, 0x5c, 0x6c, 0x23, 0x6d, 0x57, 0x00, 0x77, 0x6e,
            0xc0, 0x02, 0x64, 0x87,
        ];

        #[test]
        fn reported_acl_chain_accepts_trusted_installer_as_volume_owner_only() {
            let root = Place::VolumeRootAfterPinnedUsers;
            let actual_owner = descriptor_owner(root, Principal::Other, &SERVICING_SID);
            let root_rules = [
                rule(Principal::Other, 0x4, 0),
                rule(Principal::Other, 0xe001_0000, TO_DESCENDANTS | INHERIT_ONLY),
                rule(Principal::Other, 0x0012_00a9, 0),
                rule(Principal::Other, 0x0010_00a1, 0),
                rule(Principal::System, FILE_ALL, 0),
                rule(Principal::Administrators, FILE_ALL, 0),
            ];
            assert_eq!(actual_owner, Owner::TrustedInstallerVolumeRoot);
            assert!(super::check(root, actual_owner, true, &root_rules).is_ok());
            assert!(check(root, Principal::Other, true, &root_rules).is_err());

            let users = [
                rule(Principal::Other, 0x0012_00a9, 0),
                rule(Principal::Other, 0x0010_0021, 0),
                rule(Principal::Other, 0xa000_0000, TO_DESCENDANTS | INHERIT_ONLY),
                rule(Principal::System, FILE_ALL, 0),
                rule(Principal::Administrators, FILE_ALL, 0),
            ];
            assert!(check(Place::Ancestor, Principal::System, true, &users).is_ok());
            let profile = [
                rule(Principal::Other, 0x0010_0020, 0),
                rule(Principal::User, FILE_ALL, 0),
                rule(Principal::System, FILE_ALL, 0),
                rule(Principal::Administrators, FILE_ALL, 0),
            ];
            assert!(check(Place::Ancestor, Principal::System, true, &profile).is_ok());
            for flags in [0, INHERITED] {
                // AppData and Local, respectively
                let lower = [
                    rule(Principal::Other, 0x0012_00a9, flags),
                    rule(Principal::User, FILE_ALL, flags),
                    rule(Principal::System, FILE_ALL, flags),
                    rule(Principal::Administrators, FILE_ALL, flags),
                ];
                assert!(check(Place::Ancestor, Principal::User, false, &lower).is_ok());
            }
        }

        #[test]
        fn servicing_owner_requires_complete_exact_sid_and_pinned_volume_role() {
            let root = Place::VolumeRootAfterPinnedUsers;
            let ordinary = Owner::Ordinary(Principal::Other);
            for i in 0..SERVICING_SID.len() {
                let mut near = SERVICING_SID;
                near[i] ^= 1;
                assert_eq!(
                    descriptor_owner(root, Principal::Other, &near),
                    ordinary,
                    "byte {i}"
                );
            }
            for i in 0..SERVICING_SID.len() {
                assert_eq!(
                    descriptor_owner(root, Principal::Other, &SERVICING_SID[..i]),
                    ordinary
                );
            }
            let mut extended = SERVICING_SID.to_vec();
            extended.extend([0; 4]);
            assert_eq!(
                descriptor_owner(root, Principal::Other, &extended),
                ordinary
            );
            for (place, protected, flags) in [
                (Place::Ancestor, true, 0),
                (Place::Root, true, TO_DESCENDANTS),
                (Place::BackupDirectory, false, TO_DESCENDANTS | INHERITED),
                (Place::PrivateFile, false, INHERITED),
            ] {
                let rules = private(flags);
                assert!(check(place, Principal::User, protected, &rules).is_ok());
                let owner = descriptor_owner(place, Principal::Other, &SERVICING_SID);
                assert_eq!(owner, ordinary);
                assert!(super::check(place, owner, protected, &rules).is_err());
                assert!(
                    super::check(place, Owner::TrustedInstallerVolumeRoot, protected, &rules)
                        .is_err()
                );
            }
        }

        #[test]
        fn servicing_owner_never_converts_its_foreign_ace_to_trusted_access() {
            let root = Place::VolumeRootAfterPinnedUsers;
            let owner = descriptor_owner(root, Principal::Other, &SERVICING_SID);
            // SID classification for an ACE remains Other, even if its SID equals the owner.
            let servicing_trustee = Principal::Other;
            let trusted = rule(Principal::System, FILE_ALL, 0);
            for mask in [
                2,
                0x10,
                FILE_DELETE_CHILD,
                0x100,
                0x1_0000,
                0x4_0000,
                0x8_0000,
                GENERIC_WRITE,
                GENERIC_ALL,
            ] {
                let unsafe_allow = rule(servicing_trustee, mask | READ_ONLY, 0);
                assert_eq!(
                    super::check(root, owner, true, &[trusted, unsafe_allow]),
                    Err("Another account or group can modify a demo storage ancestor")
                );
                let non_effective = Rule {
                    flags: TO_DESCENDANTS | INHERIT_ONLY,
                    ..unsafe_allow
                };
                assert!(super::check(root, owner, true, &[trusted, non_effective]).is_ok());
            }
            for (place, protected, flags) in [
                (Place::Root, true, TO_DESCENDANTS),
                (Place::BackupDirectory, false, TO_DESCENDANTS | INHERITED),
                (Place::PrivateFile, false, INHERITED),
            ] {
                let mut rules = private(flags).to_vec();
                rules.push(rule(servicing_trustee, READ_ONLY, flags));
                assert_eq!(
                    check(place, Principal::User, protected, &rules),
                    Err("Private demo storage has an ACL entry for another account or group")
                );
            }
        }

        #[test]
        fn inherited_foreign_read_and_execute_are_allowed_on_ancestor_only() {
            let observed = rule(Principal::Other, FILE_READ | FILE_EXECUTE, INHERITED);
            let generic = rule(Principal::Other, GENERIC_READ | GENERIC_EXECUTE, 0);
            let sync_only = rule(Principal::Other, 0x0010_0000, INHERITED);
            for owner in [
                Principal::User,
                Principal::System,
                Principal::Administrators,
            ] {
                assert!(check(
                    Place::Ancestor,
                    owner,
                    false,
                    &[observed, generic, sync_only]
                )
                .is_ok());
            }
            // An untrusted owner may be able to rewrite the DACL regardless of the allows.
            assert!(check(Place::Ancestor, Principal::Other, true, &[observed]).is_err());
            let mut rows = private(INHERITED).to_vec();
            rows.push(observed);
            assert!(check(Place::PrivateFile, Principal::User, false, &rows).is_err());
        }

        #[test]
        fn effective_foreign_mutation_is_refused_even_beneath_a_deny() {
            // Add/write data, add/append, write EA, delete child, attributes, DELETE,
            // WRITE_DAC, WRITE_OWNER and broad generic write/all.
            for mask in [
                2,
                4,
                0x10,
                0x40,
                0x100,
                0x1_0000,
                0x4_0000,
                0x8_0000,
                GENERIC_WRITE,
                GENERIC_ALL,
            ] {
                let a = rule(Principal::Other, mask | READ_ONLY, INHERITED);
                let deny = Rule { allow: false, ..a };
                assert!(check(Place::Ancestor, Principal::User, false, &[deny, a]).is_err());
            }
            let only_children = rule(Principal::Other, GENERIC_ALL, TO_DESCENDANTS | INHERIT_ONLY);
            assert!(check(Place::Ancestor, Principal::User, false, &[only_children]).is_ok());
            let effective_child = Rule {
                flags: INHERITED,
                ..only_children
            };
            assert!(check(Place::Ancestor, Principal::User, false, &[effective_child]).is_err());
        }

        #[test]
        fn only_verified_volume_boundary_accepts_foreign_add_subdirectory() {
            let root = Place::VolumeRootAfterPinnedUsers;
            for mask in [
                0x4,
                0x0010_0004,
                0x0012_00ad,
                GENERIC_READ | GENERIC_EXECUTE | FILE_ADD_SUBDIRECTORY,
            ] {
                for flags in [0, INHERITED, TO_DESCENDANTS] {
                    let a = rule(Principal::Other, mask, flags);
                    assert!(check(root, Principal::Administrators, false, &[a]).is_ok());
                    // If the root grant descends into Users (or any lower ancestor), reject it.
                    assert!(check(Place::Ancestor, Principal::User, false, &[a]).is_err());
                    assert!(check(Place::Root, Principal::User, true, &[a]).is_err());
                    assert!(check(Place::BackupDirectory, Principal::User, false, &[a]).is_err());
                    assert!(check(Place::PrivateFile, Principal::User, false, &[a]).is_err());
                }
            }
        }

        #[test]
        fn volume_boundary_does_not_allow_other_mutation_or_untrusted_owners() {
            let root = Place::VolumeRootAfterPinnedUsers;
            let add = rule(Principal::Other, FILE_ADD_SUBDIRECTORY, 0);
            assert!(check(root, Principal::Other, false, &[add]).is_err());
            for mask in [
                2,
                0x10,
                FILE_DELETE_CHILD,
                0x100,
                0x1_0000,
                0x4_0000,
                0x8_0000,
                GENERIC_WRITE,
                GENERIC_ALL,
                0x0200_0000,
            ] {
                let a = rule(
                    Principal::Other,
                    FILE_ADD_SUBDIRECTORY | READ_ONLY | mask,
                    0,
                );
                assert!(check(root, Principal::Administrators, false, &[a]).is_err());
                assert!(check(root, Principal::Administrators, false, &[add, a]).is_err());
            }
            // A malformed inherit-only flag cannot hide an effective permission.
            let ambiguous = rule(Principal::Other, FILE_ADD_SUBDIRECTORY, INHERIT_ONLY);
            assert!(check(root, Principal::Administrators, false, &[ambiguous]).is_err());
        }

        #[test]
        fn ambiguous_ace_flags_and_masks_fail_closed() {
            assert_eq!(ordinary_ace(0), Ok(true));
            assert_eq!(ordinary_ace(1), Ok(false));
            for ty in [2, 4, 5, 6, 9, 10, 11, 12, 17, 255] {
                assert!(ordinary_ace(ty).is_err());
            }
            for (flags, mask) in [
                (0x20, READ_ONLY),
                (INHERIT_ONLY, FILE_ALL),
                (NO_PROPAGATE, READ_ONLY),
                (0, 0x0200_0000),
                (0, 0x0100_0000),
                (0, 0x0200),
            ] {
                for allow in [true, false] {
                    let a = Rule {
                        allow,
                        ..rule(Principal::Other, mask, flags)
                    };
                    assert!(check(Place::Ancestor, Principal::User, false, &[a]).is_err());
                }
            }
            assert!(check(Place::Ancestor, Principal::User, false, &[]).is_err());
        }

        #[test]
        fn protected_root_and_private_descendants_require_the_exact_inheritance_layout() {
            let root = private(TO_DESCENDANTS);
            let backups = private(TO_DESCENDANTS | INHERITED);
            let mut file = private(INHERITED);
            assert!(check(Place::Root, Principal::User, true, &root).is_ok());
            assert!(check(Place::Root, Principal::User, false, &root).is_err());
            assert!(check(Place::Root, Principal::Administrators, true, &root).is_err());
            assert!(check(Place::Root, Principal::User, true, &root[..2]).is_err());
            assert!(check(Place::Root, Principal::User, true, &backups).is_err());
            assert!(check(Place::BackupDirectory, Principal::User, false, &backups).is_ok());
            assert!(check(Place::BackupDirectory, Principal::User, true, &backups).is_err());
            assert!(check(Place::BackupDirectory, Principal::User, false, &file).is_err());
            assert!(check(Place::PrivateFile, Principal::User, false, &file).is_ok());
            file[1].mask &= !FILE_DELETE_CHILD;
            assert!(check(Place::PrivateFile, Principal::User, false, &file).is_ok());
            for mask in [FILE_READ, FILE_WRITE, 0] {
                file[2] = rule(Principal::Other, mask, INHERITED);
                assert!(check(Place::PrivateFile, Principal::User, false, &file).is_err());
            }
            file[2] = rule(Principal::User, FILE_ALL, INHERITED);
            assert!(check(Place::PrivateFile, Principal::User, false, &file).is_err());
        }
    }
}

#[cfg(test)]
#[test]
fn adjacent_launcher_keeps_exact_arguments_and_process_status() {
    let cmd = include_bytes!("../NightInk.cmd");
    let text = std::str::from_utf8(cmd).unwrap();
    assert!(text.is_ascii() && text.ends_with("\r\n"));
    let lines: Vec<_> = text.strip_suffix("\r\n").unwrap().split("\r\n").collect();
    assert!(lines.iter().all(|l| !l.contains(['\n', '\r'])));
    let prefix = "for %%C in (";
    let suffix = r#") do if defined NIGHTINK_UNSAFE set "NIGHTINK_UNSAFE=!NIGHTINK_UNSAFE:%%C=!""#;
    let letters = lines
        .iter()
        .find_map(|line| line.strip_prefix(prefix)?.strip_suffix(suffix))
        .unwrap();
    let allowed: Vec<_> = letters
        .split(' ')
        .map(|s| {
            assert_eq!(s.len(), 1);
            s.as_bytes()[0]
        })
        .collect();
    let expected = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-_:\\";
    assert_eq!(allowed, expected);
    assert!(
        lines.contains(&r#"if defined NIGHTINK_UNSAFE set "NIGHTINK_UNSAFE=!NIGHTINK_UNSAFE: =!""#)
    );
    assert!(lines.contains(&"if not defined LOCALAPPDATA goto invalid_localappdata"));
    // Literal/model only: model guarded, case-insensitive ASCII substitutions and deletion of
    // the temporary variable when empty; the Windows shell has not been run.
    let accepts = |input: &str| {
        if input.is_empty() {
            return false;
        }
        let mut unsafe_bytes = input.as_bytes().to_vec();
        for c in allowed.iter().copied().chain([b' ']) {
            if !unsafe_bytes.is_empty() {
                unsafe_bytes.retain(|b| !b.eq_ignore_ascii_case(&c));
            }
        }
        unsafe_bytes.is_empty()
    };
    assert!(accepts(r"C:\Users\Demo\AppData\Local"));
    assert!(accepts(r"C:\Users\Demo Name-2\AppData\Local"));
    for invalid in [
        "",
        "C:\\bad&path",
        "C:\\bad!path",
        "C:\\bad%path",
        "C:\\bad\"path",
        "C:\\bad\npath",
        "C:\\nope|other",
        "C:\\é",
    ] {
        assert!(!accepts(invalid), "{invalid:?}");
    }
    let invoke = r#""%~dp0nightink_demo.exe" --allow-cpu-demo --library "%LOCALAPPDATA%\NightInkCpuDemoV1\notes.db""#;
    let i = lines.iter().position(|&l| l == invoke).unwrap();
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.contains("nightink_demo.exe"))
            .count(),
        1
    );
    assert_eq!(
        &lines[i - 2..i + 6],
        &[
            "endlocal",
            "set \"ERRORLEVEL=\"",
            invoke,
            "set \"NIGHTINK_EXIT=%ERRORLEVEL%\"",
            "if \"%NIGHTINK_EXIT%\"==\"0\" exit /b 0",
            "echo Davaat failed with exit code %NIGHTINK_EXIT%. 1>&2",
            "pause",
            "exit /b %NIGHTINK_EXIT%",
        ]
    );
    assert!(lines[..i].contains(&"if defined NIGHTINK_UNSAFE goto invalid_localappdata"));
    assert!(!lines.iter().any(|l| {
        let lower = l.to_ascii_lowercase();
        ["mkdir", "powershell", "runas", "start ", " call "]
            .iter()
            .any(|x| lower.contains(x))
    }));
}

#[cfg(test)]
#[test]
fn directory_pin_opener_and_routes_preserve_share_and_leaf_contracts() {
    // Source data only on Linux; the Windows metadata check binds these numeric assertions
    // to the real Win32 constants and call signatures, not to an emulated Windows open.
    let code: String = include_str!("local_library.rs")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let between =
        |begin: &str, end: &str| code.split_once(begin).unwrap().1.split_once(end).unwrap().0;
    let ordered = |text: &str, items: &[&str]| {
        let mut tail = text;
        for item in items {
            tail = tail
                .split_once(item)
                .unwrap_or_else(|| panic!("missing or out of order: {item}"))
                .1;
        }
    };
    for exact in [
        "constSHARE:u32=FILE_SHARE_READ.0|FILE_SHARE_WRITE.0;",
        "constLEAF_METADATA_ACCESS:u32=READ_CONTROL.0|FILE_READ_ATTRIBUTES.0;",
        "constDIRECTORY_PIN_ACCESS:u32=LEAF_METADATA_ACCESS|FILE_LIST_DIRECTORY.0;",
        "NT_SHARE_ACCOUNTED:u32=0x0001_0027;",
        "assert!(LEAF_METADATA_ACCESS&NT_SHARE_ACCOUNTED==0);",
        "assert!(DIRECTORY_PIN_ACCESS&NT_SHARE_ACCOUNTED==FILE_LIST_DIRECTORY.0);",
        "assert!(SHARE==3&&SHARE&FILE_SHARE_DELETE.0==0);",
        "FILE_FLAG_OPEN_REPARSE_POINT.0|FILE_FLAG_BACKUP_SEMANTICS.0|FILE_FLAG_OPEN_NO_RECALL.0",
    ] {
        assert!(code.contains(exact), "{exact}");
    }
    let leaf = between("fnopen_metadata(", "fnopen_directory_pin(");
    assert!(leaf.contains("OpenOptions::new().access_mode(LEAF_METADATA_ACCESS).share_mode(SHARE).custom_flags(FLAGS).open(path)"));
    let pin = between("fnopen_directory_pin(", "fninspect(");
    assert!(pin.contains("CreateFileW(PCWSTR(path.as_ptr()),DIRECTORY_PIN_ACCESS,FILE_SHARE_MODE(SHARE),None,OPEN_EXISTING,FILE_FLAGS_AND_ATTRIBUTES(FLAGS),None,)"));
    assert!(!pin.contains("open_metadata("));
    assert_eq!(code.matches("open_metadata(").count(), 4); // definition, marker, main/sidecars, backup files
    assert_eq!(code.matches("open_directory_pin(").count(), 6); // definition and five directory sites
    let users = between("fnpin_users_then_check_root(", "pubfnvalidate(");
    ordered(
        users,
        &[
            "Path::new(root).join(\"Users\")",
            "letusers=open_directory_pin(&directory)",
            "inspect(&users,",
            "CannotconfirmdistinctUsersdirectoryidentity",
            "check_acl(&users,ids,acl::Place::Ancestor)?;",
            "check_acl(disk,ids,acl::Place::VolumeRootAfterPinnedUsers)?;",
            "Ok((directory,users))",
        ],
    );
    let startup = code.split_once("pubfnvalidate(").unwrap().1;
    ordered(
        startup,
        &[
            "letdisk=open_directory_pin(Path::new(root))",
            "inspect(&disk,root,&guid,None,true)?;",
            "pin_users_then_check_root(&disk,&disk_info,root,&guid,&ids)?;",
            "pins.push(disk);",
            "pins.push(users);",
            "forpartinbelow_users.split",
            "letfile=open_directory_pin(&directory)",
            "inspect(&file,spelling,&guid,serial,true)?;",
            "check_acl(&file,&ids,acl::Place::Ancestor)?;",
            "pins.push(file);",
            "GetVolumePathNameW(",
            "create_private_root(",
            "letapp=open_directory_pin(&directory)",
            "inspect(&app,",
            "check_acl(&app,&ids,acl::Place::Root)?;",
            "pins.push(app);",
            "fs::create_dir(&backups)",
            "letbackup=open_directory_pin(&backups)",
            "inspect(&backup,",
            "check_acl(&backup,&ids,acl::Place::BackupDirectory)?;",
            "pins.push(backup);",
            "letmeta=open_metadata(&marker_path)",
            "letfile=open_metadata(&path)",
            "letfile=open_metadata(&path)",
            "letstartup=policy::startup(fresh,&set)?;",
            "_pins:pins,",
        ],
    );
}
