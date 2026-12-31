//! Standalone CPU-bitmap desktop demo. The actual Windows shell is opt-in and not part of
//! native headless validation; its pure lifecycle and bridge transport are.
#[cfg(all(feature = "nightink_demo", not(windows)))]
compile_error!("nightink_demo is only for Windows; headless tests must leave it off");
#[cfg(feature = "nightink_demo")]
const _: () = assert!(
    !nightink::LEGACY_DESKTOP_FEATURES,
    "build nightink_demo without either legacy pen feature"
);

pub use nightink::{defaults, demo_view, ink, tool};
#[cfg(test)]
use nightink::backup;
pub mod bridge_port;
#[cfg(test)]
mod bridge_port_tests;
pub mod demo_adapter;
pub mod demo_bitmap;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
mod picture;
#[cfg(all(windows, feature = "nightink_demo"))]
mod clipboard_image;
#[cfg(all(windows, feature = "nightink_demo"))]
mod demo_desktop;
#[cfg(all(windows, feature = "nightink_demo"))]
mod demo_input;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
mod demo_ui;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
mod system_prefs;
pub mod demo_lifecycle;
mod shape_tool;
mod ruler;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
mod guide_paint;
mod input_epoch;
pub mod launch_args;
#[cfg(all(windows, feature = "nightink_demo"))]
pub mod launcher;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(all(windows, feature = "nightink_demo"))]
mod local_library;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
mod local_policy;
mod paint_receipt;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
mod pdf_export;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
mod view_navigation;
#[cfg(test)]
mod pump_tests;
