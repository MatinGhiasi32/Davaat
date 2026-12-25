//! Source-only Windows preflight; runs on the launcher, never the event or SQLite lane.
//! Refuse unknown ownership/storage evidence. This is not an OS sandbox: administrators,
//! same-user processes and unadvertised sync/sharing cannot be classified or made safe here.
use crate::launch_args::RequestedLibrary;
use crate::local_policy::{
    self as policy, LibrarySet, BACKUPS, EDITOR_SENTINEL, HOME, JOURNAL, MARKER, NAME, SHM, WAL,
};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows::Win32::Security::{
    AclSizeInformation, EqualSid, GetAce, GetAclInformation, GetTokenInformation, IsValidSid,
    IsWellKnownSid, TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid, ACCESS_ALLOWED_ACE,
    ACE_HEADER, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    GetVolumeInformationByHandleW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
    QueryDosDeviceW, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_PINNED,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_UNPINNED, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    FILE_SHARE_WRITE, READ_CONTROL, VOLUME_NAME_GUID,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{
    FOLDERID_LocalAppData, SHGetKnownFolderPath, KF_FLAG_DEFAULT_PATH, KF_FLAG_DONT_VERIFY,
    KNOWN_FOLDER_FLAG,
};

#[must_use = "keep the pinned directories and app marker lock through owner settlement"]
pub struct LocalLibrary {
    path: PathBuf,
    _pins: Vec<File>,
    _ownership_lock: File,
}
impl LocalLibrary {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

type Check<T> = Result<T, &'static str>;
const DENY: u32 = FILE_ATTRIBUTE_DEVICE.0
    | FILE_ATTRIBUTE_ENCRYPTED.0
    | FILE_ATTRIBUTE_OFFLINE.0
    | FILE_ATTRIBUTE_PINNED.0
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0
    | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
    | FILE_ATTRIBUTE_REPARSE_POINT.0
    | FILE_ATTRIBUTE_UNPINNED.0;
const SHARE: u32 = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0; // Pin against rename, not against ordinary reads/writes.
const FLAGS: u32 =
    FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_NO_RECALL.0;

struct KernelHandle(HANDLE);
impl Drop for KernelHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}
struct Descriptor(PSECURITY_DESCRIPTOR);
impl Drop for Descriptor {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            let _ = unsafe { LocalFree(Some(HLOCAL(self.0 .0))) };
        }
    }
}
#[repr(align(8))]
struct TokenBytes([u8; 256]);
fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
fn utf16z(buf: &[u16]) -> Check<String> {
    let end = buf
        .iter()
        .position(|&w| w == 0)
        .filter(|n| *n > 0)
        .ok_or("Missing native path terminator")?;
    String::from_utf16(&buf[..end]).map_err(|_| "Invalid native path spelling")
}
fn known(default: bool) -> Check<String> {
    // DONT_VERIFY avoids following a redirected current location before the lexical comparison.
    let flags = KF_FLAG_DONT_VERIFY.0 | if default { KF_FLAG_DEFAULT_PATH.0 } else { 0 };
    let ptr =
        unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, KNOWN_FOLDER_FLAG(flags), None) }
            .map_err(|_| "LocalAppData location unavailable")?;
    // SHGetKnownFolderPath supplies a NUL-terminated, task-allocated PWSTR on success.
    let value = if ptr.is_null() {
        Err("LocalAppData location is null")
    } else {
        unsafe { ptr.to_string() }.map_err(|_| "LocalAppData is not valid Unicode")
    };
    unsafe { CoTaskMemFree(Some(ptr.0.cast())) };
    value
}
fn user_sid(bytes: &mut TokenBytes) -> Check<PSID> {
    let mut raw = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) }
        .map_err(|_| "Cannot inspect current user")?;
    let token = KernelHandle(raw);
    let mut size = 0;
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(bytes.0.as_mut_ptr().cast()),
            bytes.0.len() as u32,
            &mut size,
        )
    }
    .map_err(|_| "Cannot inspect current user SID")?;
    if (size as usize) < std::mem::size_of::<TOKEN_USER>() || size as usize > bytes.0.len() {
        return Err("User token format unsupported");
    }
    let sid = unsafe { (*bytes.0.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    if sid.0.is_null() || !unsafe { IsValidSid(sid) }.as_bool() {
        return Err("Invalid current user SID");
    }
    Ok(sid)
}
fn private(file: &File, user: PSID) -> Check<()> {
    let mut owner = PSID::default();
    let mut dacl = std::ptr::null_mut();
    let mut desc = Descriptor(PSECURITY_DESCRIPTOR::default());
    let result = unsafe {
        GetSecurityInfo(
            handle(file),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            Some(&mut desc.0),
        )
    };
    if result.0 != 0
        || owner.0.is_null()
        || unsafe { EqualSid(owner, user) }.is_err()
        || dacl.is_null()
        || desc.0 .0.is_null()
    {
        return Err("Demo storage must be owned by this user with a private ACL");
    }
    let mut size = ACL_SIZE_INFORMATION::default();
    unsafe {
        GetAclInformation(
            dacl,
            (&mut size as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    }
    .map_err(|_| "Cannot inspect storage ACL")?;
    if size.AceCount == 0 || size.AceCount > 128 {
        return Err("Storage ACL outside demo policy");
    }
    for i in 0..size.AceCount {
        let mut ace = std::ptr::null_mut();
        unsafe { GetAce(dacl, i, &mut ace) }.map_err(|_| "Cannot inspect storage access rule")?;
        if ace.is_null() {
            return Err("Invalid storage access rule");
        }
        // Win32 ordinary allow (0) and deny (1) ACEs only. Refuse unfamiliar types rather than
        // treating object/callback or other access rules as private. Even inherit-only allows count.
        let header = unsafe { &*ace.cast::<ACE_HEADER>() };
        match header.AceType {
            1 => continue,
            0 if usize::from(header.AceSize) >= std::mem::size_of::<ACCESS_ALLOWED_ACE>() + 4 => {}
            _ => return Err("Unsupported storage access rule"),
        }
        let ace = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
        let base = (&ace.SidStart as *const u32).cast::<u8>();
        // Bound the variable SID within this ordinary ACE before asking Windows to read it.
        let tail = usize::from(header.AceSize) - std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
        if tail < 8 || 8 + 4 * usize::from(unsafe { *base.add(1) }) > tail {
            return Err("Invalid storage rule identity");
        }
        let sid = PSID(base.cast_mut().cast());
        if !unsafe { IsValidSid(sid) }.as_bool()
            || !(unsafe { EqualSid(sid, user) }.is_ok()
                || unsafe { IsWellKnownSid(sid, WinLocalSystemSid) }.as_bool()
                || unsafe { IsWellKnownSid(sid, WinBuiltinAdministratorsSid) }.as_bool())
        {
            return Err("Storage grants access to another account or group");
        }
    }
    Ok(())
}
fn open_metadata(path: &Path, acl: bool) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0 | if acl { READ_CONTROL.0 } else { 0 })
        .share_mode(SHARE)
        .custom_flags(FLAGS)
        .open(path)
}
fn inspect(
    file: &File,
    spelling: &str,
    guid: &str,
    serial: Option<u32>,
    dir: bool,
) -> Check<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle(file), &mut info) }
        .map_err(|_| "Cannot inspect actual file identity")?;
    if info.dwFileAttributes & DENY != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0) != dir
        || serial.is_some_and(|serial| serial != info.dwVolumeSerialNumber)
        || (!dir && info.nNumberOfLinks != 1)
    {
        return Err("Unsupported, linked, redirected or synced file or directory");
    }
    let mut native = [0; 320];
    let n = unsafe {
        GetFinalPathNameByHandleW(
            handle(file),
            &mut native,
            // FILE_NAME_NORMALIZED is zero; only select the volume name form.
            VOLUME_NAME_GUID,
        )
    } as usize;
    if n == 0 || n >= native.len() {
        return Err("Cannot confirm actual volume and spelling");
    }
    let actual = String::from_utf16(&native[..n]).map_err(|_| "Invalid actual path spelling")?;
    let tail = spelling.get(3..).ok_or("Not an absolute DOS path")?;
    if !policy::exact_handle_path(&actual, guid, tail) {
        return Err("System resolved a different path or volume");
    }
    Ok(info)
}
fn volume(root: &str) -> Check<String> {
    let wdrive = wide(&root[..2]);
    let mut mapping = [0; 256];
    let n = unsafe { QueryDosDeviceW(PCWSTR(wdrive.as_ptr()), Some(&mut mapping)) } as usize;
    // Exactly one DOS-device mapping; aliases, virtual mappings and network names fail closed.
    if n < 3
        || n > mapping.len()
        || !policy::device_mapping(&utf16z(&mapping[..n])?)
        || mapping[..n].iter().position(|&ch| ch == 0) != Some(n - 2)
    {
        return Err("Not a direct local disk mapping");
    }
    let wroot = wide(root);
    let root_arg = PCWSTR(wroot.as_ptr());
    if unsafe { GetDriveTypeW(root_arg) } != 3
    /* DRIVE_FIXED */
    {
        return Err("Drive is not fixed and local");
    }
    let mut native = [0; 64];
    unsafe { GetVolumeNameForVolumeMountPointW(root_arg, &mut native) }
        .map_err(|_| "Volume has no local mount identity")?;
    let guid = utf16z(&native)?;
    if !guid.starts_with(r"\\?\Volume{") || !guid.ends_with("}\\") {
        return Err("Unsupported local volume identity");
    }
    Ok(guid)
}

