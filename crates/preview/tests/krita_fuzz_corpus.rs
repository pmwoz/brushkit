//! The seeds of the Krita fuzz targets: generated here, committed under
//! `fuzz/corpus/krita_*`, and replayed through the targets' checks.

mod common;
#[path = "../../../fuzz/fuzz_targets/krita_checks.rs"]
mod krita_checks;

use brushkit_preview::krita::{
    parse_gbr, parse_gih, parse_kpp, parse_myb, Bundle, KritaError, Preset, Tip, TipSource,
};
use brushkit_preview::{preview, Format, PreviewOptions, Take, TipPreview};
use common::{gbr_file, gray_png, kpp_file, kpp_file_compressed, zip_with};
use std::path::PathBuf;

type Check = fn(&[u8]);
const TARGETS: [(&str, Check); 4] = [
    ("krita_kpp", krita_checks::kpp),
    ("krita_bundle", krita_checks::bundle),
    ("krita_gimp", krita_checks::gimp),
    ("krita_myb", krita_checks::myb),
];

fn corpus(target: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fuzz/corpus")
        .join(target)
}

const LINKED: &str = r#"<Preset name="Linked" paintopid="paintbrush" embedded_resources="1"><resources><resource type="brushes" md5sum="0f" name="tip" filename="tip.gbr">AAEC</resource></resources><param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="tip.gbr" md5sum="0f" BrushVersion="2" spacing="0.1"/>]]></param><param name="Texture/Pattern/Pattern" type="bytearray">aGk=</param><param name="SizeSensor" type="string"><![CDATA[<params id="pressure"><curve><![CDATA[0,0;1,1;]]></curve></params>]]></param><param name="Note">a &amp; b &#x41;</param></Preset>"#;
const AUTO: &str = r#"<Preset name="Auto" paintopid="paintbrush"><param name="brush_definition"><![CDATA[<Brush type="auto_brush" spacing="0.05"><MaskGenerator type="circle" id="soft" diameter="20" ratio="1" hfade="0.5" vfade="0.5" spikes="2" softness_curve="0,1;1,0;"/></Brush>]]></param></Preset>"#;
const GAUSS: &str = r#"<Preset name="Gauss" paintopid="paintbrush"><param name="brush_definition"><![CDATA[<Brush type="auto_brush" angle="0.7"><MaskGenerator type="rct" id="gauss" diameter="24" ratio="0.5" hfade="0.4" vfade="0.6" spikes="5" antialiasEdges="1"/></Brush>]]></param></Preset>"#;
const PROLOG: &str = r#"<Preset name="Prolog" paintopid="paintbrush"><param name="brush_definition"><![CDATA[<?xml version="1.0" standalone="&#x79;es"?><!--c--><?pi x?><!DOCTYPE Brush PUBLIC "p" 's' [<!ENTITY e "<>"> %p; <?q?>]> <Brush type="auto_brush" a="&amp;&#65;"><MaskGenerator type="circle" diameter="6"/></Brush>]]></param></Preset>"#;
const AFTER_ROOT: &str = r#"<Preset name="After root" paintopid="paintbrush"><param name="brush_definition"><![CDATA[<Brush type="auto_brush" a="1" a="2" b="&nope;" c="&#0;" d="&#x110000;">&nope;<!--c--><x a="1"b="2"></x ><MaskGenerator type="rct" diameter="6" diameter="8" k="&nope;"/>]]></param></Preset>"#;
const MARKER: &str = r#"<Preset name="Marker" paintopid="roundmarker"><param name="diameter" type="string">9</param></Preset>"#;
const DEFORM: &str = r#"<Preset name="Deform" paintopid="deformbrush"><param name="Deform/action">1</param></Preset>"#;
const MYB: &str = r#"{"version": 3, "settings": {"opaque": {"base_value": 0.9, "inputs": {"pressure": [[0, 0], [1, 1]]}}}}"#;

