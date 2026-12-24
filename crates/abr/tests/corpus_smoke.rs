use std::path::{Path, PathBuf};

fn abr_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            abr_files(&path, out);
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("abr"))
        {
            out.push(path);
        }
    }
}

/// Every `.abr` under `BRUSHKIT_CORPUS_DIR`, sorted, with the root; `None`
/// when the variable is unset or not a directory.
fn corpus() -> Option<(PathBuf, Vec<PathBuf>)> {
    let root = std::env::var_os("BRUSHKIT_CORPUS_DIR").map(PathBuf::from)?;
    if !root.is_dir() {
        return None;
    }
    let mut files = Vec::new();
    abr_files(&root, &mut files);
    files.sort();
    Some((root, files))
}

#[test]
fn every_corpus_pack_parses() {
    let Some((root, files)) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    for path in &files {
        let bytes = std::fs::read(path).expect("corpus file is readable");
        let name = path.strip_prefix(&root).unwrap_or(path).display();
        assert!(
            brushkit_abr::parse_abr(&bytes).is_ok(),
            "{name} failed to parse"
        );
    }
    println!("parsed {} corpus pack(s)", files.len());
}

#[test]
fn all_deferred_parse_decodes_every_corpus_tip_like_parse_abr() {
    let Some((root, files)) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let mut checked = 0;
    let mut legacy = 0;
    for path in &files {
        let bytes = std::fs::read(path).expect("corpus file is readable");
        let name = path.strip_prefix(&root).unwrap_or(path).display();
        let Ok(eager) = brushkit_abr::parse_abr(&bytes) else {
            continue;
        };
        let all = brushkit_abr::parse_abr_all_deferred_without_patterns(&bytes)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(all.pack.brushes.len(), eager.brushes.len(), "{name}");
        for (i, brush) in eager.brushes.iter().enumerate() {
            let tip = all
                .decode_tip(i)
                .unwrap_or_else(|e| panic!("{name}: brush {i}: {e}"));
            assert_eq!(
                (tip.width, tip.height, tip.depth, &tip.data),
                (
                    brush.tip.width,
                    brush.tip.height,
                    brush.tip.depth,
                    &brush.tip.data
                ),
                "{name}: brush {i}"
            );
        }
        assert_eq!(
            all.pack.dropped_tip_details.len(),
            eager.dropped_tip_details.len(),
            "{name}"
        );
        for (j, (a, e)) in all
            .pack
            .dropped_tip_details
            .iter()
            .zip(&eager.dropped_tip_details)
            .enumerate()
        {
            assert_eq!(
                (a.bitmap.width, a.bitmap.height),
                (e.bitmap.width, e.bitmap.height),
                "{name}: dropped tip {j}"
            );
        }
        checked += 1;
        if matches!(
            eager.version,
            brushkit_abr::AbrVersion::V1 | brushkit_abr::AbrVersion::V2
        ) {
            legacy += 1;
        }
    }
    println!(
        "checked {checked} of {} corpus pack(s), {legacy} v1/v2",
        files.len()
    );
}

