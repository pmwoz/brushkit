//! The preview entries of Krita files, which [`crate::preview`] returns for
//! the Krita formats.

use super::mask::AutoTip;
use super::{
    parse_gbr, parse_gih, parse_kpp, parse_myb, Bundle, FileFormat, GimpBrush, GimpPixels,
    KppPreset, MaskFalloff, MaskGenerator, MaskShape, ParamValue, Preset, Tip, TipSource,
};
use crate::bitmap::{
    decode_guarded, tip_plane, DecodedImage, GuardedDecodeError, PixelFormat, TipSample,
};
use crate::procreate::{MAX_ENTRY_BYTES, MAX_PNG_DIMENSION};
use crate::{
    available_or_no_ink, check_max_cell, tip_preview, Budget, GrayscaleBitmap, PreviewEntry,
    PreviewError, PreviewOptions, PreviewSet, SourceDimensions, Take, TipPreview,
    UnavailableReason,
};
use std::borrow::Cow;

/// The diameter of a `roundmarker` preset without a `diameter` param,
/// Krita's default.
const ROUND_MARKER_DIAMETER: f64 = 30.0;

/// What an entry's tip is, found without drawing it.
enum Shape<'p> {
    /// A mask Krita computes: an auto tip, or the circle of a round marker.
    Auto {
        generator: Cow<'p, MaskGenerator>,
        angle: f64,
    },
    /// The bytes of a PNG tip.
    Png(Cow<'p, [u8]>),
    /// A `.gbr` tip, or the first cell of a `.gih`.
    Gimp(GimpBrush),
    Unavailable(UnavailableReason),
}

impl Shape<'_> {
    fn source_dimensions(&self) -> Option<SourceDimensions> {
        let (width, height) = match self {
            Shape::Auto { generator, angle } => AutoTip::new(generator, *angle).size(),
            Shape::Png(png) => crate::bitmap::header_dimensions(png)?,
            Shape::Gimp(brush) => (brush.width, brush.height),
            Shape::Unavailable(_) => return None,
        };
        SourceDimensions::new(width, height)
    }

    fn draw(self, max_cell: u32) -> TipPreview {
        match self {
            Shape::Auto { generator, angle } => {
                let tip = AutoTip::new(&generator, angle);
                match tip.draw(max_cell) {
                    Some(bitmap) => available_or_no_ink(bitmap),
                    None => {
                        let (width, height) = tip.size();
                        TipPreview::Unavailable(UnavailableReason::TooLarge { width, height })
                    }
                }
            }
            Shape::Png(png) => {
                match decode_guarded(&png, MAX_PNG_DIMENSION, MAX_ENTRY_BYTES as u64) {
                    Ok(image) => tip_preview(
                        &GrayscaleBitmap {
                            width: image.width,
                            height: image.height,
                            data: tip_plane(image, TipSample::InkTimesAlpha),
                        },
                        max_cell,
                    ),
                    Err(GuardedDecodeError::TooLarge { width, height }) => {
                        TipPreview::Unavailable(UnavailableReason::TooLarge { width, height })
                    }
                    Err(GuardedDecodeError::Decode(e)) => TipPreview::Unavailable(
                        UnavailableReason::Corrupt(format!("failed to decode PNG tip: {e}")),
                    ),
                }
            }
            Shape::Gimp(brush) => tip_preview(&gimp_tip(brush), max_cell),
            Shape::Unavailable(reason) => TipPreview::Unavailable(reason),
        }
    }
}

/// A GIMP tip as coverage. A gray tip stores coverage already. A colour tip
/// paints as Krita paints it as a mask: dark paints, white and transparent
/// do not.
fn gimp_tip(brush: GimpBrush) -> GrayscaleBitmap {
    let (width, height) = (brush.width, brush.height);
    let data = match brush.pixels {
        GimpPixels::Gray(coverage) => coverage,
        GimpPixels::Rgba(bytes) => tip_plane(
            DecodedImage {
                width,
                height,
                format: PixelFormat::Rgba8,
                bytes,
            },
            TipSample::InkTimesAlpha,
        ),
    };
    GrayscaleBitmap {
        width,
        height,
        data,
    }
}

/// Where a preset's file tip was found.
enum Found<'p> {
    /// The tip's file name, or its path in a bundle, and its bytes.
    File(Cow<'p, str>, Cow<'p, [u8]>),
    Missing,
    Unreadable(String),
}

fn embedded_tip(preset: &KppPreset) -> Found<'_> {
    match preset.embedded_tip() {
        Some(tip) => Found::File(
            Cow::Borrowed(tip.file_name.as_str()),
            Cow::Borrowed(&tip.bytes),
        ),
        None => Found::Missing,
    }
}

