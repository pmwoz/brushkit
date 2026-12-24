//! Pure Rust reader for Adobe Photoshop .abr brush files.
//!
//! Supports ABR versions 1 and 2 (legacy entry stream, Photoshop 6 to CS) and
//! 6, 7, 9 and 10 (8BIM block-based format, Photoshop CS and later).
//! Extracts brush tip bitmaps, names, and raw descriptors.
//! Reading only: no writer, no filesystem access — `parse_abr` takes bytes and
//! returns pure data structs for downstream use.
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented
    )
)]

pub(crate) mod descriptor;
pub mod dump;
mod limits;
mod parser;
mod pattern;

pub use parser::{
    parse_abr, parse_abr_all_deferred_without_patterns, parse_abr_deferred,
    parse_abr_deferred_without_patterns, DeferredPack, DeferredTip,
};
pub use pattern::AbrPattern;

/// A parsed ABR brush pack.
#[derive(Debug, Clone)]
pub struct AbrPack {
    pub version: AbrVersion,
    /// Sampled brushes whose tip was read. `sampled_brushes` lists them
    /// together with the ones whose tip is missing or unreadable.
    ///
    /// On the fallback path (see `preset_count`), samp record `i` pairs with
    /// the `i`-th preset that has a `sampledData` uuid, but only when the pack
    /// holds no more records, readable or not, than such presets. A computed
    /// preset and an unsupported-tip preset own no record. A surplus record can
    /// be a dual-brush tip at any position. Otherwise no record is paired:
    /// every entry of `brushes` and `sampled_brushes` has an empty name and no
    /// `preset_index`, and every brush has a default descriptor.
    pub brushes: Vec<AbrBrush>,
    /// Total number of brush presets the file declares — including
    /// computed/procedural presets that carry no sampled bitmap and therefore
    /// do NOT appear in `brushes`.
    ///
    /// v6/v10: the number of presets in the descriptor (`desc`) block. The
    /// relationship to `brushes.len()` depends on which pairing path ran. On the
    /// presets-first path (desc references sampled tips by uuid) `brushes` holds
    /// one entry per *resolvable* preset, so `preset_count >= brushes.len()`
    /// (unresolvable/computed presets are counted but not surfaced here, and
    /// dual-brush component tips in the samp block are intentionally dropped). On
    /// the fallback path (desc missing/unparseable, or no preset uuid resolves
    /// while some samp record carries no uuid)
    /// `brushes` holds one entry per readable samp record, so `preset_count`
    /// may be LESS than `brushes.len()` (bitmaps decode without descriptors). Consumers must
    /// tolerate `preset_count` differing from `brushes.len()` in either direction.
    ///
    /// v1/v2: the entry count from the file header; type-1 (computed) entries are
    /// skipped by the parser and never reach `brushes`.
    pub preset_count: usize,
    pub raw_desc_block: Option<Vec<u8>>,
    /// Computed/procedural presets: they carry tip geometry but no sampled
    /// bitmap, so they are counted by `preset_count` yet absent from `brushes`.
    /// Empty for v2 files. A consumer synthesizes tips from this geometry.
    /// A computed preset owns no samp record, so its `preset_index` is never
    /// the `preset_index` of an entry in `sampled_brushes`.
    pub computed_presets: Vec<ComputedPreset>,
    /// Texture patterns embedded in the `patt` block (`AbrPattern`), keyed by
    /// UUID. Empty when the block is absent or empty. A consumer matches these
    /// to a brush's `Txtr > Ptrn > Idnt` to build a grain.
    pub patterns: Vec<AbrPattern>,
    /// `patt` records that failed to decode, so the textures they carry are
    /// absent from `patterns`.
    pub dropped_pattern_count: usize,
    /// Per-item detail for the dropped `patt` records. Invariant:
    /// `dropped_pattern_count == dropped_pattern_details.len()`. Empty when the
    /// block is absent, empty, or fully decodable.
    pub dropped_pattern_details: Vec<DroppedPatternDetail>,
    /// Chunks inside a `patt` block whose header did not parse. These are NOT
    /// counted as dropped patterns: an unreadable header carries no id and no
    /// mode, and on a file with trailing junk inside the block nothing was
    /// lost.
    pub unreadable_patt_chunk_count: usize,
    /// Per-item detail. Invariant:
    /// `unreadable_patt_chunk_count == unreadable_patt_chunks.len()`.
    pub unreadable_patt_chunks: Vec<UnreadablePattChunk>,
    /// Samp bitmaps referenced by no emitted preset — dual-brush component tips
    /// the presets-first pairing intentionally drops (they are not user-facing
    /// brushes). Only the presets-first path produces a nonzero value; the
    /// index-fallback path and v2 files always report 0.
    pub dropped_samp_count: usize,
    /// Presets whose `sampledData` uuid resolved to no samp record (dangling
    /// references), so they surface in `sampled_brushes` as
    /// [`UnavailableTip::Missing`] and not in `brushes`. Presets carrying NO
    /// uuid are excluded here (they are counted via `computed_presets` or
    /// `unsupported_tip_presets`). Presets-first path only; 0 on the fallback path
    /// and for v2 files.
    pub skipped_preset_count: usize,
    /// Per-item detail for the dropped samp tips. Invariant:
    /// `dropped_samp_count == dropped_tip_details.len()`. Empty on the fallback
    /// path and for v2 files.
    pub dropped_tip_details: Vec<DroppedTipDetail>,
    /// Per-item detail for the skipped (dangling) presets. Invariant:
    /// `skipped_preset_count == skipped_preset_details.len()`. Empty on the
    /// fallback path and for v2 files.
    pub skipped_preset_details: Vec<SkippedPresetDetail>,
    /// Presets that yield no output at all: neither a sampled tip (`sampledData`
    /// uuid) nor computed geometry, so they surface as neither a brush nor a
    /// computed preset. Derived from the desc block alone, so it is independent
    /// of which pairing path ran. Always 0 for v2 files (no desc block exists).
    pub unsupported_tip_count: usize,
    /// Per-item detail for the unsupported-tip presets. Invariant:
    /// `unsupported_tip_count == unsupported_tip_presets.len()`. Empty for v2
    /// files. An unsupported-tip preset owns no samp record, so its
    /// `preset_index` is never the `preset_index` of an entry in
    /// `sampled_brushes`.
    pub unsupported_tip_presets: Vec<UnsupportedTipPresetDetail>,
    /// `Some(message)` when a `desc` block failed to parse (first failing block
    /// wins), `None` for well-formed files and for desc blocks that legitimately
    /// contain zero presets. Informative only: a failing desc block still takes
    /// the index-fallback pairing path exactly as before. v2 files always `None`.
    pub desc_parse_error: Option<String>,
    /// Every sampled brush the pack declares: each brush in `brushes`, plus
    /// each one whose tip is missing or unreadable, at the place it would have
    /// had. The order is the order of `brushes`: desc order on the
    /// presets-first path, reversed samp record order on the fallback path
    /// and reversed entry order for v1/v2 files. A samp record no preset
    /// references and whose tip is unreadable is not a brush and is listed in
    /// `unreadable_tip_details` instead.
    pub sampled_brushes: Vec<SampledBrush>,
    /// Samp records whose tip is unreadable and that no entry of
    /// `sampled_brushes` uses, such as a dual-brush component tip: the
    /// unreadable counterpart of `dropped_tip_details`. Presets-first path
    /// only. On the fallback path every record is in `sampled_brushes`.
    /// Empty for v1/v2 files.
    pub unreadable_tip_details: Vec<UnreadableTipDetail>,
}

