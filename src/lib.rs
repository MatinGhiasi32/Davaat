//! Platform-free parts of NightInk: ink geometry, tool choice, palm rejection and storage.
//! Only `platform` draws or reads the pen. It is left out unless the `pen-prototype` feature is on.

#[cfg(all(not(windows), any(feature = "pen-prototype", feature = "pen-injection")))]
compile_error!("the pen-prototype and pen-injection features work only on Windows; leave them off here (see README.md)");

pub mod defaults;
pub mod gate;
pub mod ink;
pub mod library;
pub mod model;
pub mod optin;
pub mod page;
pub mod sqlite;
pub mod store;
pub mod tool;
#[cfg(all(windows, feature = "pen-prototype"))]
pub mod platform;