fn bundled_tip<'p>(bundle: &mut Bundle, preset: &'p KppPreset) -> Found<'p> {
    match bundle.resolve_tip(preset) {
        Ok(Some(TipSource::Embedded(tip))) => Found::File(
            Cow::Borrowed(tip.file_name.as_str()),
            Cow::Borrowed(&tip.bytes),
        ),
        Ok(Some(TipSource::Bundled { path, bytes })) => {
            Found::File(Cow::Owned(path), Cow::Owned(bytes))
        }
        Ok(Some(TipSource::Missing) | None) => Found::Missing,
        Err(e) => Found::Unreadable(e.to_string()),
    }
}

/// The shape of a preset's tip. `find` looks up a file tip: in the preset's
/// embedded resources for a `.kpp` read on its own, as
/// [`Bundle::resolve_tip`] does in a bundle.
fn preset_shape<'p>(preset: &'p KppPreset, find: impl FnOnce() -> Found<'p>) -> Shape<'p> {
    let unsupported =
        |kind: &str| Shape::Unavailable(UnavailableReason::UnsupportedTipKind(kind.into()));
    let Some(brush) = &preset.brush else {
        return match preset.paintop_id.as_str() {
            "roundmarker" => Shape::Auto {
                generator: Cow::Owned(round_marker(preset)),
                angle: 0.0,
            },
            paintop => Shape::Unavailable(UnavailableReason::NoTipShape {
                paintop: paintop.to_string(),
            }),
        };
    };
    let (format, file_name, md5) = match &brush.tip {
        Tip::Auto {
            generator, angle, ..
        } => {
            return Shape::Auto {
                generator: Cow::Borrowed(generator),
                angle: *angle,
            }
        }
        Tip::File {
            format: format @ (FileFormat::Png | FileFormat::Gbr),
            file_name,
            md5,
            ..
        } => (*format, file_name, md5),
        Tip::File {
            format: FileFormat::Svg,
            ..
        } => return unsupported("svg_brush"),
        Tip::File {
            format: FileFormat::Abr,
            ..
        } => return unsupported("abr_brush"),
        Tip::Text { .. } => return unsupported("kis_text_brush"),
        Tip::Other(kind) => return unsupported(kind),
    };
    let (name, bytes) = match find() {
        Found::File(name, bytes) => (name, bytes),
        Found::Missing => {
            let id = match (file_name.is_empty(), md5) {
                (true, Some(md5)) => md5.clone(),
                _ => file_name.clone(),
            };
            return Shape::Unavailable(UnavailableReason::MissingTip { id });
        }
        Found::Unreadable(message) => {
            return Shape::Unavailable(UnavailableReason::Corrupt(message))
        }
    };
    if format == FileFormat::Png {
        return Shape::Png(bytes);
    }
    #[expect(clippy::expect_used, reason = "parse_gih fails a hose without cells")]
    let gimp = if name.to_ascii_lowercase().ends_with(".gih") {
        parse_gih(&bytes).map(|hose| hose.cells.into_iter().next().expect("a hose has a cell"))
    } else {
        parse_gbr(&bytes)
    };
    match gimp {
        Ok(brush) => Shape::Gimp(brush),
        Err(e) => Shape::Unavailable(UnavailableReason::Corrupt(format!("{name}: {e}"))),
    }
}

/// Draws the tip of `preset` as [`crate::preview`] draws a preset's tip, and
/// gives the tip's size before scaling. A file tip is looked up in
/// `bundle` as [`Bundle::resolve_tip`] looks it up, or with no bundle among
/// the resources the preset embeds.
///
/// To draw a masked brush's tip, parse its
/// `MaskingBrush/Preset/brush_definition` param with
/// [`parse_brush_definition`](super::parse_brush_definition) and draw a copy
/// of the preset whose `brush` is that definition.
///
/// It differs from [`crate::preview`] in three ways:
///
/// - An auto tip is drawn unturned, at its mask's own width and height. Its
///   angle stays in [`Tip::Auto`].
/// - No tip counts toward [`crate::MAX_PREVIEW_BYTES`], so the caller owns the
///   budget of a whole file. The limits of one tip still hold.
/// - A `max_cell` of 0 draws as 1.
pub fn draw_tip(
    preset: &KppPreset,
    bundle: Option<&mut Bundle<'_>>,
    max_cell: u32,
) -> (TipPreview, Option<SourceDimensions>) {
    let shape = match bundle {
        Some(bundle) => preset_shape(preset, || bundled_tip(bundle, preset)),
        None => preset_shape(preset, || embedded_tip(preset)),
    };
    let shape = match shape {
        Shape::Auto { generator, .. } => Shape::Auto {
            generator,
            angle: 0.0,
        },
        shape => shape,
    };
    let source_dimensions = shape.source_dimensions();
    (shape.draw(max_cell.max(1)), source_dimensions)
}

