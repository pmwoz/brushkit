mod common;

use base64::Engine;
use brushkit_preview::krita::{
    draw_tip, parse_brush_definition, parse_kpp, Bundle, KppPreset, ParamValue, Preset, Tip,
    TipSource,
};
use brushkit_preview::{
    preview, Format, GrayscaleBitmap, PreviewOptions, SourceDimensions, Take, TipPreview,
    UnavailableReason, MAX_PREVIEW_BYTES,
};
use common::{crc32, gbr_file, gray_png, kpp_file, zip_with};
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

fn bundle(listed: &[(&str, &str, &str, &[u8])]) -> Vec<u8> {
    let entries: String = listed
        .iter()
        .map(|(kind, path, md5, _)| {
            format!(
                r#"<m:file-entry m:media-type="{kind}" m:full-path="{path}" m:md5sum="{md5}"/>"#
            )
        })
        .collect();
    let manifest = format!(
        r#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">{entries}</m:manifest>"#
    );
    let mut members: Vec<(&str, &[u8])> = vec![
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("meta.xml", b"<meta:meta/>"),
    ];
    members.extend(listed.iter().map(|(_, path, _, bytes)| (*path, *bytes)));
    zip_with(&members)
}

fn read_kpp(bundle: &mut Bundle, path: &str) -> KppPreset {
    match bundle.read_preset(path).unwrap() {
        Preset::Kpp(preset) => preset,
        preset => panic!("{preset:?}"),
    }
}

