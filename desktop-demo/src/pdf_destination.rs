//! Save As selects exactly one new destination. Never overwrite or rename a user's file.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
#[path = "pdf_publish.rs"]
mod publish;

pub(crate) type Answer = Result<Option<Destination>, String>;

pub(crate) struct Dialog {
    pub(super) modal: Option<super::modal::Controller>,
    answer: mpsc::Receiver<Answer>,
    cancelled: Arc<AtomicBool>,
}

impl Dialog {
    pub(crate) fn new() -> (Self, mpsc::Sender<Answer>, Arc<AtomicBool>) {
        let (send, answer) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        (Self { modal: None, answer, cancelled: cancelled.clone() }, send, cancelled)
    }
    pub(crate) fn prepare(&mut self) -> super::modal::Setup {
        let (controller, setup) = super::modal::Controller::pair();
        self.modal = Some(controller);
        setup
    }
    pub(super) fn confirmed(&self) -> bool {
        self.modal.as_ref().is_some_and(|m| m.accepted())
    }
    pub(super) fn poll(&self) -> Option<Answer> {
        let result = match self.answer.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(_) => Err("Save As stopped".into()),
        };
        Some(if self.cancelled.load(Ordering::Acquire) { Ok(None) } else { result })
    }
    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}
impl Drop for Dialog {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Format {
    #[default]
    Pdf,
    Png,
}

impl Format {
    fn extension(self) -> &'static str { match self { Self::Pdf => "pdf", Self::Png => "png" } }
}

#[cfg(test)]
fn suggested(title: &str) -> String { suggest(title, Format::Pdf) }

pub(super) fn suggest(title: &str, format: Format) -> String {
    let extension = format.extension();
    let clean: String = title
        .chars()
        .take(100)
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    let mut name = clean.trim_matches([' ', '.']);
    if name.get(name.len().saturating_sub(4)..).is_some_and(|s| s.starts_with('.') && s[1..].eq_ignore_ascii_case(extension)) {
        name = &name[..name.len() - 4];
    }
    if name.is_empty() {
        format!("Notes.{extension}")
    } else if reserved(name) {
        format!("_{name}.{extension}")
    } else {
        format!("{name}.{extension}")
    }
}

fn reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        })
}

const EXISTS: &str = "File already exists. Choose a different name.";
pub(super) const LOCAL_FOLDER: &str = "Choose a local folder on a fixed NTFS drive.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DirectoryId {
    volume: u64,
    index: u64,
}

#[cfg(windows)]
impl DirectoryId {
    pub(crate) fn from_handle_info(info: &windows::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION) -> Self {
        Self {
            volume: info.dwVolumeSerialNumber.into(),
            index: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        }
    }
}

pub(crate) struct Destination {
    pub(super) format: Format,
    path: PathBuf,
    folder: publish::Folder,
}

fn failure(e: io::Error) -> String {
    if e.kind() == io::ErrorKind::AlreadyExists {
        return EXISTS.into();
    }
    #[cfg(windows)]
    if e.raw_os_error() == Some(32) {
        return "The file is open in another program.".into();
    }
    format!("PDF write failed: {e}")
}

impl Destination {
    /// Only the launcher has the identities of the two admitted, pinned
    /// directories. A different drive or path spelling is not an exclusion.
    pub(crate) fn outside_pinned_as(path: PathBuf, library: &Path, excluded: [DirectoryId; 2], format: Format)
        -> Result<Self, String>
    {
        let chosen = Self::outside_library_as(path, library, format)?;
        chosen.folder.exclude(excluded)?;
        Ok(chosen)
    }

    /// The launcher refuses unknown files in its private directory or
    /// backups. Resolve the parent (not the leaf) on the dialog lane so
    /// ordinary folder aliases cannot put a PDF or our temp file there.
    fn outside_library_as(path: PathBuf, library: &Path, format: Format) -> Result<Self, String> {
        let parent = path.parent().ok_or("Choose a folder for the PDF.")?;
        #[cfg(windows)]
        publish::check_drive(parent).map_err(|_| LOCAL_FOLDER)?;
        let folder = fs::canonicalize(parent).map_err(|_| LOCAL_FOLDER)?;
        let private = fs::canonicalize(library.parent().ok_or("Choose another folder.")?).map_err(failure)?;
        let chosen = Self::chosen_as(folder.join(path.file_name().ok_or("Choose a file.")?), format)?;
        chosen.folder.verify(&folder).map_err(failure)?;
        if folder.ancestors().any(|p| p.as_os_str().eq_ignore_ascii_case(private.as_os_str())) {
            return Err("Choose a folder outside the notes library.".into());
        }
        Ok(chosen)
    }