/// A round marker paints a hard circle with antialiased edges, of the
/// preset's `diameter`. Krita reads it with Qt's `QVariant::toDouble`, which
/// gives 0 for a value that is not a number, so it draws nothing. Qt reads
/// U+2212 in a string as a minus sign.
fn round_marker(preset: &KppPreset) -> MaskGenerator {
    let number = |text: &str| {
        text.parse()
            .ok()
            .filter(|d: &f64| d.is_finite())
            .unwrap_or(0.0)
    };
    let diameter = match preset.params.get("diameter") {
        None => ROUND_MARKER_DIAMETER,
        Some(ParamValue::Text(text)) => number(&text.trim().replace('\u{2212}', "-")),
        // `QByteArray::toDouble` trims only ASCII whitespace.
        Some(ParamValue::Bytes(bytes)) => std::str::from_utf8(bytes).map_or(0.0, |text| {
            number(text.trim_matches(|c| matches!(c, ' ' | '\t'..='\r')))
        }),
    };
    MaskGenerator {
        shape: MaskShape::Circle,
        falloff: MaskFalloff::Default,
        diameter,
        ratio: 1.0,
        horizontal_fade: 1.0,
        vertical_fade: 1.0,
        spikes: 2,
        antialias_edges: true,
        attributes: Default::default(),
    }
}

/// The name Krita shows for a `.kpp` preset: its `name`, underscores as
/// spaces.
fn display_name(name: &str) -> String {
    name.replace('_', " ")
}

fn entry(
    index: usize,
    name: String,
    shape: Shape,
    thumbnail: Option<Vec<u8>>,
    max_cell: u32,
    budget: &mut Budget,
) -> PreviewEntry {
    let source_dimensions = shape.source_dimensions();
    let tip = match shape {
        Shape::Unavailable(reason) => TipPreview::Unavailable(reason),
        shape => budget.render(|| shape.draw(max_cell)),
    };
    PreviewEntry {
        index,
        name,
        tip,
        source_dimensions,
        thumbnail: thumbnail.and_then(|thumbnail| budget.keep(thumbnail)),
    }
}

fn no_tip_shape(paintop: &str) -> Shape<'static> {
    Shape::Unavailable(UnavailableReason::NoTipShape {
        paintop: paintop.to_string(),
    })
}

/// The set of a file's one entry, which `build` makes if `take` and
/// `keep_going` let it be built.
fn single(
    take: Take,
    keep_going: &mut dyn FnMut() -> bool,
    build: impl FnOnce() -> PreviewEntry,
) -> PreviewSet {
    let (entries, not_reached) = take.collect(std::iter::once_with(build), keep_going);
    PreviewSet {
        set_name: None,
        entries,
        not_reached,
    }
}

fn error(e: super::KritaError) -> PreviewError {
    PreviewError(e.to_string())
}

/// A `.kpp` file: one entry, its tip drawn from the tip it embeds. A file tip
/// it does not embed is [`UnavailableReason::MissingTip`].
pub(crate) fn preview_kpp(
    bytes: &[u8],
    opts: PreviewOptions,
    take: Take,
    keep_going: &mut dyn FnMut() -> bool,
    budget_bytes: usize,
) -> Result<PreviewSet, PreviewError> {
    let max_cell = check_max_cell(opts)?;
    let mut preset = parse_kpp(bytes).map_err(error)?;
    let mut budget = Budget::new(budget_bytes);
    Ok(single(take, keep_going, || {
        let thumbnail = std::mem::take(&mut preset.thumbnail);
        let shape = preset_shape(&preset, || embedded_tip(&preset));
        let name = display_name(&preset.name);
        entry(0, name, shape, Some(thumbnail), max_cell, &mut budget)
    }))
}

/// A `.myb` file: one entry without a tip shape. Its bytes hold no name, so
/// the entry's name is empty, and no thumbnail.
pub(crate) fn preview_myb(
    bytes: &[u8],
    opts: PreviewOptions,
    take: Take,
    keep_going: &mut dyn FnMut() -> bool,
    budget_bytes: usize,
) -> Result<PreviewSet, PreviewError> {
    let max_cell = check_max_cell(opts)?;
    let preset = parse_myb("", bytes).map_err(error)?;
    let mut budget = Budget::new(budget_bytes);
    Ok(single(take, keep_going, || {
        let shape = no_tip_shape("mypaintbrush");
        entry(0, preset.name, shape, None, max_cell, &mut budget)
    }))
}

