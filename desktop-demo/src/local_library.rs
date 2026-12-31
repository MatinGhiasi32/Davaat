//! Source-only Windows preflight; runs on the launcher, never the event or SQLite lane.
//! Refuse unknown ownership/storage evidence. This is not an OS sandbox: administrators,
//! same-user processes and unadvertised sync/sharing cannot be classified or made safe here.
use crate::launch_args::RequestedLibrary;
use crate::local_policy::{
    self as policy, acl, LibrarySet, BACKUPS, EDITOR_SENTINEL, HOME, JOURNAL, MARKER, NAME, SHM, WAL,
};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::{
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle},
};
use std::path::{Path, PathBuf};
use windows::core::{BOOL, HRESULT, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, ERROR_ALREADY_EXISTS, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows::Win32::Security::{
    AclSizeInformation, AddAccessAllowedAceEx, CreateWellKnownSid, EqualSid, GetAce,
    GetAclInformation, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
    GetSecurityDescriptorLength, GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor,
    IsValidAcl, IsValidSecurityDescriptor, IsValidSid, SetSecurityDescriptorControl,
    SetSecurityDescriptorDacl, SetSecurityDescriptorOwner, TokenUser, WinBuiltinAdministratorsSid,
    WinLocalSystemSid, ACE_FLAGS, ACE_HEADER, ACL, ACL_REVISION, ACL_SIZE_INFORMATION,
    CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SECURITY_DESCRIPTOR, SE_DACL_PROTECTED, SE_SELF_RELATIVE, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    CreateDirectoryW, CreateFileW, GetDriveTypeW, GetFileInformationByHandle,
    GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, GetVolumeNameForVolumeMountPointW,
    GetVolumePathNameW, QueryDosDeviceW, BY_HANDLE_FILE_INFORMATION, FILE_ALL_ACCESS,
    FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_ENCRYPTED,
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_PINNED, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_UNPINNED,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL,
    VOLUME_NAME_GUID,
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
    // Values only: the launcher retains all handles and sole custody.
    pub(crate) export_exclusions: [crate::pdf_export::DirectoryId; 2],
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
const SHARE: u32 = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0;
const LEAF_METADATA_ACCESS: u32 = READ_CONTROL.0 | FILE_READ_ATTRIBUTES.0;
const DIRECTORY_PIN_ACCESS: u32 = LEAF_METADATA_ACCESS | FILE_LIST_DIRECTORY.0;
const _: () = {
    // NT share accounting considers read data/execute, write data/append, and DELETE.
    const NT_SHARE_ACCOUNTED: u32 = 0x0001_0027;
    assert!(LEAF_METADATA_ACCESS == 0x0002_0080);
    assert!(DIRECTORY_PIN_ACCESS == 0x0002_0081);
    assert!(LEAF_METADATA_ACCESS & NT_SHARE_ACCOUNTED == 0);
    assert!(DIRECTORY_PIN_ACCESS & NT_SHARE_ACCOUNTED == FILE_LIST_DIRECTORY.0);
    assert!(SHARE == 3 && SHARE & FILE_SHARE_DELETE.0 == 0);
};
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
#[repr(align(8))]
struct SidBytes([u8; 68]); // SID header + up to fifteen subauthorities

struct Trustees {
    token: TokenBytes,
    system: SidBytes,
    admins: SidBytes,
}

fn inside(base: *const u8, len: usize, ptr: *const u8, need: usize) -> bool {
    (ptr as usize)
        .checked_sub(base as usize)
        .and_then(|offset| offset.checked_add(need))
        .is_some_and(|end| end <= len)
}

// The caller supplies the range of a live Win32 output buffer. Validate the SID's variable
// length before passing it to a Win32 SID function, including for deny entries and owners.
unsafe fn bounded_sid(sid: PSID, base: *const u8, len: usize) -> Check<usize> {
    let at = sid.0.cast::<u8>();
    if sid.0.is_null() || !inside(base, len, at, 8) {
        return Err("Unbounded storage rule identity");
    }
    let n = usize::from(unsafe { *at.add(1) });
    let bytes = 8 + n * 4;
    if n > 15 || !inside(base, len, at, bytes) || !unsafe { IsValidSid(sid) }.as_bool() {
        return Err("Invalid storage rule identity");
    }
    Ok(bytes)
}

impl Trustees {
    fn current() -> Check<Self> {
        let mut this = Self {
            token: TokenBytes([0; 256]),
            system: SidBytes([0; 68]),
            admins: SidBytes([0; 68]),
        };
        let mut raw = HANDLE::default();
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) }
            .map_err(|_| "Cannot inspect current user")?;
        let token = KernelHandle(raw);
        let mut size = 0;
        unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                Some(this.token.0.as_mut_ptr().cast()),
                this.token.0.len() as u32,
                &mut size,
            )
        }
        .map_err(|_| "Cannot inspect current user SID")?;
        if (size as usize) < std::mem::size_of::<TOKEN_USER>() || size as usize > this.token.0.len()
        {
            return Err("User token format unsupported");
        }
        // TOKEN_USER contains a pointer into this buffer. Validate it while the buffer has not
        // moved; do not retain its absolute pointer in the movable struct.
        let sid = unsafe { (*this.token.0.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let bytes = unsafe { bounded_sid(sid, this.token.0.as_ptr(), size as usize) }?;
        // Save the SID alone (at the aligned buffer start) before moving this value.
        let offset = sid.0 as usize - this.token.0.as_ptr() as usize;
        // The root-owner exception must not enter the ordinary trustee allowlist as User.
        if acl::is_trusted_installer_sid(&this.token.0[offset..offset + bytes]) {
            return Err("The Windows servicing identity cannot run the demo");
        }
        this.token.0.copy_within(offset..offset + bytes, 0);
        for (kind, buffer) in [
            (WinLocalSystemSid, &mut this.system),
            (WinBuiltinAdministratorsSid, &mut this.admins),
        ] {
            let mut size = buffer.0.len() as u32;
            let sid = PSID(buffer.0.as_mut_ptr().cast());
            unsafe { CreateWellKnownSid(kind, None, Some(sid), &mut size) }
                .map_err(|_| "Cannot construct trusted storage identity")?;
            if size as usize > buffer.0.len()
                || unsafe { bounded_sid(sid, buffer.0.as_ptr(), size as usize) }? != size as usize
            {
                return Err("Invalid trusted storage identity");
            }
        }
        Ok(this)
    }

    fn sids(&self) -> [PSID; 3] {
        [
            self.token.0.as_ptr(),
            self.system.0.as_ptr(),
            self.admins.0.as_ptr(),
        ]
        .map(|p| PSID(p.cast_mut().cast()))
    }

    fn classify(&self, sid: PSID) -> acl::Principal {
        use acl::Principal::*;
        self.sids()
            .into_iter()
            .zip([User, System, Administrators])
            .find_map(|(known, id)| unsafe { EqualSid(sid, known) }.is_ok().then_some(id))
            .unwrap_or(Other)
    }
}

