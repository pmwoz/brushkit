//! A preset's `brush_definition`: the `<Brush>` element that picks the tip.
//! Each field takes the default Krita's factory for the tip's type uses when
//! the attribute is absent, so a missing attribute reads as Krita reads it.

use super::xml::{self, attributes};
use super::{malformed, too_large, KritaError, MAX_PRESET_XML_BYTES};
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::BTreeMap;

/// The `<Brush>` element of a preset's `brush_definition` param.
#[derive(Debug, Clone, PartialEq)]
pub struct BrushDefinition {
    pub tip: Tip,
    /// The attributes of `<Brush>` that no field of [`Tip`] holds, as
    /// written. Examples are `brushApplication` and the other colour options
    /// of a file tip, and `BrushVersion` of an auto tip.
    pub attributes: BTreeMap<String, String>,
}

/// The tip a `brush_definition` picks, by its `type` attribute.
///
/// `spacing` is a fraction of the dab size, and `angle` is in radians.
/// `auto_spacing` is the coefficient of Krita's automatic spacing when it is
/// on, `None` when it is off.
#[derive(Debug, Clone, PartialEq)]
pub enum Tip {
    /// `auto_brush`: a mask Krita computes.
    Auto {
        generator: MaskGenerator,
        spacing: f64,
        angle: f64,
        auto_spacing: Option<f64>,
        randomness: f64,
        density: f64,
    },
    /// A tip stored in a file, which a preset links by `md5` and `file_name`.
    File {
        format: FileFormat,
        /// The `filename` attribute, empty when absent.
        file_name: String,
        /// The `md5sum` attribute, hex, `None` when absent or empty.
        md5: Option<String>,
        spacing: f64,
        angle: f64,
        auto_spacing: Option<f64>,
        /// The dab size relative to the tip's pixel size. Krita doubles a
        /// file's `scale` when `BrushVersion` is absent or `1`, and so does
        /// this field.
        scale: f64,
    },
    /// `kis_text_brush`, a tip Krita draws from text. Its `text`, `font` and
    /// `pipe` attributes stay in [`BrushDefinition::attributes`].
    Text { spacing: f64 },
    /// A type Krita has no tip for. Krita paints such a preset with its
    /// default round tip. Every attribute but `type` stays in
    /// [`BrushDefinition::attributes`].
    Other(String),
}

/// The `type` of a [`Tip::File`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileFormat {
    /// `png_brush`.
    Png,
    /// `gbr_brush`, a `.gbr` tip or a `.gih` image hose.
    Gbr,
    /// `svg_brush`.
    Svg,
    /// `abr_brush`, a tip from a Photoshop `.abr`.
    Abr,
}

/// The `<MaskGenerator>` child of an auto tip. Every geometry field is in
/// pixels or a fraction, as Krita stores it.
#[derive(Debug, Clone, PartialEq)]
pub struct MaskGenerator {
    pub shape: MaskShape,
    pub falloff: MaskFalloff,
    /// The tip's width. Krita 2.2 named it `radius`, and a `radius` attribute
    /// wins over `diameter` as in Krita.
    pub diameter: f64,
    /// Height over width.
    pub ratio: f64,
    pub horizontal_fade: f64,
    pub vertical_fade: f64,
    pub spikes: u32,
    pub antialias_edges: bool,
    /// The attributes that no field above holds, as written.
    pub attributes: BTreeMap<String, String>,
}

/// The `type` of a [`MaskGenerator`]. Krita reads `circle` as a circle and
/// any other value as a rectangle: it writes `rct`, older files `rect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskShape {
    Circle,
    Rectangle,
}

/// The `id` of a [`MaskGenerator`]: `default`, `soft`, and any other value,
/// which Krita reads as `gauss`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaskFalloff {
    Default,
    /// The `softness_curve` attribute, Krita's curve string, when present.
    Soft {
        curve: Option<String>,
    },
    Gaussian,
}

const WHAT: &str = "brush_definition";

/// Krita parses a `brush_definition` value with `QDomDocument::setContent`
/// and takes the document's first child element named `Brush`. QDom keeps the
/// elements it read before an error, so the text has a brush when its root
/// opens as `<Brush>`. This reads the text up to there as Qt 5's QDom does,
/// but does not check the declarations inside a document type's internal
/// subset.
pub(super) fn krita_brush_start(text: &str) -> Option<usize> {
    // Qt's XML reader takes U+FFFE and U+FFFF as the end of its input.
    let text = text
        .split(['\u{fffe}', '\u{ffff}'])
        .next()
        .unwrap_or_default();
    let mut s = Scan { rest: text };
    loop {
        s.space();
        let at_start = s.rest.len() == text.len();
        let read = if s.eat("<!--") {
            s.comment()
        } else if s.eat("<?") {
            s.instruction(at_start)
        } else if s.eat("<!DOCTYPE") {
            s.doctype()
        } else if s.eat("<") {
            let start = text.len() - s.rest.len() - 1;
            return (s.name() == Some("Brush") && s.start_tag()).then_some(start);
        } else {
            false
        };
        if !read {
            return None;
        }
    }
}

