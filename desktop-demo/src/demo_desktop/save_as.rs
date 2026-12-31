//! The owner's GetMessage loop must keep draining ink and close replies.
//! Only this separate STA enters the shell's modal loop. Never move a COM
//! interface across threads, or call the editor from a dialog callback.
use crate::pdf_export::{modal::Setup, Destination, Format};
use std::cell::RefCell;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use windows::core::{w, HRESULT, PCWSTR};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    Common::COMDLG_FILTERSPEC, FOLDERID_Documents, FileSaveDialog, IFileDialog, IFileSaveDialog, IShellItem,
    SHGetKnownFolderItem, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_NOTESTFILECREATE, FOS_OVERWRITEPROMPT,
    FOS_PATHMUSTEXIST, FOS_STRICTFILETYPES, KF_FLAG_DEFAULT, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

const CANCELLED: HRESULT = HRESULT::from_win32(ERROR_CANCELLED.0);
thread_local! {
    static SHOWING: RefCell<Option<(IFileDialog, Arc<AtomicBool>)>> = const { RefCell::new(None) };
}
pub(super) struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}
struct Timer(usize);
impl Drop for Timer {
    fn drop(&mut self) {
        let _ = unsafe { KillTimer(None, self.0) };
        SHOWING.with(|slot| slot.take());
    }
}
unsafe extern "system" fn check_close(_: HWND, _: u32, _: usize, _: u32) {
    let _ = SHOWING.try_with(|slot| {
        let current = slot
            .try_borrow()
            .ok()
            .and_then(|s| s.as_ref().filter(|(_, cancel)| cancel.load(Ordering::Acquire)).map(|(d, _)| d.clone()));
        if let Some(d) = current {
            let _ = unsafe { d.Close(CANCELLED) };
        }
    });
}

fn choose(setup: Setup, title: &str, format: Format, cancel: Arc<AtomicBool>) -> windows::core::Result<Option<PathBuf>> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        let (heading, label, pattern, extension) = match format {
            Format::Pdf => (w!("Davaat — Save As"), w!("PDF (*.pdf)"), w!("*.pdf"), w!("pdf")),
            Format::Png => (w!("Save page as picture"), w!("PNG picture (*.png)"), w!("*.png"), w!("png")),
        };
        dialog.SetTitle(heading)?;
        dialog.SetOptions(
            (dialog.GetOptions()? & !FOS_OVERWRITEPROMPT)
                | FOS_FORCEFILESYSTEM
                | FOS_STRICTFILETYPES
                | FOS_PATHMUSTEXIST
                | FOS_NOCHANGEDIR
                | FOS_NOTESTFILECREATE,
        )?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: label, pszSpec: pattern }])?;
        dialog.SetFileTypeIndex(1)?;
        dialog.SetDefaultExtension(extension)?;
        let name: Vec<_> = title.encode_utf16().chain([0]).collect();
        dialog.SetFileName(PCWSTR(name.as_ptr()))?;
        // Unlike SetFolder, SetDefaultFolder preserves Windows' last location.
        if let Ok(documents) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_Documents, KF_FLAG_DEFAULT, None) {
            let _ = dialog.SetDefaultFolder(&documents);
        }
        show(&dialog, Some(setup), cancel)
    }
}

// The Open dialog uses the same STA cancellation timer as Save As. Its owner
// gate is already closed before launch; only Save As has a setup handshake.
pub(super) fn show(dialog: &IFileDialog, setup: Option<Setup>, cancel: Arc<AtomicBool>)
    -> windows::core::Result<Option<PathBuf>>
{
    unsafe {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        let timer = SetTimer(None, 0, 100, Some(check_close));
        if timer == 0 {
            return Err(windows::core::Error::from_thread());
        }
        let timer = Timer(timer);
        SHOWING.with(|s| s.replace(Some((dialog.clone(), cancel.clone()))));
        if setup.as_ref().is_some_and(|s| !s.ready()) || cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        // The UI thread owns its own modality. No borrowed HWND, nested
        // editor pump or cross-thread EnableWindow, even during teardown.
        let result = dialog.Show(None);
        if setup.is_some_and(|s| !s.returned(result.is_ok())) {
            return Ok(None);
        }
        drop(timer);
        if cancel.load(Ordering::Acquire) || result.as_ref().is_err_and(|e| e.code() == CANCELLED) {
            return Ok(None);
        }
        result?;
        let raw = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(OsString::from_wide(raw.as_wide()));
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(Some(path))
    }
}

pub(super) fn open(
    setup: Setup,
    title: String,
    format: Format,
    library: PathBuf,
    excluded: [crate::pdf_export::DirectoryId; 2],
    send: std::sync::mpsc::Sender<Result<Option<Destination>, String>>,
    cancel: Arc<AtomicBool>,
) {
    // Never format shell errors: the receipt is fixed and needs no COM diagnostics.
    const FAILED: &str = "Save As could not open. Try again.";
    let failure = send.clone();
    if std::thread::Builder::new().name("nightink-save-as".into()).spawn(move || {
        let result = choose(setup, &title, format, cancel)
            .map_err(|_| FAILED.to_owned())
            .and_then(|path| path.map(|p| Destination::outside_pinned_as(p, &library, excluded, format)).transpose());
        let _ = send.send(result);
    }).is_err() {
        let _ = failure.send(Err(FAILED.to_owned()));
    }
}
