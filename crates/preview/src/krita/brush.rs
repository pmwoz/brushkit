//! A preset's `brush_definition`: the `<Brush>` element that picks the tip.
//! Each field takes the default Krita's factory for the tip's type uses when
//! the attribute is absent, so a missing attribute reads as Krita reads it.

use super::xml::{self, attributes};
use super::{malformed, too_large, KritaError, MAX_PRESET_XML_BYTES};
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

/// Where the `<Brush>` that Krita finds in a `brush_definition` value starts,
/// `None` when Krita finds none. Krita parses the text with
/// `QDomDocument::setContent` and takes the document's first child element
/// named `Brush`. QDom keeps the elements it read before an error, so the text
/// has a brush when its root opens as `<Brush>`. This reads the text up to
/// there as Qt 5's QDom does: an XML declaration only at the very start, then
/// comments, processing instructions, document types and XML whitespace, then
/// the root's start tag up to its `>` or `/`. The declarations inside a
/// document type's internal subset are skipped up to their `>` and not
/// checked.
pub(super) fn krita_brush_start(text: &str) -> Option<usize> {
    let mut s = Scan(text);
    loop {
        s.space();
        let at_start = s.0.len() == text.len();
        let read = if s.eat("<!--") {
            s.comment()
        } else if s.eat("<?") {
            s.instruction(at_start)
        } else if s.eat("<!DOCTYPE") {
            s.doctype()
        } else if s.eat("<") {
            let start = text.len() - s.0.len() - 1;
            return (s.name() == Some("Brush") && s.start_tag()).then_some(start);
        } else {
            false
        };
        if !read {
            return None;
        }
    }
}

/// The text not read yet.
struct Scan<'a>(&'a str);

impl<'a> Scan<'a> {
    fn eat(&mut self, prefix: &str) -> bool {
        self.0
            .strip_prefix(prefix)
            .map(|rest| self.0 = rest)
            .is_some()
    }

    /// Skips XML whitespace and says whether there was any.
    fn space(&mut self) -> bool {
        let rest = self.0.trim_start_matches([' ', '\t', '\r', '\n']);
        let skipped = rest.len() < self.0.len();
        self.0 = rest;
        skipped
    }

    /// Skips past the next `end` and returns the text before it.
    fn until(&mut self, end: &str) -> Option<&'a str> {
        let (before, rest) = self.0.split_once(end)?;
        self.0 = rest;
        Some(before)
    }

    fn name(&mut self) -> Option<&'a str> {
        let (name, rest) = self.0.split_at(name_len(self.0));
        self.0 = rest;
        (!name.is_empty()).then_some(name)
    }

    fn quoted(&mut self) -> Option<&'a str> {
        let quote = ['"', '\''].into_iter().find(|&q| self.0.starts_with(q))?;
        self.0 = &self.0[1..];
        self.until(if quote == '"' { "\"" } else { "'" })
    }

    /// An attribute's `=` and its value, which holds no `<` and only well
    /// formed references. QDom reads an unknown entity as empty text.
    fn attribute_value(&mut self) -> Option<&'a str> {
        self.space();
        if !self.eat("=") {
            return None;
        }
        self.space();
        let value = self.quoted()?;
        let references = value.split('&').skip(1).all(|part| {
            part.split_once(';')
                .is_some_and(|(reference, _)| match reference.strip_prefix('#') {
                    Some(hex) if hex.starts_with('x') => u32::from_str_radix(&hex[1..], 16).is_ok(),
                    Some(decimal) => decimal.parse::<u32>().is_ok(),
                    None => !reference.is_empty() && name_len(reference) == reference.len(),
                })
        });
        (references && !value.contains('<')).then_some(value)
    }

    /// The rest of a comment after `<!--`, which holds no `--`.
    fn comment(&mut self) -> bool {
        self.until("--").is_some() && self.eat(">")
    }

    /// The rest of a processing instruction after `<?`, or of the XML
    /// declaration when it is at the very start. QDom reads any text up to the
    /// first `?>` after the target name.
    fn instruction(&mut self, at_start: bool) -> bool {
        match self.name() {
            Some("xml") if at_start => self.declaration(),
            Some(target) => !target.eq_ignore_ascii_case("xml") && self.until("?>").is_some(),
            None => false,
        }
    }

    /// The rest of `<?xml`: `version`, then `encoding` and `standalone` when
    /// present, in that order, each after whitespace. `standalone` is `yes`
    /// or `no`.
    fn declaration(&mut self) -> bool {
        const KEYS: [&str; 3] = ["version", "encoding", "standalone"];
        let mut next = 0;
        loop {
            let spaced = self.space();
            if self.eat("?>") {
                return next > 0;
            }
            let Some(key) = self.name().filter(|_| spaced) else {
                return false;
            };
            match KEYS.iter().position(|k| *k == key) {
                Some(i) if i >= next && (next > 0 || i == 0) => next = i + 1,
                _ => return false,
            }
            match self.attribute_value() {
                Some(value) if key != "standalone" || value == "yes" || value == "no" => {}
                _ => return false,
            }
        }
    }

    /// The rest of `<!DOCTYPE`: a name, a `SYSTEM` or `PUBLIC` id, an
    /// internal subset.
    fn doctype(&mut self) -> bool {
        if !self.space() || self.name().is_none() {
            return false;
        }
        if self.space() {
            let literals = if self.eat("SYSTEM") {
                1
            } else if self.eat("PUBLIC") {
                2
            } else {
                0
            };
            for _ in 0..literals {
                if !self.space() || self.quoted().is_none() {
                    return false;
                }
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

    /// The rest of an internal subset after `[`, through its `]`.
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
            } else if self.eat("<!") {
                ["ELEMENT", "ATTLIST", "ENTITY", "NOTATION"]
                    .iter()
                    .any(|keyword| self.eat(keyword))
                    && self.markup_declaration()
            } else {
                false
            };
            if !read {
                return false;
            }
        }
    }

    /// Skips the rest of a markup declaration through its `>`, which a quoted
    /// value can hold.
    fn markup_declaration(&mut self) -> bool {
        loop {
            match self.0.find(['>', '"', '\'']) {
                Some(i) if self.0[i..].starts_with('>') => {
                    self.0 = &self.0[i + 1..];
                    return true;
                }
                Some(i) => {
                    self.0 = &self.0[i..];
                    if self.quoted().is_none() {
                        return false;
                    }
                }
                None => return false,
            }
        }
    }

    /// The attributes of the root's start tag, up to its `>` or `/`, where
    /// QDom has made the element. QDom needs no whitespace between them.
    fn start_tag(&mut self) -> bool {
        loop {
            self.space();
            if self.0.starts_with(['>', '/']) {
                return true;
            }
            if self.name().is_none() || self.attribute_value().is_none() {
                return false;
            }
        }
    }
}

/// The length of the XML name `text` starts with. Characters past ASCII
/// count as letters or digits by their Unicode class.
fn name_len(text: &str) -> usize {
    text.char_indices()
        .find(|&(i, c)| {
            let start = c.is_alphabetic() || c == '_' || c == ':';
            !(start || i > 0 && (c.is_alphanumeric() || c == '-' || c == '.'))
        })
        .map_or(text.len(), |(i, _)| i)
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