struct Scan<'a> {
    rest: &'a str,
}

impl<'a> Scan<'a> {
    fn eat(&mut self, prefix: &str) -> bool {
        self.rest
            .strip_prefix(prefix)
            .map(|rest| self.rest = rest)
            .is_some()
    }

    fn space(&mut self) -> bool {
        let rest = self.rest.trim_start_matches([' ', '\t', '\r', '\n']);
        let skipped = rest.len() < self.rest.len();
        self.rest = rest;
        skipped
    }

    fn until(&mut self, end: &str) -> Option<&'a str> {
        let (before, rest) = self.rest.split_once(end)?;
        self.rest = rest;
        Some(before)
    }

    fn name(&mut self) -> Option<&'a str> {
        let (name, rest) = self.rest.split_at(name_len(self.rest));
        self.rest = rest;
        (!name.is_empty()).then_some(name)
    }

    fn quoted(&mut self) -> Option<&'a str> {
        let quote = ['"', '\'']
            .into_iter()
            .find(|&q| self.rest.starts_with(q))?;
        self.rest = &self.rest[1..];
        self.until(if quote == '"' { "\"" } else { "'" })
    }

    /// Reads `read` or leaves the text as it was.
    fn optional(&mut self, read: impl FnOnce(&mut Self) -> bool) {
        let rest = self.rest;
        if !read(self) {
            self.rest = rest;
        }
    }

    /// QDom reads an unknown entity as empty text.
    fn attribute_value(&mut self) -> Option<&'a str> {
        self.space();
        if !self.eat("=") {
            return None;
        }
        self.space();
        self.quoted().filter(|value| well_formed(value))
    }

    fn comment(&mut self) -> bool {
        self.until("--").is_some() && self.eat(">")
    }

    fn instruction(&mut self, at_start: bool) -> bool {
        match self.name() {
            Some("xml") if at_start => self.declaration(),
            Some(target) => {
                !target.eq_ignore_ascii_case("xml")
                    && (self.rest.starts_with('?') || self.space())
                    && self.until("?>").is_some()
            }
            None => false,
        }
    }

    fn declaration(&mut self) -> bool {
        if !self.pseudo_attribute("version", |_| true) {
            return false;
        }
        self.optional(|s| s.pseudo_attribute("encoding", |_| true));
        self.optional(|s| {
            s.pseudo_attribute("standalone", |value| {
                matches!(expanded(value).as_str(), "yes" | "no")
            })
        });
        self.space();
        self.eat("?>")
    }

    fn pseudo_attribute(&mut self, key: &str, valid: impl FnOnce(&str) -> bool) -> bool {
        self.space() && self.eat(key) && self.attribute_value().is_some_and(valid)
    }

    fn doctype(&mut self) -> bool {
        if !self.space() || self.name().is_none() {
            return false;
        }
        if self.space() {
            let id = if self.eat("SYSTEM") {
                self.space() && self.quoted().is_some()
            } else if self.eat("PUBLIC") {
                self.space()
                    && self
                        .quoted()
                        .is_some_and(|public| !public.contains(['"', '\'']))
                    && self.space()
                    && self.quoted().is_some()
            } else {
                true
            };
            if !id {
                return false;
            }
            self.space();
        }
        if self.eat("[") {
            if !self.subset() {
                return false;
            }
            self.space();
        }
        self.eat(">")
    }

    fn subset(&mut self) -> bool {
        loop {
            self.space();
            if self.eat("]") {
                return true;
            }
            let read = if self.eat("<!--") {
                self.comment()
            } else if self.eat("<?") {
                self.instruction(false)
            } else if self.eat("%") {
                self.name().is_some() && self.eat(";")
            } else if self.eat("<!ATTLIST") {
                self.markup_declaration(true)
            } else if self.eat("<!") {
                ["ELEMENT", "ENTITY", "NOTATION"]
                    .iter()
                    .any(|keyword| self.eat(keyword))
                    && self.markup_declaration(false)
            } else {
                false
            };
            if !read {
                return false;
            }
        }
    }

    /// The quoted values of an attribute list are attribute values. Those of
    /// the other declarations may hold `<`.
    fn markup_declaration(&mut self, attribute_list: bool) -> bool {
        loop {
            let Some(i) = self.rest.find(['>', '<', '"', '\'']) else {
                return false;
            };
            self.rest = &self.rest[i..];
            if self.eat(">") {
                return true;
            }
            let quoted = self.quoted();
            if !quoted.is_some_and(|value| !attribute_list || well_formed(value)) {
                return false;
            }
        }
    }

    /// QDom has made the element at the start tag's `>` or `/`, and needs no
    /// whitespace between attributes.
    fn start_tag(&mut self) -> bool {
        loop {
            self.space();
            if self.rest.starts_with(['>', '/']) {
                return true;
            }
            if self.name().is_none() || self.attribute_value().is_none() {
                return false;
            }
        }
    }
}

