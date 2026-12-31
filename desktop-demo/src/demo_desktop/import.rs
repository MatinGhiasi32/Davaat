//! The only camera operation is a shell activation of Windows Camera. Only
//! a second painted user command can read the Camera Roll. No HWND or COM
//! object crosses threads; the owner keeps pumping ink and close requests.
use super::{save_as, DesktopPort, EnableWindow, GetFocus, PaintTag, Shell, Status, CB, HWND};
use crate::picture::{self, Format, Image, Source, Target, INVALID};
use nightink::image_asset::Picture;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc};
use std::time::SystemTime;
use windows::core::{w, PCWSTR};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICBmpDecoder, CLSID_WICImagingFactory, CLSID_WICJpegDecoder, CLSID_WICPngDecoder,
    GUID_WICPixelFormat32bppPBGRA, IWICBitmapDecoder, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    Common::COMDLG_FILTERSPEC, FileOpenDialog, IFileOpenDialog, IShellItem, FOLDERID_CameraRoll,
    FOLDERID_Pictures, FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, KF_FLAG_DEFAULT, SHGetKnownFolderItem,
    SHGetKnownFolderPath, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

enum Outcome { Cancel, Camera(SystemTime), Pixels(Picture) }

pub(super) struct Job {
    target: Target,
    source: Source,
    reply: mpsc::Receiver<Result<Outcome, &'static str>>,
    cancel: Arc<AtomicBool>,
    choosing: Arc<AtomicBool>,
}
impl Drop for Job {
    fn drop(&mut self) { self.cancel.store(true, Ordering::Release); }
}

impl<P: DesktopPort> Shell<P> {
    pub(super) fn choosing_picture(&self) -> bool {
        self.import.as_ref().is_some_and(|job| job.choosing.load(Ordering::Acquire))
    }

    pub(super) fn start_picture(&mut self, hwnd: HWND, tag: PaintTag, source: Source) {
        if self.import.is_some() || !self.pdf.idle_for_study() || self.modal_disabled
            || self.navigation.active() || self.navigation.holding_control() || unsafe { GetFocus() } != hwnd
            || self.picker_layout().is_none() { return; }
        if let Source::Latest(since) = source {
            if self.browser.camera_since != Some(since) { return; }
        }
        let Some(target) = Target::capture(&self.life, tag) else { return };
        let gallery = source == Source::Gallery;
        if gallery {
            self.release_capture(hwnd, false);
            self.stop_navigation();
            self.modal_disabled = true;
            let _ = unsafe { EnableWindow(hwnd, false) };
            if !CB.with(|cb| cb.modal_gate.get().disabled()) || self.picker_layout().is_none() {
                self.restore_modal(hwnd);
                return;
            }
        }
        let (send, reply) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let choosing = Arc::new(AtomicBool::new(gallery));
        self.import = Some(Job { target, source, reply, cancel: cancel.clone(), choosing: choosing.clone() });
        // A failed spawn or worker panic disconnects the channel. The next
        // timer tick restores the window and reports a fixed, path-free error.
        let _ = std::thread::Builder::new().name("davaat-picture".into()).spawn(move || {
            let _ = send.send(load(source, cancel, &choosing));
        });
    }

    pub(super) fn poll_picture(&mut self, hwnd: HWND) {
        let Some(job) = &self.import else { return };
        let result = match job.reply.try_recv() {
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(INVALID),
        };
        let job = self.import.take().unwrap();
        if job.source == Source::Gallery && !self.pdf.picking() { self.restore_modal(hwnd); }
        if matches!(job.source, Source::Latest(_)) { self.browser.camera_since = None; }
        if CB.with(|cb| cb.close.get() || cb.destroyed.get() || cb.cancel_dialog.get()) { return; }
        self.browser.status = match result {
            Ok(Outcome::Cancel) => return,
            Ok(Outcome::Camera(since)) => {
                self.browser.camera_since = Some(since);
                Status::Info("Take a photo, then tap Add photo")
            }
            Ok(Outcome::Pixels(picture)) => {
                if self.browser.can_change(&mut self.life) && !self.browser.studying()
                    && !self.browser.transferring() && !self.navigation.active()
                    && self.pdf.idle_for_study() && self.picker_layout().is_some()
                {
                    self.imported = job.target.insert(&mut self.life, picture);
                    if self.imported.is_some() {
                        self.browser.status = Status::default();
                        return;
                    }
                }
                Status::Info("Page changed. Try Picture again.")
            }
            Err(why) => Status::Warning(why),
        };
        self.dirty = true;
    }
}