/// A `.gbr` file: one entry named by its header.
pub(crate) fn preview_gbr(
    bytes: &[u8],
    opts: PreviewOptions,
    take: Take,
    keep_going: &mut dyn FnMut() -> bool,
    budget_bytes: usize,
) -> Result<PreviewSet, PreviewError> {
    let max_cell = check_max_cell(opts)?;
    let brush = parse_gbr(bytes).map_err(error)?;
    let mut budget = Budget::new(budget_bytes);
    Ok(single(take, keep_going, || {
        let name = brush.name.clone();
        entry(0, name, Shape::Gimp(brush), None, max_cell, &mut budget)
    }))
}

/// A `.gih` file: one entry, named by its first line and drawn from its
/// first cell.
pub(crate) fn preview_gih(
    bytes: &[u8],
    opts: PreviewOptions,
    take: Take,
    keep_going: &mut dyn FnMut() -> bool,
    budget_bytes: usize,
) -> Result<PreviewSet, PreviewError> {
    let max_cell = check_max_cell(opts)?;
    let hose = parse_gih(bytes).map_err(error)?;
    let mut budget = Budget::new(budget_bytes);
    Ok(single(take, keep_going, || {
        #[expect(clippy::expect_used, reason = "parse_gih fails a hose without cells")]
        let cell = hose.cells.into_iter().next().expect("a hose has a cell");
        entry(0, hose.name, Shape::Gimp(cell), None, max_cell, &mut budget)
    }))
}

/// A `.bundle`: one entry per preset its manifest lists, in manifest order,
/// each read when its entry is built. The set is named by `meta.xml`'s
/// `dc:title`.
pub(crate) fn preview_bundle(
    bytes: &[u8],
    opts: PreviewOptions,
    take: Take,
    keep_going: &mut dyn FnMut() -> bool,
    budget_bytes: usize,
) -> Result<PreviewSet, PreviewError> {
    let max_cell = check_max_cell(opts)?;
    let mut bundle = Bundle::open(bytes).map_err(error)?;
    let set_name = bundle
        .meta()
        .elements
        .get("dc:title")
        .filter(|title| !title.trim().is_empty())
        .cloned();
    let paths: Vec<String> = bundle.presets().map(|preset| preset.path.clone()).collect();
    let mut budget = Budget::new(budget_bytes);
    let entries = paths
        .iter()
        .enumerate()
        .map(|(index, path)| bundle_entry(&mut bundle, path, index, max_cell, &mut budget));
    let (entries, not_reached) = take.collect(entries, keep_going);
    Ok(PreviewSet {
        set_name,
        entries,
        not_reached,
    })
}

