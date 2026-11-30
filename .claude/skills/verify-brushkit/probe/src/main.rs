//! Drives the public `brushkit` API on one file and writes what it returned.
//!
//!   brushkit-probe parse   <file> --out DIR [--mode eager|deferred|deferred-no-patterns|all-deferred]
//!   brushkit-probe preview <file> --out DIR [--kind abr|brush|brushset|kpp|myb|bundle|gbr|gih] [--max-cell N] [--first N] [--stop-after N]
//!   brushkit-probe dump    <file> --out DIR
//!   brushkit-probe zip     <file> --out DIR [--read NAME] [--limit N]
//!
//! Every command writes `summary.json` into DIR and prints it to stdout.
//! `preview` also writes `tips/NNN.png` per available tip,
//! `thumbnails/NNN.png` per Krita preset thumbnail, and `sheet.png`.
//! Exit code: 0 when the library returned Ok, 1 when it returned Err (the
//! error is in `summary.json`), 2 on a usage or I/O error.

use brushkit::abr::{self, AbrPack, SampledBrush, UnavailableTip};
use brushkit::preview::procreate::{Zip, ZipReadError};
use brushkit::preview::{
    self, ContactSheetConfig, Format, PreviewOptions, PreviewSet, SheetBrush, Take, TipPreview,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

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
    let command = it.next().ok_or("missing command")?;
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
    let args = parse_args()?;
    let bytes =
        std::fs::read(&args.file).map_err(|e| format!("read {}: {e}", args.file.display()))?;
    std::fs::create_dir_all(&args.out).map_err(|e| format!("create out dir: {e}"))?;

    let (ok, body) = match args.command.as_str() {
        "parse" => parse(&bytes, args.flag("mode").unwrap_or("eager"))?,
        "preview" => preview(&bytes, &args)?,
        "dump" => dump(&bytes),
        "zip" => zip(&bytes, &args)?,
        other => return Err(format!("unknown command {other}")),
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
