//! Platform-free parts of NightInk: ink geometry, tool choice and palm rejection.
//! Nothing here touches Windows, so all of it can be unit tested.
pub mod defaults;
pub mod gate;
pub mod ink;
pub mod library;
pub mod model;
pub mod page;
pub mod sqlite;
pub mod store;
pub mod tool;
#[cfg(windows)]
pub mod platform;
