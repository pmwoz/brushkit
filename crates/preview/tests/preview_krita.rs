//! Previews of Krita files built by hand: one entry per preset or tip, the
//! tip drawn or the reason it is not, and the preset's thumbnail.

mod common;

use base64::Engine;
use brushkit_preview::{
    preview, Format, PreviewEntry, PreviewOptions, PreviewSet, SourceDimensions, Take, TipPreview,
    UnavailableReason,
};
use common::{gbr_file, gray_png, kpp_file, zip_with};

const OPTS: PreviewOptions = PreviewOptions { max_cell: 64 };

fn run(bytes: &[u8], format: Format) -> PreviewSet {
    preview(bytes, format, OPTS, Take::All, &mut || true).unwrap()
}

fn only(bytes: &[u8], format: Format) -> PreviewEntry {
    let mut set = run(bytes, format);
    assert_eq!(set.entries.len(), 1);
    set.entries.remove(0)
}

fn pixels(entry: &PreviewEntry) -> &[u8] {
    match &entry.tip {
        TipPreview::Available(bitmap) => &bitmap.data,
        tip => panic!("{}: {tip:?}", entry.name),
    }
}

fn reason(entry: &PreviewEntry) -> &UnavailableReason {
    match &entry.tip {
        TipPreview::Unavailable(reason) => reason,
        tip => panic!("{}: {tip:?}", entry.name),
    }
}