/// An empty pack: no brushes, no presets, no diagnostics, version `V10`.
impl Default for AbrPack {
    fn default() -> Self {
        Self {
            version: AbrVersion::V10,
            brushes: Vec::new(),
            preset_count: 0,
            raw_desc_block: None,
            computed_presets: Vec::new(),
            patterns: Vec::new(),
            dropped_pattern_count: 0,
            dropped_pattern_details: Vec::new(),
            unreadable_patt_chunk_count: 0,
            unreadable_patt_chunks: Vec::new(),
            dropped_samp_count: 0,
            skipped_preset_count: 0,
            dropped_tip_details: Vec::new(),
            skipped_preset_details: Vec::new(),
            unsupported_tip_count: 0,
            unsupported_tip_presets: Vec::new(),
            desc_parse_error: None,
            sampled_brushes: Vec::new(),
            unreadable_tip_details: Vec::new(),
        }
    }
}

/// A samp tip the presets-first pairing dropped (referenced by no emitted
/// preset). `owners` lists the presets that reference it as their dual-brush
/// component, one per preset in desc order; empty when no dualBrush reference
/// points at it. Of several records that carry one uuid, only the record a
/// sampledData reference to that uuid pairs with lists owners, so none does
/// when a preset samples that record.
#[derive(Debug, Clone)]
pub struct DroppedTipDetail {
    pub uuid: Option<String>,
    pub width: u32,
    pub height: u32,
    pub owners: Vec<DualBrushOwner>,
    pub bitmap: TipBitmap,
}

/// A preset skipped because its sampledData uuid resolved to no samp entry.
#[derive(Debug, Clone)]
pub struct SkippedPresetDetail {
    pub name: String,
    pub uuid: String,
}

/// A samp record whose tip is unreadable and that no sampled brush uses.
/// `owners` lists the presets that reference it as their dual-brush
/// component, one per preset in desc order; empty when no dualBrush reference
/// points at it. Of several records that carry one uuid, only the record a
/// sampledData reference to that uuid pairs with lists owners, so none does
/// when a preset samples that record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadableTipDetail {
    pub uuid: Option<String>,
    pub message: String,
    pub owners: Vec<DualBrushOwner>,
}

/// A preset that uses a samp record as its dual-brush component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DualBrushOwner {
    /// Index of the preset in desc order, as `AbrBrush::preset_index`.
    pub preset_index: usize,
    /// Preset name from the descriptor, or empty if absent.
    pub name: String,
}

