//! Read-only Ctrl+V. No bitmap handles or clipboard-owned storage escape this call.
use nightink::image_asset::{parse_dib, Picture, TOO_LARGE};
use windows::Win32::Foundation::{HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;

pub fn sequence() -> u32 { unsafe { GetClipboardSequenceNumber() } }

pub fn read(hwnd: HWND) -> Result<Option<Picture>, &'static str> {
    // GetClipboardData may send messages for delayed rendering. The caller rechecks
    // its painted page after CloseClipboard, before staging an edit.
    unsafe {
        OpenClipboard(Some(hwnd)).map_err(|_| "Clipboard busy; try again")?;
        let mut result = Ok(None);
        for format in [CF_DIBV5, CF_DIB] {
            let Ok(handle) = GetClipboardData(format) else { continue };
            let memory = HGLOBAL(handle.0);
            let len = GlobalSize(memory);
            if len > 65_000_000 {
                result = Err(TOO_LARGE);
                break;
            }
            let data = GlobalLock(memory);
            if data.is_null() {
                continue;
            }
            // GlobalSize bounds this locked byte slice. The parser never retains it.
            result = parse_dib(std::slice::from_raw_parts(data.cast(), len)).map(Some);
            let _ = GlobalUnlock(memory);
            if result.is_ok() || result == Err(TOO_LARGE) {
                break;
            }
        }
        let _ = CloseClipboard();
        result
    }
}
