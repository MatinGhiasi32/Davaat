//! Platform-free parts of NightInk: ink geometry, tool choice, palm rejection and storage.
//! Only `platform` draws or reads the pen. It is left out unless the `pen-prototype` feature is on.

#[cfg(all(not(windows), any(feature = "pen-prototype", feature = "pen-injection")))]
compile_error!("the pen-prototype and pen-injection features work only on Windows; leave them off here (see README.md)");

pub mod backup;
pub mod defaults;
pub mod demo_bridge;
pub mod demo_presets;
pub mod demo_view;
pub mod editor;
pub mod export_layout;
pub mod export_pdf;
pub mod gate;
pub mod ink;
pub mod ink_display;
pub mod image_asset;
pub mod library;
mod lock;
pub mod model;
pub mod optin;
pub mod page;
pub mod page_edit;
pub mod sqlite;
pub mod store;
pub mod tool;

/// The standalone demo rejects dependency feature unification with either legacy pen target.
#[doc(hidden)]
pub const LEGACY_DESKTOP_FEATURES: bool = cfg!(any(feature = "pen-prototype", feature = "pen-injection"));
pub mod wal;
#[cfg(all(windows, feature = "pen-prototype"))]
pub mod platform;