/// One entry of [`AbrPack::sampled_brushes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SampledBrush {
    /// `brushes[i]`.
    Readable(usize),
    Unavailable(UnavailableBrush),
}

/// A sampled brush the pack declares whose tip cannot be read, so it is absent
/// from `brushes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnavailableBrush {
    /// As [`AbrBrush::id`]: the samp uuid, with a `-N` suffix for a repeat, or
    /// `brush_{i}`. For a [`UnavailableTip::Missing`] brush, the dangling uuid
    /// with the same suffix.
    pub id: String,
    /// As [`AbrBrush::uuid`]. For a [`UnavailableTip::Missing`] brush, the
    /// uuid the preset names.
    pub uuid: Option<String>,
    /// Preset name from the descriptor, or empty if absent.
    pub name: String,
    /// As [`AbrBrush::preset_index`].
    pub preset_index: Option<usize>,
    pub cause: UnavailableTip,
}

/// Why an [`UnavailableBrush`] has no tip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnavailableTip {
    /// The preset names a `sampledData` uuid that no samp record carries.
    Missing { uuid: String },
    /// The samp record is there but its bitmap header or geometry did not
    /// parse, or its pixels did not decode. A deferred parse decodes only the
    /// tips `DeferredPack` lists as decoded up front. For a tip it defers, it
    /// reports that last failure from `DeferredPack::decode_tip` and lists the
    /// brush as `Readable`. A v1/v2 entry is `Unreadable` when its compression
    /// byte is unknown or, from any parse but
    /// `parse_abr_all_deferred_without_patterns`, its RLE pixels do not
    /// decode. Carries the parser's message.
    Unreadable(String),
}

/// Which Photoshop dynamic-tip family a `Shp `-carrying preset belongs to,
/// read from the inner `Brsh` object's class id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeTipFamily {
    /// `dBrush` — bristle tips (Photoshop's Angle/Blunt/Fan × Flat/Round grid).
    Bristle,
    /// `dTips` — erodible and airbrush tips (pencils, pastels, erasers,
    /// airbrushes).
    Erodible,
}

/// The tip shape a `Shp `-carrying preset was authored with, read from the
/// `Brsh > Shp ` integer *together with* the enclosing class id.
///
/// The integer alone is ambiguous: `Shp `=5 is Flat Point under `dBrush` and
/// the airbrush tip under `dTips`, so any lookup that drops the
/// [`ShapeTipFamily`] is wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipShape {
    /// `dBrush` 0 — Round Point.
    RoundPoint,
    /// `dBrush` 1 — Round Blunt.
    RoundBlunt,
    /// `dBrush` 2 — Round Curve.
    RoundCurve,
    /// `dBrush` 3 — Round Angle.
    RoundAngle,
    /// `dBrush` 4 — Round Fan.
    RoundFan,
    /// `dBrush` 5 — Flat Point.
    FlatPoint,
    /// `dBrush` 6 — Flat Blunt.
    FlatBlunt,
    /// `dBrush` 7 — Flat Curve.
    FlatCurve,
    /// `dBrush` 8 — Flat Angle.
    FlatAngle,
    /// `dBrush` 9 — Flat Fan.
    FlatFan,
    /// `dTips` 0 — Erodible Point.
    ErodiblePoint,
    /// `dTips` 1 — Erodible Flat (the chisel).
    ErodibleFlat,
    /// `dTips` 2 — Erodible Round.
    ErodibleRound,
    /// `dTips` 3 — Erodible Square.
    ErodibleSquare,
    /// `dTips` 4 — Erodible Triangle. Photoshop's `Custom` erodible tip stores
    /// this same 4, so a preset the UI called `Custom` reads back as Triangle.
    ErodibleTriangle,
    /// `dTips` 5 — the **airbrush** tip type, NOT a sixth erodible shape.
    AirbrushTip,
}

/// Why a `patt` record was dropped instead of decoded.
///
/// Both variants presuppose a record whose header parsed. A chunk with an
/// unreadable header is not reported here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DroppedPatternReason {
    /// The header parsed and named a PSD image mode the pattern decoder does
    /// not read.
    UnsupportedImageMode(u32),
    /// **The header parsed and the body did not** — a truncated field, a
    /// defensive cap exceeded, a channel that failed to decode, or a supported
    /// mode whose plane count `resolve_gray` refuses.
    Undecodable,
}

/// A `patt` record the parser could not turn into an [`AbrPattern`], so any
/// brush referencing it gets no grain image while its texture params still
/// map. A consumer joins on `id` to tell that case apart from a tile that was
/// never embedded in the first place.
///
/// `id` and `mode` are plain values, not `Option`s: a detail exists only when
/// the record's header parsed, and the header yields both or neither.
#[derive(Debug, Clone)]
pub struct DroppedPatternDetail {
    /// Ordinal of the chunk within the `patt` block's walk (0-based), offset by
    /// the records of any earlier `patt` block in the same file.
    pub record_index: usize,
    /// The record's `pattern_id`.
    pub id: String,
    /// PSD image mode from the header.
    pub mode: u32,
    pub reason: DroppedPatternReason,
}

