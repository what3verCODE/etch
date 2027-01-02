//! Stateless import and image rendering shared by the desktop and command line.
mod caps;
mod destination;
mod fragments;
mod render;
pub use destination::write_new;
pub use etch_core::fonts;
pub use render::{
    ArchiveNames, EffectPreview, Export, Format, Region, Size, board_ids, effect_preview,
    preset_layers, save_presets,
};
pub mod penpot;
pub mod portable;
pub mod svg;

#[cfg(test)]
fn studio() -> etch_core::document::Document {
    serde_json::from_str(include_str!("../../core/tests/fixtures/studio.json"))
        .expect("studio fixture")
}
