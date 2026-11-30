//! GIMP brush tips: `.gbr`, one tip, and `.gih`, an image hose of several
//! `.gbr` cells. Krita reads both as `gbr_brush` tips.

use super::{malformed, too_large, KritaError};
use std::collections::BTreeMap;

/// The largest side of a GIMP tip or hose cell, the side limit the other tip
/// readers use. The real `.gbr` tips and `.gih` cells are at most 514 pixels.
pub const MAX_GIMP_DIMENSION: u32 = 16384;
/// The most cells a `.gih` declares. The 159 real hoses declare at most 24.
pub const MAX_GIH_CELLS: u32 = 4096;

/// A `.gbr` tip, or one cell of a `.gih`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GimpBrush {
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// The stamp spacing in percent of the tip size. A version 1 file stores
    /// none, and GIMP and Krita both use 25.
    pub spacing: u32,
    pub pixels: GimpPixels,
}

/// The pixels of a [`GimpBrush`], row by row, `width * height` of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GimpPixels {
    /// One byte per pixel, the coverage: 255 paints fully, 0 not at all.
    Gray(Vec<u8>),
    /// Four bytes per pixel, red, green, blue and alpha, not premultiplied.
    Rgba(Vec<u8>),
}

/// A `.gih` image hose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GimpHose {
    /// The first line of the file.
    pub name: String,
    /// The cell count the second line declares. A file can hold fewer cells:
    /// Krita reads cells until the count or the end of the file, whichever
    /// comes first, and so does this reader.
    pub declared_cells: u32,
    /// The `key:value` pairs after the count on the second line, such as
    /// `dim`, `rank0` and `sel0`, as written.
    pub parameters: BTreeMap<String, String>,
    /// The cells in file order, at least one.
    pub cells: Vec<GimpBrush>,
}

/// Reads a `.gbr` file. Bytes after the pixels are ignored, as Krita ignores
/// them.
pub fn parse_gbr(bytes: &[u8]) -> Result<GimpBrush, KritaError> {
    read_brush(bytes, 0).map(|(brush, _)| brush)
}

/// Reads a `.gih` file: the name line, the parameter line, then the cells as
/// `.gbr` data back to back.
pub fn parse_gih(bytes: &[u8]) -> Result<GimpHose, KritaError> {
    let mut lines = bytes.splitn(3, |&b| b == b'\n');
    let (Some(name), Some(parameters), Some(cells)) = (lines.next(), lines.next(), lines.next())
    else {
        return Err(malformed("a .gih needs a name line and a parameter line"));
    };
    let parameters = String::from_utf8_lossy(parameters);
    let (count, rest) = parameters
        .split_once(' ')
        .unwrap_or((parameters.as_ref(), ""));
    let declared_cells: u32 = count
        .parse()
        .map_err(|_| malformed(format!(".gih cell count {count:?} is not a number")))?;
    if declared_cells == 0 {
        return Err(malformed("a .gih declares no cells"));
    }
    if declared_cells > MAX_GIH_CELLS {
        return Err(too_large(
            ".gih cell count",
            declared_cells,
            MAX_GIH_CELLS as usize,
        ));
    }
    let parameters = rest
        .split(' ')
        .filter_map(|pair| pair.split_once(':'))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    let start = bytes.len() - cells.len();
    let mut at = start;
    let mut brushes = Vec::new();
    while brushes.len() < declared_cells as usize && at < bytes.len() {
        let (brush, end) = read_brush(bytes, at)?;
        brushes.push(brush);
        at = end;
    }
    if brushes.is_empty() {
        return Err(malformed("a .gih holds no cells"));
    }
    Ok(GimpHose {
        name: String::from_utf8_lossy(name).into_owned(),
        declared_cells,
        parameters,
        cells: brushes,
    })
}

