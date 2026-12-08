# Krita reader

A consumer reads a Krita `.kpp` or `.bundle` itself instead of asking for a
preview: the preset's name, paintop, version, params, typed brush definition,
embedded resources and thumbnail, and a bundle's metadata and preset list. It
draws a parsed preset's tip with `draw_tip`, including a masked brush's tip
parsed from the preset's `MaskingBrush/Preset/brush_definition` param.

## Sub-features

- `reader-kpp` parses a `.kpp` with `parse_kpp` into a `KppPreset`, or returns the same whole-file error `preview` gives.
- `reader-bundle` opens a bundle with `Bundle::open` without reading its members, lists its manifest presets with `presets`, and reads each with `read_preset` as `Preset::Kpp` or `Preset::MyPaint`.
- `reader-draw-tip` draws a preset's tip with `draw_tip(preset, bundle, max_cell)`, looking a file tip up in the given bundle, or among the preset's embedded resources without one. It differs from `preview` in three ways: an auto tip is drawn unturned at its mask's own size, no tip counts toward `MAX_PREVIEW_BYTES`, and a `max_cell` of 0 draws as 1.
- `reader-masked` parses a masked brush's definition with `parse_brush_definition` and draws it by passing a copy of the preset with that `brush` to `draw_tip`.

## How to get to it (user POV)

- `brushkit::preview::krita::parse_kpp(&bytes)`, and `KppPreset::embedded_tip`.
- `brushkit::preview::krita::Bundle::open(&bytes)`, then `meta`, `resources`, `presets` and `read_preset(path)`.
- `brushkit::preview::krita::draw_tip(&preset, Some(&mut bundle) | None, max_cell)`.
- `brushkit::preview::krita::parse_brush_definition(text)`.
- `parse_myb`, `parse_gbr` and `parse_gih` are public too. The probe reaches them only through [Krita previews](./krita-preview.md).

## Driving it with verify-brushkit

Preconditions:

- Baseline preconditions from the index hold.
- The probe's `krita` command takes `--kind kpp|bundle` (default from the extension) and `--max-cell N` (default 128). `.result.presets[]` holds one object per preset, inside `{path, preset}` for a bundle, with `name`, `paintop_id`, `version`, `params` (the count), `brush_tip` (the `Debug` text of `brush.tip`), `resources`, `embedded_tip`, `thumbnail_bytes`, `tip` and `masked`. `tip` is `draw_tip`'s result, written to `tips/NNN.png` when available. `masked` is `null` without a masked definition param, otherwise `enabled` (the `MaskingBrush/Enabled` param), `tip` and `drawn`, written to `masked/NNN.png`. A bundled MyPaint preset is `{"kind":"mypaint","name":...}`.

- **Unturned auto tip.** Run `$H run reader-gauss krita fuzz/corpus/krita_kpp/gauss_spikes --kind kpp`. `.result.presets[0].tip.available` is 24x24 with `source_dimensions` 24x24, where `preview` of the same seed gives 34x34, the box turned by 0.7. `brush_tip` contains `angle: 0.7`.
- **max_cell 0.** Run `$H run reader-cell0 krita fuzz/corpus/krita_kpp/auto_v2 --kind kpp --max-cell 0`. Exit `0`, the tip is available at 1x1. `preview` with `--max-cell 0` is exit `1`.
- **Embedded tip.** Run `$H run reader-linked krita fuzz/corpus/krita_kpp/linked_v5 --kind kpp`. `resources` is one 3-byte `brushes` resource `tip.gbr`, `embedded_tip` is `"tip.gbr"`, and `tip.unavailable` is `Corrupt("tip.gbr: GIMP brush at byte 0 is truncated")`.
- **Seed bundle.** Run `$H run reader-bundle krita fuzz/corpus/krita_bundle/small_bundle --kind bundle`. `.result.title` is `"Seed"`, `.result.resources` `4`, and the presets are `Linked.kpp` (tip 2x2 from the bundle), `Auto.kpp` (20x20) and `Pen.myb` as `mypaint`.
- **Whole-file failures.** Exit `1`: `fuzz/corpus/krita_kpp/unsupported_version --kind kpp` gives `".kpp version \"5.1\""`, and `fuzz/corpus/krita_bundle/no_manifest --kind bundle` gives `"the bundle has no META-INF/manifest.xml"`.
- **Real masked tips.** Run `$H run "reader-<name>" krita "$b" --max-cell 64` for each `$b` in `$BRUSHKIT_CORPUS_DIR/krita/krita-5.3.1-shipped/bundles/*.bundle`. Over all runs, the presets whose `masked.enabled` is `"true"` count 4 auto tips drawn, 3 file tips drawn and 2 file tips `MissingTip`, the counts `masked_brush_tips_of_krita_5_3_1_bundles_draw` in `crates/preview/tests/krita_corpus.rs` asserts. Tally them with `jq -s '[.[].result.presets[].preset | select(.masked.enabled == "true") | [(.masked.tip | split(" ")[0]), (if .masked.drawn.available then "drawn" else (.masked.drawn.unavailable | split(" ")[0]) end)]] | group_by(.) | map([.[0], length])'`. Open a few `masked/NNN.png`: auto tips are soft or hard dabs, file tips textured shapes.
- **Real bytearray masked param.** Run `krita` on a bundle under `$BRUSHKIT_CORPUS_DIR/krita/` whose masked definition is a `bytearray` param. Its `masked.drawn` is available, like a text one.

## Gotchas

- A `bytearray` param reads as `ParamValue::Bytes`. `parse_brush_definition` takes text, so the probe passes the bytes as UTF-8, the way a consumer would, and reports `masked.error` when they are not UTF-8.
- The 2 missing masked tips are members of another shipped bundle. `draw_tip` searches only the bundle it is given, as `preview` does.
- `draw_tip` spends no budget, so a consumer that draws a whole bundle this way owns the memory limit. The probe draws every preset of a bundle in one run.
- A `.kpp` passed with no bundle finds a file tip only among its embedded resources, so a version 2.2 `.kpp` with a file tip is `MissingTip`.
- `tips/` and `masked/` of a real file are copies of it and follow the public-evidence rule in `SKILL.md`.
