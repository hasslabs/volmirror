//! VolMirror's logic, kept apart from the tray and COM shell in `main.rs` so it
//! can be unit-tested. Each module mirrors one class of the C# version under
//! `src/VolMirror/`, and its tests port that class's xUnit tests.

pub mod apo_config;
pub mod autostart;
pub mod device_resolver;
pub mod fsutil;
pub mod mirror;
pub mod preamp;
pub mod preamp_writer;
pub mod registry;
pub mod settings;
pub mod watcher;

#[cfg(test)]
pub(crate) mod testutil;