pub fn validate(request: RequestedLibrary) -> Check<LocalLibrary> {
    let current = known(false)?;
    let default = known(true)?;
    let requested = request.path().to_str().ok_or("Non-Unicode path refused")?;
    let selected = policy::select(&current, &default, requested)
        .ok_or("Use the exact unredirected LocalAppData\\NightInkCpuDemoV1\\notes.db path")?;
    let root = &selected[..3];
    let guid = volume(root)?;
    let mut pins = Vec::new();
    let mut directory = PathBuf::from(root);
    let disk = open_metadata(&directory, false).map_err(|_| "Cannot pin fixed volume root")?;
    let disk_info = inspect(&disk, root, &guid, None, true)?;
    let serial = Some(disk_info.dwVolumeSerialNumber);
    let mut filesystem = [0; 32];
    unsafe {
        GetVolumeInformationByHandleW(handle(&disk), None, None, None, None, Some(&mut filesystem))
    }
    .map_err(|_| "Cannot inspect file system on actual volume")?;
    if utf16z(&filesystem)? != "NTFS" {
        return Err("Demo requires a fixed local NTFS volume");
    }
    pins.push(disk);
    let mut token_bytes = TokenBytes([0; 256]);
    let user = user_sid(&mut token_bytes)?; // borrowed from this launcher-stack buffer
    for part in current[3..].split('\\') {
        directory.push(part);
        let spelling = directory.to_str().ok_or("Unexpected path")?;
        let local = spelling == current;
        let file =
            open_metadata(&directory, local).map_err(|_| "Cannot pin LocalAppData ancestor")?;
        inspect(&file, spelling, &guid, serial, true)?;
        if local {
            private(&file, user)?;
        }
        pins.push(file);
    }
    let mut mount = [0; 260];
    let wcurrent = wide(&current);
    unsafe { GetVolumePathNameW(PCWSTR(wcurrent.as_ptr()), &mut mount) }
        .map_err(|_| "Cannot confirm profile mount root")?;
    if utf16z(&mount)? != root {
        return Err("Profile is on a different mount root");
    }

    directory.push(HOME);
    let fresh = match fs::create_dir(&directory) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
        Err(_) => return Err("Cannot create a fresh app-owned demo directory"),
    };
    let app = open_metadata(&directory, true).map_err(|_| "Cannot pin the app directory")?;
    let id = inspect(
        &app,
        directory.to_str().ok_or("Unexpected app path")?,
        &guid,
        serial,
        true,
    )?;
    private(&app, user)?;
    pins.push(app);

    let backups = directory.join(BACKUPS);
    if fresh {
        fs::create_dir(&backups).map_err(|_| "Cannot create a fresh demo backup directory")?;
    }
    let backup =
        open_metadata(&backups, true).map_err(|_| "Cannot pin the app backup directory")?;
    inspect(
        &backup,
        backups.to_str().ok_or("Unexpected backup directory")?,
        &guid,
        serial,
        true,
    )?;
    private(&backup, user)?;
    pins.push(backup);

    let marker_path = directory.join(MARKER);
    if !fresh {
        // Preflight and pin the marker before opening its data stream for lock/read access.
        let meta = open_metadata(&marker_path, true)
            .map_err(|_| "Missing or inaccessible app ownership marker; nothing opened")?;
        inspect(
            &meta,
            marker_path.to_str().ok_or("Unexpected marker path")?,
            &guid,
            serial,
            false,
        )?;
        private(&meta, user)?;
        pins.push(meta);
    }
    let marker_text = policy::marker(
        &guid,
        id.dwVolumeSerialNumber,
        id.nFileIndexHigh,
        id.nFileIndexLow,
    );
    let mut marker = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(fresh)
        .custom_flags(FLAGS)
        .share_mode(SHARE)
        .open(&marker_path)
        .map_err(|_| "Missing or inaccessible app ownership marker; nothing opened")?;
    inspect(
        &marker,
        marker_path.to_str().ok_or("Unexpected marker path")?,
        &guid,
        serial,
        false,
    )?;
    private(&marker, user)?;
    marker.try_lock().map_err(|_| {
        "Another demo is using this directory, or the ownership lock is unavailable"
    })?;
    if !fresh {
        let mut bytes = Vec::new();
        (&mut marker)
            .take(256)
            .read_to_end(&mut bytes)
            .map_err(|_| "Cannot check app ownership marker")?;
        if bytes != marker_text.as_bytes() {
            return Err("Unrecognized app ownership marker; nothing opened");
        }
    }

    // From here through admission the ownership lock serializes cooperating launchers. Reuse
    // the already inspected handle information; do not open data streams of the main/sidecars
    // or add a new SHM handle just to classify the set.
    let mut set = LibrarySet::default();
    let mut marker_seen = false;
    let mut backups_seen = false;
    for (i, entry) in fs::read_dir(&directory)
        .map_err(|_| "Cannot inspect the demo directory")?
        .enumerate()
    {
        let entry = entry.map_err(|_| "Cannot inspect demo entry")?;
        let name = entry.file_name();
        if i >= 8 {
            return Err("Unexpected items in the demo directory");
        }
        let name = match name.to_str() {
            Some(MARKER) if !marker_seen => {
                marker_seen = true;
                continue;
            }
            Some(BACKUPS) if !backups_seen => {
                backups_seen = true;
                continue;
            }
            Some(name @ (NAME | EDITOR_SENTINEL | WAL | SHM | JOURNAL)) => name,
            _ => return Err("Unexpected item in the demo directory; no SQLite open attempted"),
        };
        let path = entry.path();
        let file = open_metadata(&path, true).map_err(|_| "Cannot inspect demo file")?;
        let info = inspect(
            &file,
            path.to_str().ok_or("Unexpected demo filename")?,
            &guid,
            serial,
            false,
        )?;
        private(&file, user)?;
        let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
        set.record(name, size)?;
        if name == NAME {
            pins.push(file); // Preserve the inspected main identity, not SQLite's transient sidecars.
        }
    }
    if !marker_seen || !backups_seen {
        return Err("Demo ownership layout changed; no SQLite open attempted");
    }
    for (i, entry) in fs::read_dir(&backups)
        .map_err(|_| "Cannot inspect the demo backup directory")?
        .enumerate()
    {
        let entry = entry.map_err(|_| "Cannot inspect backup entry")?;
        if i >= 128 || !entry.file_name().to_str().is_some_and(policy::backup_name) {
            return Err("Unexpected demo backup names or count; nothing opened");
        }
        let path = entry.path();
        let file = open_metadata(&path, true).map_err(|_| "Cannot inspect demo backup file")?;
        inspect(
            &file,
            path.to_str().ok_or("Unexpected backup filename")?,
            &guid,
            serial,
            false,
        )?;
        private(&file, user)?;
        set.has_backup_entries = true;
    }
    let startup = policy::startup(fresh, &set)?;
    if startup == policy::Startup::Create {
        marker
            .write_all(marker_text.as_bytes())
            .and_then(|_| marker.sync_all())
            .map_err(|_| "Cannot establish app ownership marker")?;
    }
    // Only this admitted value may reach the launcher's Bridge::launch. Path pins and the
    // marker lock stay held through the owner's lifetime; non-cooperating writers are outside
    // the policy and no attempt is made to repair, remove or replay a sibling here.
    Ok(LocalLibrary {
        path: PathBuf::from(selected),
        _pins: pins,
        _ownership_lock: marker,
    })
}