/// A chunk inside a `patt` block whose header did not parse, so it is not a
/// pattern record we can name — distinct from a `DroppedPatternDetail`, which
/// is a record we identified and failed to decode.
#[derive(Debug, Clone)]
pub struct UnreadablePattChunk {
    /// Ordinal of the `patt` block within the file (0-based), so a file with
    /// more than one block stays unambiguous.
    pub block_index: usize,
    /// Byte offset of the chunk's length prefix within that block's data.
    pub offset: usize,
    /// The `pattern_length` the chunk declares, i.e. its size after the prefix.
    pub declared_length: usize,
}

/// A preset that yields no output at all: it declares neither a sampled tip
/// (`sampledData` uuid) nor computed geometry, so it surfaces as neither a
/// brush nor a computed preset.
#[derive(Debug, Clone)]
pub struct UnsupportedTipPresetDetail {
    pub name: String,
    /// Ordinal in the desc-block preset list (aligned with `preset_index`
    /// elsewhere).
    pub preset_index: usize,
    /// True when the preset carries the `Shp ` dynamic-tip descriptor —
    /// distinguishes "bristle/erodible/airbrush tip" from a degenerate
    /// preset with no tip data at all.
    pub has_shape_tip: bool,
    /// The tip family, when the inner `Brsh` class id names one. `None` on a
    /// preset with no `Shp ` at all, and also on the defensive case of a
    /// `Shp ` under an unrecognised class — callers fall back to the generic
    /// wording rather than guessing. Invariant over the corpus:
    /// `shape_tip_family.is_some() == has_shape_tip`.
    pub shape_tip_family: Option<ShapeTipFamily>,
    /// The tip shape, when the `(class id, `Shp ` index)` pair is in the
    /// measured table. `None` on a preset with no
    /// `Shp ` at all, on a `Shp ` whose type tag is not `long` — the flag stays
    /// tag-agnostic on purpose — and on an index the table does not cover.
    /// Callers fall back to the family wording rather than guess.
    pub tip_shape: Option<TipShape>,
}

/// A computed (procedural) brush preset — one that declares tip geometry but no
/// sampled bitmap. The witnessed geometry lives in `descriptor.computed`.
#[derive(Debug, Clone)]
pub struct ComputedPreset {
    /// Preset name from the descriptor (`Nm  `), or empty if absent.
    pub name: String,
    /// The parsed descriptor; `descriptor.computed` is `Some`.
    pub descriptor: BrushDescriptor,
    /// This preset's ordinal in the desc-block preset list, aligned with
    /// `dump::PresetDump.index`; `None` when no descriptor preset backs it.
    pub preset_index: Option<usize>,
}

/// ABR file format version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbrVersion {
    /// Legacy entry stream (Photoshop 6 and older): sampled tips with no names and no descriptors.
    V1,
    /// Legacy entry stream (Photoshop 7 to CS): the v1 layout plus a Unicode name per entry.
    V2,
    /// 8BIM block format (Photoshop CS+).
    V6,
    /// 8BIM block format, same block and entry layout as v9.
    V7,
    /// 8BIM block format, same block and entry layout as v6/v10.
    V9,
    /// 8BIM block format (Photoshop CS6+).
    V10,
}

impl std::fmt::Display for AbrVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AbrVersion::V1 => write!(f, "v1"),
            AbrVersion::V2 => write!(f, "v2"),
            AbrVersion::V6 => write!(f, "v6"),
            AbrVersion::V7 => write!(f, "v7"),
            AbrVersion::V9 => write!(f, "v9"),
            AbrVersion::V10 => write!(f, "v10"),
        }
    }
}

/// Procedural brush-tip geometry witnessed on `computedBrush` presets: the
/// `Dmtr`/`Hrdn`/`Angl`/`Rndn` descriptor keys.
///
/// Each field is `Option`: the parser reports exactly what the file carries and
/// performs no validation or defaulting — that is a consumer's job.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ComputedGeometry {
    /// Photoshop `Dmtr` — tip diameter in pixels (`#Pxl`).
    pub diameter_px: Option<f64>,
    /// Photoshop `Hrdn` — hardness as a percentage (`#Prc`).
    pub hardness_pct: Option<f64>,
    /// Photoshop `Angl` — tip angle in degrees (`#Ang`).
    pub angle_deg: Option<f64>,
    /// Photoshop `Rndn` — roundness as a percentage (`#Prc`).
    pub roundness_pct: Option<f64>,
}