fn assert_embedded_tip(preset: &KppPreset, file_name: &str, case: &str) {
    let tip = preset.embedded_tip().unwrap();
    assert_eq!(tip.file_name, file_name, "{case}");
    let bytes = bundle(&[]);
    let mut bundle = Bundle::open(&bytes).unwrap();
    assert_eq!(
        bundle.resolve_tip(preset).unwrap(),
        Some(TipSource::Embedded(tip)),
        "{case}"
    );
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
    let turned_20x10_box = SourceDimensions::new(23, 19);
    assert_eq!(set.entries[0].source_dimensions, turned_20x10_box);
    let turned = drawn(set.entries[0].tip.clone());
    assert_eq!(
        SourceDimensions::new(turned.width, turned.height),
        turned_20x10_box
    );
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
        ("paintoppresets", "paintoppresets/P.kpp", "00", &kpp),
        ("brushes", "brushes/black.png", "00", &black),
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

const GRAY: &str = "a0fcc78dda6dd7545fd6126f80eb0dc8";
const RGBA: &str = "d7087cffb2d2783468096b6ea0e01264";
const RGBA_UPPERCASE: &str = "D7087CFFB2D2783468096B6EA0E01264";

fn embedded_gbr(name: &str, md5: &str, bytes: &[u8]) -> String {
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!(
        r#"<resource type="brushes" name="{name}" filename="{name}.gbr" md5sum="{md5}">{data}</resource>"#
    )
}

#[test]
fn an_embedded_tip_is_found_by_the_md5_of_its_bytes() {
    let gray = gbr_file("gray", 2, 1, 1, &[0, 255]);
    let rgba = gbr_file("rgba", 1, 1, 4, &[1, 2, 3, 4]);
    for (case, link, declared, file_name, width) in [
        ("control", GRAY, [GRAY, RGBA], "gray.gbr", 2),
        ("swapped", GRAY, [RGBA, GRAY], "gray.gbr", 2),
        ("md5 over name", RGBA, [GRAY, RGBA], "rgba.gbr", 1),
        ("md5 over name, swapped", RGBA, [RGBA, GRAY], "rgba.gbr", 1),
        ("uppercase md5", RGBA_UPPERCASE, [GRAY, RGBA], "gray.gbr", 2),
        ("short id", "22", ["11", "22"], "gray.gbr", 2),
    ] {
        let brush = format!(
            r#"<Brush type="gbr_brush" filename="gray.gbr" md5sum="{link}" BrushVersion="2"/>"#
        );
        let resources = format!(
            "<resources>{}{}</resources>",
            embedded_gbr("gray", declared[0], &gray),
            embedded_gbr("rgba", declared[1], &rgba)
        );
        let preset = parse_kpp(&kpp_file("5.0", &preset_xml(&brush, &resources))).unwrap();
        let declared_md5s: Vec<_> = preset.resources.iter().map(|r| r.md5.as_deref()).collect();
        assert_eq!(declared_md5s, declared.map(Some), "{case}");
        assert_embedded_tip(&preset, file_name, case);
        let (tip, source) = draw_tip(&preset, None, 64);
        let tip = drawn(tip);
        assert_eq!((tip.width, tip.height), (width, 1), "{case}");
        assert_eq!(source, SourceDimensions::new(width, 1), "{case}");
    }
}

#[test]
fn the_linked_file_name_breaks_a_tie_between_embedded_tips() {
    let gray = gbr_file("gray", 2, 1, 1, &[0, 255]);
    let rgba = gbr_file("rgba", 1, 1, 4, &[1, 2, 3, 4]);
    for (first, second) in [("gray", "copy"), ("copy", "gray")] {
        let resources = format!(
            "<resources>{}{}{}</resources>",
            embedded_gbr(first, GRAY, &gray),
            embedded_gbr(second, GRAY, &gray),
            embedded_gbr("rgba", RGBA, &rgba)
        );
        for (link, expected) in [("copy", "copy"), ("gray", "gray"), ("rgba", first)] {
            let brush = format!(
                r#"<Brush type="gbr_brush" filename="{link}.gbr" md5sum="{GRAY}" BrushVersion="2"/>"#
            );
            let preset = parse_kpp(&kpp_file("5.0", &preset_xml(&brush, &resources))).unwrap();
            assert_embedded_tip(&preset, &format!("{expected}.gbr"), link);
        }
    }
}

fn gbr_bundle(link: &str, resources: &str, brushes: &[(&str, &str, &[u8])]) -> Vec<u8> {
    let brush = format!(
        r#"<Brush type="gbr_brush" filename="gray.gbr" md5sum="{link}" BrushVersion="2"/>"#
    );
    let resources = format!("<resources>{resources}</resources>");
    let kpp = kpp_file("5.0", &preset_xml(&brush, &resources));
    let mut members = vec![(
        "paintoppresets",
        "paintoppresets/p.kpp",
        "00",
        kpp.as_slice(),
    )];
    members.extend(
        brushes
            .iter()
            .map(|&(path, md5, bytes)| ("brushes", path, md5, bytes)),
    );
    bundle(&members)
}

#[test]
fn a_bundle_manifest_md5_matches_only_a_valid_link() {
    let gray = gbr_file("gray", 2, 1, 1, &[0, 255]);
    let rgba = gbr_file("rgba", 1, 1, 4, &[1, 2, 3, 4]);
    for (case, link, declared, listed) in [
        ("uppercase link", RGBA_UPPERCASE, [GRAY, RGBA], RGBA),
        ("short link", "22", ["11", "22"], "22"),
    ] {
        let resources =
            embedded_gbr("gray", declared[0], &gray) + &embedded_gbr("rgba", declared[1], &rgba);
        let bytes = gbr_bundle(link, &resources, &[("brushes/other.gbr", listed, &rgba)]);
        let mut bundle = Bundle::open(&bytes).unwrap();
        let preset = read_kpp(&mut bundle, "paintoppresets/p.kpp");
        assert_eq!(
            bundle.resolve_tip(&preset).unwrap(),
            Some(TipSource::Embedded(&preset.resources[0])),
            "{case}"
        );
        let (tip, source) = draw_tip(&preset, Some(&mut bundle), 64);
        let tip = drawn(tip);
        assert_eq!((tip.width, tip.height), (2, 1), "{case}");
        assert_eq!(tip.data, [0, 255], "{case}");
        assert_eq!(source, SourceDimensions::new(2, 1), "{case}");
    }

    let bytes = gbr_bundle(
        RGBA,
        &embedded_gbr("gray", GRAY, &gray),
        &[("brushes/other.gbr", RGBA_UPPERCASE, &rgba)],
    );
    let mut bundle = Bundle::open(&bytes).unwrap();
    let preset = read_kpp(&mut bundle, "paintoppresets/p.kpp");
    assert_eq!(
        bundle.resolve_tip(&preset).unwrap(),
        Some(TipSource::Bundled {
            path: "brushes/other.gbr".into(),
            bytes: rgba
        })
    );
    let tip = drawn(draw_tip(&preset, Some(&mut bundle), 64).0);
    assert_eq!((tip.width, tip.height), (1, 1));
    assert_eq!(tip.data, [4]);
}

#[test]
fn a_renamed_bundle_copy_keeps_the_embedded_tip_on_name_fallback() {
    let gray = gbr_file("gray", 2, 1, 1, &[0, 255]);
    let rgba = gbr_file("rgba", 1, 1, 4, &[1, 2, 3, 4]);
    let brushes = [("brushes/other.gbr", GRAY, gray.as_slice())];
    for (case, link, [gray_md5, rgba_md5]) in [
        ("uppercase link", RGBA_UPPERCASE, [GRAY, RGBA]),
        ("short link", "22", [GRAY, RGBA]),
        ("short link and RGBA id", "22", [GRAY, "22"]),
        ("all short ids", "22", ["11", "22"]),
    ] {
        let resources =
            embedded_gbr("gray", gray_md5, &gray) + &embedded_gbr("rgba", rgba_md5, &rgba);
        let bytes = gbr_bundle(link, &resources, &brushes);
        let mut bundle = Bundle::open(&bytes).unwrap();
        let preset = read_kpp(&mut bundle, "paintoppresets/p.kpp");
        assert!(
            matches!(
                bundle.resolve_tip(&preset).unwrap(),
                Some(TipSource::Embedded(tip)) if tip.file_name == "gray.gbr" && tip.bytes == gray
            ),
            "{case}"
        );

        let (tip, _) = draw_tip(&preset, Some(&mut bundle), 64);
        let set = preview(
            &bytes,
            Format::Bundle,
            PreviewOptions { max_cell: 64 },
            Take::All,
            &mut || true,
        )
        .unwrap();
        for mask in [drawn(tip), drawn(set.entries[0].tip.clone())] {
            assert_eq!((mask.width, mask.height), (2, 1), "{case}");
            assert_eq!(mask.data, [0, 255], "{case}");
        }
    }
}

#[test]
fn a_bundle_copy_of_the_selected_tip_takes_priority() {
    let gray = gbr_file("gray", 2, 1, 1, &[0, 255]);
    let rgba = gbr_file("rgba", 1, 1, 4, &[1, 2, 3, 4]);
    let other = gbr_file("rgba", 1, 1, 4, &[1, 2, 3, 5]);
    let resources = embedded_gbr("gray", GRAY, &gray) + &embedded_gbr("rgba", RGBA, &rgba);
    let check = |link, brushes: &[(&str, &str, &[u8])], copy: Option<&str>, pixels: &[u8]| {
        let bytes = gbr_bundle(link, &resources, brushes);
        let mut bundle = Bundle::open(&bytes).unwrap();
        let preset = read_kpp(&mut bundle, "paintoppresets/p.kpp");
        let embedded = preset.embedded_tip().unwrap();
        let expected = match copy {
            Some(path) => TipSource::Bundled {
                path: path.into(),
                bytes: embedded.bytes.clone(),
            },
            None => TipSource::Embedded(embedded),
        };
        assert_eq!(
            bundle.resolve_tip(&preset).unwrap(),
            Some(expected),
            "{link} {copy:?}"
        );
        let mask = drawn(draw_tip(&preset, Some(&mut bundle), 64).0);
        assert_eq!((mask.width, mask.height), (pixels.len() as u32, 1));
        assert_eq!(mask.data, pixels, "{link} {copy:?}");
    };

    let path = "brushes/other.gbr";
    let named = "brushes/gray.gbr";
    let stale = "00000000000000000000000000000000";
    let copy = (path, RGBA, rgba.as_slice());
    let different = ("brushes/first.gbr", RGBA, other.as_slice());
    check(RGBA, &[copy], Some(path), &[4]);
    check(RGBA, &[(path, stale, &rgba)], Some(path), &[4]);
    check(RGBA, &[different], None, &[4]);
    let later = "brushes/second.GBR";
    check(RGBA, &[different, (later, stale, &rgba)], Some(later), &[4]);
    let first = ("brushes/aaa.gbr", RGBA, rgba.as_slice());
    check(RGBA, &[first, (named, RGBA, &rgba)], Some(named), &[4]);
    for wrong in [
        "brushes/other.gih",
        "brushes/other.png",
        "brushes/other.txt",
    ] {
        check(RGBA, &[(wrong, RGBA, &rgba)], None, &[4]);
    }
    check(
        RGBA,
        &[("brushes/aaa.png", RGBA, &rgba), copy],
        Some(path),
        &[4],
    );
    check("22", &[(named, stale, &gray)], Some(named), &[0, 255]);
    check("22", &[(path, stale, &gray)], None, &[0, 255]);
    check(
        "22",
        &[("brushes/group/gray.gbr", stale, &gray)],
        None,
        &[0, 255],
    );
}

#[test]
fn identical_brushes_without_a_name_match_follow_kritas_install_order() {
    let rgba = gbr_file("rgba", 1, 1, 4, &[1, 2, 3, 4]);
    let resources = embedded_gbr("rgba", RGBA, &rgba);
    for (winner, other) in [
        ("brushes/aaa.gbr", "brushes/zzz.gbr"),
        ("brushes/aaa.gbr", "brushes/group/gray.gbr"),
        ("brushes/z/aaa.gbr", "brushes/bbb.gbr"),
        ("brushes/aa.gbr", "brushes/a.gbr"),
        ("brushes/tip.0010.gbr", "brushes/tip.0002.gbr"),
    ] {
        for paths in [[winner, other], [other, winner]] {
            let brushes = paths.map(|p| (p, RGBA, rgba.as_slice()));
            let bytes = gbr_bundle(RGBA, &resources, &brushes);
            let mut bundle = Bundle::open(&bytes).unwrap();
            let preset = read_kpp(&mut bundle, "paintoppresets/p.kpp");
            assert_eq!(
                bundle.resolve_tip(&preset).unwrap(),
                Some(TipSource::Bundled {
                    path: winner.into(),
                    bytes: rgba.clone()
                }),
                "{paths:?}"
            );
        }
    }
}

#[test]
fn an_unreadable_bundle_copy_leaves_the_embedded_tip_usable() {
    let gray = gbr_file("gray", 2, 1, 1, &[0, 255]);
    let resources = embedded_gbr("gray", GRAY, &gray);
    let path = "brushes/gray.gbr";
    let mut bytes = gbr_bundle(GRAY, &resources, &[(path, GRAY, &gray)]);
    let start = bytes.windows(gray.len()).position(|w| w == gray).unwrap();
    bytes[start] ^= 1;
    let mut bundle = Bundle::open(&bytes).unwrap();
    let preset = read_kpp(&mut bundle, "paintoppresets/p.kpp");
    assert!(bundle.read_member(path).is_err());
    assert_eq!(
        bundle.resolve_tip(&preset).unwrap(),
        Some(TipSource::Embedded(&preset.resources[0]))
    );
}

#[test]
fn equal_size_and_crc_do_not_make_a_brush_a_copy() {
    let gray = gbr_file("plumless", 2, 1, 1, &[0, 255]);
    let other = gbr_file("buckeroo", 2, 1, 1, &[0, 255]);
    assert_eq!(crc32(&gray), crc32(&other));
    let resources = embedded_gbr("gray", "11", &gray);
    let bytes = gbr_bundle("11", &resources, &[("brushes/gray.gbr", "00", &other)]);
    let mut bundle = Bundle::open(&bytes).unwrap();
    let preset = read_kpp(&mut bundle, "paintoppresets/p.kpp");
    assert_eq!(
        bundle.resolve_tip(&preset).unwrap(),
        Some(TipSource::Embedded(&preset.resources[0]))
    );
}

#[test]
fn a_round_marker_whose_diameter_reads_as_0_has_no_ink() {
    for diameter in ["0", "abc"] {
        let bytes = kpp_file(
            "2.2",
            &format!(
                r#"<Preset name="M" paintopid="roundmarker"><param name="diameter" type="string">{diameter}</param></Preset>"#
            ),
        );
        let (tip, source) = draw_tip(&parse_kpp(&bytes).unwrap(), None, 64);
        assert!(
            matches!(tip, TipPreview::Unavailable(UnavailableReason::NoInk)),
            "{diameter}: {tip:?}"
        );
        assert_eq!(source, SourceDimensions::new(1, 1), "{diameter}");
    }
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
    const SIDE: u32 = 1024;
    let mut png = std::io::Cursor::new(Vec::new());
    DynamicImage::from(GrayImage::from_pixel(SIDE, SIDE, Luma([200])))
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let kpp = kpp_file("2.2", &preset_xml(&png_tip("big.png", ""), ""));
    let bytes = bundle(&[
        ("paintoppresets", "paintoppresets/P.kpp", "00", &kpp),
        ("brushes", "brushes/big.png", "00", png.get_ref()),
    ]);
    let mut bundle = Bundle::open(&bytes).unwrap();
    let preset = read_kpp(&mut bundle, "paintoppresets/P.kpp");
    let mut held = 0;
    while held <= MAX_PREVIEW_BYTES {
        held += drawn(draw_tip(&preset, Some(&mut bundle), SIDE).0)
            .data
            .len();
    }
    assert!(matches!(
        draw_tip(&preset, Some(&mut bundle), SIDE).0,
        TipPreview::Available(_)
    ));
}