/// The brush that starts at `at` and the offset just past its pixels.
fn read_brush(bytes: &[u8], at: usize) -> Result<(GimpBrush, usize), KritaError> {
    let data = &bytes[at..];
    let field = |i: usize| -> Option<u32> {
        let word = data.get(i * 4..i * 4 + 4)?;
        Some(u32::from_be_bytes(word.try_into().ok()?))
    };
    let truncated = || malformed(format!("GIMP brush at byte {at} is truncated"));
    let header = |i| field(i).ok_or_else(truncated);
    let (header_size, version, width, height, depth) =
        (header(0)?, header(1)?, header(2)?, header(3)?, header(4)?);
    let (base, spacing) = match version {
        1 => (20, 25),
        2 => (28, header(6)?),
        _ => {
            return Err(KritaError::Unsupported(format!(
                "GIMP brush version {version}"
            )))
        }
    };
    if spacing > 1000 {
        return Err(malformed(format!(
            "GIMP brush spacing {spacing} is over 1000"
        )));
    }
    let header_size = header_size as usize;
    if header_size < base || header_size > data.len() {
        return Err(malformed(format!(
            "GIMP brush header size {header_size} does not fit"
        )));
    }
    if width == 0 || height == 0 {
        return Err(malformed("GIMP brush has no pixels"));
    }
    for side in [width, height] {
        if side > MAX_GIMP_DIMENSION {
            return Err(too_large(
                "GIMP brush side",
                side,
                MAX_GIMP_DIMENSION as usize,
            ));
        }
    }
    let channels: u64 = match depth {
        1 | 4 => depth.into(),
        _ => {
            return Err(KritaError::Unsupported(format!(
                "GIMP brush with {depth} bytes per pixel"
            )))
        }
    };
    let len = u64::from(width) * u64::from(height) * channels;
    if len > (data.len() - header_size) as u64 {
        return Err(truncated());
    }
    let end = header_size + len as usize;
    let pixels = data[header_size..end].to_vec();
    let name = &data[base..header_size];
    let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())];
    // Version 1 leaves the encoding open, and Krita reads it as Latin-1.
    let name = if version == 1 {
        name.iter().map(|&b| char::from(b)).collect()
    } else {
        String::from_utf8_lossy(name).into_owned()
    };
    let brush = GimpBrush {
        name,
        width,
        height,
        spacing,
        pixels: if depth == 1 {
            GimpPixels::Gray(pixels)
        } else {
            GimpPixels::Rgba(pixels)
        },
    };
    Ok((brush, at + end))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A version 2 `.gbr` of `pixels`, with `name` NUL-terminated.
    fn gbr(name: &str, width: u32, height: u32, depth: u32, pixels: &[u8]) -> Vec<u8> {
        let header_size = 28 + name.len() as u32 + 1;
        let mut out = Vec::new();
        for word in [header_size, 2, width, height, depth] {
            out.extend_from_slice(&word.to_be_bytes());
        }
        out.extend_from_slice(b"GIMP");
        out.extend_from_slice(&10u32.to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.extend_from_slice(pixels);
        out
    }

    #[test]
    fn reads_a_gray_v2_brush() {
        let brush = parse_gbr(&gbr("Dot", 2, 1, 1, &[255, 7])).unwrap();
        assert_eq!(
            brush,
            GimpBrush {
                name: "Dot".into(),
                width: 2,
                height: 1,
                spacing: 10,
                pixels: GimpPixels::Gray(vec![255, 7]),
            }
        );
    }

    #[test]
    fn reads_an_rgba_brush() {
        let brush = parse_gbr(&gbr("C", 1, 1, 4, &[1, 2, 3, 4])).unwrap();
        assert_eq!(brush.pixels, GimpPixels::Rgba(vec![1, 2, 3, 4]));
    }

    #[test]
    fn a_v1_brush_has_no_spacing_and_a_latin1_name() {
        let mut bytes = Vec::new();
        for word in [20 + 2, 1, 1, 1, 1] {
            bytes.extend_from_slice(&u32::to_be_bytes(word));
        }
        bytes.extend_from_slice(&[0xE9, 0]);
        bytes.push(9);
        let brush = parse_gbr(&bytes).unwrap();
        assert_eq!((brush.name.as_str(), brush.spacing), ("\u{e9}", 25));
        assert_eq!(brush.pixels, GimpPixels::Gray(vec![9]));
    }

    #[test]
    fn rejects_bad_headers_without_allocating_their_size() {
        let ok = gbr("x", 2, 2, 1, &[0; 4]);
        let set = |at: usize, value: u32| {
            let mut bytes = ok.clone();
            bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
            bytes
        };
        assert!(matches!(
            parse_gbr(&set(4, 3)),
            Err(KritaError::Unsupported(_))
        ));
        assert!(matches!(
            parse_gbr(&set(16, 3)),
            Err(KritaError::Unsupported(_))
        ));
        assert!(matches!(
            parse_gbr(&set(8, MAX_GIMP_DIMENSION + 1)),
            Err(KritaError::TooLarge { .. })
        ));
        for bad in [
            set(0, 27),
            set(0, u32::MAX),
            set(8, 0),
            set(8, 3),
            set(24, 1001),
            ok[..ok.len() - 1].to_vec(),
            ok[..10].to_vec(),
        ] {
            assert!(
                matches!(parse_gbr(&bad), Err(KritaError::Malformed(_))),
                "{bad:?}"
            );
        }
    }

    fn gih(parameters: &str, cells: &[&[u8]]) -> Vec<u8> {
        let mut out = format!("Hose\n{parameters}\n").into_bytes();
        for cell in cells {
            out.extend_from_slice(cell);
        }
        out
    }

    #[test]
    fn reads_a_hose_and_its_parameters() {
        let (a, b) = (gbr("a", 1, 1, 1, &[1]), gbr("b", 1, 1, 1, &[2]));
        let hose = parse_gih(&gih("2 ncells:2 dim:1 sel0:random", &[&a, &b])).unwrap();
        assert_eq!(hose.name, "Hose");
        assert_eq!(hose.declared_cells, 2);
        assert_eq!(hose.parameters["sel0"], "random");
        assert_eq!(hose.parameters.len(), 3);
        let names: Vec<_> = hose.cells.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
    }

    /// Krita ships a `.gih` that declares 4 cells and holds 1, and reads the
    /// cells that are there.
    #[test]
    fn a_hose_may_hold_fewer_cells_than_it_declares() {
        let hose = parse_gih(&gih("4 ncells:4", &[&gbr("a", 1, 1, 1, &[1])])).unwrap();
        assert_eq!((hose.declared_cells, hose.cells.len()), (4, 1));
    }

    #[test]
    fn rejects_bad_hoses() {
        let cell = gbr("a", 1, 1, 1, &[1]);
        assert!(matches!(
            parse_gih(&gih(&format!("{}", MAX_GIH_CELLS + 1), &[&cell])),
            Err(KritaError::TooLarge { .. })
        ));
        for bad in [
            b"no newline".to_vec(),
            b"name\nno second newline".to_vec(),
            gih("x ncells:1", &[&cell]),
            gih("0", &[&cell]),
            gih("1", &[]),
            gih("2", &[&cell, &cell[..cell.len() - 1]]),
        ] {
            assert!(
                matches!(parse_gih(&bad), Err(KritaError::Malformed(_))),
                "{bad:?}"
            );
        }
    }
}
