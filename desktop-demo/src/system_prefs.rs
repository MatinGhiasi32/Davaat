//! Read-only system preferences. Keep native colours on error; honour an explicit animation opt-out.
#[cfg(all(windows, feature = "nightink_demo"))]
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

// HIGHCONTRASTW in windows 0.62.2, without enabling Win32_UI_Accessibility.
#[repr(C)]
struct HighContrast {
    size: u32,
    flags: u32,
    scheme: *mut u16,
}

#[cfg(all(windows, feature = "nightink_demo"))]
pub(crate) fn high_contrast() -> bool {
    const HCF_HIGHCONTRASTON: u32 = 1;
    let mut info = HighContrast { size: size_of::<HighContrast>() as u32, flags: 0, scheme: std::ptr::null_mut() };
    let read = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, info.size,
        Some(std::ptr::addr_of_mut!(info).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    read.is_err() || info.flags & HCF_HIGHCONTRASTON != 0
}

#[cfg(all(windows, feature = "nightink_demo"))]
pub(crate) fn animations_on() -> bool {
    let mut enabled = 0i32; // BOOL
    let read = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0,
        Some(std::ptr::addr_of_mut!(enabled).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    read.is_err() || enabled != 0
}

#[test]
fn title39_high_contrast_layout() {
    assert_eq!(std::mem::offset_of!(HighContrast, flags), 4);
    assert_eq!(std::mem::offset_of!(HighContrast, scheme), 8);
    assert_eq!(size_of::<HighContrast>(), 8 + size_of::<*mut u16>());
}