    /// Called off the pump, immediately after Save As returns. Do not silently
    /// append an extension after Windows returned a different name.
    fn chosen_as(path: PathBuf, format: Format) -> Result<Self, String> {
        if !path.is_absolute()
            || !path.extension().is_some_and(|s| s.eq_ignore_ascii_case(format.extension()))
            || format == Format::Png && path.file_name().and_then(|s| s.to_str()).is_none_or(|name| {
                reserved(name) || name.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
            })
            || path.components().any(|c| match c {
                Component::Normal(s) => s.to_string_lossy().contains(':'),
                Component::ParentDir => true,
                _ => false,
            })
        {
            return Err(match format {
                Format::Pdf => "Choose a PDF file ending in .pdf.",
                Format::Png => "Choose a PNG file ending in .png.",
            }.into());
        }
        let folder = publish::Folder::pin(path.parent().ok_or("Choose a folder for the PDF.")?)
            .map_err(|_| LOCAL_FOLDER)?;
        match fs::symlink_metadata(&path) {
            Ok(_) => return Err(EXISTS.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(failure(e)),
        }
        Ok(Self { format, path, folder })
    }
    pub(super) fn folder(&self) -> String {
        self.path
            .parent()
            .map(|p| p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned())
            .unwrap_or_default()
    }
    pub(crate) fn save(&self, bytes: &[u8]) -> Result<String, String> {
        self.write(|f| {
            f.write_all(bytes)?;
            f.sync_all()
        })
    }
    fn write(&self, write_and_sync: impl FnOnce(&mut File) -> io::Result<()>) -> Result<String, String> {
        // Only a successful create_new grants cleanup rights. Use a short
        // sibling name independent of the chosen (possibly maximum-size) name.
        // The DOS spelling is only for verification and display. Stage and
        // publish through the pinned volume, not a mutable drive mapping.
        let output = self.folder.stable.join(self.path.file_name().unwrap());
        for n in 0..128 {
            let temp = output.with_file_name(format!(".davaat-{}-{n}.tmp", std::process::id()));
            let parent = self.path.parent().unwrap();
            self.folder.verify(parent).map_err(failure)?;
            let mut file = match publish::create(&temp) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(failure(e)),
            };
            let written = write_and_sync(&mut file);
            let published = written
                .and_then(|_| self.folder.verify(parent))
                .and_then(|_| publish::commit(&file, &temp, &output))
                .map_err(|e| {
                    // Some filesystems report an occupied read-only leaf as
                    // access denied. This check is diagnostic, never permission.
                    if fs::symlink_metadata(&self.path).is_ok() {
                        EXISTS.into()
                    } else {
                        failure(e)
                    }
                });
            if let Err(why) = published {
                return Err(if publish::remove(&file, &temp).is_ok() {
                    why
                } else {
                    format!("PDF write failed; incomplete file may remain: {why}")
                });
            }
            return Ok(self.path.file_name().unwrap().to_string_lossy().into_owned());
        }
        Err("Could not create a temporary PDF file.".into())
    }
}

