# Krita previews

A consumer passes the bytes of a Krita `.kpp`, MyPaint `.myb`, `.bundle`, or
GIMP `.gbr` or `.gih` file to `preview` with the matching `Format` and gets
entries like those of the other formats: each tip drawn or the reason it is
not. A bundle gives one entry per preset its manifest lists, in manifest
order, and never its loose tips. The other four give one entry. A Krita
preset's entry also carries its thumbnail, the PNG Krita shows for it, which
is never the tip.

## Sub-features

- `krita-bundle` returns one entry per listed preset (`.kpp` and `.myb`), with the `dc:title` of `meta.xml` as the set name. A preset that does not read is `Corrupt`, named by its file name without the extension.
- `krita-auto` draws an auto tip from its mask: circle or rectangle, default, soft or Gaussian falloff, ratio, spikes and angle. `source_dimensions` is the dab's size at full scale, the mask's box turned by the angle. An auto tip with a side over `procreate::MAX_PNG_DIMENSION` (16384) is `TooLarge`.
- `krita-file-tip` draws a PNG or GIMP file tip, found in the bundle or the preset's embedded resources. A PNG and a colour GIMP tip paint `(255 - gray) * alpha / 255`, so dark is ink. A gray GIMP tip stores coverage. A `.gih` draws its first cell.
- `krita-roundmarker` draws a `roundmarker` preset as a hard circle of its `diameter` param, 30 when it has none. A `diameter` that is not a finite number reads as 0 and draws an empty tip, as Qt's `toDouble` does. A `bytearray` value is read as text, and U+2212 reads as a minus sign.
- `krita-no-tip-shape` reports a paintop without a `brush_definition`, or with one in which Krita finds no `<Brush>`, and every MyPaint preset, as `NoTipShape { paintop }`. A `roundmarker` preset in that case draws its circle. The last repeated param wins, and an XML error after `<Brush>` opens keeps what was read before it, as Krita's QDom does. A declared entity still fails the `.kpp`.
- `krita-unavailable` reports `UnsupportedTipKind` with the type name for `svg_brush`, `abr_brush`, `kis_text_brush` and unknown types, and `MissingTip { id }` with the linked file name, or the md5 without one, for a tip the file does not carry.
- `krita-thumbnail` sets `thumbnail` to the `.kpp` file's bytes, or a bundled `.myb`'s `_prev.png`, inside the `MAX_PREVIEW_BYTES` budget. The first thumbnail that does not fit is `None` and spends the budget.
- `krita-single` previews a lone `.kpp`, `.myb`, `.gbr` or `.gih` as one entry. A `.myb` has no name in its bytes, so its entry name is empty. A file that does not read fails the whole call.

## How to get to it (user POV)

- `brushkit::preview::preview(&bytes, Format::Bundle, opts, Take::All, &mut || true)`, and `Format::Kpp`, `Format::Myb`, `Format::Gbr`, `Format::Gih` alike. There is no `preview_kpp` or `_first_available` wrapper. `Take::FirstAvailable(n)` and `keep_going` work as for the other formats.
- `PreviewEntry::thumbnail` for a preset's thumbnail.
- The Krita reader behind these previews, `parse_kpp`, `Bundle` and `draw_tip`, is its own feature, see [Krita reader](./krita-reader.md).

## Driving it with verify-brushkit

Preconditions:

- Baseline preconditions from the index hold.
- For the real-file runs, `$BRUSHKIT_CORPUS_DIR/krita/` holds the Krita 5.3.1 bundles and loose files. `$H doctor` counts `.kpp`, `.myb`, `.bundle`, `.gbr` and `.gih` files.

- **Seed bundle.** Run `$H run seed-bundle preview fuzz/corpus/krita_bundle/small_bundle --kind bundle`. Exit `0`, `.result.set_name` `"Seed"`, names `["Linked","Auto","Pen"]`. `Linked` is a 2x2 bundled `.gbr` tip, `Auto` a 20x20 auto tip, `Pen` `NoTipShape { paintop: "mypaintbrush" }`. `.result.counts.thumbnails` is `3`.
- **Seed presets.** With `--kind kpp`: `fuzz/corpus/krita_kpp/auto_v2` is `Auto`, available at 20x20 with `source_dimensions` 20x20. `no_tip` is `Deform`, `NoTipShape { paintop: "deformbrush" }`. `linked_v5` is `Corrupt("tip.gbr: GIMP brush at byte 0 is truncated")`, because the tip it embeds is 3 bytes. Each has a `thumbnail` whose `bytes` is the file size.
- **Seed auto and round-marker tips.** With `--kind kpp` under `fuzz/corpus/krita_kpp/`: `gauss_spikes` is `Gauss`, a 24 px Gaussian rectangle mask with 5 spikes turned by 0.7, available at 34x34 with `source_dimensions` 34x34. `round_marker` is `Marker` at 9x9. `prolog` is `Prolog` at 6x6, a definition with an XML prolog. `after_root` is `After root` at 8x8, the last repeated diameter. Open `sheet.png` of `gauss_spikes`: a spiky soft star.
- **Seed GIMP tips.** `fuzz/corpus/krita_gimp/gray_gbr --kind gbr` is `gray` at 2x1, `rgba_gbr --kind gbr` is `rgba` at 1x1, `short_hose --kind gih` is `Hose` at 1x2. None has a thumbnail.
- **Seed MyPaint.** `fuzz/corpus/krita_myb/pen --kind myb` is one entry named `""`, `NoTipShape { paintop: "mypaintbrush" }`, without a thumbnail.
- **Whole-file failures.** Exit `1`: `fuzz/corpus/krita_kpp/unsupported_version --kind kpp` gives `".kpp version \"5.1\""`, and `fuzz/corpus/krita_bundle/no_manifest --kind bundle` gives `"the bundle has no META-INF/manifest.xml"`.
- **Real bundle.** Run `$H run krita-bundle preview "$BRUSHKIT_CORPUS_DIR/krita/<bundle>.bundle" --max-cell 96`. Exit `0`, `.result.counts.entries` equals the presets the manifest lists, and `.result.counts.thumbnails` equals it too. Open `sheet.png`: tips are dark ink on white, not white shapes on black squares. Compare a few `tips/NNN.png` with `thumbnails/NNN.png` of the same index: the thumbnail shows a stroke of that tip.
- **Real loose files.** Run `preview` on a loose `.kpp`, `.gbr` or `.gih` under `$BRUSHKIT_CORPUS_DIR/krita/`. A version 2.2 `.kpp` with a file tip is `MissingTip`, because it embeds no tip.

## Gotchas

- The probe picks the format from the file extension. Seeds have none, so pass `--kind`.
- A bundle lists only what its manifest lists. One Krita 3 bundle of the corpus holds a preset its manifest omits, and neither Krita nor the preview shows it.
- `.result.counts.thumbnails` counts thumbnails kept within the budget. Thumbnails are written to `thumbnails/NNN.png` and are copies of real files, so they follow the public-evidence rule like `sheet.png`.
- An auto tip larger than `max_cell` is drawn at that size, as Krita draws its own preview, not drawn full size and scaled down. `source_dimensions` still reports the full size.
- An auto tip's `randomness` and `density` are noise and are not drawn.