/// The `dualBrush` section of a preset: Photoshop's SECONDARY tip plus the
/// dual-side scatter block that drives it. Each field is `Option`/`false` when
/// the file omits the key.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DualBrush {
    /// `dualBrush/Brsh/sampledData` — the secondary tip's samp uuid. `None` for
    /// a COMPUTED secondary tip; then `computed` carries the geometry instead.
    pub uuid: Option<String>,
    /// `dualBrush/Brsh/Spcn` (`UntF #Prc`) — the secondary TIP's spacing.
    /// NOT `dualBrush/Spcn` (see `scatter_spacing_pct`).
    pub spacing_pct: Option<f64>,
    /// `Some` iff the inner `Brsh` class id is `computedBrush` — the secondary
    /// tip is procedural.
    pub computed: Option<ComputedGeometry>,
    /// `dualBrush/Brsh/Dmtr` (`UntF #Pxl`) — secondary tip diameter, read for
    /// both sampled and computed inner classes.
    pub diameter_px: Option<f64>,
    /// `dualBrush/Brsh:sampledBrush/Angl` (`#Ang`) — sampled secondary rotation.
    pub shape_angle_deg: Option<f64>,
    /// `dualBrush/Brsh:sampledBrush/Rndn` (`#Prc`) — sampled secondary roundness.
    pub shape_roundness_pct: Option<f64>,
    /// `dualBrush/Brsh:sampledBrush/flipX` (`bool`) — static secondary tip flip.
    pub tip_flip_x: Option<bool>,
    /// `dualBrush/Brsh:sampledBrush/flipY` (`bool`) — static secondary tip flip.
    pub tip_flip_y: Option<bool>,
    /// `dualBrush/useScatter` (`bool`) — gate for the four scatter fields below,
    /// exactly as the top-level `useScatter` gates the main brush's.
    pub use_scatter: bool,
    /// `dualBrush/Cnt ` (`doub`) — dual scatter count, gated by `use_scatter`.
    pub scatter_count: Option<f64>,
    /// `dualBrush/bothAxes` (`bool`) — gated by `use_scatter`.
    pub scatter_both_axes: Option<bool>,
    /// `dualBrush/scatterDynamics:brVr/jitter` (`#Prc`) — gated by `use_scatter`.
    pub scatter_amount_pct: Option<f64>,
    /// `dualBrush/countDynamics:brVr/jitter` (`#Prc`) — gated by `use_scatter`.
    pub count_jitter_pct: Option<f64>,
    /// `dualBrush/Spcn` (`UntF #Prc`) — the dual-side SCATTER-mode spacing, the
    /// twin of the top-level `Spcn` trap (two distinct `Spcn` keys).
    pub scatter_spacing_pct: Option<f64>,
    /// `dualBrush/BlnM` (`enum`) — how PS composites the secondary tip over the
    /// primary.
    pub blend_mode: Option<String>,
    /// `dualBrush/Flip` (`bool`) — PS "Flip" for the secondary tip.
    pub flip: Option<bool>,
}

/// The top-level `toolOptions` object of a preset: the tool settings saved
/// with it. Each `Option` field is `None` when the object omits the key or
/// carries it with another wire type.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolOptions {
    /// The object's class id, which names the tool the preset was saved for
    /// (e.g. "PbTl", "MixB").
    pub tool: String,
    /// `toolOptions/Opct` (`long`) — opacity percent. Without it,
    /// `toolOptions/MdSl/Opct` (`long`).
    pub opacity_pct: Option<i32>,
    /// `toolOptions/flow` (`long`) — flow percent.
    pub flow_pct: Option<i32>,
    /// `toolOptions/Md  ` (`enum` `BlnM`, key = "Md" + two spaces) — the raw
    /// blend-mode value id (e.g. "Nrml"). Without it, the `BlnM` value id of
    /// the layer blend key in `toolOptions/MdSl/Ky  ` (`long`, e.g. `mul ` →
    /// "Mltp"), or the raw four-byte key when it has no known `BlnM` id.
    pub blend_mode: Option<String>,
    /// `toolOptions/smoothing` (`bool`).
    pub smoothing: Option<bool>,
    /// `toolOptions/smoothingValue` (`doub`).
    pub smoothing_pct: Option<f64>,
    /// `toolOptions/wetness` (`doub`). On real files, `MixB` presets carry it.
    pub wetness_pct: Option<f64>,
    /// `toolOptions/dryness` (`doub`). On real files, `MixB` presets carry it.
    pub dryness_pct: Option<f64>,
    /// `toolOptions/mix` (`doub`). On real files, `MixB` presets carry it.
    pub mix_pct: Option<f64>,
}

