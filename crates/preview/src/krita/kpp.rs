//! Krita presets, `.kpp`: a PNG whose image is the thumbnail and whose text
//! chunks carry the preset.

use super::brush::{
    first_bad_reference, is_name, qt_entity, qt_input_after_prolog, qt_reads_after_root,
    read_brush, BrushDefinition, Tip,
};
use super::xml::{self, Text};
use super::{malformed, png_text, too_large, KritaError};
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use std::borrow::Cow;
use std::collections::BTreeMap;

/// The most bytes of a preset file, `.kpp` or `.myb`, or of a MyPaint
/// thumbnail. The largest of 539 real `.kpp` files is 521,797 bytes, a preset
/// that embeds a 512x512 pattern, and the limit leaves room for larger
/// embedded tips and patterns. A `.kpp` thumbnail is the file itself, so a
/// read preset holds at most this many bytes of it.
pub const MAX_PRESET_FILE_BYTES: usize = 64 * 1024 * 1024;
/// The most bytes of a `.kpp`'s `preset` text after inflating. The largest of
/// 539 real presets is 584,098 bytes, most of it one `bytearray` param that
/// holds a pattern PNG as base64.
pub const MAX_PRESET_XML_BYTES: usize = 32 * 1024 * 1024;
/// The most `<param>` elements of one preset. The 539 real presets hold at
/// most 225.
pub const MAX_PRESET_PARAMS: usize = 10_000;
/// The most embedded `<resource>` elements of one preset. The real presets
/// that embed resources hold at most 2, a tip and a pattern.
pub const MAX_PRESET_RESOURCES: usize = 256;

/// A Krita preset.
#[derive(Debug, Clone, PartialEq)]
pub struct KppPreset {
    /// The `name` attribute. Krita shows underscores in it as spaces.
    pub name: String,
    /// The paintop, such as `paintbrush` or `colorsmudge`. Never empty.
    pub paintop_id: String,
    pub version: KppVersion,
    /// Every `<param>` but `brush_definition`, by name, as Krita stores it.
    /// When a name repeats, the last one wins, as in Krita.
    pub params: BTreeMap<String, ParamValue>,
    /// The last `brush_definition` param, `None` when the preset has none,
    /// when Krita finds no `<Brush>` in it, as for paintops that draw without
    /// a tip, or when it does not read. A `bytearray` one is decoded from
    /// base64 and read as text as Krita 5 reads it.
    pub brush: Option<BrushDefinition>,
    /// The `<resources>` the preset embeds, in file order. Krita reads them
    /// only at version `5.0`, so at `2.2` this is empty.
    pub resources: Vec<Resource>,
    /// The `.kpp` file's own bytes, a PNG whose image is the preset's
    /// thumbnail. The reader does not decode it.
    pub thumbnail: Vec<u8>,
}

/// The `version` text of a `.kpp`. Krita reads no other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KppVersion {
    /// `2.2`, every preset Krita 4 and the presets Krita 5 ships.
    V2_2,
    /// `5.0`, what Krita 5 writes. Only this version embeds resources.
    V5_0,
}

/// A `<param>` value. Krita decodes a `bytearray` param from base64 and
/// reads every other type as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamValue {
    Text(String),
    Bytes(Vec<u8>),
}

/// A resource a preset embeds, such as its tip or its pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resource {
    /// The resource type, such as `brushes` or `patterns`.
    pub resource_type: String,
    pub name: String,
    pub file_name: String,
    /// The unchecked `md5sum` attribute, `None` when absent or empty.
    /// Tip lookup uses the digest of [`Resource::bytes`] instead.
    pub md5: Option<String>,
    /// The resource file, decoded from base64.
    pub bytes: Vec<u8>,
}

impl KppPreset {
    /// Finds the file tip among the preset's embedded `brushes`. The link's
    /// `md5sum` must match the full lowercase MD5 of [`Resource::bytes`].
    /// The linked file name breaks ties between matching brushes. If none
    /// has that name, the first match wins. If no digest matches, the
    /// lookup falls back to the file name.
    ///
    /// Returns `None` if the tip is not a file or the preset does not embed it.
    pub fn embedded_tip(&self) -> Option<&Resource> {
        let (md5, file_name) = self.tip_link()?;
        md5.and_then(|md5| self.embedded_brush_with_md5(md5, file_name))
            .or_else(|| self.embedded_brush_named(file_name))
    }

    /// The md5 and file name a file tip links, `None` for any other tip. An
    /// md5 other than a full lowercase MD5, or an empty file name, links
    /// nothing.
    pub(super) fn tip_link(&self) -> Option<(Option<&str>, &str)> {
        let lower_hex = |b| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        let full_md5 = |md5: &&str| md5.len() == 32 && md5.bytes().all(lower_hex);
        match &self.brush.as_ref()?.tip {
            Tip::File { file_name, md5, .. } => Some((md5.as_deref().filter(full_md5), file_name)),
            _ => None,
        }
    }

    pub(super) fn embedded_brush_with_md5(&self, md5: &str, file_name: &str) -> Option<&Resource> {
        let matches_md5 = |r: &Resource| format!("{:x}", md5::compute(&r.bytes)) == md5;
        let mut brushes = self.embedded_brushes();
        let first = brushes.find(|r| matches_md5(r))?;
        if file_name.is_empty() || first.file_name == file_name {
            return Some(first);
        }
        brushes
            .find(|r| r.file_name == file_name && matches_md5(r))
            .or(Some(first))
    }

    pub(super) fn embedded_brush_named(&self, file_name: &str) -> Option<&Resource> {
        if file_name.is_empty() {
            return None;
        }
        self.embedded_brushes().find(|r| r.file_name == file_name)
    }

    fn embedded_brushes(&self) -> impl Iterator<Item = &Resource> {
        self.resources
            .iter()
            .filter(|r| r.resource_type == "brushes")
    }
}

/// Reads a `.kpp` file of at most [`MAX_PRESET_FILE_BYTES`]. The image is not
/// decoded, so a preset with a broken thumbnail reads. A `brush_definition`
/// that does not read leaves [`KppPreset::brush`] `None`, because Krita loads
/// the preset whatever that param holds.
///
/// The preset and version texts come only from text chunks before the first
/// `IDAT`, the ones Qt has read when Krita asks for them. They are found and
/// read as Krita reads them through Qt's `QImageReader::text`: by the key Qt
/// derives from each keyword, so `preset:` names the preset too, and
/// simplified, each run of whitespace in the PNG text one space before the XML
/// parses. A character reference such as `&#9;` is not simplified, nor are the
/// bytes a `bytearray` param decodes to. As in Krita, the text loses its first
/// `<param name="Texture/Pattern/PatternMD5"><![CDATA[`, with an optional
/// `type="string"` before or after the name, through the next `]]></param>`,
/// and every copy of that text, when the value between holds a character
/// outside base64's alphabet. The value takes at least one character, so an
/// empty one runs on into the next param. A value of more than 9,999,995
/// characters is kept. A later such param is not checked.
///
/// Krita skips a compressed text that does not decode and keeps an earlier
/// one. Here the decode checks of one file share one limit of
/// [`MAX_PRESET_XML_BYTES`] inflated bytes. A later compressed `preset` or
/// `version` text whose fault lies past what is left of that limit counts as
/// decoding, so it fails with [`KritaError::TooLarge`] or
/// [`KritaError::Malformed`] where Krita reads the earlier text.
///
/// Inflate work grows linearly with the file size. Each compressed byte is
/// inflated at most twice, once in its text's decode check and once when the
/// text is read.
pub fn parse_kpp(bytes: &[u8]) -> Result<KppPreset, KritaError> {
    if bytes.len() > MAX_PRESET_FILE_BYTES {
        return Err(too_large(".kpp file", bytes.len(), MAX_PRESET_FILE_BYTES));
    }
    read(bytes).map(|preset| preset.with_thumbnail(bytes.to_vec()))
}

/// [`parse_kpp`] of bytes the caller owns, which become the thumbnail
/// without a copy.
pub(super) fn parse_owned(bytes: Vec<u8>) -> Result<KppPreset, KritaError> {
    if bytes.len() > MAX_PRESET_FILE_BYTES {
        return Err(too_large(".kpp file", bytes.len(), MAX_PRESET_FILE_BYTES));
    }
    read(&bytes).map(|preset| preset.with_thumbnail(bytes))
}

struct Parts {
    name: String,
    paintop_id: String,
    version: KppVersion,
    params: BTreeMap<String, ParamValue>,
    brush: Option<BrushDefinition>,
    resources: Vec<Resource>,
}

impl Parts {
    fn with_thumbnail(self, thumbnail: Vec<u8>) -> KppPreset {
        KppPreset {
            name: self.name,
            paintop_id: self.paintop_id,
            version: self.version,
            params: self.params,
            brush: self.brush,
            resources: self.resources,
            thumbnail,
        }
    }
}

fn read(bytes: &[u8]) -> Result<Parts, KritaError> {
    let [version, preset] = png_text::find(bytes, ["version", "preset"], MAX_PRESET_XML_BYTES)?;
    let version = version
        .ok_or_else(|| malformed(".kpp has no version text"))?
        .read(".kpp version", 16)?;
    let version = match version.as_str() {
        "2.2" => KppVersion::V2_2,
        "5.0" => KppVersion::V5_0,
        _ => return Err(KritaError::Unsupported(format!(".kpp version {version:?}"))),
    };
    let preset = preset
        .ok_or_else(|| malformed(".kpp has no preset text"))?
        .read(".kpp preset text", MAX_PRESET_XML_BYTES)?;
    // Krita's own repair for presets saved with a CDATA section nested in a
    // curve.
    let preset = if preset.contains("<curve><![CDATA[") || preset.contains("]]></curve>") {
        Cow::Owned(
            preset
                .replace("<curve><![CDATA[", "<curve>")
                .replace("]]></curve>", "</curve>"),
        )
    } else {
        Cow::Borrowed(preset.as_str())
    };
    let preset = match without_bad_pattern_md5(&preset) {
        Some(cleaned) => Cow::Owned(cleaned),
        None => preset,
    };
    parse_preset(&preset, version)
}

