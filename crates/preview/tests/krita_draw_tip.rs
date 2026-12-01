//! Tips drawn with `krita::draw_tip` from presets built by hand: an auto tip
//! unturned, a file tip embedded or bundled, a masked brush's tip, and no
//! file-wide budget.

mod common;

use base64::Engine;
use brushkit_preview::krita::{
    draw_tip, parse_brush_definition, parse_kpp, Bundle, KppPreset, ParamValue, Preset, Tip,
};
use brushkit_preview::{
    preview, Format, GrayscaleBitmap, PreviewOptions, SourceDimensions, Take, TipPreview,
    UnavailableReason, MAX_PREVIEW_BYTES,
};
use common::{gray_png, kpp_file, zip_with};
use image::{DynamicImage, GrayImage, ImageFormat, Luma};

fn preset_xml(brush: &str, rest: &str) -> String {
    format!(
        r#"<Preset name="P" paintopid="paintbrush"><param name="brush_definition"><![CDATA[{brush}]]></param>{rest}</Preset>"#
    )
}

fn auto(diameter: u32, ratio: f64, angle: f64) -> String {
    format!(
        r#"<Brush type="auto_brush" angle="{angle}"><MaskGenerator type="circle" id="default" diameter="{diameter}" ratio="{ratio}" hfade="1" vfade="1" spikes="2"/></Brush>"#
    )
}