#[test]
fn deferred_parse_yields_the_pack_parse_abr_does() {
    let Some((root, files)) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let mut checked = 0;
    let mut unreadable = 0;
    let mut with_up_front = 0;
    for path in &files {
        let bytes = std::fs::read(path).expect("corpus file is readable");
        let name = path.strip_prefix(&root).unwrap_or(path).display();
        let Ok(eager) = brushkit_abr::parse_abr(&bytes) else {
            continue;
        };
        let deferred =
            brushkit_abr::parse_abr_deferred(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let pack = &deferred.pack;
        assert_eq!(pack.sampled_brushes, eager.sampled_brushes, "{name}");
        assert_eq!(
            pack.unreadable_tip_details, eager.unreadable_tip_details,
            "{name}"
        );
        assert_eq!(pack.brushes.len(), eager.brushes.len(), "{name}");
        for (i, (brush, expected)) in pack.brushes.iter().zip(&eager.brushes).enumerate() {
            assert_eq!(
                (&brush.id, &brush.uuid, &brush.name, brush.preset_index),
                (
                    &expected.id,
                    &expected.uuid,
                    &expected.name,
                    expected.preset_index
                ),
                "{name}: brush {i}"
            );
            let tip = deferred
                .decode_tip(i)
                .unwrap_or_else(|e| panic!("{name}: brush {i}: {e}"));
            assert_eq!(
                (tip.width, tip.height, tip.depth, &tip.data),
                (
                    expected.tip.width,
                    expected.tip.height,
                    expected.tip.depth,
                    &expected.tip.data
                ),
                "{name}: brush {i}"
            );
        }
        assert_eq!(
            pack.dropped_tip_details.len(),
            eager.dropped_tip_details.len(),
            "{name}"
        );
        for (j, (dropped, expected)) in pack
            .dropped_tip_details
            .iter()
            .zip(&eager.dropped_tip_details)
            .enumerate()
        {
            assert_eq!(
                (&dropped.uuid, &dropped.owners, &dropped.bitmap.data),
                (&expected.uuid, &expected.owners, &expected.bitmap.data),
                "{name}: dropped tip {j}"
            );
        }
        let skipped = |pack: &brushkit_abr::AbrPack| {
            pack.skipped_preset_details
                .iter()
                .map(|s| (s.name.clone(), s.uuid.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(skipped(pack), skipped(&eager), "{name}");

        let held: usize = (0..pack.brushes.len())
            .filter(|&i| !deferred.is_deferred(i))
            .map(|i| pack.brushes[i].tip.data.len())
            .chain(pack.dropped_tip_details.iter().map(|d| d.bitmap.data.len()))
            .sum();
        let up_front = deferred.up_front_decoded_len();
        let all = brushkit_abr::parse_abr_all_deferred_without_patterns(&bytes)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(all.up_front_decoded_len(), up_front, "{name}");
        let unreadable_tips = |pack: &brushkit_abr::AbrPack| {
            pack.unreadable_tip_details.len()
                + pack
                    .sampled_brushes
                    .iter()
                    .filter(|b| {
                        matches!(
                            b,
                            brushkit_abr::SampledBrush::Unavailable(
                                brushkit_abr::UnavailableBrush {
                                    cause: brushkit_abr::UnavailableTip::Unreadable(_),
                                    ..
                                }
                            )
                        )
                    })
                    .count()
        };
        if unreadable_tips(pack) > unreadable_tips(&all.pack) {
            assert!(up_front >= held, "{name}: {up_front} < {held}");
        } else {
            assert_eq!(up_front, held, "{name}");
        }
        if up_front > 0 {
            with_up_front += 1;
        }
        checked += 1;
        unreadable += eager.unreadable_tip_details.len()
            + eager
                .sampled_brushes
                .iter()
                .filter(|b| matches!(b, brushkit_abr::SampledBrush::Unavailable(_)))
                .count();
    }
    println!(
        "checked {checked} of {} corpus pack(s), {unreadable} unreadable or missing tip(s), \
         {with_up_front} with tips decoded up front",
        files.len()
    );
}

fn sampled_data(items: &[brushkit_abr::dump::DumpItem], out: &mut Vec<String>) {
    for item in items {
        match &item.value {
            brushkit_abr::dump::DumpValue::Text(text) if item.key == "sampledData" => {
                out.push(text.clone());
            }
            brushkit_abr::dump::DumpValue::Objc { items, .. } => sampled_data(items, out),
            _ => {}
        }
    }
}

#[test]
fn every_corpus_brush_uuid_is_a_sampled_data_uuid_of_its_preset() {
    let Some((root, files)) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let (mut matched, mut repeats, mut without) = (0, 0, 0);
    for path in &files {
        let bytes = std::fs::read(path).expect("corpus file is readable");
        let name = path.strip_prefix(&root).unwrap_or(path).display();
        let pack = brushkit_abr::parse_abr(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let presets = pack
            .raw_desc_block
            .as_deref()
            .map(|desc| brushkit_abr::dump::dump_descriptors(desc).presets)
            .unwrap_or_default();
        let sampled = pack.sampled_brushes.iter().map(|b| match b {
            brushkit_abr::SampledBrush::Readable(i) => {
                let b = &pack.brushes[*i];
                (&b.id, &b.uuid, b.preset_index)
            }
            brushkit_abr::SampledBrush::Unavailable(b) => (&b.id, &b.uuid, b.preset_index),
        });
        for (id, uuid, preset_index) in sampled {
            let Some(uuid) = uuid else {
                assert!(id.starts_with("brush_"), "{name}: {id} has no uuid");
                without += 1;
                continue;
            };
            if id != uuid {
                let n = id.strip_prefix(&format!("{uuid}-"));
                assert!(
                    n.is_some_and(|n| n.parse::<usize>().is_ok_and(|n| n >= 2)),
                    "{name}: id {id} is not uuid {uuid} or a repeat of it"
                );
                repeats += 1;
            }
            if let Some(preset) = preset_index.and_then(|pi| presets.get(pi)) {
                let mut uuids = Vec::new();
                sampled_data(&preset.items, &mut uuids);
                assert!(uuids.contains(uuid), "{name}: {uuid} is not in {uuids:?}");
                matched += 1;
            }
        }
    }
    println!("{matched} uuid(s) matched a preset, {repeats} repeat(s), {without} without a uuid");
    assert!(matched > 0, "no corpus brush matched a preset");
}

const BRVR_CONTROL_FIELDS: [&str; 8] = [
    "flow_control",
    "wetness_control",
    "mix_control",
    "roundness_control",
    "scatter_control",
    "count_control",
    "texture_depth_control",
    "color_fg_bg_control",
];

fn brvr_controls(d: &brushkit_abr::BrushDescriptor) -> [Option<i32>; 8] {
    [
        d.flow_control,
        d.wetness_control,
        d.mix_control,
        d.roundness_control,
        d.scatter_control,
        d.count_control,
        d.texture_depth_control,
        d.color_fg_bg_control,
    ]
}

#[test]
fn corpus_sets_a_nonzero_control_on_every_brvr_panel() {
    let Some((root, files)) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let mut presets = [0usize; 8];
    for path in &files {
        let bytes = std::fs::read(path).expect("corpus file is readable");
        let name = path.strip_prefix(&root).unwrap_or(path).display();
        let all = brushkit_abr::parse_abr_all_deferred_without_patterns(&bytes)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let descriptors = all
            .pack
            .brushes
            .iter()
            .map(|b| &b.descriptor)
            .chain(all.pack.computed_presets.iter().map(|p| &p.descriptor));
        for d in descriptors {
            for (count, control) in presets.iter_mut().zip(brvr_controls(d)) {
                if control.is_some_and(|c| c != 0) {
                    *count += 1;
                }
            }
        }
    }
    for (field, count) in BRVR_CONTROL_FIELDS.iter().zip(presets) {
        println!("{field}: {count} preset(s) with a nonzero control");
        assert!(count > 0, "no corpus preset sets a nonzero {field}");
    }
}

type DescriptorCheck = fn(&brushkit_abr::BrushDescriptor) -> bool;

const TRANSFER_MINIMUMS: [(&str, DescriptorCheck); 5] = [
    ("minimum_opacity_pct > 0", |d| {
        d.minimum_opacity_pct.is_some_and(|v| v > 0.0)
    }),
    ("minimum_flow_pct > 0", |d| {
        d.minimum_flow_pct.is_some_and(|v| v > 0.0)
    }),
    ("minimum_wetness_pct > 0", |d| {
        d.minimum_wetness_pct.is_some_and(|v| v > 0.0)
    }),
    ("minimum_mix_pct > 0", |d| {
        d.minimum_mix_pct.is_some_and(|v| v > 0.0)
    }),
    ("minimum_opacity_pct of 42", |d| {
        d.minimum_opacity_pct == Some(42.0)
    }),
];

#[test]
fn corpus_sets_every_transfer_minimum() {
    let Some((root, files)) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let mut presets = [0usize; TRANSFER_MINIMUMS.len()];
    for path in &files {
        let bytes = std::fs::read(path).expect("corpus file is readable");
        let name = path.strip_prefix(&root).unwrap_or(path).display();
        let all = brushkit_abr::parse_abr_all_deferred_without_patterns(&bytes)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let descriptors = all
            .pack
            .brushes
            .iter()
            .map(|b| &b.descriptor)
            .chain(all.pack.computed_presets.iter().map(|p| &p.descriptor));
        for d in descriptors {
            for (count, (_, check)) in presets.iter_mut().zip(TRANSFER_MINIMUMS) {
                if check(d) {
                    *count += 1;
                }
            }
        }
    }
    for ((condition, _), count) in TRANSFER_MINIMUMS.iter().zip(presets) {
        println!("{condition}: {count} preset(s)");
        assert!(count > 0, "no corpus preset has {condition}");
    }
}

const NON_DEFAULT_TOOL_SETTINGS: [(&str, DescriptorCheck); 9] = [
    ("a tool other than PbTl", |d| {
        d.tool_options.as_ref().is_some_and(|t| t.tool != "PbTl")
    }),
    ("opacity_pct < 100", |d| {
        d.tool_options
            .as_ref()
            .and_then(|t| t.opacity_pct)
            .is_some_and(|v| v < 100)
    }),
    ("flow_pct < 100", |d| {
        d.tool_options
            .as_ref()
            .and_then(|t| t.flow_pct)
            .is_some_and(|v| v < 100)
    }),
    ("a blend_mode other than Nrml", |d| {
        d.tool_options
            .as_ref()
            .and_then(|t| t.blend_mode.as_deref())
            .is_some_and(|m| m != "Nrml")
    }),
    ("smoothing on with smoothing_pct > 0", |d| {
        d.tool_options
            .as_ref()
            .is_some_and(|t| t.smoothing == Some(true) && t.smoothing_pct.is_some_and(|v| v > 0.0))
    }),
    ("wetness_pct", |d| {
        d.tool_options
            .as_ref()
            .is_some_and(|t| t.wetness_pct.is_some())
    }),
    ("dryness_pct", |d| {
        d.tool_options
            .as_ref()
            .is_some_and(|t| t.dryness_pct.is_some())
    }),
    ("mix_pct", |d| {
        d.tool_options.as_ref().is_some_and(|t| t.mix_pct.is_some())
    }),
    ("interpolation false", |d| d.interpolation == Some(false)),
];

#[test]
fn corpus_sets_a_non_default_value_for_every_tool_setting_and_intr() {
    let Some((root, files)) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let mut presets = [0usize; NON_DEFAULT_TOOL_SETTINGS.len()];
    for path in &files {
        let bytes = std::fs::read(path).expect("corpus file is readable");
        let name = path.strip_prefix(&root).unwrap_or(path).display();
        let all = brushkit_abr::parse_abr_all_deferred_without_patterns(&bytes)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let descriptors = all
            .pack
            .brushes
            .iter()
            .map(|b| &b.descriptor)
            .chain(all.pack.computed_presets.iter().map(|p| &p.descriptor));
        for d in descriptors {
            for (count, (_, check)) in presets.iter_mut().zip(NON_DEFAULT_TOOL_SETTINGS) {
                if check(d) {
                    *count += 1;
                }
            }
        }
    }
    for ((condition, _), count) in NON_DEFAULT_TOOL_SETTINGS.iter().zip(presets) {
        println!("{condition}: {count} preset(s)");
        assert!(count > 0, "no corpus preset has {condition}");
    }
}

#[test]
fn corpus_sets_a_non_default_tilt_scale_on_size_on_pen_tilt() {
    let Some((root, files)) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let (mut read, mut non_default) = (0, 0);
    for path in &files {
        let bytes = std::fs::read(path).expect("corpus file is readable");
        let name = path.strip_prefix(&root).unwrap_or(path).display();
        let all = brushkit_abr::parse_abr_all_deferred_without_patterns(&bytes)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let descriptors = all
            .pack
            .brushes
            .iter()
            .map(|b| &b.descriptor)
            .chain(all.pack.computed_presets.iter().map(|p| &p.descriptor));
        for d in descriptors {
            let Some(scale) = d.tilt_scale_pct else {
                continue;
            };
            read += 1;
            if d.pressure_size_control == Some(3) && scale != 200.0 {
                non_default += 1;
            }
        }
    }
    println!("tilt_scale_pct: {read} preset(s), {non_default} with Size on Pen Tilt and not 200 %");
    assert!(
        non_default > 0,
        "no corpus preset with Size on Pen Tilt reads a tilt_scale_pct other than 200 %"
    );
}

fn tool_options_items(
    items: &[brushkit_abr::dump::DumpItem],
) -> Option<&[brushkit_abr::dump::DumpItem]> {
    items.iter().find_map(|item| match &item.value {
        brushkit_abr::dump::DumpValue::Objc { items, .. } if item.key == "toolOptions" => {
            Some(items.as_slice())
        }
        _ => None,
    })
}

fn mdsl_only_layer_key_and_opacity(
    items: &[brushkit_abr::dump::DumpItem],
) -> Option<(String, i32)> {
    let options = tool_options_items(items)?;
    if options.iter().any(|i| i.key == "Md  " || i.key == "Opct") {
        return None;
    }
    let mdsl = options.iter().find_map(|item| match &item.value {
        brushkit_abr::dump::DumpValue::Objc { items, .. } if item.key == "MdSl" => Some(items),
        _ => None,
    })?;
    let long = |key: &str| {
        mdsl.iter().find_map(|i| match i.value {
            brushkit_abr::dump::DumpValue::Long(v) if i.key == key => Some(v),
            _ => None,
        })
    };
    let layer_key = String::from_utf8_lossy(&long("Ky  ")?.to_be_bytes()).into_owned();
    Some((layer_key, long("Opct")?))
}

#[test]
fn every_corpus_mdsl_preset_reads_its_blend_mode_and_opacity() {
    let Some((root, files)) = corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let mut checked = 0;
    for path in &files {
        let bytes = std::fs::read(path).expect("corpus file is readable");
        let name = path.strip_prefix(&root).unwrap_or(path).display();
        let pack = brushkit_abr::parse_abr(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let presets = pack
            .raw_desc_block
            .as_deref()
            .map(|desc| brushkit_abr::dump::dump_descriptors(desc).presets)
            .unwrap_or_default();
        let descriptors = pack
            .brushes
            .iter()
            .map(|b| (&b.descriptor, b.preset_index))
            .chain(
                pack.computed_presets
                    .iter()
                    .map(|p| (&p.descriptor, p.preset_index)),
            );
        for (d, preset_index) in descriptors {
            let Some((layer_key, opacity)) = preset_index
                .and_then(|pi| presets.get(pi))
                .and_then(|p| mdsl_only_layer_key_and_opacity(&p.items))
            else {
                continue;
            };
            let options = d.tool_options.as_ref().expect("toolOptions is parsed");
            assert_eq!(options.opacity_pct, Some(opacity), "{name}");
            let blend_mode = options.blend_mode.as_deref();
            assert!(
                blend_mode.is_some_and(|m| m != layer_key),
                "{name}: layer key {layer_key:?} read as {blend_mode:?}, not a BlnM id"
            );
            if layer_key == "mul " {
                assert_eq!(blend_mode, Some("Mltp"), "{name}");
            }
            checked += 1;
        }
    }
    println!("{checked} preset(s) with MdSl only");
    assert!(
        checked > 0,
        "no corpus preset stores its blend mode only in MdSl"
    );
}

fn legacy_corpus() -> Option<Vec<(String, Vec<u8>)>> {
    let (root, files) = corpus()?;
    let packs = files.iter().filter_map(|path| {
        let bytes = std::fs::read(path).expect("corpus file is readable");
        let name = path.strip_prefix(&root).unwrap_or(path).display();
        matches!(bytes.get(..2), Some([0, 1 | 2])).then(|| (name.to_string(), bytes))
    });
    Some(packs.collect())
}

struct LegacyEntry {
    spacing: u16,
    short_bounds: [i32; 4],
    bounds: [i32; 4],
}

fn sampled_legacy_entries(bytes: &[u8]) -> Vec<LegacyEntry> {
    let u16_at = |at: usize| u16::from_be_bytes(bytes[at..at + 2].try_into().unwrap());
    let u32_at = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    let mut entries = Vec::new();
    let mut at = 4;
    for _ in 0..u16_at(2) {
        let mut end = at + 6 + u32_at(at + 2) as usize;
        if u16_at(at) == 2 {
            let name_len = match u16_at(0) {
                2 => 4 + 2 * u32_at(at + 12) as usize,
                _ => 0,
            };
            let short_bounds = at + 13 + name_len;
            let bounds = short_bounds + 8;
            let entry = LegacyEntry {
                spacing: u16_at(at + 10),
                short_bounds: [0, 2, 4, 6].map(|i| i32::from(u16_at(short_bounds + i) as i16)),
                bounds: [0, 4, 8, 12].map(|i| u32_at(bounds + i) as i32),
            };
            let raw = bytes[bounds + 18] == 0;
            if raw {
                let [top, left, bottom, right] = entry.bounds;
                let bytes_per_pixel = usize::from(u16_at(bounds + 16)) / 8;
                let pixels = (bottom - top) as usize * (right - left) as usize * bytes_per_pixel;
                end = end.max(bounds + 19 + pixels);
            }
            entries.push(entry);
        }
        at = end;
    }
    entries
}

#[test]
fn legacy_corpus_brushes_read_the_spacing_their_entries_store() {
    let Some(packs) = legacy_corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let mut checked = 0;
    for (name, bytes) in &packs {
        let pack = brushkit_abr::parse_abr(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let entries = sampled_legacy_entries(bytes);
        assert_eq!(pack.sampled_brushes.len(), entries.len(), "{name}");
        for brush in &pack.brushes {
            let entry: usize = brush.id["brush_".len()..].parse().expect("an entry index");
            let spacing = entries[entry].spacing;
            assert_eq!(
                (brush.descriptor.spacing_pct, brush.descriptor.interpolation),
                (Some(f64::from(spacing)), Some(spacing > 0)),
                "{name}: {}",
                brush.id
            );
            checked += 1;
        }
    }
    println!("{checked} v1/v2 brush(es) read their stored spacing");
    assert!(checked > 0, "no corpus pack is v1 or v2");
}

#[test]
fn legacy_corpus_entries_repeat_their_bounds_and_hold_tips_over_32_px() {
    let Some(packs) = legacy_corpus() else {
        println!("skip: BRUSHKIT_CORPUS_DIR unset");
        return;
    };
    let mut checked = 0;
    for (name, bytes) in &packs {
        for (i, entry) in sampled_legacy_entries(bytes).iter().enumerate() {
            assert_eq!(entry.short_bounds, entry.bounds, "{name}: entry {i}");
            let [top, left, bottom, right] = entry.bounds;
            assert!((bottom - top).max(right - left) > 32, "{name}: entry {i}");
            checked += 1;
        }
    }
    println!("{checked} v1/v2 entries checked");
    assert!(checked > 0, "no corpus pack is v1 or v2");
}