/// Per-brush Photoshop dynamics extracted from the ABR descriptor.
///
/// Each field is `Option`: `None` means the source `.abr` carried no value for
/// that parameter.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BrushDescriptor {
    /// Photoshop `Spcn` — spacing as a percentage of tip diameter (e.g. `25.0`
    /// = 25 %). A v1 or v2 pack stores it in the brush's entry.
    pub spacing_pct: Option<f64>,
    /// `Some` iff the inner `Brsh` object's class id is `computedBrush` — i.e.
    /// the preset is procedural, not sampled. Present even when all four
    /// geometry fields resolve to `None`. The parser only surfaces this as
    /// data; synthesis into a tip bitmap happens in a consumer.
    pub computed: Option<ComputedGeometry>,
    /// Photoshop `Dmtr` (`UntF #Pxl`) — tip diameter in px (the tip INK EXTENT,
    /// not the selection bbox). Present for both sampled and computed presets.
    pub diameter_px: Option<f64>,
    /// Photoshop `scatterDynamics:brVr/jitter` (`#Prc`) — scatter amount, present
    /// only when `useScatter` is true.
    pub scatter_amount_pct: Option<f64>,
    /// Photoshop `szVr:brVr/jitter` (`#Prc`) — size-jitter amount, present only
    /// when `useTipDynamics` is true.
    pub size_jitter_pct: Option<f64>,
    /// Photoshop `angleDynamics:brVr/bVTy` (numeric `long` control selector),
    /// present only when `useTipDynamics` is true. 6 = Direction, 3 = Pen Tilt.
    pub angle_control: Option<i32>,
    /// Photoshop `angleDynamics:brVr/jitter` (`#Prc`) — angle-jitter amount,
    /// present only when `useTipDynamics` is true.
    pub angle_jitter_pct: Option<f64>,
    /// Photoshop `szVr:brVr/bVTy` (numeric `long` control selector; 2 = Pen
    /// Pressure), present only when `useTipDynamics` is true.
    pub pressure_size_control: Option<i32>,
    /// Photoshop `opVr:brVr/bVTy` (numeric `long` control selector; 2 = Pen
    /// Pressure), present only when `usePaintDynamics` is true.
    pub pressure_opacity_control: Option<i32>,
    /// Photoshop `opVr:brVr/jitter` (`#Prc`) — opacity-jitter amount, present only
    /// when `usePaintDynamics` is true.
    pub opacity_jitter_pct: Option<f64>,
    /// Photoshop `opVr:brVr/Mnm ` (`#Prc`): the PS Transfer-panel Opacity Minimum,
    /// present only when `usePaintDynamics` is true.
    pub minimum_opacity_pct: Option<f64>,
    /// Photoshop `prVr:brVr/bVTy` (numeric `long` control selector), present
    /// only when `usePaintDynamics` is true.
    pub flow_control: Option<i32>,
    /// Photoshop `wtVr:brVr/bVTy` (numeric `long` control selector), present
    /// only when `usePaintDynamics` is true.
    pub wetness_control: Option<i32>,
    /// Photoshop `mxVr:brVr/bVTy` (numeric `long` control selector), present
    /// only when `usePaintDynamics` is true.
    pub mix_control: Option<i32>,
    /// Photoshop `roundnessDynamics:brVr/bVTy` (numeric `long` control selector), present
    /// only when `useTipDynamics` is true.
    pub roundness_control: Option<i32>,
    /// Photoshop `scatterDynamics:brVr/bVTy` (numeric `long` control selector), present
    /// only when `useScatter` is true.
    pub scatter_control: Option<i32>,
    /// Photoshop `countDynamics:brVr/bVTy` (numeric `long` control selector), present
    /// only when `useScatter` is true.
    pub count_control: Option<i32>,
    /// Photoshop `textureDepthDynamics:brVr/bVTy` (numeric `long` control selector), present
    /// only when `useTexture` is true.
    pub texture_depth_control: Option<i32>,
    /// Photoshop `clVr:brVr/bVTy` (numeric `long` control selector), present
    /// only when `useColorDynamics` is true.
    pub color_fg_bg_control: Option<i32>,
    /// Photoshop `prVr:brVr/jitter` (`#Prc`) — PS Transfer-panel Flow Jitter amount,
    /// present only when `usePaintDynamics` is true.
    pub flow_jitter_pct: Option<f64>,
    /// Photoshop `prVr:brVr/Mnm ` (`#Prc`): the PS Transfer-panel Flow Minimum,
    /// present only when `usePaintDynamics` is true.
    pub minimum_flow_pct: Option<f64>,
    /// Photoshop `wtVr:brVr/jitter` (`#Prc`) — PS Transfer-panel Wetness Jitter
    /// amount, present only when `usePaintDynamics` is true.
    pub wetness_jitter_pct: Option<f64>,
    /// Photoshop `wtVr:brVr/Mnm ` (`#Prc`): the PS Transfer-panel Wetness Minimum,
    /// present only when `usePaintDynamics` is true.
    pub minimum_wetness_pct: Option<f64>,
    /// Photoshop `mxVr:brVr/jitter` (`#Prc`) — PS Transfer-panel Mix Jitter amount,
    /// present only when `usePaintDynamics` is true.
    pub mix_jitter_pct: Option<f64>,
    /// Photoshop `mxVr:brVr/Mnm ` (`#Prc`): the PS Transfer-panel Mix Minimum,
    /// present only when `usePaintDynamics` is true.
    pub minimum_mix_pct: Option<f64>,
    /// Photoshop `Brsh:sampledBrush/Angl` (`#Ang`, degrees) — sampled-tip rotation.
    /// Distinct from `ComputedGeometry::angle_deg` (which drives computed-tip
    /// synthesis).
    pub shape_angle_deg: Option<f64>,
    /// Photoshop `Brsh:sampledBrush/Rndn` (`#Prc`) — sampled-tip roundness percent.
    /// Distinct from `ComputedGeometry::roundness_pct`.
    pub shape_roundness_pct: Option<f64>,
    /// Photoshop top-level `Cnt ` (`doub`) — scatter count (dabs per stamp),
    /// present only when `useScatter` is true.
    pub scatter_count: Option<f64>,
    /// Photoshop top-level `bothAxes` (`bool`) — scatter both-axes flag, present
    /// only when `useScatter` is true.
    pub scatter_both_axes: Option<bool>,
    /// Photoshop `countDynamics:brVr/jitter` (`#Prc`) — scatter count-jitter
    /// amount, present only when `useScatter` is true.
    pub count_jitter_pct: Option<f64>,
    /// Photoshop top-level `minimumDiameter` (`UntF` `#Prc`) — Shape Dynamics
    /// "Minimum Diameter", the floor a pressure-driven tip shrinks to at zero
    /// pressure. Present only when `useTipDynamics` is true (the `Mnm `
    /// sub-key of `szVr:brVr` is vestigial in PS 27.8).
    pub minimum_diameter_pct: Option<f64>,
    /// Photoshop top-level `tiltScale` (`UntF` `#Prc`) — Shape Dynamics
    /// "Tilt Scale", the size factor applied while Size Jitter's control is
    /// Pen Tilt. Present only when `useTipDynamics` is true.
    pub tilt_scale_pct: Option<f64>,
    /// Photoshop `roundnessDynamics:brVr/jitter` (`#Prc`) — Shape Dynamics
    /// Roundness Jitter. Present only when `useTipDynamics` is true.
    pub roundness_jitter_pct: Option<f64>,
    /// Photoshop top-level `minimumRoundness` (`#Prc`) — floor of the roundness
    /// jitter range. Present only when `useTipDynamics` is true.
    pub minimum_roundness_pct: Option<f64>,
    /// Photoshop top-level `flipX` (`bool`) — Shape Dynamics Flip X Jitter. Present
    /// only when `useTipDynamics` is true.
    pub flip_x_jitter: Option<bool>,
    /// Photoshop top-level `flipY` (`bool`) — Shape Dynamics Flip Y Jitter. Present
    /// only when `useTipDynamics` is true.
    pub flip_y_jitter: Option<bool>,
    /// Photoshop `Brsh:sampledBrush/flipX` (`bool`) — static tip flip.
    pub tip_flip_x: Option<bool>,
    /// Photoshop `Brsh:sampledBrush/flipY` (`bool`) — static tip flip.
    pub tip_flip_y: Option<bool>,
    /// Photoshop `Txtr:Ptrn/Idnt` (`TEXT`) — the texture pattern UUID, keyed to
    /// a `patt` record. Present only when `useTexture` is true.
    pub texture_pattern_id: Option<String>,
    /// Photoshop `Txtr:Ptrn/Nm  ` (`TEXT`) — the texture pattern display name.
    /// Present only when `useTexture` is true. Diagnostic only.
    pub texture_pattern_name: Option<String>,
    /// Photoshop top-level `textureDepth` (`UntF` `#Prc`) — texture depth percent.
    /// Present only when `useTexture` is true.
    pub texture_depth_pct: Option<f64>,
    /// Photoshop top-level `minimumDepth` (`UntF` `#Prc`) — minimum texture depth
    /// percent. Present only when `useTexture` is true.
    pub texture_minimum_depth_pct: Option<f64>,
    /// Photoshop top-level `textureScale` (`UntF` `#Prc`) — texture scale percent.
    /// Present only when `useTexture` is true.
    pub texture_scale_pct: Option<f64>,
    /// Photoshop top-level `InvT` (`bool`) — invert-texture flag. Present only
    /// when `useTexture` is true.
    pub texture_invert: Option<bool>,
    /// Photoshop top-level `TxtC` (`bool`) — "Texture Each Tip". Present only
    /// when `useTexture` is true.
    pub texture_each_tip: Option<bool>,
    /// Photoshop top-level `textureBlendMode` (`enum` `BlnM`) — the raw blend-mode
    /// value id (e.g. "height"). Present only when `useTexture` is true.
    pub texture_blend_mode: Option<String>,
    /// Photoshop `textureDepthDynamics:brVr/jitter` (`#Prc`) — texture depth-jitter
    /// amount. Present only when `useTexture` is true.
    pub texture_depth_jitter_pct: Option<f64>,
    /// Photoshop top-level `textureBrightness` (`long`) — texture brightness.
    /// Present only when `useTexture` is true.
    pub texture_brightness: Option<i64>,
    /// Photoshop top-level `textureContrast` (`long`) — texture contrast. Present
    /// only when `useTexture` is true.
    pub texture_contrast: Option<i64>,
    /// Photoshop `dualBrush > useDualBrush` (`bool`) — true iff the preset carries
    /// an enabled dual-brush (secondary tip) section, even when the tip is COMPUTED
    /// (no sampledData uuid).
    pub use_dual_brush: bool,
    /// The whole `dualBrush` section, `Some` iff `use_dual_brush` is true.
    /// A dual whose secondary tip cannot be resolved (dangling samp uuid, or
    /// geometry too degenerate to synthesize) still lands here.
    pub dual: Option<DualBrush>,
    /// Photoshop `Wtdg` (`bool`) — Wet Edges flag.
    pub wet_edges: bool,
    /// Photoshop `Nose` (`bool`) — Noise flag.
    pub noise: bool,
    /// Photoshop `Rpt ` (`bool`, note trailing space) — Build-up flag.
    pub buildup: bool,
    /// Photoshop `useColorDynamics` (`bool`) — Color Dynamics panel enable, the
    /// gate for the six `color_*` sub-values below.
    pub use_color_dynamics: bool,
    /// Photoshop `H   ` (`UntF` `#Prc`, key = "H" + three spaces) — Color Dynamics
    /// Hue Jitter percent. Present only when `useColorDynamics` is true.
    pub color_hue_jitter_pct: Option<f64>,
    /// Photoshop `Strt` (`UntF` `#Prc`) — Color Dynamics Saturation Jitter percent.
    /// Present only when `useColorDynamics` is true.
    pub color_saturation_jitter_pct: Option<f64>,
    /// Photoshop `Brgh` (`UntF` `#Prc`) — Color Dynamics Brightness Jitter percent.
    /// Present only when `useColorDynamics` is true.
    pub color_brightness_jitter_pct: Option<f64>,
    /// Photoshop `purity` (`UntF` `#Prc`) — Color Dynamics Purity. Present only
    /// when `useColorDynamics` is true.
    pub color_purity_pct: Option<f64>,
    /// Photoshop `clVr` (`Objc` class `brVr`, `jitter` `#Prc`) — Color Dynamics
    /// Foreground/Background Jitter percent. Present only when `useColorDynamics`
    /// is true.
    pub color_fg_bg_jitter_pct: Option<f64>,
    /// Photoshop `colorDynamicsPerTip` (`bool`) — "Apply Per Tip". Present only
    /// when `useColorDynamics` is true.
    pub color_dynamics_per_tip: Option<bool>,
    /// Photoshop `useBrushPose` (`bool`) — Brush Pose flag.
    pub use_brush_pose: bool,
    /// Photoshop top-level `brushProjection` (`bool`) — tip projection follows
    /// stylus tilt/rotation.
    pub brush_projection: bool,
    /// Photoshop top-level `toolOptions` (`Objc`), `Some` iff the preset carries
    /// it. No enable flag gates it.
    pub tool_options: Option<ToolOptions>,
    /// Photoshop `Brsh/Intr` (`bool`) of the main tip, read for every inner
    /// class. The dual brush's own `Brsh/Intr` is not read. A v1 or v2 pack has
    /// no `Intr`. There, a stored spacing of 0 reads as `false`, because Adobe's
    /// file format specification calls it "no spacing", and any other as `true`.
    pub interpolation: Option<bool>,
}

