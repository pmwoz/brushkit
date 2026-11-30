//! What the Krita fuzz targets run. `cargo test` replays their corpora
//! through these functions too, so the checks hold without nightly Rust.

// Each target uses one of these.
#![allow(dead_code)]

use brushkit_preview::krita::{
    parse_gbr, parse_gih, parse_kpp, parse_myb, Bundle, GimpBrush, GimpPixels, KppPreset,
    KppVersion, Preset, Tip, TipSource, MAX_GIH_CELLS, MAX_GIMP_DIMENSION, MAX_MYPAINT_INPUTS,
    MAX_MYPAINT_POINTS, MAX_MYPAINT_SETTINGS, MAX_PRESET_PARAMS, MAX_PRESET_RESOURCES,
};

pub fn kpp(data: &[u8]) {
    let Ok(preset) = parse_kpp(data) else { return };
    check_kpp(&preset);
    assert_eq!(preset.thumbnail, data, "the thumbnail is the file");
}

pub fn myb(data: &[u8]) {
    let Ok(preset) = parse_myb("fuzz.myb", data) else {
        return;
    };
    assert_eq!(preset.name, "fuzz");
    assert!(preset.settings.len() <= MAX_MYPAINT_SETTINGS);
    for setting in preset.settings.values() {
        assert!(setting.inputs.len() <= MAX_MYPAINT_INPUTS);
        assert!(setting
            .inputs
            .values()
            .all(|p| p.len() <= MAX_MYPAINT_POINTS));
    }
}

pub fn gimp(data: &[u8]) {
    if let Ok(brush) = parse_gbr(data) {
        check_gimp(&brush);
    }
    if let Ok(hose) = parse_gih(data) {
        assert!(!hose.cells.is_empty());
        assert!(hose.cells.len() <= hose.declared_cells as usize);
        assert!(hose.declared_cells <= MAX_GIH_CELLS);
        hose.cells.iter().for_each(check_gimp);
    }
}

pub fn bundle(data: &[u8]) {
    let Ok(mut bundle) = Bundle::open(data) else {
        return;
    };
    let resources = bundle.resources().to_vec();
    for resource in &resources {
        assert!(
            !matches!(bundle.read_member(&resource.path), Ok(None)),
            "{} is listed, so the zip holds it",
            resource.path
        );
        let Ok(Preset::Kpp(preset)) = bundle.read_preset(&resource.path) else {
            continue;
        };
        check_kpp(&preset);
        match bundle.resolve_tip(&preset) {
            Ok(Some(TipSource::Embedded(tip))) => {
                assert!(preset.resources.iter().any(|r| std::ptr::eq(r, tip)));
            }
            Ok(Some(TipSource::Bundled { path, .. })) => {
                assert!(resources
                    .iter()
                    .any(|r| r.path == path && r.resource_type == "brushes"));
            }
            Ok(None) => assert!(!matches!(
                preset.brush.as_ref().map(|b| &b.tip),
                Some(Tip::File { .. })
            )),
            Ok(Some(TipSource::Missing)) | Err(_) => {}
        }
    }
}

fn check_kpp(preset: &KppPreset) {
    assert!(!preset.paintop_id.is_empty());
    assert!(preset.params.len() <= MAX_PRESET_PARAMS);
    assert!(!preset.params.contains_key("brush_definition"));
    assert!(preset.resources.len() <= MAX_PRESET_RESOURCES);
    if preset.version == KppVersion::V2_2 {
        assert!(preset.resources.is_empty());
    }
    if let Some(tip) = preset.embedded_tip() {
        assert!(preset.resources.iter().any(|r| std::ptr::eq(r, tip)));
    }
    let numbers: Vec<f64> = match preset.brush.as_ref().map(|b| &b.tip) {
        Some(Tip::Auto {
            generator,
            spacing,
            angle,
            auto_spacing,
            randomness,
            density,
        }) => [
            generator.diameter,
            generator.ratio,
            generator.horizontal_fade,
            generator.vertical_fade,
            *spacing,
            *angle,
            auto_spacing.unwrap_or(0.0),
            *randomness,
            *density,
        ]
        .into(),
        Some(Tip::File {
            spacing,
            angle,
            auto_spacing,
            scale,
            ..
        }) => [*spacing, *angle, auto_spacing.unwrap_or(0.0), *scale].into(),
        Some(Tip::Text { spacing }) => [*spacing].into(),
        Some(Tip::Other(_)) | None => Vec::new(),
    };
    assert!(numbers.iter().all(|n| n.is_finite()), "{numbers:?}");
}

fn check_gimp(brush: &GimpBrush) {
    let (len, channels) = match &brush.pixels {
        GimpPixels::Gray(pixels) => (pixels.len(), 1),
        GimpPixels::Rgba(pixels) => (pixels.len(), 4),
    };
    let (width, height) = (brush.width as usize, brush.height as usize);
    assert!(width > 0 && height > 0);
    assert!(brush.width <= MAX_GIMP_DIMENSION && brush.height <= MAX_GIMP_DIMENSION);
    assert_eq!(len, width * height * channels);
    assert!(brush.spacing <= 1000);
}
