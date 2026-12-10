//! Krita files of the corpus in `BRUSHKIT_CORPUS_DIR`, skipped when it is
//! unset. The Krita 5.3.1 bundles are found under `krita/`.

#[path = "../../../fuzz/fuzz_targets/tip_shapes.rs"]
mod tip_shapes;

use brushkit_preview::krita::{
    draw_tip, parse_brush_definition, parse_gbr, parse_gih, parse_kpp, parse_myb, Bundle,
    FileFormat, KppPreset, ParamValue, Preset, Tip, TipSource,
};
use brushkit_preview::procreate::Zip;
use brushkit_preview::{
    preview, Format, PreviewEntry, PreviewOptions, Take, TipPreview, UnavailableReason,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tip_shapes::assert_tip_shapes;

fn corpus() -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("BRUSHKIT_CORPUS_DIR")?);
    root.is_dir().then_some(root)
}

fn files(directory: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).expect("read corpus directory") {
        let path = entry.expect("corpus entry").path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

fn assert_embedded_md5s(preset: &KppPreset, name: &str) -> usize {
    for resource in &preset.resources {
        let md5 = format!("{:x}", md5::compute(&resource.bytes));
        assert_eq!(
            resource.md5.as_deref(),
            Some(md5.as_str()),
            "{name}: {}",
            resource.file_name
        );
    }
    preset.resources.len()
}

/// Every preset of a bundle by zip member, including members the manifest
/// does not list.
fn preset_members(bytes: &[u8]) -> Vec<String> {
    let zip = Zip::open(bytes).expect("bundle zip opens");
    zip.names()
        .into_iter()
        .filter(|name| matches!(extension(name).as_str(), "kpp" | "myb"))
        .collect()
}

#[test]
fn every_krita_file_reads() {
    let Some(root) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let mut paths = Vec::new();
    files(&root, &mut paths);
    paths.sort();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for path in &paths {
        let name = path
            .strip_prefix(&root)
            .unwrap_or(path)
            .display()
            .to_string();
        let kind = match extension(&name).as_str() {
            "kpp" => "kpp",
            "myb" => "myb",
            "gbr" => "gbr",
            "gih" => "gih",
            "bundle" => "bundle",
            _ => continue,
        };
        let bytes = std::fs::read(path).expect("corpus file is readable");
        match kind {
            "kpp" => {
                let preset = parse_kpp(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
                *counts.entry("embedded resources").or_default() +=
                    assert_embedded_md5s(&preset, &name);
            }
            "myb" => {
                parse_myb(&name, &bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
            }
            "gbr" => {
                parse_gbr(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
            }
            "gih" => {
                parse_gih(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
            }
            _ => {
                let mut bundle = Bundle::open(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
                for member in preset_members(&bytes) {
                    let preset = bundle
                        .read_preset(&member)
                        .unwrap_or_else(|e| panic!("{name}:{member}: {e}"));
                    *counts.entry("bundled presets").or_default() += 1;
                    if let Preset::Kpp(preset) = &preset {
                        *counts.entry("embedded resources").or_default() +=
                            assert_embedded_md5s(preset, &name);
                        let source = match bundle.resolve_tip(preset) {
                            Ok(None) => "tips: not a file",
                            Ok(Some(TipSource::Embedded(_))) => "tips: embedded",
                            Ok(Some(TipSource::Bundled { .. })) => "tips: bundled",
                            Ok(Some(TipSource::Missing)) => "tips: missing",
                            Err(e) => panic!("{name}:{member}: {e}"),
                        };
                        *counts.entry(source).or_default() += 1;
                    }
                }
                let tips: Vec<_> = bundle
                    .resources()
                    .iter()
                    .filter(|r| matches!(extension(&r.path).as_str(), "gbr" | "gih"))
                    .map(|r| r.path.clone())
                    .collect();
                for path in tips {
                    let tip = bundle.read_member(&path).unwrap().expect("listed member");
                    match extension(&path).as_str() {
                        "gbr" => parse_gbr(&tip).map(drop),
                        _ => parse_gih(&tip).map(drop),
                    }
                    .unwrap_or_else(|e| panic!("{name}:{path}: {e}"));
                    *counts.entry("bundled GIMP tips").or_default() += 1;
                }
            }
        }
        *counts.entry(kind).or_default() += 1;
    }
    println!("read {counts:?}");
}

/// The five bundles Krita 5.3.1 ships or exports: their presets, with and
/// without a tip, across every paintop.
#[test]
fn krita_5_3_1_bundles_hold_every_paintop() {
    let Some(root) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let directories = [
        root.join("krita/krita-5.3.1-exported"),
        root.join("krita/krita-5.3.1-shipped/bundles"),
    ];
    if !directories.iter().all(|d| d.is_dir()) {
        println!("skip: no Krita 5.3.1 bundles under {}", root.display());
        return;
    }
    let mut bundles = Vec::new();
    for directory in &directories {
        files(directory, &mut bundles);
    }
    bundles.retain(|path| extension(&path.to_string_lossy()) == "bundle");
    assert_eq!(bundles.len(), 5);
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    let mut with_tip: BTreeMap<String, usize> = BTreeMap::new();
    let mut without_tip: BTreeMap<String, usize> = BTreeMap::new();
    let mut listed = 0;
    for path in &bundles {
        let bytes = std::fs::read(path).expect("bundle is readable");
        let mut bundle = Bundle::open(&bytes).expect("bundle opens");
        listed += bundle.presets().count();
        for member in preset_members(&bytes) {
            match bundle.read_preset(&member).expect("preset reads") {
                Preset::Kpp(preset) => {
                    *kinds.entry("kpp").or_default() += 1;
                    let counts = match preset.brush {
                        Some(_) => &mut with_tip,
                        None => &mut without_tip,
                    };
                    *counts.entry(preset.paintop_id).or_default() += 1;
                }
                Preset::MyPaint(preset) => {
                    *kinds.entry("myb").or_default() += 1;
                    assert!(preset.thumbnail.is_some(), "{member} has a thumbnail");
                }
            }
        }
    }
    println!("with a tip: {with_tip:?}");
    println!("without a tip: {without_tip:?}");
    println!("manifest lists {listed} presets");
    assert_eq!(kinds, BTreeMap::from([("kpp", 391), ("myb", 7)]));
    // Issue #286 lists these per paintop. Its totals say 352 and 39, but its
    // own rows sum to 362 and 29.
    let expected = |counts: &[(&str, usize)]| {
        counts
            .iter()
            .map(|&(id, n)| (id.to_string(), n))
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(
        with_tip,
        expected(&[
            ("paintbrush", 253),
            ("colorsmudge", 53),
            ("sketchbrush", 15),
            ("spraybrush", 9),
            ("hatchingbrush", 9),
            ("hairybrush", 8),
            ("tangentnormal", 7),
            ("filter", 5),
            ("duplicate", 3),
        ])
    );
    assert_eq!(
        without_tip,
        expected(&[
            ("deformbrush", 7),
            ("curvebrush", 6),
            ("roundmarker", 5),
            ("experimentbrush", 4),
            ("gridbrush", 3),
            ("particlebrush", 3),
            ("dynabrush", 1),
        ])
    );
    // Krita_3_Default_Resources carries one .kpp its manifest does not list,
    // and Krita lists only what the manifest does.
    assert_eq!(listed, 397);
}

/// Every file tip of the bundle Krita 5.3.1's bundle creator wrote resolves
/// inside the bundle or is reported missing.
#[test]
fn exported_bundle_tips_resolve_or_are_missing() {
    let Some(root) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let path = root.join("krita/krita-5.3.1-exported/krita-5.3.1-shipped-presets.bundle");
    let Ok(bytes) = std::fs::read(&path) else {
        println!("skip: no {}", path.display());
        return;
    };
    let mut bundle = Bundle::open(&bytes).expect("bundle opens");
    let presets: Vec<_> = bundle.presets().map(|r| r.path.clone()).collect();
    let mut sources: BTreeMap<&str, usize> = BTreeMap::new();
    for member in presets {
        let Preset::Kpp(preset) = bundle.read_preset(&member).expect("preset reads") else {
            continue;
        };
        let source = match bundle.resolve_tip(&preset).expect("tip lookup reads") {
            None => {
                assert!(!matches!(
                    preset.brush.map(|b| b.tip),
                    Some(Tip::File { .. })
                ));
                "not a file tip"
            }
            Some(TipSource::Embedded(_)) => "embedded",
            Some(TipSource::Bundled { bytes, .. }) => {
                assert!(!bytes.is_empty(), "{member}");
                "bundled"
            }
            Some(TipSource::Missing) => "missing",
        };
        *sources.entry(source).or_default() += 1;
    }
    println!("tips: {sources:?}");
    assert!(sources.get("bundled").is_some_and(|&n| n > 0));
}

/// A bundle preset's paintop, and its tip type when it has a
/// `brush_definition`, as the reader reads them.
fn preset_kind(preset: &Preset) -> (String, &'static str) {
    match preset {
        Preset::MyPaint(_) => ("mypaintbrush".into(), "none"),
        Preset::Kpp(preset) => {
            let tip = preset
                .brush
                .as_ref()
                .map_or("none", |brush| match &brush.tip {
                    Tip::Auto { .. } => "auto",
                    Tip::File { format, .. } => match format {
                        FileFormat::Png => "png",
                        FileFormat::Gbr => "gbr",
                        FileFormat::Svg => "svg",
                        FileFormat::Abr => "abr",
                    },
                    Tip::Text { .. } => "text",
                    Tip::Other(_) => "other",
                });
            (preset.paintop_id.clone(), tip)
        }
    }
}

/// An entry's tip as a short label: `drawn`, or the reason it is not.
fn outcome(entry: &PreviewEntry) -> &'static str {
    match &entry.tip {
        TipPreview::Available(_) => "drawn",
        TipPreview::Unavailable(UnavailableReason::NoTipShape { .. }) => "no tip shape",
        TipPreview::Unavailable(UnavailableReason::UnsupportedTipKind(kind)) => {
            assert_eq!(kind, "svg_brush", "{}", entry.name);
            "svg"
        }
        TipPreview::Unavailable(UnavailableReason::MissingTip { .. }) => "missing",
        TipPreview::Unavailable(reason) => panic!("{}: {reason:?}", entry.name),
    }
}

fn tally<'a>(counts: &[(&'a str, &'a str, usize)]) -> BTreeMap<(&'a str, &'a str), usize> {
    counts.iter().map(|&(a, b, n)| ((a, b), n)).collect()
}

const OPTS: PreviewOptions = PreviewOptions { max_cell: 64 };

/// The previews of the five bundles Krita 5.3.1 ships or exports: one entry
/// per listed preset, each drawn or with the reason it is not, and each with
/// its thumbnail.
#[test]
fn krita_5_3_1_bundles_preview_every_listed_preset() {
    let Some(root) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let mut bundles = Vec::new();
    for directory in [
        root.join("krita/krita-5.3.1-exported"),
        root.join("krita/krita-5.3.1-shipped/bundles"),
    ] {
        if !directory.is_dir() {
            println!("skip: no {}", directory.display());
            return;
        }
        files(&directory, &mut bundles);
    }
    bundles.retain(|path| extension(&path.to_string_lossy()) == "bundle");
    let mut by_paintop: BTreeMap<(String, &str), usize> = BTreeMap::new();
    let mut by_tip: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for path in &bundles {
        let bytes = std::fs::read(path).expect("bundle is readable");
        let set = preview(&bytes, Format::Bundle, OPTS, Take::All, &mut || true)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let mut bundle = Bundle::open(&bytes).expect("bundle opens");
        let listed: Vec<String> = bundle.presets().map(|r| r.path.clone()).collect();
        assert_eq!(listed.len(), set.entries.len(), "{}", path.display());
        let exported = path.ends_with("krita-5.3.1-shipped-presets.bundle");
        for (member, entry) in listed.iter().zip(&set.entries) {
            let (paintop, tip) = preset_kind(&bundle.read_preset(member).expect("preset reads"));
            let outcome = outcome(entry);
            assert!(entry.thumbnail.is_some(), "{member} has a thumbnail");
            assert!(!(exported && outcome == "missing"), "{member}");
            if let TipPreview::Unavailable(UnavailableReason::NoTipShape { paintop: named }) =
                &entry.tip
            {
                assert_eq!(named, &paintop, "{member}");
            }
            if paintop == "roundmarker" {
                assert_circle(entry);
            }
            *by_paintop.entry((paintop, outcome)).or_default() += 1;
            *by_tip.entry((tip, outcome)).or_default() += 1;
        }
        assert_tip_shapes(Ok(set), OPTS);
    }
    let by_paintop: BTreeMap<(&str, &str), usize> = by_paintop
        .iter()
        .map(|((paintop, outcome), &n)| ((paintop.as_str(), *outcome), n))
        .collect();
    // Issue #287's witness counts presets by zip member. Krita_3's
    // `Special_dyna_dots.kpp`, a dynabrush, is not in its manifest, so
    // neither Krita nor the preview lists it: 23 presets without a tip shape,
    // not 24.
    assert_eq!(
        by_paintop,
        tally(&[
            ("colorsmudge", "drawn", 53),
            ("curvebrush", "no tip shape", 6),
            ("deformbrush", "no tip shape", 7),
            ("duplicate", "drawn", 3),
            ("experimentbrush", "no tip shape", 4),
            ("filter", "drawn", 5),
            ("gridbrush", "no tip shape", 3),
            ("hairybrush", "drawn", 8),
            ("hatchingbrush", "drawn", 9),
            ("mypaintbrush", "no tip shape", 7),
            ("paintbrush", "drawn", 251),
            ("paintbrush", "svg", 2),
            ("particlebrush", "no tip shape", 3),
            ("roundmarker", "drawn", 5),
            ("sketchbrush", "drawn", 15),
            ("spraybrush", "drawn", 9),
            ("tangentnormal", "drawn", 7),
        ])
    );
    assert_eq!(
        by_tip,
        tally(&[
            ("auto", "drawn", 193),
            ("gbr", "drawn", 100),
            ("png", "drawn", 67),
            ("svg", "svg", 2),
            ("none", "drawn", 5),
            ("none", "no tip shape", 30),
        ])
    );
}

/// A round marker's tip: a square with ink at its center and none in its
/// corners.
fn assert_circle(entry: &PreviewEntry) {
    let TipPreview::Available(tip) = &entry.tip else {
        panic!("{}: {:?}", entry.name, entry.tip);
    };
    let (w, h) = (tip.width, tip.height);
    assert_eq!(w, h, "{}", entry.name);
    let at = |x: u32, y: u32| tip.data[(y * w + x) as usize];
    assert_eq!(at(w / 2, h / 2), 255, "{}", entry.name);
    assert_eq!(
        [at(0, 0), at(w - 1, 0), at(0, h - 1), at(w - 1, h - 1)],
        [0; 4]
    );
}

/// Every loose `.kpp`, `.myb`, `.gbr` and `.gih` under `krita/` previews as
/// one entry. A `.kpp` read on its own embeds no tip at version 2.2, so a
/// file tip of such a preset is missing.
#[test]
fn loose_krita_files_preview_as_one_entry() {
    let Some(root) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let root = root.join("krita");
    if !root.is_dir() {
        println!("skip: no {}", root.display());
        return;
    }
    let mut paths = Vec::new();
    files(&root, &mut paths);
    let mut counts: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for path in &paths {
        let (format, kind) = match extension(&path.to_string_lossy()).as_str() {
            "kpp" => (Format::Kpp, "kpp"),
            "myb" => (Format::Myb, "myb"),
            "gbr" => (Format::Gbr, "gbr"),
            "gih" => (Format::Gih, "gih"),
            _ => continue,
        };
        let bytes = std::fs::read(path).expect("corpus file is readable");
        let set = preview(&bytes, format, OPTS, Take::All, &mut || true)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let [entry] = &set.entries[..] else {
            panic!("{}: {} entries", path.display(), set.entries.len());
        };
        assert_eq!(
            entry.thumbnail.is_some(),
            kind == "kpp",
            "{}",
            path.display()
        );
        *counts.entry((kind, outcome(entry))).or_default() += 1;
        assert_tip_shapes(Ok(set), OPTS);
    }
    assert_eq!(
        counts,
        tally(&[
            ("gbr", "drawn", 6),
            ("gih", "drawn", 31),
            ("kpp", "drawn", 69),
            ("kpp", "missing", 67),
            ("kpp", "no tip shape", 7),
            ("kpp", "svg", 1),
            ("myb", "no tip shape", 7),
        ])
    );
}

/// Two masked file tips of `RGBA_brushes.bundle` are carried only by
/// `Krita_4_Default_Resources.bundle`, and `draw_tip` looks in one bundle, so
/// they are missing.
#[test]
fn masked_brush_tips_of_krita_5_3_1_bundles_draw() {
    let Some(root) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let directory = root.join("krita/krita-5.3.1-shipped/bundles");
    if !directory.is_dir() {
        println!("skip: no {}", directory.display());
        return;
    }
    let mut bundles = Vec::new();
    files(&directory, &mut bundles);
    bundles.retain(|path| extension(&path.to_string_lossy()) == "bundle");
    let mut counts: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for path in &bundles {
        let bytes = std::fs::read(path).expect("bundle is readable");
        let mut bundle = Bundle::open(&bytes).expect("bundle opens");
        let listed: Vec<String> = bundle.presets().map(|r| r.path.clone()).collect();
        for member in listed {
            let Preset::Kpp(preset) = bundle.read_preset(&member).expect("preset reads") else {
                continue;
            };
            let enabled = ParamValue::Text("true".into());
            if preset.params.get("MaskingBrush/Enabled") != Some(&enabled) {
                continue;
            }
            let Some(ParamValue::Text(text)) =
                preset.params.get("MaskingBrush/Preset/brush_definition")
            else {
                panic!("{member} has no masked brush_definition");
            };
            let brush = parse_brush_definition(text).unwrap_or_else(|e| panic!("{member}: {e}"));
            let kind = match &brush.tip {
                Tip::Auto { .. } => "auto",
                Tip::File { .. } => "file",
                tip => panic!("{member}: {tip:?}"),
            };
            let masked = KppPreset {
                brush: Some(brush),
                ..preset
            };
            let outcome = match draw_tip(&masked, Some(&mut bundle), 64) {
                (TipPreview::Available(_), Some(_)) => "drawn",
                (TipPreview::Unavailable(UnavailableReason::MissingTip { .. }), None) => "missing",
                (tip, source) => panic!("{member}: {tip:?} {source:?}"),
            };
            *counts.entry((kind, outcome)).or_default() += 1;
        }
    }
    println!("masked tips: {counts:?}");
    assert_eq!(
        counts,
        tally(&[
            ("auto", "drawn", 4),
            ("file", "drawn", 3),
            ("file", "missing", 2)
        ])
    );
}