fn png_tip(file_name: &str, md5: &str) -> String {
    format!(r#"<Brush type="png_brush" filename="{file_name}" md5sum="{md5}" BrushVersion="2"/>"#)
}

fn drawn(tip: TipPreview) -> GrayscaleBitmap {
    match tip {
        TipPreview::Available(bitmap) => bitmap,
        tip => panic!("{tip:?}"),
    }
}

/// A bundle whose manifest lists `listed`, `(media type, path, bytes)`.
fn bundle(listed: &[(&str, &str, &[u8])]) -> Vec<u8> {
    let entries: String = listed
        .iter()
        .map(|(kind, path, _)| {
            format!(r#"<m:file-entry m:media-type="{kind}" m:full-path="{path}" m:md5sum="00"/>"#)
        })
        .collect();
    let manifest = format!(
        r#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">{entries}</m:manifest>"#
    );
    let mut members: Vec<(&str, &[u8])> = vec![
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("meta.xml", b"<meta:meta/>"),
    ];
    members.extend(listed.iter().map(|(_, path, bytes)| (*path, *bytes)));
    zip_with(&members)
}

fn read_kpp(bundle: &mut Bundle, path: &str) -> KppPreset {
    match bundle.read_preset(path).unwrap() {
        Preset::Kpp(preset) => preset,
        preset => panic!("{preset:?}"),
    }
}

#[test]
fn an_auto_tip_draws_as_preview_draws_it() {
    let bytes = kpp_file("2.2", &preset_xml(&auto(10, 1.0, 0.0), ""));
    let (tip, source) = draw_tip(&parse_kpp(&bytes).unwrap(), None, 64);
    let tip = drawn(tip);
    assert_eq!((tip.width, tip.height), (10, 10));
    assert_eq!(source, SourceDimensions::new(10, 10));
    let set = preview(
        &bytes,
        Format::Kpp,
        PreviewOptions { max_cell: 64 },
        Take::All,
        &mut || true,
    )
    .unwrap();
    assert_eq!(drawn(set.entries[0].tip.clone()).data, tip.data);
}

#[test]
fn a_turned_auto_tip_draws_unturned_and_preview_still_turns_it() {
    let bytes = kpp_file("2.2", &preset_xml(&auto(20, 0.5, 0.5), ""));
    let preset = parse_kpp(&bytes).unwrap();
    assert!(matches!(
        preset.brush.as_ref().unwrap().tip,
        Tip::Auto { angle: 0.5, .. }
    ));
    let (tip, source) = draw_tip(&preset, None, 64);
    let tip = drawn(tip);
    assert_eq!((tip.width, tip.height), (20, 10));
    assert_eq!(source, SourceDimensions::new(20, 10));
    let set = preview(
        &bytes,
        Format::Kpp,
        PreviewOptions { max_cell: 64 },
        Take::All,
        &mut || true,
    )
    .unwrap();
    // The box of a 20x10 mask turned by 0.5 radians.
    assert_eq!(
        set.entries[0].source_dimensions,
        SourceDimensions::new(23, 19)
    );
    let turned = drawn(set.entries[0].tip.clone());
    assert_eq!((turned.width, turned.height), (23, 19));
}

#[test]
fn a_file_tip_is_found_embedded_or_in_the_bundle() {
    let data = base64::engine::general_purpose::STANDARD.encode(gray_png(2, 2, 64));
    let embedded = format!(
        r#"<resources><resource type="brushes" md5sum="bb" name="tip" filename="gray.png">{data}</resource></resources>"#
    );
    let bytes = kpp_file("5.0", &preset_xml(&png_tip("gray.png", "bb"), &embedded));
    let (tip, source) = draw_tip(&parse_kpp(&bytes).unwrap(), None, 64);
    assert_eq!(drawn(tip).data, [191; 4]);
    assert_eq!(source, SourceDimensions::new(2, 2));

    let kpp = kpp_file("2.2", &preset_xml(&png_tip("black.png", ""), ""));
    let black = gray_png(3, 2, 0);
    let bytes = bundle(&[
        ("paintoppresets", "paintoppresets/P.kpp", &kpp),
        ("brushes", "brushes/black.png", &black),
    ]);
    let mut bundle = Bundle::open(&bytes).unwrap();
    let preset = read_kpp(&mut bundle, "paintoppresets/P.kpp");
    let (tip, source) = draw_tip(&preset, Some(&mut bundle), 64);
    assert_eq!(drawn(tip).data, [255; 6]);
    assert_eq!(source, SourceDimensions::new(3, 2));
    let (tip, source) = draw_tip(&preset, None, 64);
    let id = "black.png".to_string();
    assert!(
        matches!(tip, TipPreview::Unavailable(UnavailableReason::MissingTip { id: missing }) if missing == id)
    );
    assert_eq!(source, None);
}

#[test]
fn a_masked_brush_tip_draws_from_its_param() {
    let masked = r#"<param name="MaskingBrush/Enabled" type="string">true</param><param name="MaskingBrush/Preset/brush_definition" type="string"><![CDATA[<Brush type="auto_brush"><MaskGenerator diameter="6" hfade="1" vfade="1"/></Brush>]]></param>"#;
    let bytes = kpp_file("2.2", &preset_xml(&auto(10, 1.0, 0.0), masked));
    let preset = parse_kpp(&bytes).unwrap();
    let Some(ParamValue::Text(text)) = preset.params.get("MaskingBrush/Preset/brush_definition")
    else {
        panic!("{:?}", preset.params);
    };
    let brush = parse_brush_definition(text).unwrap();
    assert!(matches!(&brush.tip, Tip::Auto { generator, .. } if generator.diameter == 6.0));
    let masked = KppPreset {
        brush: Some(brush),
        ..preset
    };
    let (tip, source) = draw_tip(&masked, None, 64);
    let tip = drawn(tip);
    assert_eq!((tip.width, tip.height), (6, 6));
    assert_eq!(source, SourceDimensions::new(6, 6));
}

#[test]
fn tips_drawn_past_the_preview_budget_stay_available() {
    // A tip keeps its size at `max_cell = SIDE`, so each holds `SIDE * SIDE`
    // bytes and a few hundred reach the budget.
    const SIDE: u32 = 1024;
    let mut png = std::io::Cursor::new(Vec::new());
    DynamicImage::from(GrayImage::from_pixel(SIDE, SIDE, Luma([200])))
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let kpp = kpp_file("2.2", &preset_xml(&png_tip("big.png", ""), ""));
    let bytes = bundle(&[
        ("paintoppresets", "paintoppresets/P.kpp", &kpp),
        ("brushes", "brushes/big.png", png.get_ref()),
    ]);
    let mut bundle = Bundle::open(&bytes).unwrap();
    let preset = read_kpp(&mut bundle, "paintoppresets/P.kpp");
    let mut held = 0;
    for _ in 0..=MAX_PREVIEW_BYTES / (SIDE * SIDE) as usize {
        held += drawn(draw_tip(&preset, Some(&mut bundle), SIDE).0)
            .data
            .len();
    }
    assert!(held > MAX_PREVIEW_BYTES);
}