fn check_acl(file: &File, ids: &Trustees, place: acl::Place) -> Check<()> {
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
        || desc.0 .0.is_null()
        || !unsafe { IsValidSecurityDescriptor(desc.0) }.as_bool()
    {
        return Err("Cannot verify storage security descriptor");
    }
    let mut control = 0;
    let mut revision = 0;
    unsafe { GetSecurityDescriptorControl(desc.0, &mut control, &mut revision) }
        .map_err(|_| "Cannot determine storage DACL control")?;
    if revision != SD_REVISION || control & SE_SELF_RELATIVE.0 == 0 {
        return Err("Unsupported storage security descriptor format");
    }
    let mut present = BOOL(0);
    let mut defaulted = BOOL(0);
    let mut actual_dacl = std::ptr::null_mut();
    unsafe { GetSecurityDescriptorDacl(desc.0, &mut present, &mut actual_dacl, &mut defaulted) }
        .map_err(|_| "Cannot verify actual storage DACL")?;
    if !present.as_bool() || dacl.is_null() || dacl != actual_dacl {
        return Err("Missing, null, or inconsistent storage DACL");
    }
    let base = desc.0 .0.cast::<u8>();
    let len = unsafe { GetSecurityDescriptorLength(desc.0) } as usize;
    if len > 128 * 1024
        || !inside(base, len, dacl.cast(), std::mem::size_of::<ACL>())
        || !dacl.is_aligned()
    {
        return Err("Invalid storage DACL bounds");
    }
    let owner_len = unsafe { bounded_sid(owner, base, len) }?;
    // bounded_sid checked the complete SID and extent within the live descriptor.
    let owner_bytes = unsafe { std::slice::from_raw_parts(owner.0.cast::<u8>(), owner_len) };
    let owner = acl::descriptor_owner(place, ids.classify(owner), owner_bytes);
    let acl_size = usize::from(unsafe { (*dacl).AclSize });
    if !inside(base, len, dacl.cast(), acl_size) || !unsafe { IsValidAcl(dacl) }.as_bool() {
        return Err("Unsupported or invalid storage DACL");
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
    let used = size.AclBytesInUse as usize;
    if size.AceCount == 0 || size.AceCount > 128 || used > acl_size {
        return Err("Storage ACL outside demo policy");
    }
    let mut rules = Vec::with_capacity(size.AceCount as usize);
    for i in 0..size.AceCount {
        let mut ace = std::ptr::null_mut();
        unsafe { GetAce(dacl, i, &mut ace) }.map_err(|_| "Cannot inspect storage access rule")?;
        let start = ace.cast::<u8>();
        let header = ace.cast::<ACE_HEADER>();
        if ace.is_null() || !header.is_aligned() || !inside(dacl.cast(), used, start, 8) {
            return Err("Invalid storage access rule");
        }
        let head = unsafe { &*header };
        let allow = acl::ordinary_ace(head.AceType)?;
        let n = usize::from(head.AceSize);
        if n < 16 || !inside(dacl.cast(), used, start, n) || !ace.cast::<u32>().is_aligned() {
            return Err("Invalid storage access rule size");
        }
        // Ordinary allow/deny ACEs have a four-byte header and a four-byte mask before the SID.
        let sid = PSID(unsafe { start.add(8) }.cast());
        if unsafe { bounded_sid(sid, start, n) }? != n - 8 {
            return Err("Ambiguous storage rule identity layout");
        }
        rules.push(acl::Rule {
            allow,
            trustee: ids.classify(sid),
            mask: unsafe { *start.add(4).cast::<u32>() },
            flags: head.AceFlags,
        });
    }
    acl::check(place, owner, control & SE_DACL_PROTECTED.0 != 0, &rules)
}

// SECURITY_DESCRIPTOR_REVISION (winnt.h). A stack-owned absolute descriptor and ACL are
// passed only to CreateDirectoryW; the OS copies their contents synchronously on creation.
const SD_REVISION: u32 = 1;
#[repr(align(8))]
struct AclBytes([u8; 8 + 3 * (8 + 68)]);

fn create_private_root(path: &str, ids: &Trustees) -> Check<bool> {
    debug_assert_eq!(acl::FILE_ALL, FILE_ALL_ACCESS.0);
    debug_assert_eq!(
        u32::from(acl::TO_DESCENDANTS),
        OBJECT_INHERIT_ACE.0 | CONTAINER_INHERIT_ACE.0
    );
    let mut bytes = AclBytes([0; 8 + 3 * (8 + 68)]);
    let acl = bytes.0.as_mut_ptr().cast::<ACL>();
    let mut descriptor = SECURITY_DESCRIPTOR::default();
    let desc = PSECURITY_DESCRIPTOR((&mut descriptor as *mut SECURITY_DESCRIPTOR).cast());
    let [user, system, admins] = ids.sids();
    unsafe {
        InitializeAcl(acl, bytes.0.len() as u32, ACL_REVISION)
            .map_err(|_| "Cannot author private app DACL")?;
        for sid in [user, system, admins] {
            AddAccessAllowedAceEx(
                acl,
                ACL_REVISION,
                ACE_FLAGS(OBJECT_INHERIT_ACE.0 | CONTAINER_INHERIT_ACE.0),
                FILE_ALL_ACCESS.0,
                sid,
            )
            .map_err(|_| "Cannot author private app access rule")?;
        }
        InitializeSecurityDescriptor(desc, SD_REVISION)
            .map_err(|_| "Cannot author app security descriptor")?;
        SetSecurityDescriptorOwner(desc, Some(user), false)
            .map_err(|_| "Cannot set user on new app security descriptor")?;
        SetSecurityDescriptorDacl(desc, true, Some(acl), false)
            .map_err(|_| "Cannot set private DACL on new app security descriptor")?;
        SetSecurityDescriptorControl(desc, SE_DACL_PROTECTED, SE_DACL_PROTECTED)
            .map_err(|_| "Cannot protect new app DACL from parent inheritance")?;
    }
    let attrs = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: desc.0,
        bInheritHandle: BOOL(0),
    };
    let path = wide(path);
    // Never create under the default ACL and repair later. AlreadyExists is inspected as-is.
    match unsafe { CreateDirectoryW(PCWSTR(path.as_ptr()), Some(&attrs)) } {
        Ok(()) => Ok(true),
        Err(e) if e.code() == HRESULT::from_win32(ERROR_ALREADY_EXISTS.0) => Ok(false),
        Err(_) => Err("Cannot atomically create a fresh private demo directory"),
    }
}