fn choose(cancel: Arc<AtomicBool>) -> windows::core::Result<Option<PathBuf>> {
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(w!("Insert picture"))?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST
            | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR | FOS_DONTADDTORECENT)?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("Pictures (JPEG, PNG, BMP)"), pszSpec: w!("*.jpg;*.jpeg;*.jfif;*.png;*.bmp"),
        }])?;
        if let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None) {
            let _ = dialog.SetFolder(&folder);
        }
        save_as::show(&dialog, None, cancel)
    }
}

fn load(source: Source, cancel: Arc<AtomicBool>, choosing: &AtomicBool) -> Result<Outcome, &'static str> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().map_err(|_| INVALID)?;
    let _apartment = save_as::Apartment;
    if cancel.load(Ordering::Acquire) { return Ok(Outcome::Cancel); }
    let path = match source {
        Source::Camera => {
            let since = SystemTime::now();
            let app = unsafe { ShellExecuteW(None, w!("open"), w!("microsoft.windows.camera:"),
                PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
            if app.0 as isize <= 32 { return Err("Can't open Camera. Try Picture."); }
            return Ok(Outcome::Camera(since));
        }
        Source::Latest(since) => {
            let folder = unsafe {
                let raw = SHGetKnownFolderPath(&FOLDERID_CameraRoll, KF_FLAG_DEFAULT, None)
                    .map_err(|_| "Can't find Camera Roll. Try Picture.")?;
                let path = PathBuf::from(OsString::from_wide(raw.as_wide()));
                CoTaskMemFree(Some(raw.0.cast()));
                path
            };
            picture::latest(&folder, since)?
        }
        Source::Gallery => {
            let path = choose(cancel.clone());
            choosing.store(false, Ordering::Release);
            let Some(path) = path.map_err(|_| "Can't open Pictures")? else { return Ok(Outcome::Cancel) };
            path
        }
    };
    if cancel.load(Ordering::Acquire) { return Ok(Outcome::Cancel); }
    picture::read(&path, decode).map(Outcome::Pixels)
}

// In-box CPU codecs only, no shell thumbnails, format discovery or third-party
// decoder selection. The byte slice outlives the stream and every derived COM
// object. WIC scales to the bounded output before CopyPixels allocates in Rust.
fn decode(bytes: &[u8], image: Image) -> Result<Picture, &'static str> {
    let (w,h) = image.scaled;
    let mut buffer = Vec::new();
    let len = (w*h*4) as usize;
    buffer.try_reserve_exact(len).map_err(|_| INVALID)?;
    buffer.resize(len, 0);
    let mut copy = || -> windows::core::Result<bool> {
        unsafe {
            let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let stream = factory.CreateStream()?;
            stream.InitializeFromMemory(bytes)?;
            let class = match image.format {
                Format::Jpeg => CLSID_WICJpegDecoder,
                Format::Png => CLSID_WICPngDecoder,
                Format::Bmp => CLSID_WICBmpDecoder,
            };
            let decoder: IWICBitmapDecoder = CoCreateInstance(&class, None, CLSCTX_INPROC_SERVER)?;
            decoder.Initialize(&stream, WICDecodeMetadataCacheOnDemand)?;
            let frame = decoder.GetFrame(0)?;
            let (mut width, mut height) = (0,0);
            frame.GetSize(&mut width, &mut height)?;
            if (width,height) != image.original { return Ok(false); }
            let converter = factory.CreateFormatConverter()?;
            converter.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone,
                None, 0., WICBitmapPaletteTypeCustom)?;
            let scaler;
            let source: &IWICBitmapSource = if image.scaled != image.original {
                scaler = factory.CreateBitmapScaler()?;
                scaler.Initialize(&converter, w, h, WICBitmapInterpolationModeFant)?;
                &scaler
            } else { &converter };
            source.CopyPixels(std::ptr::null(), w*4, &mut buffer)?;
            Ok(true)
        }
    };
    if !copy().map_err(|_| INVALID)? { return Err(INVALID); }
    image.upright(buffer)
}

#[cfg(test)]
pub(crate) fn decode_fixture(bytes: &[u8], image: Image) -> Picture {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().unwrap();
    let _apartment = save_as::Apartment;
    decode(bytes, image).unwrap()
}
