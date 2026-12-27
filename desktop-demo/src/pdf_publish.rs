//! The PDF is a new file, never replacement-by-name. Keep the staged handle
//! open through both publication and cleanup. No shell path is a temp lease.
use super::*;

fn dos_spelling(path: &str) -> Option<&str> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    matches!(path.as_bytes(), [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\', ..]).then_some(path)
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::AsRawHandle,
    };
    use windows::Win32::Foundation::{GENERIC_WRITE, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        FileDispositionInfo, FileRenameInfo, GetVolumeInformationByHandleW, SetFileInformationByHandle, DELETE,
        FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    fn unsupported() -> io::Error {
        io::Error::other(LOCAL_FOLDER)
    }
    fn dos(path: &Path) -> io::Result<&str> {
        path.to_str().and_then(dos_spelling).ok_or_else(unsupported)
    }
    pub(super) fn drive(folder: &Path) -> io::Result<String> {
        // Only a direct, fixed local disk mapping; never UNC, SUBST or a
        // mapped share, even if it happens to reach the same local disk.
        crate::local_library::volume(&dos(folder)?[..3]).map_err(io::Error::other)
    }

    // Pin root to leaf, including the selected directory. As at startup,
    // require each handle to report the expected GUID, spelling and volume.
    pub(super) fn pin(folder: &Path) -> io::Result<Folder> {
        let guid = drive(folder)?;
        let stable = PathBuf::from(format!("{guid}{}", &dos(folder)?[3..]));
        let mut pins = Vec::new();
        let mut ids = Vec::new();
        let mut serial = None;
        for path in folder.ancestors().collect::<Vec<_>>().into_iter().rev() {
            let handle = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES.0 | FILE_LIST_DIRECTORY.0)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
                .open(path)?;
            let info = crate::local_library::inspect(&handle, dos(path)?, &guid, serial, true)
                .map_err(io::Error::other)?;
            if serial.is_none() {
                let mut fs = [0; 32];
                unsafe {
                    GetVolumeInformationByHandleW(HANDLE(handle.as_raw_handle()), None, None, None, None, Some(&mut fs))
                }
                .map_err(os_error)?;
                if !fs.starts_with(&[b'N' as u16, b'T' as u16, b'F' as u16, b'S' as u16, 0]) {
                    return Err(unsupported());
                }
                serial = Some(info.dwVolumeSerialNumber);
            }
            ids.push(DirectoryId::from_handle_info(&info));
            pins.push(handle);
        }
        Ok(Folder { pins, ids, stable })
    }

    pub(super) fn verify(folder: &Path, pinned: &Folder) -> io::Result<()> {
        if !pinned.pins.is_empty()
            && pinned.stable == PathBuf::from(format!("{}{}", drive(folder)?, &dos(folder)?[3..]))
            && fs::canonicalize(folder)?.as_os_str().eq_ignore_ascii_case(folder.as_os_str())
        {
            Ok(())
        } else {
            Err(unsupported())
        }
    }

    pub(super) fn stage(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode(GENERIC_WRITE.0 | DELETE.0)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)
    }

    fn os_error(e: windows::core::Error) -> io::Error {
        io::Error::from_raw_os_error(e.code().0 & 0xffff)
    }

    pub(super) fn publish(file: &File, _temp: &Path, path: &Path) -> io::Result<()> {
        // FILE_RENAME_INFO has a variable UTF-16 tail. Allocate in aligned
        // words, leave RootDirectory and ReplaceIfExists zero. One kernel
        // operation either publishes this exact object or leaves it staged.
        let name: Vec<_> = path.as_os_str().encode_wide().collect();
        let bytes = size_of::<FILE_RENAME_INFO>() + name.len() * size_of::<u16>();
        let len = u32::try_from(bytes).map_err(|_| io::Error::other("PDF path too long"))?;
        let mut data = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let info = data.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        unsafe {
            (*info).FileNameLength = (name.len() * 2) as u32;
            std::ptr::copy_nonoverlapping(
                name.as_ptr(),
                std::ptr::addr_of_mut!((*info).FileName).cast(),
                name.len(),
            );
            SetFileInformationByHandle(HANDLE(file.as_raw_handle()), FileRenameInfo, info.cast(), len)
                .map_err(os_error)
        }
    }

    pub(super) fn discard(file: &File, _temp: &Path) -> io::Result<()> {
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        unsafe {
            SetFileInformationByHandle(
                HANDLE(file.as_raw_handle()),
                FileDispositionInfo,
                std::ptr::from_ref(&info).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
            .map_err(os_error)
        }
    }
}