fn name_len(text: &str) -> usize {
    text.char_indices()
        .find(|&(i, c)| {
            let start = c.is_alphabetic() || c == '_' || c == ':';
            !(start || i > 0 && (c.is_alphanumeric() || c == '-' || c == '.'))
        })
        .map_or(text.len(), |(i, _)| i)
}

/// Whether an attribute value holds no `<` and only well formed references.
fn well_formed(value: &str) -> bool {
    !value.contains('<')
        && value.split('&').skip(1).all(|part| {
            part.split_once(';')
                .is_some_and(|(reference, _)| match reference.starts_with('#') {
                    true => char_reference(reference).is_some(),
                    false => !reference.is_empty() && name_len(reference) == reference.len(),
                })
        })
}

/// The code point of a `#` reference, which QDom reads only from ASCII digits
/// that fit 32 bits.
fn char_reference(reference: &str) -> Option<u32> {
    let (digits, radix) = match reference.strip_prefix("#x") {
        Some(hex) => (hex, 16),
        None => (reference.strip_prefix('#')?, 10),
    };
    match digits.chars().all(|c| c.is_digit(radix)) {
        true => u32::from_str_radix(digits, radix).ok(),
        false => None,
    }
}

/// An attribute value that [`Scan::attribute_value`] checked, with its
/// references replaced.
fn expanded(value: &str) -> String {
    let mut parts = value.split('&');
    let mut text = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let (reference, rest) = part.split_once(';').unwrap_or_default();
        match char_reference(reference) {
            Some(code) => text.extend(char::from_u32(code)),
            None => text.push_str(resolve_predefined_entity(reference).unwrap_or_default()),
        }
        text.push_str(rest);
    }
    text
}