// Test-only fixtures. Production can construct a destination only through
// the shared canonical-parent and excluded-directory identity checks above.
#[cfg(test)]
impl Destination {
    pub(crate) fn chosen(path: PathBuf) -> Result<Self, String> { Self::chosen_as(path, Format::Pdf) }
    pub(crate) fn png_fixture(path: PathBuf) -> Result<Self, String> { Self::chosen_as(path, Format::Png) }
    fn outside_library(path: PathBuf, library: &Path) -> Result<Self, String> {
        Self::outside_library_as(path, library, Format::Pdf)
    }
    fn outside_pinned(path: PathBuf, library: &Path, excluded: [DirectoryId; 2]) -> Result<Self, String> {
        Self::outside_pinned_as(path, library, excluded, Format::Pdf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b28_output_must_be_the_confirmed_filename() {
        let folder = std::env::temp_dir().join("b28-chosen");
        fs::create_dir(&folder).unwrap();
        let chosen = folder.join("Chosen.pdf");
        let private = folder.join("library");
        let backups = private.join("backups");
        fs::create_dir_all(&backups).unwrap();
        let library = private.join("notes.db");
        assert!(Destination::outside_library(chosen.clone(), &library).is_ok());
        for dir in [&private, &backups] {
            assert!(Destination::outside_library(dir.join("danger.pdf"), &library).is_err());
        }
        fs::remove_dir_all(private).unwrap();
        let other = folder.join(format!(".davaat-{}-0.tmp", std::process::id()));
        fs::write(&other, b"another job").unwrap();
        let earlier = folder.join(format!(".nightink-{}-0.tmp", std::process::id()));
        fs::write(&earlier, b"earlier job").unwrap();
        let new = Destination::chosen(chosen.clone()).unwrap();
        assert_eq!(new.save(b"prior").unwrap(), "Chosen.pdf");
        assert!(new.save(b"not confirmed").is_err());
        assert_eq!(Destination::chosen(chosen.clone()).err().unwrap(), EXISTS);
        let spare = folder.join("second.pdf");
        let next = Destination::chosen(spare.clone()).unwrap();
        assert!(next
            .write(|f| {
                f.write_all(b"partial")?;
                Err(io::Error::other("disk full"))
            })
            .unwrap_err()
            .contains("disk full"));
        // A competitor creates the chosen leaf after all preflight checks,
        // immediately before the single atomic no-replace operation.
        assert_eq!(
            next.write(|f| {
                f.write_all(b"new")?;
                f.sync_all()?;
                fs::write(&spare, b"other")
            })
            .unwrap_err(),
            EXISTS
        );
        assert_eq!(fs::read(&spare).unwrap(), b"other");
        assert_eq!(fs::read(&chosen).unwrap(), b"prior");
        assert_eq!(fs::read(other).unwrap(), b"another job");
        assert_eq!(fs::read(earlier).unwrap(), b"earlier job");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 4);
        for bad in ["skip.txt", "notes.db:stream.pdf", "wrong.pdf.exe"] {
            assert!(Destination::chosen(folder.join(bad)).is_err());
        }
        assert!(Destination::chosen(folder.join("یادداشت.PDF")).is_ok());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn b28_suggested_title_is_a_leaf_not_a_path() {
        assert_eq!(suggested("یادداشت"), "یادداشت.pdf");
        assert_eq!(suggested("CON"), "_CON.pdf");
        assert_eq!(suggested("Plans.PDF"), "Plans.pdf");
        assert_eq!(suggested("../家/part:1"), "_家_part_1.pdf");
        assert_eq!(suggested("..."), "Notes.pdf");
    }
}

#[cfg(all(test, unix))]
mod b28_new_only {
    use super::*;
    fn root(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(name);
        fs::create_dir(&folder).unwrap();
        folder
    }
    // Validate the entire fixture before deleting a known name. Do not
    // sweep the parent, follow a substituted directory, or clean on panic.
    fn contains_only(dir: &Path, expected: &[&Path]) {
        assert!(fs::symlink_metadata(dir).unwrap().is_dir());
        let entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(entries.len(), expected.len());
        assert!(entries.iter().all(|p| expected.contains(&p.as_path())));
    }
    fn fixture_file(path: &Path) {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path).unwrap();
        assert!(meta.is_file() && meta.nlink() == 1);
    }
    #[test]
    fn b33_png_preserves_destination_identity_and_never_clobbers() {
        use std::os::unix::fs::MetadataExt;
        let dir = root("b33-png-new-only");
        let notes = dir.join("Notes");
        let backups = notes.join("backups");
        let docs = dir.join("Documents");
        let alias = dir.join("Other spelling");
        for path in [&notes, &backups, &docs, &alias] { fs::create_dir(path).unwrap(); }
        let library = notes.join("notes.db");
        let id = |folder: &Path| {
            let m = File::open(folder).unwrap().metadata().unwrap();
            DirectoryId { volume: m.dev(), index: m.ino() }
        };
        let excluded = [id(&notes), id(&backups)];
        let choose = |path| Destination::outside_pinned_as(path, &library, excluded, Format::Png);
        for private in [&notes, &backups] { assert!(choose(private.join("danger.png")).is_err()); }
        for ids in [[id(&alias), id(&backups)], [id(&notes), id(&alias)]] {
            assert!(Destination::outside_pinned_as(alias.join("danger.png"), &library, ids, Format::Png).is_err());
        }
        for bad in ["no.pdf", "private.db:stream.png", "fake.png.exe", "unnamed", "NUL.png", "LPT1.export.PNG"] {
            assert!(choose(docs.join(bad)).is_err());
        }
        assert_eq!(suggest("../家/part:1.PNG", Format::Png), "_家_part_1.png");
        assert_eq!(suggest("CON", Format::Png), "_CON.png");
        assert_eq!(suggest("...", Format::Png), "Notes.png");
        let path = docs.join("گزارش.PNG");
        let stage = choose(path.clone()).unwrap();
        assert!(stage.write(|f| {
            f.write_all(b"partial")?;
            Err(io::Error::other("synthetic disk full"))
        }).is_err());
        contains_only(&docs, &[]);
        assert_eq!(stage.write(|f| {
            f.write_all(b"complete")?;
            f.sync_all()?;
            fs::write(&path, b"other")
        }).unwrap_err(), EXISTS);
        assert_eq!(fs::read(&path).unwrap(), b"other");
        assert!(choose(path.clone()).is_err());
        contains_only(&docs, &[&path]);
        contains_only(&notes, &[&backups]);
        contains_only(&backups, &[]);
        contains_only(&alias, &[]);
        fixture_file(&path);
        drop(stage);
        fs::remove_file(path).unwrap();
        for path in [&docs, &backups, &notes, &alias, &dir] { fs::remove_dir(path).unwrap(); }
    }

    #[test]
    fn b28_integrated_alias_to_either_protected_directory_never_stages() {
        use std::os::unix::fs::MetadataExt;
        let dir = root("alias-check");
        // Model two other spellings: canonical names differ from the library
        // path, but the pinned identifiers are those of the selected folders.
        let named = dir.join("library");
        let aliases = [dir.join("other-name"), dir.join("other-backups-name")];
        let docs = dir.join("Documents");
        for path in [&named, &aliases[0], &aliases[1], &docs] {
            fs::create_dir(path).unwrap();
        }
        let library = named.join("notes.db");
        let excluded = aliases.each_ref().map(|path| {
            let m = File::open(path).unwrap().metadata().unwrap();
            DirectoryId { volume: m.dev(), index: m.ino() }
        });
        for alias in &aliases {
            let path = alias.join("private.pdf");
            assert!(Destination::outside_library(path.clone(), &library).is_ok()); // spelling alone would admit it
            let result = Destination::outside_pinned(path, &library, excluded).and_then(|d| d.save(b"must not write"));
            assert_eq!(result.unwrap_err(), "Choose a folder outside the notes library.");
            assert_eq!(fs::read_dir(alias).unwrap().count(), 0);
        }
        let normal = Destination::outside_pinned(docs.join("new.pdf"), &library, excluded).unwrap();
        assert_eq!(normal.folder(), "Documents");
        assert_eq!(normal.save(b"ok").unwrap(), "new.pdf");
        let output = docs.join("new.pdf");
        contains_only(&dir, &[&named, &aliases[0], &aliases[1], &docs]);
        for path in [&named, &aliases[0], &aliases[1]] { contains_only(path, &[]); }
        contains_only(&docs, &[&output]);
        fixture_file(&output);
        assert_eq!(fs::read(&output).unwrap(), b"ok");
        drop(normal);
        fs::remove_file(output).unwrap();
        for path in [&docs, &named, &aliases[0], &aliases[1], &dir] { fs::remove_dir(path).unwrap(); }
    }
    #[test]
    fn between_dialog_and_first_stat() {
        let dir = root("early");
        let path = dir.join("notes.pdf");
        fs::write(&path, b"other").unwrap();
        let result = Destination::chosen(path.clone()).and_then(|d| d.save(b"mine"));
        contains_only(&dir, &[&path]);
        fixture_file(&path);
        assert_eq!(fs::read(&path).unwrap(), b"other");
        assert_eq!(result.unwrap_err(), "File already exists. Choose a different name.");
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn substituted_parent_before_staging() {
        let dir = root("parent");
        let parent = dir.join("out");
        let private = dir.join("library");
        fs::create_dir(&parent).unwrap();
        fs::create_dir(&private).unwrap();
        let d = Destination::outside_library(parent.join("my.pdf"), &private.join("notes.db")).unwrap();
        fs::rename(&parent, dir.join("old")).unwrap();
        std::os::unix::fs::symlink(&private, &parent).unwrap();
        assert!(d.save(b"mine").is_err());
        let old = dir.join("old");
        contains_only(&dir, &[&parent, &private, &old]);
        contains_only(&old, &[]);
        contains_only(&private, &[]);
        assert_eq!(fs::read_dir(&private).unwrap().count(), 0);
        assert_eq!(fs::read_link(&parent).unwrap(), private);
        drop(d);
        fs::remove_file(parent).unwrap(); // unlink the fixture symlink itself
        fs::remove_dir(old).unwrap();
        fs::remove_dir(private).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    fn substitute(fail: bool) {
        let dir = root(if fail { "cleanup" } else { "publish" });
        let path = dir.join("new.pdf");
        let d = Destination::chosen(path.clone()).unwrap();
        let temp = dir.join(format!(".davaat-{}-0.tmp", std::process::id()));
        let result = d.write(|f| {
            f.write_all(b"mine")?;
            f.sync_all()?;
            fs::rename(&temp, dir.join("moved"))?;
            fs::write(&temp, b"other")?;
            if fail {
                Err(io::Error::other("write failed"))
            } else {
                Ok(())
            }
        });
        assert!(result.is_err() && !path.exists());
        let moved = dir.join("moved");
        contains_only(&dir, &[&temp, &moved]);
        fixture_file(&temp);
        fixture_file(&moved);
        assert_eq!(fs::read(&temp).unwrap(), b"other");
        assert_eq!(fs::read(&moved).unwrap(), b"mine");
        drop(d);
        fs::remove_file(temp).unwrap();
        fs::remove_file(moved).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn substituted_temp_never_published() {
        substitute(false);
    }
    #[test]
    fn substituted_temp_never_removed() {
        substitute(true);
    }
}