// Linux CPU tests only. Model file identity and atomic new-only publication
// with the synthetic filesystem, not the Windows handle implementation.
#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    fn same(file: &File, path: &Path) -> io::Result<()> {
        let a = file.metadata()?;
        let b = fs::symlink_metadata(path)?;
        if a.dev() == b.dev() && a.ino() == b.ino() {
            Ok(())
        } else {
            Err(io::Error::other("File changed"))
        }
    }
    pub(super) fn pin(folder: &Path) -> io::Result<Folder> {
        let handle = File::open(folder)?;
        let meta = handle.metadata()?;
        let ids = vec![DirectoryId { volume: meta.dev(), index: meta.ino() }];
        Ok(Folder { pins: vec![handle], ids, stable: folder.to_owned() })
    }
    pub(super) fn verify(folder: &Path, pinned: &Folder) -> io::Result<()> {
        same(&pinned.pins[0], folder)
    }
    pub(super) fn stage(path: &Path) -> io::Result<File> {
        OpenOptions::new().create_new(true).write(true).open(path)
    }
    pub(super) fn publish(file: &File, temp: &Path, path: &Path) -> io::Result<()> {
        same(file, temp)?;
        fs::hard_link(temp, path)?;
        discard(file, temp)
    }
    pub(super) fn discard(file: &File, temp: &Path) -> io::Result<()> {
        same(file, temp)?;
        fs::remove_file(temp)
    }
}

#[cfg(windows)]
pub(super) fn check_drive(folder: &Path) -> io::Result<()> {
    platform::drive(folder).map(drop)
}

pub(super) struct Folder {
    pins: Vec<File>,
    ids: Vec<DirectoryId>,
    pub(super) stable: PathBuf,
}
impl Folder {
    pub(super) fn pin(path: &Path) -> io::Result<Self> {
        platform::pin(path)
    }
    pub(super) fn verify(&self, path: &Path) -> io::Result<()> {
        platform::verify(path, self)
    }
    pub(super) fn exclude(&self, excluded: [DirectoryId; 2]) -> Result<(), &'static str> {
        if self.ids.is_empty() || self.ids.len() != self.pins.len()
            || self.ids.iter().chain(&excluded).any(|id| id.volume == 0 || id.index == 0)
        {
            return Err(LOCAL_FOLDER);
        }
        if self.ids.iter().any(|id| excluded.contains(id)) {
            return Err("Choose a folder outside the notes library.");
        }
        Ok(())
    }
}

pub(super) fn create(temp: &Path) -> io::Result<File> {
    platform::stage(temp)
}
pub(super) fn commit(file: &File, temp: &Path, path: &Path) -> io::Result<()> {
    platform::publish(file, temp, path)
}
pub(super) fn remove(file: &File, temp: &Path) -> io::Result<()> {
    platform::discard(file, temp)
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn b28_integrated_drive_spelling_requires_absolute_disk() {
        let local = r"C:\Users\Me\Documents";
        assert_eq!(dos_spelling(local), Some(local));
        assert_eq!(dos_spelling(r"\\?\C:\Users\Me\Documents"), Some(local));
        for path in [r"\\server\share", r"\\?\UNC\server\share", r"\\.\C:\", r"C:notes", r"\\?\Volume{1}\", ""] {
            assert_eq!(dos_spelling(path), None);
        }
        assert_eq!(crate::pdf_export::Receipt::reason(LOCAL_FOLDER), LOCAL_FOLDER);
    }

    #[test]
    fn b28_integrated_private_ancestor_and_ambiguous_identity_fail_closed() {
        let id = |volume, index| DirectoryId { volume, index };
        let protected = [id(10, 55), id(10, 56)];
        let dir = std::env::temp_dir();
        let mut folder = Folder {
            pins: vec![File::open(&dir).unwrap(), File::open(&dir).unwrap()],
            ids: vec![id(11, 55), id(11, 56)],
            stable: dir,
        };
        assert!(folder.exclude(protected).is_ok()); // same indices, different disk
        for ancestor in [protected[0], protected[1], id(10, 0), id(0, 77)] {
            folder.ids[0] = ancestor;
            assert!(folder.exclude(protected).is_err());
        }
        folder.ids[0] = id(10, 54);
        assert!(folder.exclude([id(10, 0), protected[1]]).is_err());
        assert!(folder.exclude(protected).is_ok());
    }
}
