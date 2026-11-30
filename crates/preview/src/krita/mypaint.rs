//! MyPaint presets, `.myb`: JSON that Krita hands to libmypaint.

use super::{malformed, too_large, KritaError};
use serde::Deserialize;
use std::collections::BTreeMap;

/// The most bytes of a `.myb` file. The largest of 7 real ones is 7,777 bytes.
/// Each setting, input and point takes several bytes of JSON, so this limit
/// also bounds the counts below before they are allocated.
pub const MAX_MYB_BYTES: usize = 1024 * 1024;
/// The most settings of a `.myb`. libmypaint knows about 64, and the real
/// files hold at most 64.
pub const MAX_MYPAINT_SETTINGS: usize = 256;
/// The most inputs of one MyPaint setting. libmypaint knows 18, and the real
/// files hold at most 2.
pub const MAX_MYPAINT_INPUTS: usize = 64;
/// The most points of one MyPaint input curve, libmypaint's own limit. The
/// real files hold at most 5.
pub const MAX_MYPAINT_POINTS: usize = 64;

/// A MyPaint preset.
#[derive(Debug, Clone, PartialEq)]
pub struct MyPaintPreset {
    /// The file name up to its first dot, the name Krita shows.
    pub name: String,
    /// Each setting by its libmypaint name, such as `radius_logarithmic`.
    pub settings: BTreeMap<String, MyPaintSetting>,
    /// The PNG of the preset's `<name>_prev.png`, which a bundle carries next
    /// to the `.myb`. `None` when it has none or the preset was read on its
    /// own.
    pub thumbnail: Option<Vec<u8>>,
}

/// One setting of a MyPaint preset.
#[derive(Debug, Clone, PartialEq)]
pub struct MyPaintSetting {
    pub base_value: f64,
    /// The curve of each input by its libmypaint name, such as `pressure`, as
    /// `(x, y)` points.
    pub inputs: BTreeMap<String, Vec<(f64, f64)>>,
}

#[derive(Deserialize)]
struct File {
    version: f64,
    settings: BTreeMap<String, Setting>,
}

#[derive(Deserialize)]
struct Setting {
    base_value: f64,
    inputs: BTreeMap<String, Vec<(f64, f64)>>,
}

/// Reads a `.myb` file named `file_name`, which may be a path. libmypaint
/// reads only version 3, and so does this. The preset has no thumbnail.
pub fn parse_myb(file_name: &str, bytes: &[u8]) -> Result<MyPaintPreset, KritaError> {
    if bytes.len() > MAX_MYB_BYTES {
        return Err(too_large(".myb file", bytes.len(), MAX_MYB_BYTES));
    }
    let file: File = serde_json::from_slice(bytes).map_err(|e| malformed(format!(".myb: {e}")))?;
    if file.version != 3.0 {
        return Err(KritaError::Unsupported(format!(
            ".myb version {}",
            file.version
        )));
    }
    if file.settings.len() > MAX_MYPAINT_SETTINGS {
        return Err(too_large(
            ".myb setting count",
            file.settings.len(),
            MAX_MYPAINT_SETTINGS,
        ));
    }
    let settings = file
        .settings
        .into_iter()
        .map(|(name, setting)| {
            if setting.inputs.len() > MAX_MYPAINT_INPUTS {
                return Err(too_large(
                    format!(".myb {name} input count"),
                    setting.inputs.len(),
                    MAX_MYPAINT_INPUTS,
                ));
            }
            if let Some(points) = setting.inputs.values().map(Vec::len).max() {
                if points > MAX_MYPAINT_POINTS {
                    return Err(too_large(
                        format!(".myb {name} curve point count"),
                        points,
                        MAX_MYPAINT_POINTS,
                    ));
                }
            }
            let setting = MyPaintSetting {
                base_value: setting.base_value,
                inputs: setting.inputs,
            };
            Ok((name, setting))
        })
        .collect::<Result<_, _>>()?;
    Ok(MyPaintPreset {
        name: base_name(file_name).to_string(),
        settings,
        thumbnail: None,
    })
}

/// The file name of `path` up to its first dot, as Qt's `QFileInfo::baseName`
/// returns it.
pub(super) fn base_name(path: &str) -> &str {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    file_name.split('.').next().unwrap_or(file_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PENCIL: &str = r#"{"comment": "x", "group": "", "version": 3, "settings": {
        "opaque": {"base_value": 0.5, "inputs": {"pressure": [[0, 0], [1, 1.5]]}},
        "radius_logarithmic": {"base_value": 1.2, "inputs": {}}}}"#;

    #[test]
    fn reads_settings_and_names_the_preset_after_its_file() {
        let preset = parse_myb("paintoppresets/c)_Pencil.2b.myb", PENCIL.as_bytes()).unwrap();
        assert_eq!(preset.name, "c)_Pencil");
        assert_eq!(preset.thumbnail, None);
        assert_eq!(preset.settings["opaque"].base_value, 0.5);
        assert_eq!(
            preset.settings["opaque"].inputs["pressure"],
            [(0.0, 0.0), (1.0, 1.5)]
        );
        assert!(preset.settings["radius_logarithmic"].inputs.is_empty());
    }

    #[test]
    fn rejects_bad_files() {
        assert!(matches!(
            parse_myb("a.myb", br#"{"version": 2, "settings": {}}"#),
            Err(KritaError::Unsupported(_))
        ));
        for bad in [
            &b"not json"[..],
            br#"{"settings": {}}"#,
            br#"{"version": 3}"#,
            br#"{"version": 3, "settings": {"a": {"base_value": 1}}}"#,
            br#"{"version": 3, "settings": {"a": {"base_value": 1, "inputs": {"p": [[0]]}}}}"#,
        ] {
            assert!(
                matches!(parse_myb("a.myb", bad), Err(KritaError::Malformed(_))),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn sizes_and_counts_are_capped() {
        let point = "[0, 0]";
        let points = vec![point; MAX_MYPAINT_POINTS + 1].join(",");
        let inputs = (0..=MAX_MYPAINT_INPUTS)
            .map(|i| format!("\"i{i}\": []"))
            .collect::<Vec<_>>()
            .join(",");
        let settings = (0..=MAX_MYPAINT_SETTINGS)
            .map(|i| format!("\"s{i}\": {{\"base_value\": 0, \"inputs\": {{}}}}"))
            .collect::<Vec<_>>()
            .join(",");
        for json in [
            format!(
                r#"{{"version": 3, "settings": {{"a": {{"base_value": 0, "inputs": {{"p": [{points}]}}}}}}}}"#
            ),
            format!(
                r#"{{"version": 3, "settings": {{"a": {{"base_value": 0, "inputs": {{{inputs}}}}}}}}}"#
            ),
            format!(r#"{{"version": 3, "settings": {{{settings}}}}}"#),
            " ".repeat(MAX_MYB_BYTES + 1),
        ] {
            assert!(matches!(
                parse_myb("a.myb", json.as_bytes()),
                Err(KritaError::TooLarge { .. })
            ));
        }
    }

    #[test]
    fn deep_json_fails_without_overflowing_the_stack() {
        let deep = format!(
            r#"{{"version": 3, "settings": {{}}, "x": {}}}"#,
            "[".repeat(100_000)
        );
        assert!(matches!(
            parse_myb("a.myb", deep.as_bytes()),
            Err(KritaError::Malformed(_))
        ));
    }
}
