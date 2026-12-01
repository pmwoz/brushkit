//! Reading Krita brush files: presets (`.kpp`), MyPaint presets (`.myb`),
//! resource bundles (`.bundle`) and the GIMP tips Krita uses (`.gbr`,
//! `.gih`).
//!
//! The reader types only what a tip renderer needs: a preset's
//! `brush_definition` becomes a [`BrushDefinition`], and its embedded
//! resources become [`Resource`]s. Every other `<param>` of a preset stays in
//! [`KppPreset::params`] as Krita stores it, so curves, sensors, textures and
//! the settings of a masked brush are left to the consumer. The parser does
//! not depend on the paintop, so a preset of any paintop reads, with or
//! without a tip.
//!
//! [`draw_tip`] draws one preset's tip, a masked brush's included:
//! [`parse_brush_definition`] reads a `brush_definition` param such as
//! `MaskingBrush/Preset/brush_definition`.
//!
//! A preset's thumbnail is its own field, never its tip: the image of a
//! `.kpp`, or the `_prev.png` next to a `.myb` in a bundle.
//!
//! [`crate::preview`] previews these files. A `.bundle` gives one entry per
//! preset its manifest lists, in that order, and never its loose tips. A
//! `.kpp`, `.myb`, `.gbr` or `.gih` gives one entry. An entry is named as
//! Krita shows it: a `.kpp` preset by its `name` with underscores as spaces,
//! a MyPaint preset by its file name up to the first dot, a GIMP tip by its
//! header. A bundle's set name is the `dc:title` of its `meta.xml`.
//!
//! - An auto tip is drawn from its mask: circle or rectangle, with the
//!   default, soft or Gaussian falloff, its ratio, spikes and angle. A
//!   `roundmarker` preset, which has no `brush_definition`, draws a hard
//!   circle of its `diameter`.
//! - A file tip is found as [`Bundle::resolve_tip`] finds it, or among the
//!   resources a `.kpp` read on its own embeds. A PNG tip and a colour GIMP
//!   tip paint as Krita paints them as a mask, `(255 - gray) * alpha / 255`,
//!   so dark paints and white or transparent does not. A gray GIMP tip stores
//!   that coverage already. A `.gih` tip is drawn from its first cell. A tip
//!   the file does not carry is [`crate::UnavailableReason::MissingTip`].
//! - An SVG, Photoshop or text tip, or a tip type Krita does not know, is
//!   [`crate::UnavailableReason::UnsupportedTipKind`] with the type name.
//! - A preset of another paintop without a `brush_definition`, and every
//!   MyPaint preset, is [`crate::UnavailableReason::NoTipShape`] with its
//!   thumbnail.
//! - A preset in a bundle that does not read is a
//!   [`crate::UnavailableReason::Corrupt`] entry. A `.kpp`, `.myb`, `.gbr` or
//!   `.gih` that does not read fails the whole preview.
//!
//! The rules follow Krita 6.0.1's loaders, which also read Krita 5 files.
//! Every entry here parses untrusted bytes, so each size, count and dimension
//! is checked against a limit before anything is allocated from it.

mod brush;
mod bundle;
mod gimp;
mod kpp;
mod mask;
mod mypaint;
mod png_text;
mod preview;
mod xml;

pub(crate) use preview::{preview_bundle, preview_gbr, preview_gih, preview_kpp, preview_myb};

pub use brush::{
    parse_brush_definition, BrushDefinition, FileFormat, MaskFalloff, MaskGenerator, MaskShape, Tip,
};
pub use bundle::{
    Bundle, BundleMeta, BundleResource, Preset, TipSource, MAX_MANIFEST_BYTES, MAX_META_BYTES,
};
pub use gimp::{
    parse_gbr, parse_gih, GimpBrush, GimpHose, GimpPixels, MAX_GIH_CELLS, MAX_GIMP_DIMENSION,
};
pub use kpp::{
    parse_kpp, KppPreset, KppVersion, ParamValue, Resource, MAX_PRESET_FILE_BYTES,
    MAX_PRESET_PARAMS, MAX_PRESET_RESOURCES, MAX_PRESET_XML_BYTES,
};
pub use mypaint::{
    parse_myb, MyPaintPreset, MyPaintSetting, MAX_MYB_BYTES, MAX_MYPAINT_INPUTS,
    MAX_MYPAINT_POINTS, MAX_MYPAINT_SETTINGS,
};
pub use preview::draw_tip;

/// Why a Krita file did not read.
///
/// This enum is not `#[non_exhaustive]`, so a consumer can match every
/// variant. A new variant ships in a new minor version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KritaError {
    /// A size, count or dimension over a limit. `what` names it, and `size` is
    /// what the file declares or what was read before the reader stopped.
    TooLarge { what: String, size: u64, limit: u64 },
    /// The bytes do not follow the format. The message says where.
    Malformed(String),
    /// A version or kind the reader does not support, such as a `.kpp`
    /// version other than `2.2` and `5.0`.
    Unsupported(String),
    /// A bundle has no member of this name: `META-INF/manifest.xml`,
    /// `meta.xml`, or the preset a read asked for.
    MissingMember(String),
}

impl std::fmt::Display for KritaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KritaError::TooLarge { what, size, limit } => {
                write!(f, "{what} is {size}, over the limit of {limit}")
            }
            KritaError::Malformed(msg) | KritaError::Unsupported(msg) => f.write_str(msg),
            KritaError::MissingMember(name) => write!(f, "the bundle has no {name}"),
        }
    }
}

impl std::error::Error for KritaError {}

fn too_large(what: impl Into<String>, size: impl TryInto<u64>, limit: usize) -> KritaError {
    KritaError::TooLarge {
        what: what.into(),
        size: size.try_into().unwrap_or(u64::MAX),
        limit: limit as u64,
    }
}

fn malformed(msg: impl Into<String>) -> KritaError {
    KritaError::Malformed(msg.into())
}