fn preset(name: &str, paintop: &str, brush: &str, rest: &str) -> String {
    let brush = match brush {
        "" => String::new(),
        brush => format!(r#"<param name="brush_definition"><![CDATA[{brush}]]></param>"#),
    };
    format!(r#"<Preset name="{name}" paintopid="{paintop}">{brush}{rest}</Preset>"#)
}

fn auto(diameter: u32) -> String {
    format!(
        r#"<Brush type="auto_brush"><MaskGenerator type="circle" id="default" diameter="{diameter}" ratio="1" hfade="1" vfade="1" spikes="2"/></Brush>"#
    )
}

fn file_tip(kind: &str, file_name: &str, md5: &str) -> String {
    format!(r#"<Brush type="{kind}" filename="{file_name}" md5sum="{md5}" BrushVersion="2"/>"#)
}

fn embedded(file_name: &str, md5: &str, bytes: &[u8]) -> String {
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!(
        r#"<resources><resource type="brushes" md5sum="{md5}" name="tip" filename="{file_name}">{data}</resource></resources>"#
    )
}

/// Black, white, transparent black and half-transparent black.
const RGBA: [u8; 16] = [0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 128];
/// What Krita paints of [`RGBA`]: `(255 - gray) * alpha / 255`.
const RGBA_COVERAGE: [u8; 4] = [255, 0, 0, 128];

fn rgba_png() -> Vec<u8> {
    let image = image::RgbaImage::from_raw(4, 1, RGBA.to_vec()).unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

fn gih_file(name: &str, cells: &[Vec<u8>]) -> Vec<u8> {
    let mut out = format!("{name}\n{} ncells:{} dim:1\n", cells.len(), cells.len()).into_bytes();
    cells.iter().for_each(|cell| out.extend_from_slice(cell));
    out
}

#[test]
fn a_kpp_with_an_auto_tip_draws_it_and_keeps_its_thumbnail() {
    let bytes = kpp_file("2.2", &preset("b)_Basic-5", "paintbrush", &auto(10), ""));
    let entry = only(&bytes, Format::Kpp);
    assert_eq!(entry.name, "b) Basic-5");
    assert_eq!(entry.source_dimensions, SourceDimensions::new(10, 10));
    let tip = pixels(&entry);
    assert_eq!((tip.len(), tip[0], tip[55]), (100, 0, 255));
    assert_eq!(entry.thumbnail.as_deref(), Some(&bytes[..]));
}

#[test]
fn a_png_tip_paints_dark_and_opaque() {
    let png = rgba_png();
    let rest = embedded("tip.png", "aa", &png);
    let bytes = kpp_file(
        "5.0",
        &preset(
            "Ink",
            "paintbrush",
            &file_tip("png_brush", "tip.png", "aa"),
            &rest,
        ),
    );
    let entry = only(&bytes, Format::Kpp);
    assert_eq!(pixels(&entry), RGBA_COVERAGE);
    assert_eq!(entry.source_dimensions, SourceDimensions::new(4, 1));
    let gray = embedded("gray.png", "bb", &gray_png(2, 2, 64));
    let bytes = kpp_file(
        "5.0",
        &preset(
            "Gray",
            "paintbrush",
            &file_tip("png_brush", "gray.png", "bb"),
            &gray,
        ),
    );
    assert_eq!(pixels(&only(&bytes, Format::Kpp)), [191; 4]);
}

#[test]
fn a_linked_tip_the_kpp_does_not_embed_is_missing() {
    let bytes = kpp_file(
        "2.2",
        &preset(
            "Linked",
            "paintbrush",
            &file_tip("png_brush", "tip.png", "aa"),
            "",
        ),
    );
    let entry = only(&bytes, Format::Kpp);
    let id = "tip.png".to_string();
    assert_eq!(reason(&entry), &UnavailableReason::MissingTip { id });
    assert!(entry.thumbnail.is_some());
    let bytes = kpp_file(
        "2.2",
        &preset(
            "Unnamed",
            "paintbrush",
            &file_tip("gbr_brush", "", "c0ffee"),
            "",
        ),
    );
    let id = "c0ffee".to_string();
    assert_eq!(
        reason(&only(&bytes, Format::Kpp)),
        &UnavailableReason::MissingTip { id }
    );
}

#[test]
fn paintops_without_a_tip_shape_say_so_and_round_markers_draw_a_circle() {
    let bytes = kpp_file("2.2", &preset("Deform", "deformbrush", "", ""));
    let entry = only(&bytes, Format::Kpp);
    let paintop = "deformbrush".to_string();
    assert_eq!(reason(&entry), &UnavailableReason::NoTipShape { paintop });
    assert_eq!(entry.source_dimensions, None);
    assert_eq!(entry.thumbnail.as_deref(), Some(&bytes[..]));

    let marker = r#"<param name="diameter" type="string">12</param>"#;
    let bytes = kpp_file("2.2", &preset("Marker", "roundmarker", "", marker));
    let entry = only(&bytes, Format::Kpp);
    assert_eq!(entry.source_dimensions, SourceDimensions::new(12, 12));
    let tip = pixels(&entry);
    assert_eq!((tip[0], tip[6 * 12 + 6]), (0, 255));
    let bytes = kpp_file("2.2", &preset("Default", "roundmarker", "", ""));
    let entry = only(&bytes, Format::Kpp);
    assert_eq!(entry.source_dimensions, SourceDimensions::new(30, 30));
}

/// The values Krita's Qt 5.15.7 `QVariant::toDouble` gives for each param.
#[test]
fn a_round_marker_diameter_reads_as_krita_reads_it() {
    let base64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    for (kind, value, diameter) in [
        ("string", " 12 ".to_string(), 12),
        ("string", "0".into(), 0),
        ("string", "abc".into(), 0),
        ("string", "".into(), 0),
        ("string", "inf".into(), 0),
        ("string", "120e&#x2212;1".into(), 12),
        ("bytearray", base64(b"12"), 12),
        ("bytearray", base64(b"\x0b12\t"), 12),
        ("bytearray", base64(b"12\0"), 0),
        ("bytearray", base64("\u{a0}12".as_bytes()), 0),
    ] {
        let param = format!(r#"<param name="diameter" type="{kind}">{value}</param>"#);
        let bytes = kpp_file("2.2", &preset("Marker", "roundmarker", "", &param));
        let entry = only(&bytes, Format::Kpp);
        let side = diameter.max(1);
        assert_eq!(
            entry.source_dimensions,
            SourceDimensions::new(side, side),
            "{kind} {value:?}"
        );
        assert_eq!(
            entry.thumbnail.as_deref(),
            Some(&bytes[..]),
            "{kind} {value:?}"
        );
        if diameter == 0 {
            assert_eq!(
                reason(&entry),
                &UnavailableReason::NoInk,
                "{kind} {value:?}"
            );
        } else {
            let center = pixels(&entry)[(side * (side / 2) + side / 2) as usize];
            assert_eq!(center, 255, "{kind} {value:?}");
        }
    }
}

#[test]
fn tip_types_brushkit_cannot_draw_are_unsupported_by_name() {
    for (brush, kind) in [
        (file_tip("svg_brush", "a.svg", "aa"), "svg_brush"),
        (file_tip("abr_brush", "a.abr", "aa"), "abr_brush"),
        (
            r#"<Brush type="kis_text_brush" text="a"/>"#.into(),
            "kis_text_brush",
        ),
        (r#"<Brush type="new_brush"/>"#.into(), "new_brush"),
    ] {
        let bytes = kpp_file("2.2", &preset("X", "paintbrush", &brush, ""));
        assert_eq!(
            reason(&only(&bytes, Format::Kpp)),
            &UnavailableReason::UnsupportedTipKind(kind.into())
        );
    }
}

#[test]
fn gimp_tips_draw_gray_as_coverage_and_colour_as_krita_paints_it() {
    let gray = gbr_file("Gray tip", 2, 2, 1, &[0, 64, 128, 255]);
    let entry = only(&gray, Format::Gbr);
    assert_eq!(entry.name, "Gray tip");
    assert_eq!(pixels(&entry), [0, 64, 128, 255]);
    assert_eq!(entry.source_dimensions, SourceDimensions::new(2, 2));
    assert_eq!(entry.thumbnail, None);
    let rgba = gbr_file("Colour tip", 4, 1, 4, &RGBA);
    assert_eq!(pixels(&only(&rgba, Format::Gbr)), RGBA_COVERAGE);

    let hose = gih_file("Hose", &[gray.clone(), rgba]);
    let entry = only(&hose, Format::Gih);
    assert_eq!(entry.name, "Hose");
    assert_eq!(pixels(&entry), [0, 64, 128, 255]);
}

#[test]
fn a_gimp_tip_of_zero_coverage_has_no_ink() {
    let entry = only(&gbr_file("Blank", 2, 2, 1, &[0; 4]), Format::Gbr);
    assert_eq!(reason(&entry), &UnavailableReason::NoInk);
    assert_eq!(entry.source_dimensions, SourceDimensions::new(2, 2));
}

#[test]
fn a_tip_whose_ink_averages_to_0_when_downsampled_has_no_ink() {
    let mut faint = [0; 16];
    faint[0] = 1;
    let bytes = gbr_file("Faint", 4, 4, 1, &faint);
    let tip = |max_cell| {
        let opts = PreviewOptions { max_cell };
        let set = preview(&bytes, Format::Gbr, opts, Take::All, &mut || true).unwrap();
        set.entries[0].tip.clone()
    };
    assert!(matches!(tip(4), TipPreview::Available(_)));
    assert!(matches!(
        tip(2),
        TipPreview::Unavailable(UnavailableReason::NoInk)
    ));
}

#[test]
fn a_myb_has_no_tip_shape_and_no_name_of_its_own() {
    let myb = br#"{"version": 3, "settings": {"opaque": {"base_value": 1, "inputs": {}}}}"#;
    let entry = only(myb, Format::Myb);
    let paintop = "mypaintbrush".to_string();
    assert_eq!(reason(&entry), &UnavailableReason::NoTipShape { paintop });
    assert_eq!((entry.name.as_str(), entry.thumbnail), ("", None));
}

#[test]
fn a_file_that_does_not_read_fails_the_preview() {
    for format in [
        Format::Kpp,
        Format::Myb,
        Format::Bundle,
        Format::Gbr,
        Format::Gih,
    ] {
        assert!(
            preview(b"junk", format, OPTS, Take::All, &mut || true).is_err(),
            "{format:?}"
        );
    }
}

/// A bundle whose manifest lists `listed`, `(media type, path, bytes)`, in
/// order, and whose zip also holds `unlisted`.
fn bundle(listed: &[(&str, &str, Vec<u8>)], unlisted: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let entries: String = listed
        .iter()
        .map(|(kind, path, _)| {
            format!(r#"<manifest:file-entry manifest:media-type="{kind}" manifest:full-path="{path}" manifest:md5sum="00"/>"#)
        })
        .collect();
    let manifest = format!(
        r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">{entries}</manifest:manifest>"#
    );
    let meta = r#"<meta:meta xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1"><dc:title>My set</dc:title></meta:meta>"#;
    let mut members: Vec<(&str, &[u8])> = vec![
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("meta.xml", meta.as_bytes()),
    ];
    members.extend(listed.iter().map(|(_, path, bytes)| (*path, &bytes[..])));
    members.extend(unlisted.iter().map(|(path, bytes)| (*path, &bytes[..])));
    zip_with(&members)
}

fn kpp(name: &str, brush: &str) -> Vec<u8> {
    kpp_file("2.2", &preset(name, "paintbrush", brush, ""))
}

#[test]
fn a_bundle_gives_one_entry_per_listed_preset_in_manifest_order() {
    let hose = gih_file("Hose", &[gbr_file("Cell", 2, 2, 1, &[0, 64, 128, 255])]);
    let hose_tip = kpp("Hose_Tip", &file_tip("gbr_brush", "hose.gih", "11"));
    let pen_thumbnail = gray_png(1, 1, 9);
    let listed = [
        (
            "paintoppresets",
            "paintoppresets/Hose_Tip.kpp",
            hose_tip.clone(),
        ),
        ("brushes", "brushes/hose.gih", hose),
        (
            "paintoppresets",
            "paintoppresets/Gone.kpp",
            kpp("Gone", &file_tip("gbr_brush", "gone.gbr", "22")),
        ),
        (
            "paintoppresets",
            "paintoppresets/Pen.myb",
            br#"{"version": 3, "settings": {}}"#.to_vec(),
        ),
        (
            "paintoppresets",
            "paintoppresets/Broken_One.kpp",
            b"junk".to_vec(),
        ),
        (
            "paintoppresets",
            "paintoppresets/Round.kpp",
            kpp("Round", &auto(4)),
        ),
        (
            "brushes",
            "brushes/loose.gbr",
            gbr_file("Loose", 1, 1, 1, &[1]),
        ),
    ];
    let bytes = bundle(
        &listed,
        &[("paintoppresets/Pen_prev.png", pen_thumbnail.clone())],
    );
    let set = run(&bytes, Format::Bundle);
    assert_eq!(set.set_name.as_deref(), Some("My set"));
    let names: Vec<&str> = set.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["Hose Tip", "Gone", "Pen", "Broken_One", "Round"]);
    let indices: Vec<usize> = set.entries.iter().map(|e| e.index).collect();
    assert_eq!(indices, [0, 1, 2, 3, 4]);

    assert_eq!(pixels(&set.entries[0]), [0, 64, 128, 255]);
    assert_eq!(set.entries[0].thumbnail, Some(hose_tip));
    let id = "gone.gbr".to_string();
    assert_eq!(
        reason(&set.entries[1]),
        &UnavailableReason::MissingTip { id }
    );
    let paintop = "mypaintbrush".to_string();
    assert_eq!(
        reason(&set.entries[2]),
        &UnavailableReason::NoTipShape { paintop }
    );
    assert_eq!(set.entries[2].thumbnail, Some(pen_thumbnail));
    assert!(matches!(
        reason(&set.entries[3]),
        UnavailableReason::Corrupt(_)
    ));
    assert_eq!(set.entries[3].thumbnail, None);
    assert_eq!(pixels(&set.entries[4]).len(), 16);
}

#[test]
fn first_available_stops_at_the_nth_drawn_tip_of_a_bundle() {
    let no_ink = r#"<param name="diameter" type="string">0</param>"#;
    let listed = [
        (
            "paintoppresets",
            "paintoppresets/Marker.kpp",
            kpp_file("2.2", &preset("Marker", "roundmarker", "", no_ink)),
        ),
        (
            "paintoppresets",
            "paintoppresets/Deform.kpp",
            kpp_file("2.2", &preset("Deform", "deformbrush", "", "")),
        ),
        ("paintoppresets", "paintoppresets/A.kpp", kpp("A", &auto(4))),
        ("paintoppresets", "paintoppresets/B.kpp", kpp("B", &auto(4))),
    ];
    let bytes = bundle(&listed, &[]);
    let set = preview(
        &bytes,
        Format::Bundle,
        OPTS,
        Take::FirstAvailable(1),
        &mut || true,
    )
    .unwrap();
    let taken: Vec<(usize, &str)> = set
        .entries
        .iter()
        .map(|e| (e.index, e.name.as_str()))
        .collect();
    assert_eq!(taken, [(2, "A")]);
}
