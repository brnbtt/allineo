//! Platform-independent core of allineo.
//!
//! Everything in here is plain Rust so it can be unit tested on any machine:
//! the snapping engine, the geometry types and the `#[repr(C)]` layout of the
//! shared-memory block the app and the hook DLL use to talk to each other.

/// Names everything the app leaves on the PC: folder, registry entries, mutexes, shared memory.
/// Building with `ALLINEO_ID=allineo-preview` gives a copy that lives beside an installed allineo
/// without touching it; its magnet only acts on its own windows (see `docs/how-it-works.md`).
pub const ID: &str = match option_env!("ALLINEO_ID") {
    Some(id) => id,
    None => "allineo",
};
pub const PREVIEW: bool = option_env!("ALLINEO_ID").is_some();

pub mod bar;
pub mod config;
pub mod engine;
pub mod geom;
pub mod shared;
pub mod visible;

pub use config::Config;
pub use engine::Session;
pub use geom::{Insets, Rect};
