//! Krita files of the corpus in `BRUSHKIT_CORPUS_DIR`, skipped when it is
//! unset. The Krita 5.3.1 bundles are found under `krita/`.

use brushkit_preview::krita::{
    parse_gbr, parse_gih, parse_kpp, parse_myb, Bundle, KppPreset, Preset, Tip, TipSource,
};
use brushkit_preview::procreate::Zip;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