/// A single brush extracted from the ABR pack.
#[derive(Debug, Clone)]
pub struct AbrBrush {
    /// Unique identifier — from descriptor UUID or synthesized from index.
    pub id: String,
    /// The uuid of the samp record the brush samples, without the `-N` suffix
    /// `id` adds for a repeat. `None` when the record carries none: a v1/v2
    /// entry, or a fallback-path record without a uuid.
    pub uuid: Option<String>,
    /// Brush name from Unicode descriptor, or empty if not found.
    pub name: String,
    /// The brush tip bitmap (decompressed grayscale).
    pub tip: TipBitmap,
    /// Per-brush dynamics extracted from the descriptor.
    /// Empty (`BrushDescriptor::default()`) when the pack carries no descriptor
    /// for this brush (e.g. a sparse/malformed descriptor). A v1 or v2 brush has
    /// only `spacing_pct` and `interpolation`, from its entry.
    pub descriptor: BrushDescriptor,
    /// `false` for every parser-emitted (sampled) brush. The converter sets it
    /// `true` for tips it synthesizes from a `computedBrush` preset.
    pub synthesized: bool,
    /// This brush's ordinal in the desc-block preset list, aligned with
    /// `dump::PresetDump.index`; `None` when no descriptor preset backs the
    /// brush (v2 packs, or the index-fallback path with no matched desc info).
    pub preset_index: Option<usize>,
}

/// Decompressed brush tip bitmap.
#[derive(Debug, Clone)]
pub struct TipBitmap {
    pub width: u32,
    pub height: u32,
    /// Bit depth: 8 or 16 (grayscale).
    pub depth: u8,
    /// Decompressed pixel data, row-major, grayscale.
    /// For 16-bit depth, values are stored as big-endian u16 pairs.
    pub data: Vec<u8>,
}

/// Errors that can occur during ABR parsing.
#[derive(thiserror::Error, Debug)]
pub enum AbrError {
    /// Carries the raw major version read from the header, so a version this
    /// crate has no `AbrVersion` variant for can still be named in the message.
    #[error("unsupported ABR version {0}: the header reads fine, this version is not supported")]
    UnsupportedVersion(u16),

    #[error("invalid or truncated ABR file header")]
    InvalidHeader,

    #[error("malformed block at offset {offset}: {reason}")]
    MalformedBlock { offset: u64, reason: String },

    #[error("decompression failed: {0}")]
    Decompression(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