/// Parses a `brush_definition` value, such as a preset's own or the
/// `MaskingBrush/Preset/brush_definition` param of its masked brush. Its root
/// must be `<Brush>`, the element Krita looks for. A `text` over
/// [`MAX_PRESET_XML_BYTES`] is [`KritaError::TooLarge`].
pub fn parse_brush_definition(text: &str) -> Result<BrushDefinition, KritaError> {
    if text.len() > MAX_PRESET_XML_BYTES {
        return Err(too_large(WHAT, text.len(), MAX_PRESET_XML_BYTES));
    }
    let mut reader = Reader::from_str(text);
    let mut depth = 0usize;
    let mut brush = None;
    let mut generator = None;
    loop {
        let event = reader.read_event().map_err(|e| xml::error(WHAT, e))?;
        match &event {
            Event::Start(e) | Event::Empty(e) => {
                if depth == 0 {
                    if brush.is_some() {
                        return Err(malformed("brush_definition has two roots"));
                    }
                    if e.name().as_ref() != b"Brush" {
                        return Err(malformed("brush_definition root is not <Brush>"));
                    }
                    brush = Some(attributes(e, WHAT)?);
                } else if depth == 1 && generator.is_none() && e.name().as_ref() == b"MaskGenerator"
                {
                    generator = Some(attributes(e, WHAT)?);
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => depth -= 1,
            Event::GeneralRef(r) => {
                xml::reference(r, WHAT)?;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if depth > 0 {
        return Err(malformed("brush_definition has an unclosed element"));
    }
    let mut attributes = brush.ok_or_else(|| malformed("brush_definition has no <Brush>"))?;
    let brush_type = attributes.remove("type").unwrap_or_default();
    let attrs = &mut attributes;
    let tip = match brush_type.as_str() {
        "auto_brush" => Tip::Auto {
            spacing: number(attrs, "spacing", 1.0)?,
            angle: number(attrs, "angle", 0.0)?,
            auto_spacing: auto_spacing(attrs)?,
            randomness: number(attrs, "randomness", 0.0)?,
            density: number(attrs, "density", 1.0)?,
            generator: mask_generator(generator.unwrap_or_default())?,
        },
        "png_brush" => file_tip(attrs, FileFormat::Png)?,
        "gbr_brush" => file_tip(attrs, FileFormat::Gbr)?,
        "svg_brush" => file_tip(attrs, FileFormat::Svg)?,
        "abr_brush" => file_tip(attrs, FileFormat::Abr)?,
        "kis_text_brush" => Tip::Text {
            spacing: number(attrs, "spacing", 1.0)?,
        },
        _ => Tip::Other(brush_type),
    };
    Ok(BrushDefinition { tip, attributes })
}

fn file_tip(attrs: &mut BTreeMap<String, String>, format: FileFormat) -> Result<Tip, KritaError> {
    let legacy_scale = match attrs.remove("BrushVersion").as_deref() {
        None | Some("1") => 2.0,
        _ => 1.0,
    };
    Ok(Tip::File {
        format,
        file_name: attrs.remove("filename").unwrap_or_default(),
        md5: attrs.remove("md5sum").filter(|md5| !md5.is_empty()),
        spacing: number(attrs, "spacing", 0.25)?,
        angle: number(attrs, "angle", 0.0)?,
        auto_spacing: auto_spacing(attrs)?,
        scale: number(attrs, "scale", 1.0)? * legacy_scale,
    })
}

fn mask_generator(mut attributes: BTreeMap<String, String>) -> Result<MaskGenerator, KritaError> {
    let attrs = &mut attributes;
    let diameter = number(attrs, "diameter", 1.0)?;
    let diameter = match attrs.contains_key("radius") {
        true => number(attrs, "radius", 1.0)?,
        false => diameter,
    };
    let falloff = match attrs.remove("id").as_deref() {
        None | Some("default") => MaskFalloff::Default,
        Some("soft") => MaskFalloff::Soft {
            curve: attrs.remove("softness_curve"),
        },
        Some(_) => MaskFalloff::Gaussian,
    };
    Ok(MaskGenerator {
        shape: match attrs.remove("type").as_deref() {
            None | Some("circle") => MaskShape::Circle,
            Some(_) => MaskShape::Rectangle,
        },
        falloff,
        diameter,
        ratio: number(attrs, "ratio", 1.0)?,
        horizontal_fade: number(attrs, "hfade", 0.0)?,
        vertical_fade: number(attrs, "vfade", 0.0)?,
        spikes: u32::try_from(integer(attrs, "spikes", 2)?)
            .map_err(|_| malformed("brush_definition spikes is negative"))?,
        antialias_edges: integer(attrs, "antialiasEdges", 0)? != 0,
        attributes,
    })
}

fn auto_spacing(attrs: &mut BTreeMap<String, String>) -> Result<Option<f64>, KritaError> {
    let on = integer(attrs, "useAutoSpacing", 0)? != 0;
    let coefficient = number(attrs, "autoSpacingCoeff", 1.0)?;
    Ok(on.then_some(coefficient))
}

/// Takes the attribute `key` as a finite number, or `default` when absent.
/// Krita also reads a decimal comma, which old versions wrote in some
/// locales.
fn number(
    attrs: &mut BTreeMap<String, String>,
    key: &str,
    default: f64,
) -> Result<f64, KritaError> {
    let Some(value) = attrs.remove(key) else {
        return Ok(default);
    };
    let trimmed = value.trim();
    trimmed
        .parse::<f64>()
        .or_else(|_| trimmed.replacen(',', ".", 1).parse())
        .ok()
        .filter(|n| n.is_finite())
        .ok_or_else(|| malformed(format!("brush_definition {key}={value:?} is not a number")))
}

fn integer(
    attrs: &mut BTreeMap<String, String>,
    key: &str,
    default: i64,
) -> Result<i64, KritaError> {
    let Some(value) = attrs.remove(key) else {
        return Ok(default);
    };
    value.trim().parse().map_err(|_| {
        malformed(format!(
            "brush_definition {key}={value:?} is not an integer"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_auto_tip_and_its_mask() {
        let brush = parse_brush_definition(
            r#"<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1" angle="0.5" useAutoSpacing="1" autoSpacingCoeff="0.8" randomness="0" density="1" BrushVersion="2"><MaskGenerator diameter="40" ratio="0,5" hfade="0.2" vfade="0.3" spikes="4" type="rect" id="soft" antialiasEdges="1" softness_curve="0,1;1,0;" extra="x"/></Brush>"#,
        )
        .unwrap();
        assert_eq!(
            brush,
            BrushDefinition {
                tip: Tip::Auto {
                    generator: MaskGenerator {
                        shape: MaskShape::Rectangle,
                        falloff: MaskFalloff::Soft {
                            curve: Some("0,1;1,0;".into())
                        },
                        diameter: 40.0,
                        ratio: 0.5,
                        horizontal_fade: 0.2,
                        vertical_fade: 0.3,
                        spikes: 4,
                        antialias_edges: true,
                        attributes: [("extra".into(), "x".into())].into(),
                    },
                    spacing: 0.1,
                    angle: 0.5,
                    auto_spacing: Some(0.8),
                    randomness: 0.0,
                    density: 1.0,
                },
                attributes: [("BrushVersion".into(), "2".into())].into(),
            }
        );
    }

    #[test]
    fn absent_attributes_take_krita_defaults() {
        let Tip::Auto {
            generator,
            spacing,
            auto_spacing,
            ..
        } = parse_brush_definition(r#"<Brush type="auto_brush"/>"#)
            .unwrap()
            .tip
        else {
            panic!("auto tip");
        };
        assert_eq!((spacing, auto_spacing), (1.0, None));
        assert_eq!(generator.shape, MaskShape::Circle);
        assert_eq!(generator.falloff, MaskFalloff::Default);
        assert_eq!((generator.diameter, generator.spikes), (1.0, 2));
        let file =
            parse_brush_definition(r#"<Brush type="png_brush" filename="a.png" md5sum=""/>"#)
                .unwrap();
        assert_eq!(
            file.tip,
            Tip::File {
                format: FileFormat::Png,
                file_name: "a.png".into(),
                md5: None,
                spacing: 0.25,
                angle: 0.0,
                auto_spacing: None,
                scale: 2.0,
            }
        );
    }

    #[test]
    fn mask_ids_and_legacy_radius_read_as_in_krita() {
        let generator = |attrs: &str| {
            let xml = format!(r#"<Brush type="auto_brush"><MaskGenerator {attrs}/></Brush>"#);
            match parse_brush_definition(&xml).unwrap().tip {
                Tip::Auto { generator, .. } => generator,
                tip => panic!("{tip:?}"),
            }
        };
        assert_eq!(generator(r#"id="gauss""#).falloff, MaskFalloff::Gaussian);
        assert_eq!(generator(r#"id="other""#).falloff, MaskFalloff::Gaussian);
        assert_eq!(generator(r#"type="rct""#).shape, MaskShape::Rectangle);
        assert_eq!(generator(r#"diameter="5" radius="7""#).diameter, 7.0);
    }

    #[test]
    fn file_tips_keep_their_link_and_scale() {
        let brush = parse_brush_definition(r#"<Brush type="gbr_brush" filename="x.gih" md5sum="ab" scale="0.5" BrushVersion="2" ColorAsMask="1"/>"#).unwrap();
        let Tip::File {
            format, md5, scale, ..
        } = &brush.tip
        else {
            panic!("file tip");
        };
        assert_eq!(
            (format, md5.as_deref(), *scale),
            (&FileFormat::Gbr, Some("ab"), 0.5)
        );
        assert_eq!(brush.attributes["ColorAsMask"], "1");
        let other = parse_brush_definition(r#"<Brush type="new_brush" spacing="3"/>"#).unwrap();
        assert_eq!(other.tip, Tip::Other("new_brush".into()));
        assert_eq!(other.attributes["spacing"], "3");
    }

    #[test]
    fn rejects_bad_definitions() {
        for bad in [
            "",
            "<Brushes/>",
            "<Brush/><Brush/>",
            "<Brush type=\"auto_brush\" spacing=\"wide\"/>",
            "<Brush type=\"auto_brush\" spacing=\"nan\"/>",
            "<Brush type=\"auto_brush\"><MaskGenerator spikes=\"-1\"/></Brush>",
            "<Brush type=\"auto_brush\">",
            "<Brush a=\"1\" a=\"2\"/>",
            "<Brush>&bogus;</Brush>",
        ] {
            assert!(
                matches!(parse_brush_definition(bad), Err(KritaError::Malformed(_))),
                "{bad}"
            );
        }
        let long = format!("<Brush a=\"{}\"/>", "x".repeat(MAX_PRESET_XML_BYTES));
        assert!(matches!(
            parse_brush_definition(&long),
            Err(KritaError::TooLarge { .. })
        ));
    }
}