/// One preset of a bundle. A preset that does not read is a
/// [`UnavailableReason::Corrupt`] entry named by its file name.
fn bundle_entry(
    bundle: &mut Bundle,
    path: &str,
    index: usize,
    max_cell: u32,
    budget: &mut Budget,
) -> PreviewEntry {
    #[cfg(test)]
    crate::tests::record_read();
    match bundle.read_preset(path) {
        Ok(Preset::Kpp(mut preset)) => {
            let thumbnail = std::mem::take(&mut preset.thumbnail);
            let shape = preset_shape(&preset, || bundled_tip(bundle, &preset));
            let name = display_name(&preset.name);
            entry(index, name, shape, Some(thumbnail), max_cell, budget)
        }
        Ok(Preset::MyPaint(preset)) => {
            let shape = no_tip_shape("mypaintbrush");
            entry(
                index,
                preset.name,
                shape,
                preset.thumbnail,
                max_cell,
                budget,
            )
        }
        Err(e) => {
            let file = path.rsplit('/').next().unwrap_or(path);
            let name = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
            let shape = Shape::Unavailable(UnavailableReason::Corrupt(e.to_string()));
            entry(index, name.to_string(), shape, None, max_cell, budget)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{kpp_file, zip_with};
    use crate::tests::reads;
    use crate::MAX_PREVIEW_BYTES;

    const OPTS: PreviewOptions = PreviewOptions { max_cell: 64 };

    /// A preset with a 4x4 auto tip, or of `deformbrush` without a tip.
    fn preset(name: &str, tip: bool) -> Vec<u8> {
        let brush = r#"<param name="brush_definition"><![CDATA[<Brush type="auto_brush"><MaskGenerator diameter="4" hfade="1" vfade="1"/></Brush>]]></param>"#;
        let (paintop, brush) = if tip {
            ("paintbrush", brush)
        } else {
            ("deformbrush", "")
        };
        kpp_file(
            "2.2",
            &format!(r#"<Preset name="{name}" paintopid="{paintop}">{brush}</Preset>"#),
        )
    }

    fn bundle_of(presets: &[Vec<u8>]) -> Vec<u8> {
        let paths: Vec<String> = (0..presets.len()).map(|i| format!("p/{i}.kpp")).collect();
        let entries: String = paths
            .iter()
            .map(|path| format!(r#"<m:file-entry m:media-type="paintoppresets" m:full-path="{path}" m:md5sum="0"/>"#))
            .collect();
        let manifest = format!(
            r#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">{entries}</m:manifest>"#
        );
        let mut members: Vec<(&str, &[u8])> = vec![
            ("META-INF/manifest.xml", manifest.as_bytes()),
            ("meta.xml", b"<meta:meta/>"),
        ];
        members.extend(
            paths
                .iter()
                .map(String::as_str)
                .zip(presets.iter().map(Vec::as_slice)),
        );
        zip_with(&members)
    }

    fn run(bytes: &[u8], take: Take, budget: usize) -> PreviewSet {
        preview_bundle(bytes, OPTS, take, &mut || true, budget).unwrap()
    }

    #[test]
    fn a_bundle_reads_only_the_presets_it_returns() {
        let bytes = bundle_of(&[preset("a", false), preset("b", true), preset("c", true)]);
        let first = || run(&bytes, Take::FirstAvailable(1), MAX_PREVIEW_BYTES);
        assert_eq!(reads(first), 2);
        assert_eq!(reads(|| run(&bytes, Take::All, MAX_PREVIEW_BYTES)), 3);
    }

    #[test]
    fn thumbnails_spend_the_budget_like_tips() {
        let (tip, deform) = (preset("t", true), preset("d", false));
        let bytes = bundle_of(&[tip.clone(), tip.clone(), deform.clone(), tip.clone()]);
        // The first entry fits, tip and thumbnail. The second's tip fits and
        // its thumbnail does not, which spends the budget.
        let budget = 16 + tip.len() + 16 + tip.len() - 1;
        let set = run(&bytes, Take::All, budget);
        let kept: Vec<(bool, bool)> = set
            .entries
            .iter()
            .map(|entry| {
                let drawn = matches!(entry.tip, TipPreview::Available(_));
                (drawn, entry.thumbnail.is_some())
            })
            .collect();
        assert_eq!(
            kept,
            [(true, true), (true, false), (false, false), (false, false)]
        );
        let reasons: Vec<_> = set.entries[2..].iter().map(|e| e.tip.clone()).collect();
        assert!(matches!(
            reasons[..],
            [
                TipPreview::Unavailable(UnavailableReason::NoTipShape { .. }),
                TipPreview::Unavailable(UnavailableReason::OverBudget)
            ]
        ));
        let full = run(&bytes, Take::All, MAX_PREVIEW_BYTES);
        assert!(full.entries.iter().all(|entry| entry.thumbnail.is_some()));
    }

    #[test]
    fn first_available_charges_the_thumbnails_it_skips() {
        let unread = kpp_file(
            "2.2",
            r#"<Preset name="u" paintopid="gridbrush"><param name="brush_definition"><![CDATA[<Brush type="auto_brush" spacing="oops"/>]]></param></Preset>"#,
        );
        let deform = preset("d", false);
        let bytes = bundle_of(&[unread.clone(), deform.clone(), preset("t", true)]);
        let budget = unread.len() + deform.len();

        let all = run(&bytes, Take::All, budget);
        let kept: Vec<(Option<&UnavailableReason>, bool)> = all
            .entries
            .iter()
            .map(|entry| {
                let reason = match &entry.tip {
                    TipPreview::Unavailable(reason) => Some(reason),
                    TipPreview::Available(_) => None,
                };
                (reason, entry.thumbnail.is_some())
            })
            .collect();
        let no_tip = |paintop: &str| UnavailableReason::NoTipShape {
            paintop: paintop.to_string(),
        };
        assert_eq!(
            kept,
            [
                (Some(&no_tip("gridbrush")), true),
                (Some(&no_tip("deformbrush")), true),
                (Some(&UnavailableReason::OverBudget), false),
            ]
        );
        let first = run(&bytes, Take::FirstAvailable(1), budget);
        assert!(first.entries.is_empty());

        let full = run(&bytes, Take::FirstAvailable(1), MAX_PREVIEW_BYTES);
        let indices: Vec<usize> = full.entries.iter().map(|entry| entry.index).collect();
        assert_eq!(indices, [2]);
    }
}