fn bundle_seed() -> Vec<u8> {
    let entries = [
        ("paintoppresets", "paintoppresets/Linked.kpp"),
        ("paintoppresets", "paintoppresets/Auto.kpp"),
        ("paintoppresets", "paintoppresets/Pen.myb"),
        ("brushes", "brushes/tip.gbr"),
    ]
    .map(|(kind, path)| {
        format!(r#"<manifest:file-entry manifest:media-type="{kind}" manifest:full-path="{path}" manifest:md5sum="0f"/>"#)
    })
    .concat();
    let manifest = format!(
        r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">{entries}</manifest:manifest>"#
    );
    let meta = r#"<meta:meta><dc:title>Seed</dc:title><meta:meta-userdefined meta:name="tag" meta:value="Ink"/></meta:meta>"#;
    let linked = kpp_file("2.2", LINKED);
    let auto = kpp_file("2.2", AUTO);
    let thumbnail = gray_png(1, 1, 7);
    let tip = gbr_file("tip", 2, 2, 1, &[0, 64, 128, 255]);
    zip_with(&[
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("meta.xml", meta.as_bytes()),
        ("paintoppresets/Linked.kpp", &linked),
        ("paintoppresets/Auto.kpp", &auto),
        ("paintoppresets/Pen.myb", MYB.as_bytes()),
        ("paintoppresets/Pen_prev.png", &thumbnail),
        ("brushes/tip.gbr", &tip),
    ])
}

fn seeds() -> Vec<(&'static str, &'static str, Vec<u8>)> {
    let cell = |fill| gbr_file("cell", 1, 2, 1, &[fill, fill]);
    let mut hose = b"Hose\n3 ncells:3 dim:1 rank0:3 sel0:random\n".to_vec();
    hose.extend(cell(1));
    hose.extend(cell(2));
    let mut v1 = Vec::new();
    for word in [22u32, 1, 1, 1, 1] {
        v1.extend_from_slice(&word.to_be_bytes());
    }
    v1.extend_from_slice(b"a\0\xff");
    vec![
        ("krita_kpp", "linked_v5", kpp_file_compressed("5.0", LINKED)),
        ("krita_kpp", "auto_v2", kpp_file("2.2", AUTO)),
        ("krita_kpp", "no_tip", kpp_file_compressed("2.2", DEFORM)),
        ("krita_kpp", "gauss_spikes", kpp_file("2.2", GAUSS)),
        ("krita_kpp", "prolog", kpp_file("2.2", PROLOG)),
        ("krita_kpp", "after_root", kpp_file("2.2", AFTER_ROOT)),
        ("krita_kpp", "round_marker", kpp_file("2.2", MARKER)),
        ("krita_kpp", "unsupported_version", kpp_file("5.1", AUTO)),
        ("krita_bundle", "small_bundle", bundle_seed()),
        (
            "krita_bundle",
            "no_manifest",
            zip_with(&[("meta.xml", b"<meta:meta/>".as_slice())]),
        ),
        (
            "krita_gimp",
            "gray_gbr",
            gbr_file("gray", 2, 1, 1, &[0, 255]),
        ),
        (
            "krita_gimp",
            "rgba_gbr",
            gbr_file("rgba", 1, 1, 4, &[1, 2, 3, 4]),
        ),
        ("krita_gimp", "v1_gbr", v1),
        ("krita_gimp", "short_hose", hose),
        ("krita_myb", "pen", MYB.as_bytes().to_vec()),
        (
            "krita_myb",
            "deep",
            format!(r#"{{"version": 3, "settings": {}}}"#, "[".repeat(200)).into_bytes(),
        ),
    ]
}

#[test]
fn every_krita_seed_replays() {
    for (target, check) in TARGETS {
        let mut count = 0;
        for entry in std::fs::read_dir(corpus(target)).expect("corpus directory must exist") {
            let path = entry.unwrap().path();
            if path.is_file() {
                check(&std::fs::read(path).expect("corpus file is readable"));
                count += 1;
            }
        }
        assert!(count > 0, "{target} corpus must not be empty");
    }
}

#[test]
fn committed_krita_seeds_match_generated_bytes() {
    for (target, name, expected) in seeds() {
        let path = corpus(target).join(name);
        let actual = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(
            actual, expected,
            "{target}/{name} differs from its generator. After changing a generator, run `cargo test -p brushkit-preview --test krita_fuzz_corpus regenerate_krita_fuzz_seeds -- --ignored --exact` and commit the seeds with it"
        );
    }
}

/// The valid seeds take each reader down its success path, so a fuzzer
/// starts from inputs that read.
#[test]
fn valid_krita_seeds_read() {
    let seed = |target: &str, name: &str| std::fs::read(corpus(target).join(name)).unwrap();
    let linked = parse_kpp(&seed("krita_kpp", "linked_v5")).unwrap();
    assert!(matches!(
        linked.brush.as_ref().map(|b| &b.tip),
        Some(Tip::File { .. })
    ));
    assert_eq!(
        linked.embedded_tip().map(|r| r.bytes.as_slice()),
        Some(&[0, 1, 2][..])
    );
    assert!(matches!(
        parse_kpp(&seed("krita_kpp", "auto_v2"))
            .unwrap()
            .brush
            .map(|b| b.tip),
        Some(Tip::Auto { .. })
    ));
    assert_eq!(parse_kpp(&seed("krita_kpp", "no_tip")).unwrap().brush, None);
    for name in [
        "auto_v2",
        "gauss_spikes",
        "prolog",
        "after_root",
        "round_marker",
    ] {
        let opts = PreviewOptions { max_cell: 8 };
        let set = preview(
            &seed("krita_kpp", name),
            Format::Kpp,
            opts,
            Take::All,
            &mut || true,
        );
        assert!(
            matches!(set.unwrap().entries[0].tip, TipPreview::Available(_)),
            "{name} draws a tip"
        );
    }
    assert!(matches!(
        parse_kpp(&seed("krita_kpp", "unsupported_version")),
        Err(KritaError::Unsupported(_))
    ));

    let bytes = seed("krita_bundle", "small_bundle");
    let mut bundle = Bundle::open(&bytes).unwrap();
    assert_eq!(bundle.presets().count(), 3);
    let Preset::Kpp(linked) = bundle.read_preset("paintoppresets/Linked.kpp").unwrap() else {
        panic!("kpp");
    };
    assert!(matches!(
        bundle.resolve_tip(&linked).unwrap(),
        Some(TipSource::Bundled { .. })
    ));
    let Preset::MyPaint(pen) = bundle.read_preset("paintoppresets/Pen.myb").unwrap() else {
        panic!("myb");
    };
    assert!(pen.thumbnail.is_some());
    assert!(matches!(
        Bundle::open(&seed("krita_bundle", "no_manifest")),
        Err(KritaError::MissingMember(_))
    ));

    for name in ["gray_gbr", "rgba_gbr", "v1_gbr"] {
        parse_gbr(&seed("krita_gimp", name)).unwrap();
    }
    let hose = parse_gih(&seed("krita_gimp", "short_hose")).unwrap();
    assert_eq!((hose.declared_cells, hose.cells.len()), (3, 2));

    parse_myb("pen.myb", &seed("krita_myb", "pen")).unwrap();
    assert!(matches!(
        parse_myb("deep.myb", &seed("krita_myb", "deep")),
        Err(KritaError::Malformed(_))
    ));
}

#[test]
#[ignore = "writes the Krita seeds; run it after changing them"]
fn regenerate_krita_fuzz_seeds() {
    for (target, name, bytes) in seeds() {
        let directory = corpus(target);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join(name), bytes).unwrap();
    }
}
