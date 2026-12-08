//! Drives the public `brushkit` API on one file and writes what it returned.
//! A usage error prints [`USAGE`].

use brushkit::abr::{self, AbrPack, SampledBrush, UnavailableTip};
use brushkit::preview::krita::{self, Bundle, KppPreset, ParamValue, Preset};
use brushkit::preview::procreate::{Zip, ZipReadError};
use brushkit::preview::{
    self, ContactSheetConfig, Format, PreviewOptions, PreviewSet, SheetBrush, Take, TipPreview,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
usage: brushkit-probe <command> <file> --out DIR [flags]

  parse    [--mode eager|deferred|deferred-no-patterns|all-deferred]
           abr::parse_abr or a deferred variant, DeferredPack::decode_tip per
           brush, synthesized_tip_side per computed preset
  preview  [--kind abr|brush|brushset|kpp|myb|bundle|gbr|gih] [--max-cell N]
           [--first N] [--stop-after N]
           preview_abr, preview_brush or preview_brushset, the _first_available
           twin with --first, preview::preview with a keep_going that returns
           true N times with --stop-after, preview::preview for Krita kinds;
           writes tips/NNN.png, thumbnails/NNN.png and sheet.png
  dump     abr::dump::dump_descriptors on parse_abr's raw_desc_block
  zip      [--read NAME] [--limit N]
           procreate::Zip::open, names, members_in_zip_order, conflicting_names,
           read_entry or read_entry_within
  krita    [--kind kpp|bundle] [--max-cell N]
           krita::parse_kpp or Bundle presets, draw_tip per preset,
           parse_brush_definition for a masked brush; writes tips/NNN.png and
           masked/NNN.png

--kind defaults to the file extension, so extensionless fuzz seeds need it.
--max-cell defaults to 128. summary.json is written into DIR and printed.
Exit 0: the library returned Ok. 1: it returned Err, in summary.json.
2: usage or I/O error. 101: a panic in the library, a bug on any input.
";

struct Args {
    command: String,
    file: PathBuf,
    out: PathBuf,
    flags: Vec<(String, String)>,
}

impl Args {
    fn flag(&self, name: &str) -> Option<&str> {
        self.flags
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let command = it
        .next()
        .filter(|c| !c.starts_with("--"))
        .ok_or("missing command")?;
    let file = PathBuf::from(it.next().ok_or("missing file")?);
    let mut flags = Vec::new();
    while let Some(key) = it.next() {
        let name = key
            .strip_prefix("--")
            .ok_or_else(|| format!("unexpected argument {key}"))?;
        let value = it.next().ok_or_else(|| format!("{key} needs a value"))?;
        flags.push((name.to_string(), value));
    }
    let out = flags
        .iter()
        .find(|(k, _)| k == "out")
        .map(|(_, v)| PathBuf::from(v))
        .ok_or("missing --out DIR")?;
    Ok(Args {
        command,
        file,
        out,
        flags,
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("brushkit-probe: {e}");
            ExitCode::from(2)
        }
    }
}

/// `Ok(true)` when the library call succeeded.
fn run() -> Result<bool, String> {
    let args = parse_args().map_err(|e| format!("{e}\n\n{USAGE}"))?;
    let bytes =
        std::fs::read(&args.file).map_err(|e| format!("read {}: {e}", args.file.display()))?;
    std::fs::create_dir_all(&args.out).map_err(|e| format!("create out dir: {e}"))?;

    let (ok, body) = match args.command.as_str() {
        "parse" => parse(&bytes, args.flag("mode").unwrap_or("eager"))?,
        "preview" => preview(&bytes, &args)?,
        "dump" => dump(&bytes),
        "zip" => zip(&bytes, &args)?,
        "krita" => krita_reader(&bytes, &args)?,
        other => return Err(format!("unknown command {other}\n\n{USAGE}")),
    };

    let summary = json!({
        "command": args.command,
        "input": args.file.display().to_string(),
        "input_bytes": bytes.len(),
        "ok": ok,
        "result": body,
    });
    let text = serde_json::to_string_pretty(&summary).expect("json values serialize");
    write(&args.out.join("summary.json"), text.as_bytes())?;
    println!("{text}");
    Ok(ok)
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("write {}: {e}", path.display()))
}

fn parse(bytes: &[u8], mode: &str) -> Result<(bool, Value), String> {
    let result = match mode {
        "eager" => {
            abr::parse_abr(bytes).map(|pack| pack_json(&pack, |i| tip_json(&pack.brushes[i].tip)))
        }
        "deferred" => abr::parse_abr_deferred(bytes).map(|d| deferred_json(&d)),
        "deferred-no-patterns" => {
            abr::parse_abr_deferred_without_patterns(bytes).map(|d| deferred_json(&d))
        }
        "all-deferred" => {
            abr::parse_abr_all_deferred_without_patterns(bytes).map(|d| deferred_json(&d))
        }
        other => return Err(format!("unknown --mode {other}")),
    };
    Ok(match result {
        Ok(v) => (true, json!({ "mode": mode, "pack": v })),
        Err(e) => (false, json!({ "mode": mode, "error": e.to_string() })),
    })
}

/// Tips of a deferred pack are decoded through `decode_tip`, the way a
/// consumer reads them.
fn deferred_json(d: &abr::DeferredPack) -> Value {
    let mut pack = pack_json(&d.pack, |i| match d.decode_tip(i) {
        Ok(tip) => tip_json(&tip),
        Err(e) => json!({ "error": e.to_string() }),
    });
    pack["up_front_decoded_len"] = json!(d.up_front_decoded_len());
    pack
}

fn tip_json(tip: &abr::TipBitmap) -> Value {
    json!({ "width": tip.width, "height": tip.height, "depth": tip.depth, "data_len": tip.data.len() })
}

/// `descriptor` is the `Debug` text of a `BrushDescriptor`, which has no serde
/// derive.
fn pack_json(pack: &AbrPack, tip: impl Fn(usize) -> Value) -> Value {
    json!({
        "version": pack.version.to_string(),
        "preset_count": pack.preset_count,
        "brushes": pack.brushes.iter().enumerate().map(|(i, b)| json!({
            "index": i,
            "id": b.id,
            "uuid": b.uuid,
            "name": b.name,
            "preset_index": b.preset_index,
            "tip": tip(i),
            "descriptor": format!("{:?}", b.descriptor),
        })).collect::<Vec<_>>(),
        "sampled_brushes": pack.sampled_brushes.iter().map(|s| match s {
            SampledBrush::Readable(i) => json!({ "readable": i }),
            SampledBrush::Unavailable(u) => json!({ "unavailable": {
                "id": u.id,
                "uuid": u.uuid,
                "name": u.name,
                "preset_index": u.preset_index,
                "cause": match &u.cause {
                    UnavailableTip::Missing { uuid } => json!({ "missing": { "uuid": uuid } }),
                    UnavailableTip::Unreadable(message) => json!({ "unreadable": message }),
                },
            }}),
        }).collect::<Vec<_>>(),
        "computed_presets": pack.computed_presets.iter().map(|p| {
            let g = p.descriptor.computed.clone().unwrap_or_default();
            json!({
                "name": p.name,
                "preset_index": p.preset_index,
                "diameter_px": g.diameter_px,
                "hardness_pct": g.hardness_pct,
                "angle_deg": g.angle_deg,
                "roundness_pct": g.roundness_pct,
                "synthesized_side": preview::synthesized_tip_side(&g),
                "descriptor": format!("{:?}", p.descriptor),
            })
        }).collect::<Vec<_>>(),
        "patterns": pack.patterns.iter().map(|p| json!({
            "id": p.id, "name": p.name, "width": p.width, "height": p.height, "mode": p.mode,
        })).collect::<Vec<_>>(),
        "diagnostics": {
            "dropped_pattern_count": pack.dropped_pattern_count,
            "unreadable_patt_chunk_count": pack.unreadable_patt_chunk_count,
            "dropped_samp_count": pack.dropped_samp_count,
            "dropped_tip_details": pack.dropped_tip_details.iter().map(|d| json!({
                "uuid": d.uuid,
                "width": d.width,
                "height": d.height,
                "owners": d.owners.iter().map(|o| json!({
                    "preset_index": o.preset_index, "name": o.name,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "unreadable_tip_details": pack.unreadable_tip_details.iter().map(|d| json!({
                "uuid": d.uuid,
                "message": d.message,
                "owners": d.owners.iter().map(|o| json!({
                    "preset_index": o.preset_index, "name": o.name,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "skipped_preset_count": pack.skipped_preset_count,
            "unsupported_tip_count": pack.unsupported_tip_count,
            "unsupported_tip_presets": pack.unsupported_tip_presets.iter().map(|p| &p.name).collect::<Vec<_>>(),
            "desc_parse_error": pack.desc_parse_error,
        },
    })
}

fn preview(bytes: &[u8], args: &Args) -> Result<(bool, Value), String> {
    let kind = match args.flag("kind") {
        Some(k) => k.to_string(),
        None => args
            .file
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .ok_or("no file extension, pass --kind")?,
    };
    let max_cell: u32 = parse_num(args.flag("max-cell").unwrap_or("128"), "--max-cell")?;
    let first: Option<usize> = args
        .flag("first")
        .map(|n| parse_num(n, "--first"))
        .transpose()?;
    let stop_after: Option<usize> = args
        .flag("stop-after")
        .map(|n| parse_num(n, "--stop-after"))
        .transpose()?;
    let opts = PreviewOptions { max_cell };

    let format = match kind.as_str() {
        "abr" => Format::Abr,
        "brush" => Format::Brush,
        "brushset" => Format::Brushset,
        "kpp" => Format::Kpp,
        "myb" => Format::Myb,
        "bundle" => Format::Bundle,
        "gbr" => Format::Gbr,
        "gih" => Format::Gih,
        other => return Err(format!("unknown kind {other}")),
    };
    let take = first.map_or(Take::All, Take::FirstAvailable);

    // `--stop-after K` calls `preview` directly with a `keep_going` that
    // returns true K times, the way a host with a time limit stops a call.
    // The Krita formats have no wrapper, so they always go through `preview`.
    let mut calls = 0;
    let result = match (format, first, stop_after) {
        (format, _, Some(k)) => preview::preview(bytes, format, opts, take, &mut || {
            calls += 1;
            calls <= k
        }),
        (Format::Abr, None, None) => preview::preview_abr(bytes, opts),
        (Format::Abr, Some(n), None) => preview::preview_abr_first_available(bytes, opts, n),
        (Format::Brush, None, None) => preview::preview_brush(bytes, opts),
        (Format::Brush, Some(n), None) => preview::preview_brush_first_available(bytes, opts, n),
        (Format::Brushset, None, None) => preview::preview_brushset(bytes, opts),
        (Format::Brushset, Some(n), None) => {
            preview::preview_brushset_first_available(bytes, opts, n)
        }
        (format, _, None) => preview::preview(bytes, format, opts, take, &mut || true),
    };
    let head = json!({
        "kind": kind,
        "max_cell": max_cell,
        "first": first,
        "stop_after": stop_after,
        "keep_going_calls": stop_after.map(|_| calls),
    });
    match result {
        Ok(set) => Ok((true, set_json(&set, head, &args.out)?)),
        Err(e) => Ok((false, json!({ "call": head, "error": e.to_string() }))),
    }
}

fn parse_num<T: std::str::FromStr>(s: &str, flag: &str) -> Result<T, String> {
    s.parse()
        .map_err(|_| format!("{flag} needs a number, got {s}"))
}

fn set_json(set: &PreviewSet, head: Value, out: &Path) -> Result<Value, String> {
    for dir in ["tips", "thumbnails"] {
        std::fs::create_dir_all(out.join(dir)).map_err(|e| format!("create {dir} dir: {e}"))?;
    }

    let mut entries = Vec::new();
    let mut sheet = Vec::new();
    let (mut available, mut unavailable, mut thumbnails) = (0, 0, 0);
    for entry in &set.entries {
        let source = entry
            .source_dimensions
            .map(|d| json!({ "width": d.width(), "height": d.height() }));
        let tip = match &entry.tip {
            TipPreview::Available(bitmap) => {
                available += 1;
                let file = format!("tips/{:03}.png", entry.index);
                let png = preview::generate_preview_png(bitmap)?;
                write(&out.join(&file), &png)?;
                sheet.push(SheetBrush {
                    name: &entry.name,
                    bitmap,
                });
                json!({ "available": { "width": bitmap.width, "height": bitmap.height, "png": file } })
            }
            TipPreview::Unavailable(reason) => {
                unavailable += 1;
                json!({ "unavailable": format!("{reason:?}") })
            }
        };
        let thumbnail = match &entry.thumbnail {
            Some(png) => {
                thumbnails += 1;
                let file = format!("thumbnails/{:03}.png", entry.index);
                write(&out.join(&file), png)?;
                json!({ "bytes": png.len(), "png": file })
            }
            None => Value::Null,
        };
        entries.push(json!({
            "index": entry.index,
            "name": entry.name,
            "tip": tip,
            "source_dimensions": source,
            "thumbnail": thumbnail,
        }));
    }

    let config = ContactSheetConfig {
        show_names: true,
        ..ContactSheetConfig::default()
    };
    write(
        &out.join("sheet.png"),
        &preview::generate_contact_sheet_png(&sheet, &config)?,
    )?;

    Ok(json!({
        "call": head,
        "set_name": set.set_name,
        "counts": {
            "entries": set.entries.len(),
            "available": available,
            "unavailable": unavailable,
            "thumbnails": thumbnails,
        },
        "not_reached": set.not_reached,
        "entries": entries,
        "sheet": "sheet.png",
    }))
}

fn dump(bytes: &[u8]) -> (bool, Value) {
    match abr::parse_abr(bytes) {
        Ok(pack) => match &pack.raw_desc_block {
            Some(desc) => {
                let dump = abr::dump::dump_descriptors(desc);
                let value = serde_json::to_value(&dump).expect("dump serializes");
                (true, value)
            }
            None => (true, json!({ "no_desc_block": pack.version.to_string() })),
        },
        Err(e) => (false, json!({ "error": e.to_string() })),
    }
}

/// Opens the file through the guarded `procreate::Zip`, lists its entries
/// and, with `--read`, reads one entry, under `--limit` when given.
fn zip(bytes: &[u8], args: &Args) -> Result<(bool, Value), String> {
    let mut zip = match Zip::open(bytes) {
        Ok(zip) => zip,
        Err(e) => return Ok((false, json!({ "error": e }))),
    };
    let mut body = json!({
        "names": zip.names(),
        "members_in_zip_order": zip.members_in_zip_order(),
        "conflicting_names": zip.conflicting_names(),
    });
    let Some(name) = args.flag("read") else {
        return Ok((true, body));
    };
    let limit: Option<usize> = args
        .flag("limit")
        .map(|n| parse_num(n, "--limit"))
        .transpose()?;
    let read = match limit {
        Some(limit) => zip.read_entry_within(name, limit),
        None => zip.read_entry(name),
    };
    let ok = read.is_ok();
    body["read"] = json!({
        "name": name,
        "contains": zip.contains(name),
        "limit": limit,
        "result": match read {
            Ok(data) => json!({ "len": data.len() }),
            Err(ZipReadError::OverLimit { name, declared, limit }) => {
                json!({ "over_limit": { "name": name, "declared": declared, "limit": limit } })
            }
            Err(ZipReadError::Failed(message)) => json!({ "failed": message }),
        },
    });
    Ok((ok, body))
}

/// Reads a `.kpp` with `parse_kpp`, or every preset of a bundle with
/// `Bundle::open` and `read_preset`, and draws each tip with `draw_tip`. When
/// a preset has a `MaskingBrush/Preset/brush_definition` param, its masked
/// tip is parsed with `parse_brush_definition` and drawn too.
fn krita_reader(bytes: &[u8], args: &Args) -> Result<(bool, Value), String> {
    let kind = match args.flag("kind") {
        Some(k) => k.to_string(),
        None => args
            .file
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .ok_or("no file extension, pass --kind")?,
    };
    let max_cell: u32 = parse_num(args.flag("max-cell").unwrap_or("128"), "--max-cell")?;
    for dir in ["tips", "masked"] {
        std::fs::create_dir_all(args.out.join(dir))
            .map_err(|e| format!("create {dir} dir: {e}"))?;
    }
    let head = json!({ "kind": kind, "max_cell": max_cell });
    match kind.as_str() {
        "kpp" => Ok(match krita::parse_kpp(bytes) {
            Ok(preset) => {
                let entry = kpp_json(0, &preset, None, max_cell, &args.out)?;
                (true, json!({ "call": head, "presets": [entry] }))
            }
            Err(e) => (false, json!({ "call": head, "error": e.to_string() })),
        }),
        "bundle" => {
            let mut bundle = match Bundle::open(bytes) {
                Ok(bundle) => bundle,
                Err(e) => return Ok((false, json!({ "call": head, "error": e.to_string() }))),
            };
            let title = bundle.meta().elements.get("dc:title").cloned();
            let resources = bundle.resources().len();
            let paths: Vec<String> = bundle.presets().map(|r| r.path.clone()).collect();
            let mut presets = Vec::new();
            for (index, path) in paths.iter().enumerate() {
                let entry = match bundle.read_preset(path) {
                    Ok(Preset::Kpp(preset)) => {
                        kpp_json(index, &preset, Some(&mut bundle), max_cell, &args.out)?
                    }
                    Ok(Preset::MyPaint(preset)) => {
                        json!({ "index": index, "kind": "mypaint", "name": preset.name })
                    }
                    Err(e) => json!({ "index": index, "error": e.to_string() }),
                };
                presets.push(json!({ "path": path, "preset": entry }));
            }
            Ok((
                true,
                json!({ "call": head, "title": title, "resources": resources, "presets": presets }),
            ))
        }
        other => Err(format!("unknown kind {other}")),
    }
}

fn kpp_json(
    index: usize,
    preset: &KppPreset,
    mut bundle: Option<&mut Bundle<'_>>,
    max_cell: u32,
    out: &Path,
) -> Result<Value, String> {
    let tip = drawn_json(
        krita::draw_tip(preset, bundle.as_deref_mut(), max_cell),
        out,
        &format!("tips/{index:03}.png"),
    )?;
    let masked = match preset.params.get("MaskingBrush/Preset/brush_definition") {
        None => Value::Null,
        Some(value) => {
            let text = match value {
                ParamValue::Text(text) => Ok(text.as_str()),
                ParamValue::Bytes(bytes) => {
                    std::str::from_utf8(bytes).map_err(|e| format!("bytearray is not UTF-8: {e}"))
                }
            };
            match text.and_then(|t| krita::parse_brush_definition(t).map_err(|e| e.to_string())) {
                Ok(brush) => {
                    let tip_debug = format!("{:?}", brush.tip);
                    let masked = KppPreset {
                        brush: Some(brush),
                        ..preset.clone()
                    };
                    json!({
                        "enabled": preset.params.get("MaskingBrush/Enabled").map(param_json),
                        "tip": tip_debug,
                        "drawn": drawn_json(
                            krita::draw_tip(&masked, bundle, max_cell),
                            out,
                            &format!("masked/{index:03}.png"),
                        )?,
                    })
                }
                Err(e) => json!({ "error": e }),
            }
        }
    };
    Ok(json!({
        "index": index,
        "kind": "kpp",
        "name": preset.name,
        "paintop_id": preset.paintop_id,
        "version": format!("{:?}", preset.version),
        "params": preset.params.len(),
        "brush_tip": preset.brush.as_ref().map(|b| format!("{:?}", b.tip)),
        "resources": preset.resources.iter().map(|r| json!({
            "type": r.resource_type, "name": r.name, "file_name": r.file_name, "bytes": r.bytes.len(),
        })).collect::<Vec<_>>(),
        "embedded_tip": preset.embedded_tip().map(|r| &r.file_name),
        "thumbnail_bytes": preset.thumbnail.len(),
        "tip": tip,
        "masked": masked,
    }))
}

fn param_json(value: &ParamValue) -> Value {
    match value {
        ParamValue::Text(text) => json!(text),
        ParamValue::Bytes(bytes) => json!({ "bytes": bytes.len() }),
    }
}

fn drawn_json(
    (tip, source): (TipPreview, Option<preview::SourceDimensions>),
    out: &Path,
    file: &str,
) -> Result<Value, String> {
    let source = source.map(|d| json!({ "width": d.width(), "height": d.height() }));
    Ok(match tip {
        TipPreview::Available(bitmap) => {
            write(&out.join(file), &preview::generate_preview_png(&bitmap)?)?;
            json!({ "available": { "width": bitmap.width, "height": bitmap.height, "png": file }, "source_dimensions": source })
        }
        TipPreview::Unavailable(reason) => {
            json!({ "unavailable": format!("{reason:?}"), "source_dimensions": source })
        }
    })
}