fn open_metadata(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(LEAF_METADATA_ACCESS)
        .share_mode(SHARE)
        .custom_flags(FLAGS)
        .open(path)
}
// A metadata-only open does not participate in NT share accounting. LIST_DIRECTORY
// does, so withholding FILE_SHARE_DELETE actually pins this existing directory against
// a conflicting delete/rename open. Do not retry with metadata-only access on failure.
fn open_directory_pin(path: &Path) -> Check<File> {
    let text = path.to_str().ok_or("Non-Unicode directory path")?;
    if text.contains('\0') {
        return Err("NUL in directory path");
    }
    let path = wide(text);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            DIRECTORY_PIN_ACCESS,
            FILE_SHARE_MODE(SHARE),
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(FLAGS),
            None,
        )
    }
    .map_err(|_| "Cannot obtain directory listing/no-delete-share handle")?;
    // CreateFileW returned a valid handle owned by this invocation.
    Ok(unsafe { File::from_raw_handle(handle.0) })
}
pub(crate) fn inspect(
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
pub(crate) fn volume(root: &str) -> Check<String> {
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

// These are existing, opened objects, not a path ACL over a prospective Users directory.
// A foreign FILE_ADD_SUBDIRECTORY on the volume root can add an unrelated sibling, not
// delete/replace this Users object. The checks reject foreign DELETE_CHILD on the root and
// DELETE on Users, and Users was opened without FILE_SHARE_DELETE. Both handles stay pinned.
fn pin_users_then_check_root(
    disk: &File,
    disk_info: &BY_HANDLE_FILE_INFORMATION,
    root: &str,
    guid: &str,
    ids: &Trustees,
) -> Check<(PathBuf, File)> {
    let directory = Path::new(root).join("Users");
    let spelling = directory.to_str().ok_or("Unexpected Users path")?;
    let users = open_directory_pin(&directory).map_err(|_| "Cannot pin existing Users directory")?;
    let actual = inspect(
        &users,
        spelling,
        guid,
        Some(disk_info.dwVolumeSerialNumber),
        true,
    )?;
    let file_id = (actual.nFileIndexHigh, actual.nFileIndexLow);
    if file_id == (0, 0) || file_id == (disk_info.nFileIndexHigh, disk_info.nFileIndexLow) {
        return Err("Cannot confirm distinct Users directory identity");
    }
    check_acl(&users, ids, acl::Place::Ancestor)?;
    check_acl(disk, ids, acl::Place::VolumeRootAfterPinnedUsers)?;
    Ok((directory, users))
}

pub fn validate(request: RequestedLibrary) -> Check<LocalLibrary> {
    let current = known(false)?;
    let default = known(true)?;
    let requested = request.path().to_str().ok_or("Non-Unicode path refused")?;
    let selected = policy::select(&current, &default, requested)
        .ok_or("Use Davaat's original notes.db path in LocalAppData. Redirected folders are not supported.")?;
    let root = &selected[..3];
    let guid = volume(root)?;
    let mut pins = Vec::new();
    let disk = open_directory_pin(Path::new(root)).map_err(|_| "Cannot pin fixed volume root")?;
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
    let ids = Trustees::current()?;
    let below_users = current[3..]
        .strip_prefix("Users\\")
        .ok_or("LocalAppData is not below the exact Users directory")?;
    let (mut directory, users) = pin_users_then_check_root(&disk, &disk_info, root, &guid, &ids)?;
    pins.push(disk);
    pins.push(users);
    for part in below_users.split('\\') {
        directory.push(part);
        let spelling = directory.to_str().ok_or("Unexpected path")?;
        let file = open_directory_pin(&directory).map_err(|_| "Cannot pin LocalAppData ancestor")?;
        inspect(&file, spelling, &guid, serial, true)?;
        check_acl(&file, &ids, acl::Place::Ancestor)?;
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
    let fresh = create_private_root(directory.to_str().ok_or("Unexpected app path")?, &ids)?;
    let app = open_directory_pin(&directory).map_err(|_| "Cannot pin the app directory")?;
    let id = inspect(
        &app,
        directory.to_str().ok_or("Unexpected app path")?,
        &guid,
        serial,
        true,
    )?;
    check_acl(&app, &ids, acl::Place::Root)?;
    pins.push(app);

    let backups = directory.join(BACKUPS);
    if fresh {
        fs::create_dir(&backups).map_err(|_| "Cannot create a fresh demo backup directory")?;
    }
    let backup =
        open_directory_pin(&backups).map_err(|_| "Cannot pin the app backup directory")?;
    let backup_id = inspect(
        &backup,
        backups.to_str().ok_or("Unexpected backup directory")?,
        &guid,
        serial,
        true,
    )?;
    check_acl(&backup, &ids, acl::Place::BackupDirectory)?;
    pins.push(backup);

    let marker_path = directory.join(MARKER);
    if !fresh {
        // Inspect marker metadata before opening its data stream for lock/read access.
        let meta = open_metadata(&marker_path)
            .map_err(|_| "Missing or inaccessible app ownership marker; nothing opened")?;
        inspect(
            &meta,
            marker_path.to_str().ok_or("Unexpected marker path")?,
            &guid,
            serial,
            false,
        )?;
        check_acl(&meta, &ids, acl::Place::PrivateFile)?;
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
    check_acl(&marker, &ids, acl::Place::PrivateFile)?;
    marker.try_lock().map_err(|_| {
        "Davaat is already open or still finishing a PDF. Wait a few seconds and start it again."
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
        let file = open_metadata(&path).map_err(|_| "Cannot inspect demo file")?;
        let info = inspect(
            &file,
            path.to_str().ok_or("Unexpected demo filename")?,
            &guid,
            serial,
            false,
        )?;
        check_acl(&file, &ids, acl::Place::PrivateFile)?;
        let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
        set.record(name, size)?;
        if name == NAME {
            pins.push(file); // Retain the inspected main identity, without adding file content access.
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
        let file = open_metadata(&path).map_err(|_| "Cannot inspect demo backup file")?;
        inspect(
            &file,
            path.to_str().ok_or("Unexpected backup filename")?,
            &guid,
            serial,
            false,
        )?;
        check_acl(&file, &ids, acl::Place::PrivateFile)?;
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
        export_exclusions: [&id, &backup_id].map(crate::pdf_export::DirectoryId::from_handle_info),
        _ownership_lock: marker,
    })
}