/// Krita's own cleanup for presets whose `Texture/Pattern/PatternMD5` was
/// saved as CDATA text that is not base64. It finds the first match of the
/// regular expression
/// `<param (?:type="string" )?name="Texture/Pattern/PatternMD5"(?: type="string")?><!\[CDATA\[(.+?)\]\]></param>`
/// and, when the captured value holds a character outside `[a-zA-Z0-9+/=]`,
/// returns the preset with every copy of the matched text removed.
fn without_bad_pattern_md5(preset: &str) -> Option<String> {
    const CLOSE: &str = "]]></param>";
    // Past this many characters the lazy capture reaches PCRE2's default
    // match limit of 10,000,000 in Qt 5.15.7 and 6.9.1 on macOS, which run it
    // without JIT, so Qt finds no match.
    const MAX_VALUE_CHARS: usize = 9_999_995;
    let (start, value) = preset.match_indices("<param ").find_map(|(start, open)| {
        let rest = &preset[start + open.len()..];
        let rest = rest.strip_prefix(r#"type="string" "#).unwrap_or(rest);
        let rest = rest.strip_prefix(r#"name="Texture/Pattern/PatternMD5""#)?;
        let rest = rest.strip_prefix(r#" type="string""#).unwrap_or(rest);
        Some((start, rest.strip_prefix("><![CDATA[")?))
    })?;
    let value_start = preset.len() - value.len();
    let first = value.chars().next()?.len_utf8();
    let value = &value[..first + value[first..].find(CLOSE)?];
    let end = value_start + value.len() + CLOSE.len();
    if value.chars().nth(MAX_VALUE_CHARS).is_some() {
        return None;
    }
    value
        .chars()
        .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=')))
        .then(|| preset.replace(&preset[start..end], ""))
}

const WHAT: &str = "preset XML";

/// What a `<param>` or `<resource>` being read becomes when it closes.
enum Open {
    Param { name: String, bytes: bool },
    Resource(BTreeMap<String, String>),
}

/// Reads `<Preset>`: its attributes, its `<param>` children and, at version
/// `5.0`, the `<resource>` children of its first `<resources>`. Other
/// elements are skipped. The root's name is not checked, as Krita does not
/// check it. The prolog is read as `QDomDocument::setContent` reads it, so
/// a leading BOM or text before the root fails.
fn parse_preset(xml: &str, version: KppVersion) -> Result<Parts, KritaError> {
    let (xml, declared) =
        qt_input_after_prolog(xml).ok_or_else(|| malformed("preset XML fails before its root"))?;
    let entity = |name: &str| qt_entity(name, &declared);
    // Qt keeps the last value of a repeated attribute.
    let attributes =
        |e: &BytesStart| xml::attributes(e.attributes().with_checks(false), WHAT, entity);
    let mut reader = Reader::from_str(xml);
    let mut depth = 0usize;
    let mut root = None;
    let mut params = BTreeMap::new();
    let mut param_count = 0;
    let mut brush_definition = None;
    let mut resources = Vec::new();
    // The depth of the `<resources>` element being read, and whether one was.
    let mut in_resources = None;
    let mut resources_read = false;
    // The element whose text is being read, the depth it opened at, its text.
    let mut open: Option<(Open, usize, Text)> = None;
    loop {
        let event = reader.read_event().map_err(|e| xml::error(WHAT, e))?;
        // QDom leaves out a reference to an entity the document type cannot
        // declare and ends the text node there.
        let omitted = matches!(&event, Event::GeneralRef(r)
            if r.decode().is_ok_and(|name| entity(&name) == Some("")));
        if let Some((_, at, text)) = &mut open {
            let closes = matches!(event, Event::End(_)) && depth == *at + 1;
            if omitted {
                text.end_node();
            } else if !closes {
                text.push(&event, WHAT)?;
            }
        }
        match &event {
            Event::Start(e) | Event::Empty(e) => {
                let element = e.name();
                let element = element.as_ref();
                check_name(element)?;
                for attribute in e.attributes().with_checks(false) {
                    let attribute = attribute.map_err(|e| xml::error(WHAT, e))?;
                    check_name(attribute.key.as_ref())?;
                    let value =
                        std::str::from_utf8(&attribute.value).map_err(|e| xml::error(WHAT, e))?;
                    if value.contains('<') {
                        return Err(malformed("preset XML attribute contains a literal '<'"));
                    }
                    if first_bad_reference(value).is_some() {
                        return Err(malformed("preset XML attribute has a malformed reference"));
                    }
                }
                if open.is_some() {
                    // Text of a nested element counts toward the open one's.
                } else if depth == 0 {
                    root = Some(attributes(e)?);
                } else if depth == 1 && element == b"param" {
                    param_count += 1;
                    if param_count > MAX_PRESET_PARAMS {
                        return Err(too_large(
                            "preset param count",
                            param_count,
                            MAX_PRESET_PARAMS,
                        ));
                    }
                    let mut attrs = attributes(e)?;
                    let name = attrs.remove("name").unwrap_or_default();
                    let bytes = attrs.get("type").map(String::as_str) == Some("bytearray");
                    open = Some((Open::Param { name, bytes }, depth, Text::default()));
                } else if depth == 1
                    && element == b"resources"
                    && version == KppVersion::V5_0
                    && !resources_read
                {
                    resources_read = true;
                    in_resources = matches!(event, Event::Start(_)).then_some(depth);
                } else if depth == 2 && in_resources == Some(1) && element == b"resource" {
                    if resources.len() == MAX_PRESET_RESOURCES {
                        return Err(too_large(
                            "preset resource count",
                            MAX_PRESET_RESOURCES + 1,
                            MAX_PRESET_RESOURCES,
                        ));
                    }
                    open = Some((Open::Resource(attributes(e)?), depth, Text::default()));
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth -= 1;
                if in_resources == Some(depth) {
                    in_resources = None;
                }
            }
            Event::GeneralRef(r) if !omitted => {
                xml::reference(r, WHAT)?;
            }
            Event::PI(pi) => {
                let target = pi.target().split(|&b| b == b'?').next().unwrap_or_default();
                check_name(target)?;
                if target.eq_ignore_ascii_case(b"xml") {
                    return Err(malformed("preset XML uses the reserved xml target"));
                }
            }
            Event::Decl(_) => return Err(malformed("preset XML declaration inside the root")),
            Event::DocType(_) => return Err(malformed("preset XML document type inside the root")),
            Event::Eof => break,
            _ => {}
        }
        // An element closes when the depth returns to where it opened: after
        // its end tag, or at once when it is empty.
        if open.as_ref().is_some_and(|(_, at, _)| *at == depth) {
            #[expect(clippy::expect_used, reason = "the condition above saw Some")]
            let (element, _, text) = open.take().expect("checked above");
            let text = text.finish();
            match element {
                Open::Param { name, bytes } if name == "brush_definition" => {
                    brush_definition = Some((text, bytes));
                }
                Open::Param { name, bytes } => {
                    let value = match bytes {
                        true => ParamValue::Bytes(qt_base64(&text)),
                        false => ParamValue::Text(text),
                    };
                    params.insert(name, value);
                }
                Open::Resource(mut attrs) => resources.push(Resource {
                    bytes: resource_base64(text)?,
                    resource_type: attrs.remove("type").unwrap_or_default(),
                    name: attrs.remove("name").unwrap_or_default(),
                    file_name: attrs.remove("filename").unwrap_or_default(),
                    md5: attrs.remove("md5sum").filter(|md5| !md5.is_empty()),
                }),
            }
        }
        if depth == 0 && root.is_some() {
            if !qt_reads_after_root(&xml[reader.buffer_position() as usize..]) {
                return Err(malformed("preset XML fails after its root"));
            }
            break;
        }
    }
    if depth > 0 {
        return Err(malformed("preset XML has an unclosed element"));
    }
    let mut root = root.ok_or_else(|| malformed("preset XML has no root element"))?;
    let paintop_id = root
        .remove("paintopid")
        .filter(|id| !id.is_empty())
        .ok_or_else(|| malformed("preset has no paintopid"))?;
    Ok(Parts {
        name: root.remove("name").unwrap_or_default(),
        paintop_id,
        version,
        params,
        brush: brush_definition.and_then(|(text, bytes)| brush(text, bytes).ok().flatten()),
        resources,
    })
}

fn check_name(name: &[u8]) -> Result<(), KritaError> {
    if std::str::from_utf8(name).is_ok_and(is_name) {
        Ok(())
    } else {
        Err(malformed("preset XML has an invalid name"))
    }
}

fn brush(text: String, bytes: bool) -> Result<Option<BrushDefinition>, KritaError> {
    let text = match bytes {
        true => qt_utf8(&qt_base64(&text))?,
        false => text,
    };
    read_brush(&text)
}

/// Reads bytes as text as Qt 5's `QVariant::toString` does for a
/// `QByteArray`, which Krita uses for a `bytearray` `brush_definition`: the
/// text ends at the first NUL, a leading BOM is dropped, and each byte where
/// UTF-8 decoding fails becomes U+FFFD.
fn qt_utf8(bytes: &[u8]) -> Result<String, KritaError> {
    const REPLACEMENT: char = char::REPLACEMENT_CHARACTER;
    let bytes = bytes.split(|&b| b == 0).next().unwrap_or_default();
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let len: usize = bytes
        .utf8_chunks()
        .map(|chunk| chunk.valid().len() + chunk.invalid().len() * REPLACEMENT.len_utf8())
        .sum();
    if len > MAX_PRESET_XML_BYTES {
        return Err(too_large("brush_definition", len, MAX_PRESET_XML_BYTES));
    }
    let mut text = String::with_capacity(len);
    for chunk in bytes.utf8_chunks() {
        text.push_str(chunk.valid());
        text.extend(std::iter::repeat_n(REPLACEMENT, chunk.invalid().len()));
    }
    Ok(text)
}

/// Decodes base64 as Qt's `QByteArray::fromBase64` does in its default mode,
/// which Krita uses for a `bytearray` param: every byte outside the alphabet,
/// `=` included, is skipped.
fn qt_base64(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for digit in text.bytes() {
        let value = match digit {
            b'A'..=b'Z' => digit - b'A',
            b'a'..=b'z' => digit - b'a' + 26,
            b'0'..=b'9' => digit - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        buffer = buffer << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    bytes
}

fn resource_base64(text: String) -> Result<Vec<u8>, KritaError> {
    const ENGINE: GeneralPurpose = GeneralPurpose::new(
        &STANDARD,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    let mut compact = text.into_bytes();
    compact.retain(|&b| b != 0 && !b.is_ascii_whitespace());
    ENGINE
        .decode(compact)
        .map_err(|e| malformed(format!("embedded resource is not base64: {e}")))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::krita::png_text::tests::{bad_last_crc, png, zlib};
    use crate::krita::{parse_brush_definition, MaskShape};

    /// A `.kpp` of `version` whose `preset` is a zTXt chunk, as Krita writes.
    pub(in crate::krita) fn kpp(version: &str, preset: &str) -> Vec<u8> {
        let mut version_chunk = b"version\0".to_vec();
        version_chunk.extend_from_slice(version.as_bytes());
        let mut preset_chunk = b"preset\0\0".to_vec();
        preset_chunk.extend(zlib(preset.as_bytes()));
        png(&[
            (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
            (b"tEXt", &version_chunk),
            (b"zTXt", &preset_chunk),
        ])
    }

    fn read_itxt_preset(prolog: &str, inside: &str) -> Result<KppPreset, KritaError> {
        let text = format!(r#"{prolog}<Preset name="P" paintopid="paintbrush">{inside}</Preset>"#);
        let chunk = [b"preset\0\x01\0\0\0".as_slice(), &zlib(text.as_bytes())].concat();
        parse_kpp(&png(&[
            (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
            (b"tEXt", b"version\x005.0"),
            (b"iTXt", &chunk),
            (b"IDAT", &zlib(&[0, 0])),
        ]))
    }

    pub(in crate::krita) const LINKED: &str = r#"<Preset name="Ring_Tip" paintopid="paintbrush">
 <param name="brush_definition" type="string"><![CDATA[<Brush type="png_brush" filename="ring.png" md5sum="AB12" BrushVersion="2" spacing="0.2"/>]]></param>
 <param name="SizeSensor" type="string"><![CDATA[<params id="pressure"><curve><![CDATA[0,0;1,1;]]></curve></params>]]></param>
 <param name="Texture/Pattern/Pattern" type="bytearray">aGk=</param>
 <param name="OldStyle">plain &amp; simple</param>
 <resources><resource type="brushes" md5sum="ab12" name="ring" filename="ring.png">AAEC</resource></resources>
</Preset>"#;

    #[test]
    fn reads_a_preset_its_params_tip_and_thumbnail() {
        let bytes = kpp("5.0", LINKED);
        let preset = parse_kpp(&bytes).unwrap();
        assert_eq!(preset.name, "Ring_Tip");
        assert_eq!(preset.paintop_id, "paintbrush");
        assert_eq!(preset.version, KppVersion::V5_0);
        assert_eq!(preset.thumbnail, bytes);
        assert_eq!(
            preset.params.keys().collect::<Vec<_>>(),
            ["OldStyle", "SizeSensor", "Texture/Pattern/Pattern"]
        );
        assert_eq!(
            preset.params["SizeSensor"],
            ParamValue::Text(r#"<params id="pressure"><curve>0,0;1,1;</curve></params>"#.into())
        );
        assert_eq!(
            preset.params["Texture/Pattern/Pattern"],
            ParamValue::Bytes(b"hi".to_vec())
        );
        assert_eq!(
            preset.params["OldStyle"],
            ParamValue::Text("plain & simple".into())
        );
        let Some(Tip::File { file_name, md5, .. }) = preset.brush.as_ref().map(|b| &b.tip) else {
            panic!("file tip");
        };
        assert_eq!(
            (file_name.as_str(), md5.as_deref()),
            ("ring.png", Some("AB12"))
        );
        assert_eq!(
            preset.resources,
            [Resource {
                resource_type: "brushes".into(),
                name: "ring".into(),
                file_name: "ring.png".into(),
                md5: Some("ab12".into()),
                bytes: vec![0, 1, 2],
            }]
        );
        assert_eq!(preset.embedded_tip(), preset.resources.first());
    }

    #[test]
    fn version_2_2_ignores_embedded_resources() {
        let preset = parse_kpp(&kpp("2.2", LINKED)).unwrap();
        assert_eq!(preset.version, KppVersion::V2_2);
        assert!(preset.resources.is_empty());
        assert_eq!(preset.embedded_tip(), None);
    }

    #[test]
    fn a_preset_without_a_tip_reads() {
        let preset = parse_kpp(&kpp(
            "2.2",
            r#"<Preset name="Deform" paintopid="deformbrush"><param name="Deform/action" type="string"><![CDATA[1]]></param><param name="brush_definition"></param></Preset>"#,
        ))
        .unwrap();
        assert_eq!(preset.brush, None);
        assert_eq!(preset.params.len(), 1);
    }

    #[test]
    fn an_auto_tip_reads() {
        let preset = parse_kpp(&kpp(
            "2.2",
            r#"<Preset paintopid="paintbrush"><param name="brush_definition"><![CDATA[<Brush type="auto_brush"><MaskGenerator type="rect" diameter="12"/></Brush>]]></param></Preset>"#,
        ))
        .unwrap();
        let Some(Tip::Auto { generator, .. }) = preset.brush.map(|b| b.tip) else {
            panic!("auto tip");
        };
        assert_eq!(
            (generator.shape, generator.diameter),
            (MaskShape::Rectangle, 12.0)
        );
        assert_eq!(preset.name, "");
    }

    #[test]
    fn a_bytearray_brush_definition_is_decoded_before_it_is_read() {
        let brush = |value: &str| {
            let xml = format!(
                r#"<Preset paintopid="paintbrush"><param name="brush_definition" type="bytearray">{value}</param></Preset>"#
            );
            parse_kpp(&kpp("2.2", &xml)).unwrap().brush
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(
            r#"<Brush type="auto_brush"><MaskGenerator type="rect" diameter="12"/></Brush>"#,
        );
        let Some(Tip::Auto { generator, .. }) = brush(&encoded).map(|b| b.tip) else {
            panic!("auto tip");
        };
        assert_eq!(
            (generator.shape, generator.diameter),
            (MaskShape::Rectangle, 12.0)
        );
        assert_eq!(brush("!!!!"), None);
    }

    #[test]
    fn a_decoded_brush_definition_reads_as_qt_5_text() {
        let file_name = |decoded: &[u8]| {
            let value = base64::engine::general_purpose::STANDARD.encode(decoded);
            let xml = format!(
                r#"<Preset paintopid="paintbrush"><param name="brush_definition" type="bytearray">{value}</param></Preset>"#
            );
            match parse_kpp(&kpp("2.2", &xml)).unwrap().brush.map(|b| b.tip) {
                Some(Tip::File { file_name, .. }) => Some(file_name),
                None => None,
                Some(other) => panic!("{other:?}"),
            }
        };
        let tip = br#"<Brush type="png_brush" filename="tip.png"/>"#.as_slice();
        let tip_png = Some("tip.png".to_string());
        assert_eq!(file_name(&[tip, b"\0<x"].concat()), tip_png);
        assert_eq!(file_name(&[b"\0", tip].concat()), None);
        assert_eq!(file_name(b"\xef\xbb\xbf"), None);
        assert_eq!(file_name(&[b"\xef\xbb\xbf", tip].concat()), tip_png);
        for (name, read) in [
            (&b"A\xe2\x82.png"[..], "A\u{fffd}\u{fffd}.png"),
            (b"A\xf0\x9f\x98.png", "A\u{fffd}\u{fffd}\u{fffd}.png"),
            (b"A\xed\xa0\x80.png", "A\u{fffd}\u{fffd}\u{fffd}.png"),
            ("Ä€😀.png".as_bytes(), "Ä€😀.png"),
        ] {
            let brush = [br#"<Brush type="png_brush" filename=""#, name, b"\"/>"].concat();
            assert_eq!(file_name(&brush).as_deref(), Some(read), "{name:?}");
        }
    }

    /// A `.kpp`'s `zTXt` text is Latin-1, so each character past ASCII is
    /// written as a character reference. So is whitespace, which the preset
    /// text read would simplify.
    fn brush_of(values: &[&str]) -> Result<Option<BrushDefinition>, KritaError> {
        let escape = |c: char| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            c if c.is_ascii() && !c.is_ascii_whitespace() => c.to_string(),
            c => format!("&#x{:x};", u32::from(c)),
        };
        let params: String = values
            .iter()
            .map(|v| {
                let v: String = v.chars().map(escape).collect();
                format!(r#"<param name="brush_definition" type="string">{v}</param>"#)
            })
            .collect();
        let xml = format!(r#"<Preset paintopid="paintbrush">{params}</Preset>"#);
        parse_kpp(&kpp("2.2", &xml)).map(|preset| preset.brush)
    }

    const TIP: &str = r#"<Brush type="png_brush" filename="tip.png"/>"#;

    #[test]
    fn text_krita_finds_no_brush_in_reads_as_no_brush() {
        for text in [
            "!".to_string(),
            "<Other/>".into(),
            format!("<Other/>{TIP}"),
            "<brush/>".into(),
            format!("\u{feff}{TIP}"),
            format!("\u{feff}\u{feff}{TIP}"),
            format!("x{TIP}"),
            format!("&amp;{TIP}"),
            format!(" <?xml version=\"1.0\"?>{TIP}"),
            format!("<!--c{TIP}"),
            "<Brush filename=\"tip.png\"".into(),
            r#"<!DOCTYPE x [<!ENTITY e "v">]><Brush type="png_brush" filename="&e;" b/>"#.into(),
        ] {
            assert_eq!(brush_of(&[&text]).unwrap(), None, "{text:?}");
        }
        for prolog in [
            r#"<?xml version="1.0" standalone="maybe"?>"#,
            r#"<?xml version="1.0" foo="x"?>"#,
            r#"<?xml encoding="UTF-8"?>"#,
            "<?xml?>",
            r#"<?xml version="1.0" standalone="yes" encoding="UTF-8"?>"#,
            r#"<?xml version="1.0"encoding="UTF-8"?>"#,
            r#"<?XML version="1.0"?>"#,
            r#"<?xml version="<"?>"#,
            r#"<?xml version="&#x+41;"?>"#,
            r#"<?x="1"?>"#,
            r#"<!DOCTYPE x PUBLIC "p'" "s">"#,
            "<!--a--b-->",
            "<!--a--->",
            "<??>",
            "<? x?>",
            "<!doctype x>",
            "<!DOCTYPE x SYSTEM>",
            "<!DOCTYPE x>junk",
            r#"<!DOCTYPE x><?xml version="1.0"?>"#,
            "<!DOCTYPE x [junk]>",
            "<!--a\u{fffe}b-->",
            "<?p a\u{ffff}b?>",
            "<!DOCTYPE x [<!ELEMENT x <>]>",
            r#"<!DOCTYPE x [<!ATTLIST x a CDATA "<">]>"#,
        ] {
            let text = format!("{prolog}{TIP}");
            assert_eq!(brush_of(&[&text]).unwrap(), None, "{text:?}");
        }
        for attribute in [
            "a=1",
            "a=\"&\"",
            "a=\"<\"",
            "a=\"&#xZZ;\"",
            "a=\"&#+65;\"",
            "a",
            "1a=\"x\"",
        ] {
            let text = format!(r#"<Brush type="png_brush" filename="tip.png" {attribute}/>"#);
            assert_eq!(brush_of(&[&text]).unwrap(), None, "{text:?}");
        }
        let two_boms = base64::engine::general_purpose::STANDARD
            .encode([b"\xef\xbb\xbf\xef\xbb\xbf", TIP.as_bytes()].concat());
        let xml = format!(
            r#"<Preset paintopid="paintbrush"><param name="brush_definition" type="bytearray">{two_boms}</param></Preset>"#
        );
        assert_eq!(parse_kpp(&kpp("2.2", &xml)).unwrap().brush, None);
    }

    #[test]
    fn a_prolog_before_the_brush_reads() {
        let text = format!("<?xml version=\"1.0\"?>\n<!--c--><?pi x?><!DOCTYPE Brush> \t\r\n{TIP}");
        assert!(brush_of(&[&text]).unwrap().is_some());
        for doctype in [
            r#"<!DOCTYPE x [<!ENTITY e "a>b">]>"#,
            "<!DOCTYPE x [<!-- > -->]>",
            "<!DOCTYPE x SYSTEM 'a>b'>",
            r#"<!DOCTYPE x [<!ENTITY e "<">]>"#,
            r#"<!DOCTYPE x [<!ENTITY e SYSTEM "<"> <!ATTLIST x a CDATA "&amp;>">]>"#,
            r#"<!DOCTYPE x PUBLIC "p<" "s">"#,
            "<!DOCTYPE x [<?p a>b?>]>",
            "<!DOCTYPE a><!DOCTYPE b>",
            r#"<?xml version = 'abc' encoding="" standalone="no" ?>"#,
            r#"<?xml version="1.0" standalone="&#x79;es"?>"#,
            "<?xml-stylesheet?><?x?b?><!---a-->",
        ] {
            let text = format!("{doctype}{TIP}");
            assert!(brush_of(&[&text]).unwrap().is_some(), "{text}");
        }
    }

    fn brush_both_ways(text: &str) -> Result<BrushDefinition, KritaError> {
        let in_preset = brush_of(&[text]);
        let direct = parse_brush_definition(text);
        match (&in_preset, &direct) {
            (Ok(Some(a)), Ok(b)) => assert_eq!(a, b, "{text:?}"),
            (Ok(None), Err(_)) => {}
            _ => panic!("{text:?}: parse_kpp {in_preset:?}, parse_brush_definition {direct:?}"),
        }
        direct
    }

    /// Each expected value is what Krita 5.3.1's Qt 5.15.7 reads from the
    /// same text with `QDomDocument::setContent`, `firstChildElement("Brush")`
    /// and its `firstChildElement("MaskGenerator")`.
    #[test]
    fn a_brush_reads_as_qdom_reads_it_once_its_root_opens() {
        let file = |text: &str| match brush_both_ways(text) {
            Ok(BrushDefinition {
                tip: Tip::File { file_name, .. },
                attributes,
            }) => (file_name, attributes),
            other => panic!("{text:?}: {other:?}"),
        };
        let a = |value: &str| BTreeMap::from([("a".to_string(), value.to_string())]);
        for (text, file_name, attributes) in [
            (format!("{TIP}<Other/>"), "tip.png", BTreeMap::new()),
            (r#"<Brush type="png_brush" filename="tip.png">"#.into(), "tip.png", BTreeMap::new()),
            (r#"<Brush type="png_brush" filename="tip.png"></Other>"#.into(), "tip.png", BTreeMap::new()),
            (r#"<Brush type="png_brush" filename="tip.png"/ >"#.into(), "tip.png", BTreeMap::new()),
            (r#"<Brush type="png_brush" filename="a.png" filename="tip.png"/>"#.into(), "tip.png", BTreeMap::new()),
            (r#"<Brush type="png_brush" filename="&nope;"/>"#.into(), "", BTreeMap::new()),
            (r#"<Brush type="png_brush" filename="t&nope;ip.png"/>"#.into(), "tip.png", BTreeMap::new()),
            (r#"<Brush type="png_brush" filename="tip.png">&nope;</Brush>"#.into(), "tip.png", BTreeMap::new()),
            (r#"<Brush type="png_brush" filename="tip.png" a="&#0;"/>"#.into(), "tip.png", a("\0")),
            (r#"<Brush type="png_brush" filename="tip.png" a="&#x110000;"/>"#.into(), "tip.png", a("\u{fffd}\u{fffd}")),
            (r#"<Brush type="png_brush" filename="tip.png" a="&#xD83D;&#xDE00;"/>"#.into(), "tip.png", a("\u{1f600}")),
            (r#"<Brush type="png_brush" filename="tip.png" a="x&#9;y	z"/>"#.into(), "tip.png", a("x\ty\tz")),
            (r#"<!DOCTYPE x [<!ENTITY % e "v">]><Brush type="png_brush" filename="tip.png" a="&e;"/>"#.into(), "tip.png", a("")),
            (r#"<!DOCTYPE x [<!ENTITY % d "<!ENTITY f 'v'>"> %d;]><Brush type="png_brush" filename="t&e;ip.png"/>"#.into(), "tip.png", BTreeMap::new()),
            (r#"<!DOCTYPE x [<!ENTITY % d SYSTEM "x.dtd"> <!ENTITY % d "<!ENTITY e 'v'>"> %d;]><Brush type="png_brush" filename="t&e;ip.png"/>"#.into(), "tip.png", BTreeMap::new()),
            (r#"<!DOCTYPE x [<!ENTITY % d "<!-- <!ENTITY e 'v'> -->"> %d;]><Brush type="png_brush" filename="t&e;ip.png"/>"#.into(), "tip.png", BTreeMap::new()),
            (r#"<!DOCTYPE x [<!ENTITY % d "<!ENTITY f '<!ENTITY e x'>"> %d;]><Brush type="png_brush" filename="t&e;ip.png"/>"#.into(), "tip.png", BTreeMap::new()),
            (r#"<!DOCTYPE x [<!ENTITY % d "<?pi <!ENTITY e 'v'>?>"> %d;]><Brush type="png_brush" filename="t&e;ip.png"/>"#.into(), "tip.png", BTreeMap::new()),
            (r#"<!DOCTYPE x [<!ENTITY % d "<!ENTITY f 'a&amp;b'>"> %d;]><Brush type="png_brush" filename="t&e;ip.png"/>"#.into(), "tip.png", BTreeMap::new()),
            (r#"<!DOCTYPE x [<!ENTITY % d "&#32;"> %d;]><Brush type="png_brush" filename="t&e;ip.png"/>"#.into(), "tip.png", BTreeMap::new()),
            (r#"<!DOCTYPE x [<!ENTITY % d "<!ENTITY f '&lt;'>"> %d;]><Brush type="png_brush" filename="t&e;ip.png"/>"#.into(), "tip.png", BTreeMap::new()),
            ("<Brush type=\"png_brush\" filename=\"tip.png\" a\u{301}=\"&x\u{301};\"/>".into(), "tip.png", BTreeMap::from([("a\u{301}".to_string(), String::new())])),
        ] {
            assert_eq!(file(&text), (file_name.to_string(), attributes), "{text:?}");
        }

        let diameter = |text: &str| match brush_both_ways(text) {
            Ok(BrushDefinition {
                tip: Tip::Auto { generator, .. },
                ..
            }) => generator.diameter,
            other => panic!("{text:?}: {other:?}"),
        };
        let auto = |content: &str| format!(r#"<Brush type="auto_brush">{content}"#);
        for (content, read) in [
            (r#"<MaskGenerator diameter="5" a=1/></Brush>"#, 1.0),
            (r#"<MaskGenerator diameter="5" a="<"/></Brush>"#, 1.0),
            (r#"<MaskGenerator diameter="5""#, 1.0),
            (r#"<MaskGenerator diameter="5"/><x a=1/></Brush>"#, 5.0),
            (r#"<MaskGenerator diameter="5">"#, 5.0),
            (r#"<MaskGenerator diameter="5"/"#, 5.0),
            (r#"<MaskGenerator diameter="1" diameter="5"/></Brush>"#, 5.0),
            (r#"<x a=1/><MaskGenerator diameter="5"/></Brush>"#, 1.0),
            (r#"<x></y><MaskGenerator diameter="5"/></Brush>"#, 1.0),
            (r#"<x><MaskGenerator diameter="5"/></x></Brush>"#, 1.0),
            (r#"<!--a--b--><MaskGenerator diameter="5"/></Brush>"#, 1.0),
            (r#"]]><MaskGenerator diameter="5"/></Brush>"#, 1.0),
            (r#"&#xZZ;<MaskGenerator diameter="5"/></Brush>"#, 1.0),
            (r#"<?xml x?><MaskGenerator diameter="5"/></Brush>"#, 1.0),
            (r#"&nope;&#0;<MaskGenerator diameter="5"/></Brush>"#, 5.0),
            (
                "<x\u{301}/><MaskGenerator diameter=\"5\" a\u{301}=\"1\"/></Brush>",
                5.0,
            ),
            (
                "<x/><MaskGenerator\u{301}/><MaskGenerator diameter=\"5\"/></Brush>",
                5.0,
            ),
            (
                "<x \u{10400}=\"v\"/><MaskGenerator diameter=\"5\"/></Brush>",
                1.0,
            ),
            ("<\u{345}x/><MaskGenerator diameter=\"5\"/></Brush>", 1.0),
            (
                r#"<![CDATA[<x>]]><?p x?><!-- c -->a]]b<x a="1"b="&nope;"></x ><MaskGenerator diameter="5"/></Brush>"#,
                5.0,
            ),
        ] {
            assert_eq!(diameter(&auto(content)), read, "{content:?}");
        }
    }

    /// Krita reads the second text as no brush and the others as a brush.
    /// The sixth reads a mask of diameter 9 from the entity.
    #[test]
    fn a_declared_entity_in_a_brush_fails() {
        for text in [
            r#"<!DOCTYPE x [<!ENTITY e "v">]><Brush type="png_brush" filename="&e;"/>"#,
            r#"<!DOCTYPE x [<!ENTITY e "<">]><Brush type="png_brush" filename="tip.png" a="&e;"/>"#,
            r#"<!DOCTYPE x [<!ENTITY e "v">]><Brush type="auto_brush">&e;<MaskGenerator diameter="5"/></Brush>"#,
            r#"<!DOCTYPE x [<!ENTITY e "v">]><Brush type="auto_brush"><MaskGenerator diameter="5"/>&e;</Brush>"#,
            r#"<!DOCTYPE x [<!ENTITY e "v">]><Brush type="png_brush" filename="tip.png"><x a="&e;"/></Brush>"#,
            r#"<!DOCTYPE x [<!ENTITY e "<MaskGenerator diameter='9'/>">]><Brush type="auto_brush">&e;]]></Brush>"#,
            r#"<!DOCTYPE x [<!ENTITY e "v">]><Brush type="auto_brush">&e; &<MaskGenerator diameter="5"/></Brush>"#,
            r#"<!DOCTYPE x [<!ENTITY e "v">]><Brush type="auto_brush"><x a="&e;" b></Brush>"#,
            r#"<!DOCTYPE x [<!ENTITY e "v">]><Brush type="auto_brush"><MaskGenerator a="&e;<"/></Brush>"#,
        ] {
            assert!(
                matches!(brush_both_ways(text), Err(KritaError::Malformed(_))),
                "{text}"
            );
        }
    }

    /// Qt 5.15.7 reads `tvip.png` after each internal subset of the first
    /// list, where a referenced parameter entity declares `e`, and `tip.png`
    /// after the others.
    #[test]
    fn an_entity_a_referenced_parameter_entity_declares_fails_in_a_brush() {
        let brush = |subset: &str| {
            brush_both_ways(&format!(
                r#"<!DOCTYPE x [{subset}]><Brush type="png_brush" filename="t&e;ip.png"/>"#
            ))
        };
        for subset in [
            r#"<!ENTITY % d "<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % d "&#60;!ENTITY &#101; 'v'>"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY f 'x'><!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY&#10;e &#39;v&#39;>"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY e 'v'>"><!ENTITY % d "<!ENTITY f 'v'>"> %d;"#,
            r#"<!ENTITY % b "<!ENTITY e 'v'>"><!ENTITY % d "&#37;b;"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY e 'v'>"><!ENTITY % a "<?p"> %a; %d; <?p?> %d;"#,
            r#"<!ENTITY % a "e"><!ENTITY % d "<!ENTITY %a; 'v'>"> %d;"#,
            r#"<!ENTITY % a "e"><!ENTITY % a "f"><!ENTITY % d "<!ENTITY %a; 'v'>"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY &#37; b &#34;<!ENTITY e 'v'>&#34;>">%d; %b;"#,
            r#"<!ENTITY % d "&#37;b;"> %d; <!ENTITY % b "<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % b "<!ELEMENT x ANY>"><!ENTITY % d "%b;<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % b "<!ENTITY e"><!ENTITY % d "%b; 'v'>"> %d;"#,
            r#"<!ENTITY % d "%b;<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY e "> %d; 'v'>"#,
        ] {
            assert!(
                matches!(brush(subset), Err(KritaError::Malformed(_))),
                "{subset}"
            );
        }
        for subset in [
            r#"<!ENTITY % d "<!ENTITY e 'v'>">"#,
            r#"<!ENTITY % d "<!ENTITY f 'v'>"><!ENTITY % d "<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY f '&#38;#60;!ENTITY e x>'>"> %d;"#,
            r#"<!ENTITY % d "<!--&#37;b;-->"><!ENTITY % b "<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % d "%b;"><!ENTITY % b "<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY &#37; c ''>"> %d; <!ENTITY % c "<!ENTITY e 'v'>"> %c;"#,
            r#"<!ENTITY d "foo"><!ENTITY % d "<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % e "<!ENTITY e 'v'>"> %e;"#,
            r#"<!ENTITY % d "<!ENTITY e 'v'>"><!ENTITY % a "<?p"> %a; %d; <?p?>"#,
            r#"<!ENTITY % d "<!ENTITY e 'v'>"><!ENTITY % a "<?p"> %a; <?p?> %a; %d; <?p?>"#,
            r#"<!ENTITY % a "e"><!ENTITY % d "<!ENTITY %a; 'v'>">"#,
            r#"<!ENTITY % a "f"><!ENTITY % d "<!ENTITY %a; 'v'>"> %d;"#,
            r#"<!ENTITY % a "f"><!ENTITY % a "e"><!ENTITY % d "<!ENTITY %a; 'v'>"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY &#37; b &#34;<!ENTITY e 'v'>&#34;>">%d;"#,
            r#"<!ENTITY % b ""><!ENTITY % d "<!ENTITY &#37; b &#34;<!ENTITY e 'v'>&#34;>">%d; %b;"#,
            r#"<!ENTITY % d "&#37;b;"> %d; <!ENTITY % b "<!ENTITY e 'v'>">"#,
            r#"<!ENTITY % d "&#37;b;"> %d; <!ENTITY % b "<!ENTITY f 'v'>"> <!ENTITY % b "<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % d "%b;"> %d; <!ENTITY % b "<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % a "&#37;b;"><!ENTITY % d "%a;"><!ENTITY % b "<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % d ""> %d; %d;"#,
            r#"<!ENTITY % d "<!ENTITY f 'v'>"> %d; %d;"#,
            r#"<!ENTITY % b "<!ENTITY f"><!ENTITY % d "%b; 'v'>"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY f "> %d; 'v'>"#,
        ] {
            match brush(subset) {
                Ok(BrushDefinition {
                    tip: Tip::File { file_name, .. },
                    ..
                }) => assert_eq!(file_name, "tip.png", "{subset}"),
                other => panic!("{subset}: {other:?}"),
            }
        }
    }

    #[test]
    fn parameter_substitutions_share_one_limit_per_document() {
        let brush = |references: usize| {
            brush_both_ways(&format!(
                r#"<!DOCTYPE x [<!ENTITY % a "{}"><!ENTITY % b "{}">]>{TIP}"#,
                "x".repeat(1 << 20),
                "%a;".repeat(references)
            ))
        };
        let limit = MAX_PRESET_XML_BYTES >> 20;
        assert!(brush(limit).is_ok());
        assert!(matches!(brush(limit + 1), Err(KritaError::Malformed(_))));

        let general = |replacement: &str, tail: &str| {
            brush_both_ways(&format!(
                r#"<!DOCTYPE x [<!ENTITY % a "{replacement}"><!ENTITY b "{}{tail}">]>{TIP}"#,
                "%a;amp;".repeat(limit + 1)
            ))
        };
        let text = "x".repeat((1 << 20) - 1);
        assert!(general(&format!("{text}&amp;"), "").is_ok());
        assert!(general(&format!("&#38;{text}"), "").is_ok());
        let open = format!("{text}&#38;");
        assert!(general(&open, "").is_ok());
        assert!(matches!(
            general(&open, "%a;"),
            Err(KritaError::Malformed(_))
        ));
    }

    #[test]
    fn a_reused_split_entity_name_counts_toward_the_work_limit() {
        let name = "e".repeat(1 << 17);
        let read = |copies: usize| {
            let tails = "%d; 'v'>".repeat(copies);
            read_itxt_preset(
                &format!(r#"<!DOCTYPE Preset [<!ENTITY % d "<!ENTITY {name} ">{tails}]>"#),
                "",
            )
        };
        assert_eq!(read(2).unwrap().name, "P");
        assert!(matches!(
            read(MAX_PRESET_XML_BYTES / name.len() + 1),
            Err(KritaError::Malformed(_))
        ));
    }

    #[test]
    fn only_a_valid_instruction_can_end_outside_a_parameter_entity() {
        for (start, reads) in [
            ("<?xml", false),
            ("<?xml ", false),
            ("<?XML", false),
            ("<?", false),
            ("<?p<", false),
            ("<?1", false),
            ("<?p", true),
            ("<?p ", true),
            ("<?p test", true),
            ("<?xmlfoo", true),
        ] {
            let subset = format!(r#"<!ENTITY % a "{start}"> %a; ?>"#);
            let preset = read_itxt_preset(&format!("<!DOCTYPE Preset [{subset}]>"), "");
            let brush = brush_both_ways(&format!("<!DOCTYPE x [{subset}]>{TIP}"));
            assert_eq!(preset.is_ok(), reads, "{subset}");
            assert_eq!(brush.is_ok(), reads, "{subset}");
        }
    }

    #[test]
    fn markup_from_a_parameter_entity_reads_as_qt_reads_it() {
        let preset = |subset: &str| read_itxt_preset(&format!("<!DOCTYPE Preset [{subset}]>"), "");
        for subset in [
            r#"<!ENTITY % d "v">%d;"#,
            r#"<!ENTITY % d "]<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY e '&#37;'>"> %d;"#,
            r#"<!ENTITY % d '&#37;'> %d;"#,
            r#"<!ENTITY % a "<?xml?>"> %a;"#,
            r#"<!ENTITY % a "<!--"> %a;"#,
            r#"<!ENTITY % a "<!--a--b"> %a; -->"#,
            r#"<!ENTITY % a "<!--a--"> %a; >"#,
            r#"<!ENTITY % c "<!ENTITY e 'v'>"><!ENTITY % b "&#37;c;"><!ENTITY % d "&#37;b;"> %d;"#,
            r#"<!ENTITY % c "<!ENTITY f 'v'>"><!ENTITY % b "&#37;c;"><!ENTITY % d "&#37;b;"> %b; %d;"#,
        ] {
            assert!(
                matches!(preset(subset), Err(KritaError::Malformed(_))),
                "{subset}"
            );
            let brush = brush_both_ways(&format!("<!DOCTYPE x [{subset}]>{TIP}"));
            assert!(matches!(brush, Err(KritaError::Malformed(_))), "{subset}");
        }

        let brush = |subset: &str| {
            assert_eq!(preset(subset).unwrap().name, "P", "{subset}");
            brush_both_ways(&format!(
                r#"<!DOCTYPE x [{subset}]><Brush type="png_brush" filename="t&e;ip.png"/>"#
            ))
        };
        for subset in [
            r#"<!ENTITY % a "&#37;"><!ENTITY b "%a;a;x;">"#,
            r#"<!ENTITY % a "&#37;b;"><!ENTITY % b "&#37;"><!ENTITY f "%a;a;a;foo;">"#,
            r#"<!ENTITY % a "'"><!ENTITY % d "<!ENTITY f '%a;'>"> %d;"#,
            r#"<!ENTITY % a "&#39;"><!ENTITY % d "<!ENTITY f '%a;'>"> %d;"#,
            r#"<!ENTITY % a '"'><!ENTITY % d '<!ENTITY f "%a;">'> %d;"#,
            r#"<!ENTITY % a "&#34;"><!ENTITY % d '<!ENTITY f "%a;">'> %d;"#,
            r#"<!ENTITY % d ""> %d;"#,
            r#"<!ENTITY % a "<?xmlfoo?>"> %a;"#,
            r#"<!ENTITY % a "<!--"> %a; <!ENTITY e 'v'> -->"#,
            r#"<!ENTITY % a "<!--"> %a; ok --> %a; <!ENTITY e 'v'> -->"#,
            r#"<!ENTITY % a "<!--"><!ENTITY % b "<!ENTITY e 'v'>"> %a; %b; -->"#,
            r#"<!ENTITY % a "<!--"><!ENTITY % b "&#37;a;"> %b; <!ENTITY e 'v'> -->"#,
            r#"<!ENTITY % a "<!--"><!ENTITY % d "&#37;a; <!ENTITY e 'v'> -->"> %d;"#,
            r#"<!ENTITY % a "<?p"><!ENTITY % d "&#37;a; <!ENTITY e 'v'> ?>"> %d;"#,
            r#"<!ENTITY % c ""><!ENTITY % b "&#37;c;"><!ENTITY % d "&#37;b;"> %d;"#,
            r#"<!ENTITY % b "&#37;c;"><!ENTITY % d "&#37;b;"> %d;"#,
        ] {
            match brush(subset) {
                Ok(BrushDefinition {
                    tip: Tip::File { file_name, .. },
                    ..
                }) => {
                    assert_eq!(file_name, "tip.png", "{subset}")
                }
                other => panic!("{subset}: {other:?}"),
            }
        }

        // Qt 5.15.7 reads tvip.png here. Under #311 the reference to
        // the declared entity e fails.
        for subset in [
            r#"<!ENTITY % a "&#37;"><!ENTITY % d "<!ENTITY %a;a;x;e 'v'>"> %d;"#,
            r#"<!ENTITY % a "<!--"> %a; ok --> <!ENTITY e 'v'>"#,
            r#"<!ENTITY % a "<!--"> %a; <!--> <!ENTITY e 'v'>"#,
            r#"<!ENTITY % a "<!--"><!ENTITY % b "<?p"> %a; %b; --> <!ENTITY e 'v'>"#,
            r#"<!ENTITY % c "<!ENTITY e 'v'>"><!ENTITY % b "&#37;c;"> %b;"#,
        ] {
            assert!(
                matches!(brush(subset), Err(KritaError::Malformed(_))),
                "{subset}"
            );
        }
    }

    #[test]
    fn nested_parameter_substitutions_share_one_limit_per_document() {
        let block = format!("<!--{}-->", "x".repeat((1 << 20) - 8));
        let brush = |copies: usize| {
            brush_both_ways(&format!(
                r#"<!DOCTYPE x [<!ENTITY % a "{block}"><!ENTITY % b "{}&#37;a;"> %b;]>{TIP}"#,
                "%a;".repeat(copies)
            ))
        };
        let half = MAX_PRESET_XML_BYTES / 2 / block.len();
        assert!(brush(half - 1).is_ok());
        assert!(matches!(brush(half), Err(KritaError::Malformed(_))));
    }

    /// The zTXt text is Latin-1, so each byte past ASCII doubles in UTF-8.
    #[test]
    fn a_brush_over_the_limit_once_decoded_reads_as_no_brush() {
        let content = "\u{e9}".repeat(MAX_PRESET_XML_BYTES / 4 + 1);
        let xml = format!(
            r#"<Preset paintopid="p"><param name="brush_definition"><![CDATA[{TIP}{content}]]></param></Preset>"#
        );
        assert!(xml.len() < MAX_PRESET_XML_BYTES);
        assert_eq!(parse_kpp(&kpp("2.2", &xml)).unwrap().brush, None);
    }

    /// Krita loads a preset whatever its `brush_definition` holds, so a
    /// preset whose brush does not read keeps its name, paintop and params.
    #[test]
    fn a_preset_whose_brush_does_not_read_reads_with_no_brush() {
        for definition in [
            r#"<Brush type="auto_brush" spacing="oops"/>"#.to_string(),
            r#"<Brush type="auto_brush"><MaskGenerator spikes="-1"/></Brush>"#.into(),
            r#"<!DOCTYPE x [<!ENTITY e "v">]><Brush type="png_brush" filename="&e;"/>"#.into(),
        ] {
            assert!(parse_brush_definition(&definition).is_err(), "{definition}");
            let xml = format!(
                r#"<Preset name="S" paintopid="gridbrush"><param name="brush_definition"><![CDATA[{definition}]]></param><param name="a">1</param></Preset>"#
            );
            let preset = parse_kpp(&kpp("2.2", &xml)).unwrap();
            assert_eq!(preset.name, "S");
            assert_eq!(preset.paintop_id, "gridbrush");
            assert_eq!(preset.params["a"], ParamValue::Text("1".into()));
            assert_eq!(preset.brush, None, "{definition}");
        }
    }

    #[test]
    fn the_last_brush_definition_wins() {
        let bad_values = r#"<Brush type="auto_brush" spacing="wide"/>"#;
        assert!(brush_of(&["<Other/>", TIP]).unwrap().is_some());
        assert!(brush_of(&[bad_values, TIP]).unwrap().is_some());
        assert_eq!(brush_of(&[TIP, "<Other/>"]).unwrap(), None);
        assert_eq!(brush_of(&[TIP, bad_values]).unwrap(), None);
    }

    #[test]
    fn embedded_tips_match_by_md5_before_file_name() {
        let preset = parse_kpp(&kpp(
            "5.0",
            r#"<Preset paintopid="paintbrush"><param name="brush_definition"><![CDATA[<Brush type="png_brush" filename="a.png" md5sum="9e688c58a5487b8eaf69c9e1005ad0bf"/>]]></param><resources>
<resource type="brushes" filename="a.png" md5sum="93b885adfe0da089cdf634904fd59f71">AA==</resource>
<resource type="patterns" filename="b.png" md5sum="9e688c58a5487b8eaf69c9e1005ad0bf">Ag==</resource>
<resource type="brushes" filename="b.png" md5sum="9e688c58a5487b8eaf69c9e1005ad0bf">Ag==</resource>
</resources></Preset>"#,
        ))
        .unwrap();
        assert_eq!(
            preset
                .embedded_tip()
                .map(|r| (r.resource_type.as_str(), r.bytes.as_slice())),
            Some(("brushes", &[2][..]))
        );
    }

    #[test]
    fn a_pattern_md5_in_cdata_that_is_not_base64_is_cut_as_krita_cuts_it() {
        let params = |body: &str| {
            let body = body.replace('@', "Texture/Pattern/PatternMD5");
            let preset = parse_kpp(&kpp(
                "5.0",
                &format!(r#"<Preset paintopid="p">{body}</Preset>"#),
            ))
            .unwrap();
            let params = preset.params.iter().map(|(name, value)| match value {
                ParamValue::Text(text) => format!("{name}={text}"),
                ParamValue::Bytes(_) => unreachable!(),
            });
            params
                .collect::<Vec<_>>()
                .join(" ")
                .replace("Texture/Pattern/PatternMD5", "@")
        };
        let first = r#"<param type="string" name="@"><![CDATA[*a]]></param>"#;
        let other = r#"<param name="@"><![CDATA[*b]]></param>"#;
        for (body, expected) in [
            (
                r#"<param name="@" type="string"><![CDATA[*q83vEjRWeJCrze8SNFZ4kA==]]></param><param name="c">x</param>"#.into(),
                "c=x",
            ),
            (
                r#"<param type="string" name="@"><![CDATA[a b]]></param><param name="c">x</param>"#.into(),
                "c=x",
            ),
            (
                r#"<param name="@" type="string"><![CDATA[q83vEjRWeJCrze8SNFZ4kA==]]></param>"#.into(),
                "@=q83vEjRWeJCrze8SNFZ4kA==",
            ),
            (
                r#"<param name="@" type="string">*q83vEjRWeJCrze8SNFZ4kA==</param>"#.into(),
                "@=*q83vEjRWeJCrze8SNFZ4kA==",
            ),
            (
                r#"<param name="@"><![CDATA[ab]]></param><param name="@"><![CDATA[*b]]></param>"#.into(),
                "@=*b",
            ),
            (format!("{first}{other}{first}"), "@=*b"),
            (
                r#"<param name="@"><![CDATA[]]></param><param name="c"><![CDATA[x]]></param><param name="d">y</param>"#.into(),
                "d=y",
            ),
        ] {
            assert_eq!(params(&body), expected, "{body}");
        }
    }

    #[test]
    fn a_pattern_md5_value_past_the_match_limit_is_kept_as_krita_keeps_it() {
        let param = |value: &str| {
            format!(r#"<param name="Texture/Pattern/PatternMD5"><![CDATA[{value}]]></param>"#)
        };
        let cut = |chars: usize, after: &str| {
            without_bad_pattern_md5(&format!(
                "<Preset>{}{after}</Preset>",
                param(&"é".repeat(chars))
            ))
            .is_some()
        };
        assert!(cut(9_999_995, ""));
        assert!(!cut(9_999_996, ""));
        assert!(!cut(9_999_996, &param("*b")));
    }

    #[test]
    fn bytearray_params_decode_as_qt_does() {
        let decode = |value: &str| {
            let xml = format!(
                "<Preset paintopid=\"p\"><param name=\"a\" type=\"bytearray\">{value}</param></Preset>"
            );
            match parse_kpp(&kpp("5.0", &xml)).unwrap().params.remove("a") {
                Some(ParamValue::Bytes(bytes)) => bytes,
                other => panic!("{value:?} read as {other:?}"),
            }
        };
        let standard = |text: &str| {
            base64::engine::general_purpose::STANDARD
                .decode(text)
                .unwrap()
        };
        for well_formed in ["", "aGk=", "aGVsbG8gd29ybGQ=", "AAEC/+8="] {
            assert_eq!(
                decode(well_formed),
                standard(well_formed),
                "{well_formed:?}"
            );
        }
        assert_eq!(decode("not base64!"), standard("notbase6"));
        for (text, bytes) in [
            ("aGk", &b"hi"[..]),
            (" aG\r\n\tk= ", b"hi"),
            ("aG=k", b"hi"),
            ("a!G*k.", b"hi"),
            ("aGk=\u{e9}", b"hi"),
            ("aGkxZ", b"hi1"),
            ("aGkx=Z==", b"hi1"),
            ("Z", b""),
            ("!!!", b""),
            ("====", b""),
        ] {
            assert_eq!(decode(text), bytes, "{text:?}");
        }
    }

    #[test]
    fn string_params_drop_unicode_whitespace_nodes_as_qt_does() {
        let read = |value: &str| {
            let xml = format!(
                "<Preset paintopid=\"p\"><param name=\"a\" type=\"string\">{value}</param></Preset>"
            );
            parse_kpp(&kpp("5.0", &xml)).unwrap().params.remove("a")
        };
        for (value, text) in [
            ("&#xA0;", ""),
            ("&#x2003;", ""),
            ("&#160;<!--c-->false", "false"),
            ("<![CDATA[ ]]>", " "),
        ] {
            assert_eq!(
                read(value),
                Some(ParamValue::Text(text.into())),
                "{value:?}"
            );
        }
    }

    #[test]
    fn the_preset_text_reads_simplified_as_qimagereader_text_returns_it() {
        // zTXt is Latin-1, so 0xA0 and 0x85 are U+00A0 and U+0085, both
        // `QChar::isSpace`.
        let xml = b"\n<Preset name=\"Two  spaces\" paintopid=\"p\">\n\t\
                    <param name=\"a\" type=\"string\"><![CDATA[  x\t\ty \n z\t]]></param>\n\
                    <param name=\"b\" type=\"string\"><![CDATA[x\xa0\x85y]]></param>\n\
                    <param name=\"c\" type=\"string\">&#9;&#32;&#32;x</param>\n</Preset>\n";
        let mut preset_chunk = b"preset\0\0".to_vec();
        preset_chunk.extend(zlib(xml));
        let bytes = png(&[
            (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
            (b"tEXt", b"version\0 2.2\t"),
            (b"zTXt", &preset_chunk),
        ]);
        let preset = parse_kpp(&bytes).unwrap();
        assert_eq!(preset.version, KppVersion::V2_2);
        assert_eq!(preset.name, "Two spaces");
        for (param, text) in [("a", " x y z "), ("b", "x y"), ("c", "\t  x")] {
            assert_eq!(
                preset.params[param],
                ParamValue::Text(text.into()),
                "{param}"
            );
        }
    }

    #[test]
    fn an_itxt_text_drops_one_leading_bom_as_qstring_from_utf8_does() {
        const PRESET: &str = "\u{feff}<Preset name=\"Bom\" paintopid=\"p\"/>";
        let itxt = |key: &str, text: &str, compressed: bool| {
            let mut chunk = [key.as_bytes(), b"\0", &[u8::from(compressed), 0, 0, 0]].concat();
            match compressed {
                true => chunk.extend(zlib(text.as_bytes())),
                false => chunk.extend_from_slice(text.as_bytes()),
            }
            chunk
        };
        let read = |version: &str, preset: &str| {
            parse_kpp(&png(&[
                (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
                (b"iTXt", &itxt("version", version, false)),
                (b"iTXt", &itxt("preset", preset, true)),
            ]))
        };
        let preset = read("\u{feff} 5.0 ", PRESET).unwrap();
        assert_eq!(
            (preset.version, preset.name.as_str()),
            (KppVersion::V5_0, "Bom")
        );
        assert!(matches!(
            read(" \u{feff}5.0", PRESET),
            Err(KritaError::Unsupported(_))
        ));
        assert!(matches!(
            read("5.0", &format!("\u{feff}{PRESET}")),
            Err(KritaError::Malformed(_))
        ));
    }

    /// Qt 5.15.7's `QDomDocument::setContent` fails each text of the first
    /// list and reads the others, once `QImageReader::text` returns them.
    #[test]
    fn content_before_the_root_fails_as_qdom_fails_it() {
        const PRESET: &str = r#"<Preset name="P" paintopid="paintbrush"/>"#;
        let read = |prolog: &str| {
            let text = format!("{prolog}{PRESET}");
            let chunk = [b"preset\0\x01\0\0\0".as_slice(), &zlib(text.as_bytes())].concat();
            parse_kpp(&png(&[
                (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
                (b"tEXt", b"version\x005.0"),
                (b"iTXt", &chunk),
            ]))
        };
        for prolog in [
            "x ",
            ": ",
            "<?xml version=\"1.0\"?>\u{feff}",
            "\u{feff}\u{200b}",
            "\u{200b}",
            "<!-- c -->x",
            "&#120;",
            "&#32;",
            "&amp;",
            "<![CDATA[x]]>",
            "<![CDATA[]]>",
            "<?xml version=\"1.0\"?><?xml version=\"1.0\"?>",
            "<?xml?>",
            "<!--c--><?xml version=\"1.0\"?>",
            "<!-- a--b -->",
        ] {
            assert!(
                matches!(read(prolog), Err(KritaError::Malformed(_))),
                "{prolog:?}"
            );
        }
        for prolog in [
            " ",
            "<?xml version=\"1.0\"?> ",
            "<?xml version=\"1.0\"?>\u{a0}",
            "<!-- c -->",
            "<?pi x?>",
            "<!DOCTYPE Preset>",
            r#"<!DOCTYPE Preset [<!ENTITY e ">">]>"#,
            "<!DOCTYPE Preset [<!-- a > b -->]>",
            "<!DOCTYPE Preset [<?pi a > b?>]>",
            r#"<!DOCTYPE Preset SYSTEM "a>b">"#,
        ] {
            assert_eq!(read(prolog).unwrap().name, "P", "{prolog:?}");
        }
    }

    /// Qt 5.15.7's `QDomDocument::setContent` fails the preset after each
    /// internal subset of the first list and reads it after the others, once
    /// `QImageReader::text` returns them.
    #[test]
    fn entity_declarations_in_the_internal_subset_fail_where_qdom_fails_them() {
        let read = |subset: &str| read_itxt_preset(&format!("<!DOCTYPE Preset [{subset}]>"), "");
        for subset in [
            r#"<!ENTITY %n; "v">"#,
            r#"<!ENTITY %d "v">"#,
            r#"<!ENTITY% d "v">"#,
            r#"<!ENTITY % d; "v">"#,
            r#"<!ENTITY % "v">"#,
            r#"<!ENTITY % 1d "v">"#,
            r#"<!ENTITY % ; "v">"#,
            "<!ENTITY % >",
            r#"<!ENTITY e"v">"#,
            r#"<!ENTITY e;"v">"#,
            "<!ENTITY e>",
            r#"<!ENTITY % a "<!ENTITY % b 'x'>">"#,
            r#"<!ENTITY e "20%">"#,
            "<!ENTITY e '%a'>",
            r#"<!ENTITY % a "&#37;"><!ENTITY b "%a;">"#,
            r#"<!ENTITY % a "&#37;"><!ENTITY b "%a;1;">"#,
            r#"<!ENTITY % a "&#37;"><!ENTITY b "%a;%x;y;">"#,
            r#"<!ENTITY % a "&#37;c;"><!ENTITY % c "&#37;"><!ENTITY b "%a;">"#,
            r#"<!ENTITY % a "&#37;c"><!ENTITY b "%a;">"#,
            r#"<!ENTITY % a "&#37;"><!ENTITY % a "v"><!ENTITY b "%a;">"#,
            r#"<!ENTITY % a "&#37;"><!ENTITY % b "%a;">"#,
            r#"<!ENTITY % a "<!-- &#37; -->"> %a; <!ENTITY b "%a;">"#,
            r#"<!ENTITY % a "&#37;b;"><!ENTITY % b "&#37;a;"> %a;"#,
            r#"<!ENTITY % a ""><!ENTITY % b ""><!ENTITY % c ""><!--ok-->"#,
            r#"<!ENTITY % a "<!-- -->"> %a; <!ENTITY % b ""><!ENTITY % c "&#37;a;">%a;"#,
            "<!ATTLIST Preset x %d; #IMPLIED>",
            "<!ELEMENT Preset (%a;)>",
            r#"<!ENTITY e "v" junk>"#,
            r#"<!ENTITY f "v" NDATA n>"#,
            r#"<!ENTITY e SYSTEM"x">"#,
            r#"<!ENTITY f SYSTEM "x" junk>"#,
            r#"<!ENTITY f SYSTEM "x"NDATA f>"#,
            r#"<!ENTITY f SYSTEM "x" NDATA 7>"#,
            r#"<!ENTITY f PUBLIC "p">"#,
            r#"<!ENTITY % a SYSTEM "none" NDATA n>"#,
            r#"<!ENTITY % a "&#38;"><!ENTITY b "%a;">"#,
            r#"<!ENTITY % a "&#38;"><!ENTITY % d "<!ENTITY f '%a;'>"> %d;"#,
            "<!ENTITY f ok >",
            r#"<!ENTITY % a "<!ENTITY f"><!ENTITY % d "%a; ok -->"> %d;"#,
            r#"<!ENTITY f "&">"#,
            r#"<!ENTITY % f "a > b & c">"#,
            r#"<!ENTITY % a "&#38;#x"><!ENTITY e "%a;;">"#,
            r#"<!ENTITY % a "&#38;foo"><!ENTITY b "%a;">"#,
            r#"<!ENTITY % a "amp;"><!ENTITY b "&%a;">"#,
            r#"<!ENTITY % a "&#38;"><!ENTITY b "%a;%u;amp;">"#,
            r#"<!ENTITY % a "&#38;"><!ENTITY b "%a;&#97;mp;">"#,
            r#"<!ENTITY % a "&#38;&#34;"><!ENTITY b "%a;">"#,
            r#"<!ENTITY % a "&#38;"><!ENTITY b "%a;1;">"#,
            r#"<!ENTITY % a "<!ENTITY e 'v'>">%a;<!ENTITY % d "%a;">%d;"#,
            r#"<!ENTITY % a "&#34;v&#34;"><!ENTITY % d "<!ENTITY e %a;>"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY e "> %d;ok>"#,
            r#"<!ENTITY % d "<!ENTITY e "> %d;'v' junk>"#,
            r#"<!ENTITY % d "<!ENTITY e "> %d;'v'"#,
            r#"<!ENTITY % d "<!ENTITY e "> %d;'v'> %d; junk>"#,
            r#"<!ENTITY % d "<!ENTITY fo"> %d;o 'v'>"#,
            r#"<!ENTITY % d "<!ENTITY e '&#38;"> %d;amp;'>"#,
            "<!ELEMENT x junk>",
            "<!ATTLIST>",
        ] {
            assert!(
                matches!(read(subset), Err(KritaError::Malformed(_))),
                "{subset:?}"
            );
        }
        for subset in [
            "<!-- % --><?pi 50%?>",
            r#"<!ATTLIST Preset x CDATA "50%">"#,
            r#"<!ENTITY e SYSTEM "a%20b">"#,
            r#"<!ENTITY e PUBLIC "p%" "s%">"#,
            r#"<!ENTITY % a "&#37;">"#,
            r#"<!ENTITY % a "v"><!ENTITY b "%a;">"#,
            r#"<!ENTITY % a "&#37;c;"><!ENTITY b "%a;">"#,
            r#"<!ENTITY % c "v"><!ENTITY % a "&#37;c;"><!ENTITY b "%a;">"#,
            r#"<!ENTITY % a "&#37;"><!ENTITY b "%a;c;">"#,
            r#"<!ENTITY % a "&#37;c"><!ENTITY b "%a;;">"#,
            r#"<!ENTITY % a "v"><!ENTITY % a "&#37;"><!ENTITY b "%a;">"#,
            r#"<!ENTITY a "&#37;"><!ENTITY b "%a;">"#,
            r#"<!ENTITY b "%a;"><!ENTITY % a "&#37;">"#,
            r#"<!ENTITY % a "<!-- &#37; -->"> %a;"#,
            r#"<!ENTITY % a ""><!ENTITY % b ""><!ENTITY % c "">"#,
            r#"<!ENTITY % a ""><!ENTITY % b ""><!ENTITY % a ""><!--ok-->"#,
            r#"<!ENTITY % a ""><!ENTITY % b ""><!ENTITY % c SYSTEM "none.dtd"><!--ok-->"#,
            r#"<!ENTITY % c " "><!ENTITY % b "&#37;c;"><!ENTITY % d "&#37;b;"> %d;"#,
            r#"<!ENTITY % c "&#37;n;"><!ENTITY % b "&#37;c;"><!ENTITY % d "&#37;b;"> %d;"#,
            r#"<!ENTITY b "%unknown;">"#,
            r#"<!ENTITY % d "<!ENTITY e 'v'>"> %d;"#,
            r#"<!ENTITY % a "<?p"> %a; <!ENTITY b "50%"> <?p?>"#,
            "<!ENTITY\n%\td \"v\">",
            r#"<!ENTITY e "v">"#,
            r#"<!ENTITY f "v"  >"#,
            "<!ENTITY f SYSTEM\n \t\"a%20b\">",
            r#"<!ENTITY f SYSTEM "x" NDATA f >"#,
            r#"<!ENTITY f PUBLIC "p" "s" NDATA n>"#,
            r#"<!ENTITY % a "&#38;"><!ENTITY b "%a;amp;">"#,
            r#"<!ENTITY % a "&#38;"><!ENTITY b "ok">"#,
            r#"<!ENTITY f SYSTEM "x">"#,
            r#"<!ENTITY % a "&#38;#"><!ENTITY b "%a;65;">"#,
            r#"<!ENTITY % a "&#38;#x"><!ENTITY e "%a;65;">"#,
            r#"<!ENTITY % a "&#38;"><!ENTITY b "%a;#34;v%a;#34;">"#,
            r#"<!ENTITY % a "&#38;"><!ENTITY % d "<!ENTITY f '%a;amp;'>"> %d;"#,
            r#"<!ENTITY % a "x"><!ENTITY % a "&#38;"><!ENTITY b "%a;">"#,
            r#"<!ENTITY % d "<!ENTITY e "> %d; 'v'>"#,
            r#"<!ENTITY % b "<!ENT"><!ENTITY % d "%b;ITY e 'v'>"> %d;"#,
            r#"<!ENTITY % d "<!ENTITY"> %d;e 'v'>"#,
            r#"<!ENTITY % d "<!ENTITY "> %d;e 'v'> %d; f 'b'>"#,
            r#"<!ENTITY % d "<!ENTITY e "> %d;'v'> %d; 'b'>"#,
            r#"<!ENTITY % d "<!ENTITY e "> %d;'>'>"#,
            r#"<!ENTITY % d "<!ENTITY e 'v"> %d;>x'>"#,
            r#"<!ENTITY % d "<!ENTITY e SYSTEM"> %d;'x'>"#,
            r#"<!ENTITY % d "<!ENTITY e PUBLIC 'p"> %d;x' 's'>"#,
            r#"<!ENTITY % d "<!ENTITY e SYSTEM 'v'"> %d; >"#,
            r#"<!ENTITY % d "<!ENTITY e SYSTEM 'x'"> %d; NDATA n>"#,
            r#"<!ENTITY % d "<!ENTITY &#37;"> %d; b ' '>%b;"#,
            r#"<!ENTITY % d "<!ENTITY &#37; b "> %d;' '>%b;"#,
            r#"<!ENTITY % a "<!ENTITY e "><!ENTITY % d "&#37;a;"> %d; 'v'>"#,
            "<!ELEMENT x ANY>",
            r#"<!ATTLIST x a CDATA "v">"#,
            r#"<!ATTLIST x a CDATA #FIXED "v">"#,
            r#"<!ENTITY % d "<!ATTLIST P a CDATA"> %d; 'x'>"#,
            r#"<!ENTITY % d "<!ELEMENT P"> %d; ANY>"#,
        ] {
            assert_eq!(read(subset).unwrap().name, "P", "{subset:?}");
        }
    }

    /// Qt 5.15.7's `QDomDocument::setContent` fails each text of the first
    /// list after either root and reads the others, once `QImageReader::text`
    /// returns them.
    #[test]
    fn content_after_the_root_fails_as_qdom_fails_it() {
        let read = |text: &str| {
            let chunk = [b"preset\0\x01\0\0\0".as_slice(), &zlib(text.as_bytes())].concat();
            parse_kpp(&png(&[
                (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
                (b"tEXt", b"version\x005.0"),
                (b"iTXt", &chunk),
            ]))
        };
        for root in [
            r#"<Preset name="P" paintopid="paintbrush"/>"#,
            r#"<Preset name="P" paintopid="paintbrush"><param name="a">v</param></Preset>"#,
        ] {
            for after in [
                "x",
                " x",
                "<!-- c -->x",
                "<!-- a--b -->",
                "<!-- c",
                "<?xml version=\"1.0\"?>",
                "<?XML x?>",
                "<?pi x",
                "&#120;",
                "&#32;",
                "&amp;",
                "<![CDATA[x]]>",
                "<![CDATA[]]>",
                "<!DOCTYPE Preset>",
                "<!x>",
                "</Preset>",
                "<",
                ">",
                "\u{200b}",
                "\u{a0}x",
                r#"<Preset name="Q" paintopid="paintbrush"/>"#,
                "x\u{fffe}",
                "x\u{fffe}<broken",
                "x<broken",
            ] {
                assert!(
                    matches!(
                        read(&format!("{root}{after}")),
                        Err(KritaError::Malformed(_))
                    ),
                    "{after:?}"
                );
            }
            for after in [
                " ",
                "<!-- c -->",
                "<!-- c --> <!-- d -->",
                "<?pi x?>",
                "<?pi?>",
                r#"<?xml-stylesheet href="a"?>"#,
                "\u{a0}",
                "\u{fffe}x",
                "<!-- c -->\u{fffe}x",
            ] {
                assert_eq!(
                    read(&format!("{root}{after}")).unwrap().name,
                    "P",
                    "{after:?}"
                );
            }
        }
    }

    #[test]
    fn preset_xml_names_follow_qt_5_15_7() {
        let root = r#"<Preset name="P" paintopid="paintbrush""#;
        for (name, valid) in [
            ("\u{870}", false),
            ("x\u{1c89}", false),
            ("\u{a7cb}", false),
            ("x\u{897}", false),
            ("\u{301}", false),
            ("\u{10400}", false),
            ("\u{8a0}", true),
            ("x\u{301}", true),
            ("\u{2160}", true),
            ("x²", true),
        ] {
            for text in [
                format!("<?{name}?>{root}/>"),
                format!("{root}/><?{name}?>"),
                format!("{root}><?{name} data?></Preset>"),
                format!("{root}><?{name}?foo?></Preset>"),
                format!(r#"<{name} name="P" paintopid="paintbrush"/>"#),
                format!("{root}><{name}/></Preset>"),
                format!(r#"{root} {name}="1"/>"#),
                format!(r#"{root}><param name="a"><x {name}="1"/></param></Preset>"#),
            ] {
                let chunk = [b"preset\0\x01\0\0\0".as_slice(), &zlib(text.as_bytes())].concat();
                let result = parse_kpp(&png(&[
                    (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
                    (b"tEXt", b"version\x005.0"),
                    (b"iTXt", &chunk),
                ]));
                if valid {
                    assert_eq!(result.unwrap().name, "P", "{text:?}");
                } else {
                    assert!(matches!(result, Err(KritaError::Malformed(_))), "{text:?}");
                }
            }
        }
    }

    /// Each value read is what Qt 5.15.7's `QDomDocument::setContent` reads
    /// from the same preset once `QImageReader::text` returns it, or its
    /// failure.
    #[test]
    fn an_entity_in_a_preset_attribute_reads_as_qdom_reads_it() {
        let read = |text: &str| {
            let chunk = [b"preset\0\x01\0\0\0".as_slice(), &zlib(text.as_bytes())].concat();
            parse_kpp(&png(&[
                (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
                (b"tEXt", b"version\x005.0"),
                (b"iTXt", &chunk),
            ]))
        };
        for (text, name) in [
            (r#"<Preset name="&e;" paintopid="paintbrush"/>"#, ""),
            (r#"<Preset name="a&e;b" paintopid="paintbrush"/>"#, "ab"),
            (r#"<Preset name="&e;a&f;" paintopid="paintbrush"/>"#, "a"),
            (
                r#"<Preset name="a&amp;&lt;b" paintopid="paintbrush"/>"#,
                "a&<b",
            ),
            (
                r#"<!DOCTYPE Preset><Preset name="&e;" paintopid="paintbrush"/>"#,
                "",
            ),
            (
                r#"<!DOCTYPE Preset [<!ENTITY f "F">]><Preset name="a&e;" paintopid="paintbrush"/>"#,
                "a",
            ),
            (
                r#"<!DOCTYPE Preset [<!ENTITY % e "v">]><Preset name="a&e;" paintopid="paintbrush"/>"#,
                "a",
            ),
            (
                r#"<!DOCTYPE Preset [<!ENTITY % d SYSTEM "x.dtd"> %d;]><Preset name="a&e;" paintopid="paintbrush"/>"#,
                "a",
            ),
            (
                r#"<!DOCTYPE Preset [%d;]><Preset name="a&e;" paintopid="paintbrush"/>"#,
                "a",
            ),
            (
                r#"<!DOCTYPE Preset [<!ENTITY % d "<!ENTITY e 'v'>">]><Preset name="a&e;" paintopid="paintbrush"/>"#,
                "a",
            ),
            (r#"<Preset name="a&e-1.x:y;" paintopid="paintbrush"/>"#, "a"),
            ("<Preset name=\"a&\u{e9};\" paintopid=\"paintbrush\"/>", "a"),
            (
                "<Preset name=\"a&x\u{301};\" paintopid=\"paintbrush\"/>",
                "a",
            ),
        ] {
            assert_eq!(read(text).unwrap().name, name, "{text:?}");
        }
        assert_eq!(
            read(r#"<Preset name="P" paintopid="paint&e;brush"/>"#)
                .unwrap()
                .paintop_id,
            "paintbrush"
        );
        let preset = read(
            r#"<Preset name="P" paintopid="paintbrush"><param name="&e;a" type="byte&e;array">dg==</param><resources><resource type="&e;brushes" name="n&e;" filename="t&e;.png" md5sum="&e;">AAAA</resource></resources></Preset>"#,
        )
        .unwrap();
        assert_eq!(
            preset.params,
            BTreeMap::from([("a".to_string(), ParamValue::Bytes(b"v".to_vec()))])
        );
        assert_eq!(
            preset.resources,
            [Resource {
                resource_type: "brushes".into(),
                name: "n".into(),
                file_name: "t.png".into(),
                md5: None,
                bytes: vec![0, 0, 0],
            }]
        );

        for text in [
            r#"<Preset name="a&e f;" paintopid="paintbrush"/>"#,
            r#"<Preset name="a&;" paintopid="paintbrush"/>"#,
            r#"<Preset name="a&1e;" paintopid="paintbrush"/>"#,
            "<Preset name=\"a&x\u{10400};\" paintopid=\"paintbrush\"/>",
            r#"<Preset name="a&e" paintopid="paintbrush"/>"#,
            r#"<!DOCTYPE Preset [<!ENTITY e SYSTEM "x.xml">]><Preset name="a&e;" paintopid="paintbrush"/>"#,
            r#"<!DOCTYPE Preset [<!ENTITY e "&#60;">]><Preset name="a&e;" paintopid="paintbrush"/>"#,
        ] {
            assert!(
                matches!(read(text), Err(KritaError::Malformed(_))),
                "{text:?}"
            );
        }
    }

    /// Qt 5.15.7 reads each of these presets.
    #[test]
    fn an_entity_the_document_type_may_declare_fails_where_qdom_reads_it() {
        let read = |text: &str| {
            let chunk = [b"preset\0\x01\0\0\0".as_slice(), &zlib(text.as_bytes())].concat();
            parse_kpp(&png(&[
                (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
                (b"tEXt", b"version\x005.0"),
                (b"iTXt", &chunk),
            ]))
        };
        const DECLARES: &str = r#"<!DOCTYPE Preset [<!ENTITY e "EE">]>"#;
        for preset in [
            r#"<Preset name="&e;" paintopid="paintbrush"/>"#,
            r#"<Preset name="P" paintopid="paintbrush"><param name="&e;">v</param></Preset>"#,
            r#"<Preset name="P" paintopid="paintbrush"><resources><resource type="brushes" name="&e;" filename="t.png" md5sum="m">AAAA</resource></resources></Preset>"#,
            r#"<Preset name="P" paintopid="paintbrush"><param name="a" type="string">x&e;y</param></Preset>"#,
        ] {
            assert!(
                matches!(
                    read(&format!("{DECLARES}{preset}")),
                    Err(KritaError::Malformed(_))
                ),
                "{preset:?}"
            );
        }
        for doctype in [
            r#"<!DOCTYPE Preset [<!ENTITY % d "<!ENTITY e 'v'>"> %d;]>"#,
            "<!DOCTYPE Preset [<!ENTITY % d \"<!ENTITY\n e 'v'>\"> %d;]>",
            r#"<!DOCTYPE Preset [<!ENTITY % d "<!ENTITY f 'v'><!ENTITY e 'w'>"> %d;]>"#,
            r#"<!DOCTYPE Preset [<!ENTITY % d "&#60;!ENTITY e 'v'>"> %d;]>"#,
            r#"<!DOCTYPE Preset [<!ENTITY % d "<!ENTITY f 'v'>"> %d;]>"#,
            r#"<!DOCTYPE Preset [<!ENTITY % d SYSTEM "x.dtd"> <!ENTITY % d "<!ENTITY e 'v'>"> %d;]>"#,
            r#"<!DOCTYPE Preset [<!ENTITY % d "<!ENTITY f 'v'>"> <!ENTITY % d "<!ENTITY e 'v'>"> %d;]>"#,
        ] {
            let text = format!(r#"{doctype}<Preset name="a&e;" paintopid="paintbrush"/>"#);
            assert!(
                matches!(read(&text), Err(KritaError::Malformed(_))),
                "{text:?}"
            );
        }
    }

    #[test]
    fn an_undeclared_entity_in_preset_text_is_left_out_as_qdom_reads_it() {
        let param = |value: &str| format!(r#"<param name="a" type="string">{value}</param>"#);
        for (value, text) in [
            ("x&e;y", "xy"),
            (" &e;y", "y"),
            ("x&e; ", "x"),
            ("x &e; y", "x  y"),
            ("x&amp;&e;&#89;", "x&Y"),
            ("x<![CDATA[&e;]]>y", "x&e;y"),
        ] {
            let params = read_itxt_preset("", &param(value)).unwrap().params;
            assert_eq!(params["a"], ParamValue::Text(text.into()), "{value:?}");
        }
        let resource = r#"<resources><resource type="brushes" name="T" filename="t.png">AA&e;EC</resource></resources>"#;
        let preset = read_itxt_preset("", resource).unwrap();
        assert_eq!(preset.resources[0].bytes, [0, 1, 2]);
        assert_eq!(read_itxt_preset("", "<x>x&e;y</x>").unwrap().name, "P");
        for (prolog, value) in [
            ("", "x&1;y"),
            ("", "x&e"),
            (
                r#"<!DOCTYPE Preset [<!ENTITY % d "<!ENTITY e 'v'>"> %d;]>"#,
                "x&e;y",
            ),
        ] {
            assert!(
                matches!(
                    read_itxt_preset(prolog, &param(value)),
                    Err(KritaError::Malformed(_))
                ),
                "{prolog}{value}"
            );
        }
    }

    #[test]
    fn character_references_in_preset_text_read_as_qdom_utf16_units() {
        let param = |value: &str| format!(r#"<param name="a" type="string">{value}</param>"#);
        for (value, text) in [
            ("x&#65;y", "xAy"),
            ("x&#x41;y", "xAy"),
            ("x&#0;y", "x\0y"),
            ("x&#xD800;y", "x\u{fffd}y"),
            ("x&#4294967295;y", "x\u{d7bf}\u{fffd}y"),
            ("x&#x10FFFF;y", "x\u{10ffff}y"),
            ("x&#x110000;y", "x\u{fffd}\u{fffd}y"),
            ("x&#x4010000;y", "x\u{10000}y"),
            ("x&#xA18000;y", "x \u{fffd}y"),
            ("x&#x1F600;y", "x\u{1f600}y"),
            ("x&#xD83D;&#xDE00;y", "x\u{1f600}y"),
            ("x&#xD83D;<!--a--> <!--b-->&#xDE00;y", "x\u{1f600}y"),
            ("x&#xD83D;&e;&#xDE00;y", "x\u{1f600}y"),
            ("x&#xD83D; &#xDE00;y", "x\u{fffd} \u{fffd}y"),
            ("x&#xD83D;&#xD83D;&#xDE00;y", "x\u{fffd}\u{1f600}y"),
            ("x&amp;#0;&#0;&lt;y", "x&#0;\0<y"),
        ] {
            let params = read_itxt_preset("", &param(value)).unwrap().params;
            assert_eq!(params["a"], ParamValue::Text(text.into()), "{value:?}");
        }
        assert_eq!(
            read_itxt_preset("", "<x>&#0;&#xD800;</x>").unwrap().name,
            "P"
        );
        for value in ["x&#4294967296;y", "x&#x;y", "x&#+65;y"] {
            assert!(
                matches!(
                    read_itxt_preset("", &param(value)),
                    Err(KritaError::Malformed(_))
                ),
                "{value:?}"
            );
        }
    }

    /// Each expected result comes from Qt 5.15.7's `QDomDocument::setContent`
    /// on the same preset text.
    #[test]
    fn character_references_in_preset_attributes_read_as_qdom_utf16_units() {
        let read = |name: &str, inside: &str| {
            let text = format!(r#"<Preset name="{name}" paintopid="paintbrush">{inside}</Preset>"#);
            parse_kpp(&kpp("5.0", &text)).unwrap()
        };
        let param =
            |name: &str, kind: &str| format!(r#"<param name="{name}" type="{kind}">t</param>"#);
        for (value, text) in [
            ("x&#65;y", "xAy"),
            ("x&#x41;y", "xAy"),
            ("x&#0;y", "x\0y"),
            ("x&#xD800;y", "x\u{fffd}y"),
        ] {
            assert_eq!(read(value, "").name, text, "{value:?}");
        }
        for (name, text) in [("a&#0;b", "a\0b"), ("a&#xD800;b", "a\u{fffd}b")] {
            let params = read("P", &param(name, "string")).params;
            assert_eq!(params[text], ParamValue::Text("t".into()), "{name:?}");
        }
        let params = read("P", &param("a", "string&#0;")).params;
        assert_eq!(params["a"], ParamValue::Text("t".into()));
        let resource = r#"<resources><resource type="brushes" name="n&#0;" filename="f" md5sum="">YQ==</resource></resources>"#;
        let preset = read("P", &format!("{}{resource}", param("a", "string")));
        assert_eq!(
            preset.resources,
            [Resource {
                resource_type: "brushes".into(),
                name: "n\0".into(),
                file_name: "f".into(),
                md5: None,
                bytes: b"a".to_vec(),
            }]
        );
    }

    #[test]
    fn a_preset_ends_at_its_first_u_fffe_or_u_ffff_as_qdom_reads_it() {
        let read = |text: &str| {
            let chunk = [b"preset\0\x01\0\0\0".as_slice(), &zlib(text.as_bytes())].concat();
            parse_kpp(&png(&[
                (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
                (b"tEXt", b"version\x005.0"),
                (b"iTXt", &chunk),
                (b"IDAT", &zlib(&[0, 0])),
            ]))
        };
        let preset = |inside: &str| {
            format!(
                r#"<Preset name="P" paintopid="paintbrush"><param name="a">{inside}</param></Preset>"#
            )
        };
        for end in ["\u{fffe}", "\u{ffff}"] {
            for text in [
                format!(r#"<Preset name="A{end}B" paintopid="paintbrush"/>"#),
                preset(&format!("x{end}y")),
                preset(&format!("<![CDATA[x{end}y]]>")),
                format!("<!--{end}-->{}", preset("")),
                format!("{}<!--{end}-->", preset("")),
            ] {
                assert!(
                    matches!(read(&text), Err(KritaError::Malformed(_))),
                    "{text:?}"
                );
            }
            for text in [
                format!("{}{end}", preset("")),
                format!("{}{end}<broken", preset("")),
            ] {
                assert_eq!(read(&text).unwrap().name, "P", "{text:?}");
            }
        }
    }

    #[test]
    fn only_texts_before_the_image_data_are_read() {
        let text = |key: &str, value: &str| [key.as_bytes(), b"\0", value.as_bytes()].concat();
        let preset = |name: &str| {
            text(
                "preset",
                &format!(r#"<Preset name="{name}" paintopid="paintbrush"/>"#),
            )
        };
        let version = text("version", "5.0");
        let read = |chunks: &[(&[u8; 4], &[u8])]| {
            let ihdr: (&[u8; 4], &[u8]) = (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]);
            parse_kpp(&png(&[&[ihdr], chunks].concat()))
        };
        let (first, trailing, after) = (preset("First"), preset("Trailing"), preset("After"));
        let both = read(&[
            (b"tEXt", &version),
            (b"tEXt", &first),
            (b"IDAT", b"pixels"),
            (b"tEXt", &trailing),
        ]);
        assert_eq!(both.unwrap().name, "First");
        for only_after in [
            read(&[(b"tEXt", &version), (b"IDAT", b"pixels"), (b"tEXt", &after)]),
            read(&[(b"tEXt", &first), (b"IDAT", b"pixels"), (b"tEXt", &version)]),
        ] {
            assert!(matches!(only_after, Err(KritaError::Malformed(_))));
        }
    }

    #[test]
    fn a_text_chunk_libpng_drops_leaves_the_earlier_text() {
        // Qt 5.15.7's QImageReader::text returned what the test expects for
        // each of these chunk sequences in a 1x1 gray image.
        let preset = |key: &[u8], name: &str| {
            let xml = format!(r#"<Preset name="{name}" paintopid="paintbrush"/>"#);
            [key, b"\0", xml.as_bytes()].concat()
        };
        let late = zlib(br#"<Preset name="Late" paintopid="paintbrush"/>"#);
        let corrupt = b"\x78\x9c\xff\xff\xff\xff not deflate".as_slice();
        let ztxt = |key: &[u8], method: u8, stream: &[u8]| [key, b"\0", &[method], stream].concat();
        let read = |first: &[u8], last: (&[u8; 4], &[u8]), bad_crc: bool| {
            let mut bytes = png(&[
                (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
                (b"tEXt", b"version\x005.0"),
                (b"tEXt", first),
                last,
                (b"IDAT", &zlib(&[0, 0])),
            ]);
            if bad_crc {
                bytes = bad_last_crc(bytes, last.0);
            }
            parse_kpp(&bytes)
        };
        let first = preset(b"preset", "First");
        let keyword = |len: usize| [&vec![b'a'; len - 8][..], b"\n\npreset"].concat();
        let itxt = |key: &[u8]| [key, b"\0\x01\0\0\0", &late[..]].concat();
        let dropped: [(&[u8; 4], Vec<u8>, bool); 14] = [
            (b"tEXt", preset(b"preset", "Late"), true),
            (b"zTXt", ztxt(b"preset", 0, &late), true),
            (b"tEXt", b"preset\n\nx\0v".to_vec(), true),
            (b"tEXt", b"version\x002.2".to_vec(), true),
            (b"zTXt", ztxt(b"preset", 0, corrupt), false),
            (b"zTXt", ztxt(b"preset", 0, &late[..late.len() - 8]), false),
            (b"zTXt", ztxt(b"preset", 0, b""), false),
            (b"zTXt", ztxt(b"preset", 1, &late), false),
            (b"zTXt", ztxt(b"preset\n\nx", 0, corrupt), false),
            (b"zTXt", ztxt(&keyword(80), 0, &late), false),
            (b"iTXt", [b"preset\0\x01\0\0\0", corrupt].concat(), false),
            (b"iTXt", [b"preset\0\x02\0\0\0", &late[..]].concat(), false),
            (b"iTXt", b"preset\0\x01".to_vec(), false),
            (b"iTXt", itxt(&keyword(80)), false),
        ];
        for (kind, last, bad_crc) in dropped {
            let preset = read(&first, (kind, &last), bad_crc).unwrap();
            assert_eq!(
                (preset.version, preset.name.as_str()),
                (KppVersion::V5_0, "First"),
                "{}",
                String::from_utf8_lossy(&last)
            );
        }
        let trailing = [&late[..], b"junk"].concat();
        for kept in [
            read(&first, (b"zTXt", &ztxt(b"preset", 0, &trailing)), false),
            read(&first, (b"zTXt", &ztxt(&keyword(79), 0, &late)), false),
            read(&first, (b"iTXt", &itxt(&keyword(79))), false),
        ] {
            assert_eq!(kept.unwrap().name, "Late");
        }
        let no_nul: [&[u8]; 3] = [
            b"preset",
            b"x\n\npreset",
            br#"preset:<Preset name="Late" paintopid="paintbrush"/>"#,
        ];
        for keyword in no_nul {
            let read = read(&first, (b"tEXt", keyword), false);
            assert!(matches!(read, Err(KritaError::Malformed(_))), "{read:?}");
        }
        let no_preset = [
            read(b"x\0", (b"tEXt", &preset(b"preset", "Late")), true),
            read(b"x\0", (b"zTXt", &ztxt(b"preset", 0, corrupt)), false),
        ];
        for read in no_preset {
            assert!(matches!(read, Err(KritaError::Malformed(_))));
        }
    }

    #[test]
    fn a_compressed_text_that_breaks_past_the_shared_inflate_limit_fails() {
        // Qt 5.15.7's QImageReader::text read version 5.0 and preset First
        // from all five files.
        let broken_text = |key: &[u8], text: &[u8]| {
            let stream = zlib(text);
            [key, b"\0\0", &stream[..stream.len() - 4]].concat()
        };
        let broken = |key: &[u8], len: usize| broken_text(key, &vec![b'a'; len]);
        let read = |compressed: &[Vec<u8>]| {
            let mut chunks: Vec<(&[u8; 4], &[u8])> = vec![
                (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
                (b"tEXt", b"version\x005.0"),
                (
                    b"tEXt",
                    b"preset\0<Preset name=\"First\" paintopid=\"paintbrush\"/>",
                ),
            ];
            chunks.extend(compressed.iter().map(|c| (b"zTXt", c.as_slice())));
            let idat = zlib(&[0, 0]);
            chunks.push((b"IDAT", &idat));
            parse_kpp(&png(&chunks))
        };
        let limit = MAX_PRESET_XML_BYTES;
        let used_up = broken(b"preset", limit - 8);
        for skipped in [
            read(&[broken(b"preset", limit)]),
            read(&[used_up.clone(), broken(b"preset", 8)]),
        ] {
            assert_eq!(skipped.unwrap().name, "First");
        }
        let past_the_limit = read(&[broken(b"preset", limit + 1)]);
        assert!(matches!(past_the_limit, Err(KritaError::TooLarge { .. })));
        for past_what_is_left in [
            read(&[used_up.clone(), broken(b"preset", 16)]),
            read(&[used_up.clone(), broken(b"version", 16)]),
            read(&[
                used_up.clone(),
                broken_text(b"version", b"2.2\0aaaaaaaaaaaa"),
            ]),
            read(&[
                used_up.clone(),
                broken_text(
                    b"preset",
                    b"<Preset name=\"Second\" paintopid=\"paintbrush\"/>\0aaaa",
                ),
            ]),
        ] {
            assert!(matches!(past_what_is_left, Err(KritaError::Malformed(_))));
        }
    }

    #[test]
    fn a_valid_compressed_text_whose_tail_runs_past_the_shared_inflate_limit_fails() {
        // Qt 5.15.7 with libpng 1.6.51 returned 2.2 over the earlier 5.0
        // even with 33,554,433 bytes after the NUL in the zTXt.
        let read = |tail: usize| {
            let mut text = vec![b'x'; 4 + tail];
            text[..4].copy_from_slice(b"2.2\0");
            let version = [b"version\0\0".as_slice(), &zlib(&text)].concat();
            parse_kpp(&png(&[
                (b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]),
                (b"tEXt", b"version\x005.0"),
                (b"zTXt", &version),
                (
                    b"tEXt",
                    b"preset\0<Preset name=\"P\" paintopid=\"paintbrush\"/>",
                ),
                (b"IDAT", &zlib(&[0, 0])),
            ]))
        };
        assert_eq!(read(20).unwrap().version, KppVersion::V2_2);
        let past = read(MAX_PRESET_XML_BYTES + 1);
        assert!(matches!(past, Err(KritaError::TooLarge { .. })), "{past:?}");
    }

    #[test]
    fn version_and_preset_are_found_by_the_keys_qt_derives_from_keywords() {
        let text = |key: &str, value: &str| [key.as_bytes(), b"\0", value.as_bytes()].concat();
        let preset = |key: &str, name: &str| {
            text(
                key,
                &format!(r#"<Preset name="{name}" paintopid="paintbrush"/>"#),
            )
        };
        let read = |texts: &[Vec<u8>]| {
            let mut chunks: Vec<(&[u8; 4], &[u8])> =
                vec![(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0])];
            chunks.extend(texts.iter().map(|t| (b"tEXt", t.as_slice())));
            parse_kpp(&png(&chunks))
        };
        let colon = read(&[text("version:", "5.0"), preset("preset:", "Colon")]).unwrap();
        assert_eq!(
            (colon.version, colon.name.as_str()),
            (KppVersion::V5_0, "Colon")
        );
        let space = read(&[
            text("version", "5.0"),
            preset("preset", "Exact"),
            preset("pre set", "Space"),
        ]);
        assert_eq!(space.unwrap().name, "Exact");
        let version_x = read(&[text("version:x", "5.0"), preset("preset", "VersionX")]);
        assert!(matches!(version_x, Err(KritaError::Unsupported(_))));
    }

    /// Qt 5.15.7's `QDomDocument::setContent` reads name `b` from each
    /// repeated attribute below.
    #[test]
    fn a_repeated_attribute_keeps_its_last_value_as_qdom_reads_it() {
        let root = parse_kpp(&kpp(
            "5.0",
            r#"<Preset name="a" name="b" paintopid="paintbrush"/>"#,
        ))
        .unwrap();
        assert_eq!(root.name, "b");

        let preset = parse_kpp(&kpp(
            "5.0",
            r#"<Preset name="a" name="b" paintopid="paintbrush"><param name="a" name="b">value</param><resources><resource name="a" name="b">AAEC</resource></resources></Preset>"#,
        ))
        .unwrap();
        assert_eq!(preset.name, "b");
        assert_eq!(
            preset.params.into_iter().collect::<Vec<_>>(),
            [("b".to_string(), ParamValue::Text("value".into()))]
        );
        assert_eq!(
            preset
                .resources
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            ["b"]
        );
    }

    #[test]
    fn an_attribute_cannot_contain_a_literal_less_than_even_when_overwritten() {
        for text in [
            r#"<Preset name="a<b" name="c" paintopid="paintbrush"/>"#,
            r#"<Preset name="a" name="b<c" paintopid="paintbrush"/>"#,
            r#"<Preset name="P" paintopid="paintbrush"><x a="<"/></Preset>"#,
        ] {
            assert!(
                matches!(parse_kpp(&kpp("5.0", text)), Err(KritaError::Malformed(_))),
                "{text}"
            );
        }
        let escaped = r#"<Preset name="a" name="b&lt;c" paintopid="paintbrush"/>"#;
        assert_eq!(parse_kpp(&kpp("5.0", escaped)).unwrap().name, "b<c");
    }

    /// Qt 5.15.7's `QDomDocument::setContent` fails each malformed attribute
    /// below on an element the preset does not read, and reads the rest.
    #[test]
    fn a_malformed_attribute_on_a_skipped_element_fails_as_qdom_fails_it() {
        let preset = |child: &str| read_itxt_preset("", child);
        for child in [
            "<x a/>",
            "<x a></x>",
            r#"<x ="1"/>"#,
            r#"<x = "1"/>"#,
            "<x a=1/>",
            r#"<x a="x" a="y" b/>"#,
            r#"<param name="a"><x a b="1"/></param>"#,
            r#"<x a="&amp"/>"#,
            r#"<param name="a" type="string"><x a="&amp"></x></param>"#,
        ] {
            assert!(
                matches!(preset(child), Err(KritaError::Malformed(_))),
                "{child}"
            );
        }
        for child in [
            r#"<x a="x" a="y"/>"#,
            r#"<x a = "1"/>"#,
            r#"<x a="&amp;"/>"#,
            r#"<x a="&e;"/>"#,
        ] {
            assert_eq!(preset(child).unwrap().name, "P", "{child}");
        }
    }

    /// Qt 5.15.7's `QDomDocument::setContent` fails a processing instruction
    /// whose target is `xml` in any case inside the root, and reads the rest.
    #[test]
    fn an_xml_target_inside_the_root_fails_as_qdom_fails_it() {
        let root = r#"<Preset name="P" paintopid="paintbrush">"#;
        for inside in [
            r#"<?xml version="1.0"?>"#,
            "<?xml?>",
            "<?XML x?>",
            "<?xMl x?>",
            "<?XML?foo?>",
            r#"<param name="a">ok<?Xml data?></param>"#,
        ] {
            assert!(
                matches!(
                    parse_kpp(&kpp("5.0", &format!("{root}{inside}</Preset>"))),
                    Err(KritaError::Malformed(_))
                ),
                "{inside}"
            );
        }
        for text in [
            format!("{root}<?pi data?></Preset>"),
            format!("{root}<?xml-stylesheet x?></Preset>"),
            format!(r#"<?xml version="1.0"?>{root}</Preset>"#),
        ] {
            assert_eq!(parse_kpp(&kpp("5.0", &text)).unwrap().name, "P", "{text}");
        }
    }

    #[test]
    fn a_document_type_inside_the_root_fails_as_qdom_fails_it() {
        for inside in [
            "<!DOCTYPE x>",
            r#"<param name="a" type="string">x<!DOCTYPE x>y</param>"#,
        ] {
            assert!(
                matches!(read_itxt_preset("", inside), Err(KritaError::Malformed(_))),
                "{inside}"
            );
        }
        let prolog = read_itxt_preset("<!DOCTYPE Preset>", "").unwrap();
        assert_eq!(prolog.name, "P");
    }

    #[test]
    fn embedded_resource_base64_skips_nul() {
        for value in ["YQ&#0;==", "YQ==", "Y&#0;Q=="] {
            let inside = format!(
                r#"<param name="a" type="string">t</param><resources><resource type="brushes" name="n" filename="f" md5sum="">{value}</resource></resources>"#
            );
            let resources = read_itxt_preset("", &inside).unwrap().resources;
            assert_eq!(resources.len(), 1, "{value:?}");
            assert_eq!(resources[0].bytes, b"a", "{value:?}");
        }
    }

    #[test]
    fn rejects_bad_presets() {
        let preset = |xml: &str| parse_kpp(&kpp("5.0", xml));
        assert!(matches!(
            parse_kpp(&kpp("5.1", LINKED)),
            Err(KritaError::Unsupported(_))
        ));
        for bad in [
            "",
            "<Preset name=\"x\"/>",
            "<Preset paintopid=\"\"/>",
            "<Preset paintopid=\"p\"><param name=\"a\">",
            "<Preset paintopid=\"p\"/><Preset paintopid=\"p\"/>",
            "<Preset paintopid=\"p\"><resources><resource>@@@@</resource></resources></Preset>",
            "<!DOCTYPE p [<!ENTITY e \"boom\">]><Preset paintopid=\"p\">&e;</Preset>",
        ] {
            assert!(
                matches!(preset(bad), Err(KritaError::Malformed(_))),
                "{bad}"
            );
        }
        let no_text = png(&[(b"tEXt", b"version\x002.2")]);
        assert!(matches!(parse_kpp(&no_text), Err(KritaError::Malformed(_))));
    }

    #[test]
    fn a_dtd_default_cannot_supply_paintopid() {
        const DTD: &str = r#"<!DOCTYPE Preset [<!ATTLIST Preset paintopid CDATA "paintbrush">]>"#;
        let preset = |root: &str| parse_kpp(&kpp("5.0", &format!("{DTD}{root}")));
        assert!(matches!(
            preset(r#"<Preset name="P"/>"#),
            Err(KritaError::Malformed(_))
        ));
        let explicit = preset(r#"<Preset name="P" paintopid="paintbrush"/>"#).unwrap();
        assert_eq!(explicit.paintop_id, "paintbrush");
    }

    #[test]
    fn counts_are_capped() {
        let params = "<param name=\"a\"/>".repeat(MAX_PRESET_PARAMS + 1);
        let resources = "<resource>AA==</resource>".repeat(MAX_PRESET_RESOURCES + 1);
        for xml in [
            format!("<Preset paintopid=\"p\">{params}</Preset>"),
            format!("<Preset paintopid=\"p\"><resources>{resources}</resources></Preset>"),
        ] {
            assert!(matches!(
                parse_kpp(&kpp("5.0", &xml)),
                Err(KritaError::TooLarge { .. })
            ));
        }
        let mut one_more = vec![0; MAX_PRESET_FILE_BYTES + 1];
        one_more[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        assert!(matches!(
            parse_kpp(&one_more),
            Err(KritaError::TooLarge { .. })
        ));
    }

    #[test]
    fn deep_nesting_reads_without_recursion() {
        let depth = 100_000;
        let xml = format!(
            "<Preset paintopid=\"p\"><param name=\"deep\">{}x{}</param></Preset>",
            "<a>".repeat(depth),
            "</a>".repeat(depth)
        );
        let preset = parse_kpp(&kpp("2.2", &xml)).unwrap();
        assert_eq!(preset.params["deep"], ParamValue::Text("x".into()));
    }
}
