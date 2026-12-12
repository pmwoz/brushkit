//! A preset's `brush_definition`: the `<Brush>` element that picks the tip.
//! Each field takes the default Krita's factory for the tip's type uses when
//! the attribute is absent, so a missing attribute reads as Krita reads it.

use super::xml::qt_input;
use super::{malformed, too_large, KritaError, MAX_PRESET_XML_BYTES};
use quick_xml::escape::resolve_predefined_entity;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::mem;
use std::rc::Rc;
use unicode_general_category::{get_general_category, GeneralCategory};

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
const QT_DTD_LIMIT: u8 = 2;

/// Reads a `brush_definition` as Krita 5's Qt 5 does: `QDomDocument::setContent`,
/// then the document's first child element named `Brush` and, for an auto
/// tip, that element's first child element named `MaskGenerator`. QDom keeps
/// the elements it made before an error, so a brush whose root opened as
/// `<Brush>` reads up to the first error, and `None` means Krita finds no
/// brush.
pub(super) fn read_brush(text: &str) -> Result<Option<BrushDefinition>, KritaError> {
    let mut s = Scan::new(text);
    if !(s.prolog() && s.eat("<")) {
        return Ok(None);
    }
    s.brush()
}

pub(super) fn qt_input_after_prolog(text: &str) -> Option<(&str, Declared)> {
    let mut s = Scan::new(text);
    s.prolog().then_some((s.rest, s.declared))
}

#[derive(Default)]
pub(super) struct Declared {
    names: BTreeMap<String, Entity>,
    may_declare_any_name: bool,
    pub(super) has_unchecked_dtd_markup: bool,
    internal_parameters: u8,
    parameter_bytes: usize,
}

enum Entity {
    General,
    ExternalParameter,
    Parameter {
        text: Rc<str>,
        general: GeneralReplacement,
        scanned: Option<ParameterScan>,
    },
    UnsupportedParameter,
}

struct ParameterScan {
    declarations: u8,
    depth: u8,
    end: SubsetEnd,
}

#[derive(Clone)]
enum SubsetEnd {
    Closed,
    Complete,
    InComment,
    InInstruction,
    InDeclaration {
        kind: Declaration,
        start: Rc<str>,
        quote: Option<char>,
    },
    Failed,
}

#[derive(Clone, Copy)]
enum Declaration {
    Entity,
    AttributeList,
    Element,
}

enum InstructionError {
    Invalid,
    Unclosed,
}

impl Declared {
    fn is_general(&self, name: &str) -> bool {
        matches!(self.names.get(name), Some(Entity::General))
    }

    /// Qt reads a literal `%name;` now, even when its replacement starts
    /// another reference that ends in the enclosing value. A percent from
    /// `&#37;` takes effect only when the declared entity is used, and so
    /// does an ampersand from `&#38;`.
    fn entity_value<'a>(&mut self, value: &'a str, parameter: bool) -> Option<Cow<'a, str>> {
        if !value.contains('%') {
            return first_bad_reference(value)
                .is_none()
                .then_some(Cow::Borrowed(value));
        }
        let mut pending = vec![value];
        let mut result = String::new();
        let mut reference = Reference::Complete;
        while let Some(input) = pending.pop() {
            let Some(part) = input.split_inclusive('%').next() else {
                continue;
            };
            reference = reference.read(part)?;
            let prefix = part.strip_suffix('%');
            if parameter {
                append_literal(
                    &mut result,
                    prefix.unwrap_or(part),
                    !pending.is_empty(),
                    &mut self.parameter_bytes,
                )?;
            }
            if prefix.is_none() {
                continue;
            }
            let name = parameter_name(&input[part.len()..], &mut pending)?;
            let Some(Entity::Parameter { text, general, .. }) = self.names.get(name.as_ref())
            else {
                continue;
            };
            if !parameter {
                match general {
                    GeneralReplacement::Expand => {}
                    GeneralReplacement::Invalid => return None,
                    GeneralReplacement::EndsWith(end) => {
                        reference = *end;
                        continue;
                    }
                }
            }
            if text.is_empty() {
                continue;
            }
            if pending.len() > usize::from(self.internal_parameters)
                || text.len() > MAX_PRESET_XML_BYTES - self.parameter_bytes
            {
                return None;
            }
            self.parameter_bytes += text.len();
            pending.push(text);
        }
        (reference == Reference::Complete).then_some(Cow::Owned(result))
    }
}

enum GeneralReplacement {
    Expand,
    Invalid,
    EndsWith(Reference),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reference {
    Complete,
    Ampersand,
    Name,
    Hash,
    Hex,
    Number { value: u32, radix: u32 },
}

impl Reference {
    fn read(mut self, mut text: &str) -> Option<Self> {
        use Reference::*;
        while !text.is_empty() {
            if self == Complete {
                let Some(i) = first_bad_reference(text) else {
                    return Some(Complete);
                };
                text = &text[i + 1..];
                self = Ampersand;
                continue;
            }
            let c = text.chars().next()?;
            text = &text[c.len_utf8()..];
            self = match (self, c) {
                (Name | Number { .. }, ';') => Complete,
                (Ampersand, '#') => Hash,
                (Ampersand | Name, _) if name_char(c, self == Ampersand) => Name,
                (Hash, 'x') => Hex,
                (Hash | Hex, _) => {
                    let radix = if self == Hex { 16 } else { 10 };
                    Number {
                        value: c.to_digit(radix)?,
                        radix,
                    }
                }
                (Number { value, radix }, _) => Number {
                    value: value.checked_mul(radix)?.checked_add(c.to_digit(radix)?)?,
                    radix,
                },
                _ => return None,
            };
        }
        Some(self)
    }
}

fn parameter_name<'a>(mut text: &'a str, pending: &mut Vec<&'a str>) -> Option<Cow<'a, str>> {
    let mut name = Cow::Borrowed("");
    loop {
        let end = text.split_once(';');
        let part = end.map_or(text, |(part, _)| part);
        if part.len() > MAX_PRESET_XML_BYTES - name.len() {
            return None;
        }
        if name.is_empty() {
            name = Cow::Borrowed(part);
        } else {
            name.to_mut().push_str(part);
        }
        if let Some((_, rest)) = end {
            pending.push(rest);
            return is_name(&name).then_some(name);
        }
        text = pending.pop()?;
    }
}

/// Qt escapes quotes contributed by a parameter so they cannot delimit a value.
fn append_literal(result: &mut String, text: &str, inserted: bool, used: &mut usize) -> Option<()> {
    if text.len() > MAX_PRESET_XML_BYTES - result.len() {
        return None;
    }
    let mut start = 0;
    if inserted {
        let mut room = MAX_PRESET_XML_BYTES - result.len() - text.len();
        for (i, quote) in text.match_indices(['"', '\'']) {
            let escaped = if quote == "'" { "&apos;" } else { "&quot;" };
            let extra = escaped.len() - quote.len();
            room = room.checked_sub(extra)?;
            if extra > MAX_PRESET_XML_BYTES - *used {
                return None;
            }
            *used += extra;
            result.push_str(&text[start..i]);
            result.push_str(escaped);
            start = i + quote.len();
        }
    }
    result.push_str(&text[start..]);
    Some(())
}

/// The text QDom reads for `&name;`: a predefined entity's, or empty text
/// for an entity the internal subset cannot declare. `None` for a name QDom
/// fails on and for an entity the internal subset may declare.
pub(super) fn qt_entity(name: &str, declared: &Declared) -> Option<&'static str> {
    if !is_name(name) {
        return None;
    }
    match resolve_predefined_entity(name) {
        Some(text) => Some(text),
        None if declared.may_declare_any_name || declared.is_general(name) => None,
        None => Some(""),
    }
}

pub(super) fn qt_reads_after_root(text: &str) -> bool {
    let mut s = Scan::new(text);
    loop {
        s.space();
        let read = if s.rest.is_empty() {
            return true;
        } else if s.eat("<!--") {
            s.comment()
        } else if s.eat("<?") {
            s.instruction(false).is_ok()
        } else {
            false
        };
        if !read {
            return false;
        }
    }
}

struct Scan<'a> {
    rest: &'a str,
    declared: Declared,
}

impl<'a> Scan<'a> {
    fn new(text: &'a str) -> Self {
        Scan {
            rest: qt_input(text),
            declared: Declared::default(),
        }
    }

    fn prolog(&mut self) -> bool {
        let len = self.rest.len();
        loop {
            self.space();
            let at_start = self.rest.len() == len;
            let read = if self.eat("<!--") {
                self.comment()
            } else if self.eat("<?") {
                self.instruction(at_start).is_ok()
            } else if self.eat("<!DOCTYPE") {
                self.doctype()
            } else {
                return self
                    .rest
                    .strip_prefix('<')
                    .is_some_and(|tag| name_len(tag) > 0);
            };
            if !read {
                return false;
            }
        }
    }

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

    fn optional(&mut self, read: impl FnOnce(&mut Self) -> bool) {
        let rest = self.rest;
        if !read(self) {
            self.rest = rest;
        }
    }

    fn attribute_value(&mut self) -> Option<&'a str> {
        self.quoted_value()
            .filter(|value| !value.contains('<') && first_bad_reference(value).is_none())
    }

    fn quoted_value(&mut self) -> Option<&'a str> {
        self.space();
        if !self.eat("=") {
            return None;
        }
        self.space();
        self.quoted()
    }

    /// `text` with its references read, or `None` when QDom fails on `stop`
    /// or on an `&` that starts no reference. QDom reads the references
    /// before that point, so a declared entity there fails.
    fn read(&self, text: &str, stop: &str) -> Result<Option<String>, KritaError> {
        let end = text.find(stop).unwrap_or(text.len());
        let end = first_bad_reference(&text[..end]).unwrap_or(end);
        let read = self.expanded(&text[..end])?;
        Ok((end == text.len()).then_some(read))
    }

    /// A checked value with its references read as QDom reads them. An
    /// unknown entity is empty text.
    fn expanded(&self, value: &str) -> Result<String, KritaError> {
        let mut parts = value.split('&');
        let mut units: Vec<u16> = parts.next().unwrap_or_default().encode_utf16().collect();
        for part in parts {
            let (reference, rest) = part.split_once(';').unwrap_or_default();
            match char_reference(reference) {
                Some(code) => units.extend(qt_utf16(code)),
                None => match resolve_predefined_entity(reference) {
                    Some(text) => units.extend(text.encode_utf16()),
                    None if self.declared.is_general(reference) => {
                        return Err(malformed(format!(
                            "{WHAT} uses &{reference};, which its document type declares"
                        )))
                    }
                    None => {}
                },
            }
            units.extend(rest.encode_utf16());
        }
        Ok(String::from_utf16_lossy(&units))
    }

    fn comment(&mut self) -> bool {
        self.until("--").is_some() && self.eat(">")
    }

    fn instruction(&mut self, at_start: bool) -> Result<(), InstructionError> {
        let target = self.name().ok_or(InstructionError::Invalid)?;
        if at_start && target == "xml" && self.declaration() {
            return Ok(());
        }
        if target.eq_ignore_ascii_case("xml")
            || !(self.rest.is_empty() || self.rest.starts_with('?') || self.space())
        {
            return Err(InstructionError::Invalid);
        }
        self.until("?>").ok_or(InstructionError::Unclosed)?;
        Ok(())
    }

    fn declaration(&mut self) -> bool {
        if self.pseudo_attribute("version").is_none() {
            return false;
        }
        self.optional(|s| s.pseudo_attribute("encoding").is_some());
        self.optional(|s| {
            s.pseudo_attribute("standalone")
                .is_some_and(|value| matches!(s.expanded(value).as_deref(), Ok("yes" | "no")))
        });
        self.space();
        self.eat("?>")
    }

    fn pseudo_attribute(&mut self, key: &str) -> Option<&'a str> {
        (self.space() && self.eat(key))
            .then(|| self.attribute_value())
            .flatten()
    }

    fn doctype(&mut self) -> bool {
        if !self.space() || self.name().is_none() {
            return false;
        }
        if self.space() && !self.rest.starts_with(['[', '>']) {
            if !self.external_id() {
                return false;
            }
            self.space();
        }
        if self.eat("[") {
            if !matches!(self.subset(0), SubsetEnd::Closed) {
                return false;
            }
            self.space();
        }
        self.eat(">")
    }

    fn external_id(&mut self) -> bool {
        if self.eat("PUBLIC") {
            if !self.space()
                || !self
                    .quoted()
                    .is_some_and(|public| !public.contains(['"', '\'']))
            {
                return false;
            }
        } else if !self.eat("SYSTEM") {
            return false;
        }
        self.space() && self.quoted().is_some()
    }

    /// Qt 5.15.7 checks its DTD limit when markup starts. It accepts a
    /// third internal parameter declaration, then rejects even a comment.
    /// A `]` from a replacement fails here even where Qt closes the type (#308).
    fn subset(&mut self, parameter_depth: u8) -> SubsetEnd {
        loop {
            self.space();
            if self.rest.is_empty() {
                return SubsetEnd::Complete;
            }
            if self.declared.internal_parameters > QT_DTD_LIMIT && self.rest.starts_with('<') {
                return SubsetEnd::Failed;
            }
            if self.eat("]") {
                return match parameter_depth {
                    0 => SubsetEnd::Closed,
                    _ => SubsetEnd::Failed,
                };
            }
            if parameter_depth != 0 {
                let comment_or_reference =
                    self.rest.starts_with("<!--") || self.rest.starts_with('%');
                self.declared.may_declare_any_name |= !comment_or_reference;
            }
            let end = if self.eat("<!--") {
                SubsetEnd::InComment
            } else if self.eat("<?") {
                match self.instruction(false) {
                    Ok(()) => SubsetEnd::Complete,
                    Err(InstructionError::Invalid) => SubsetEnd::Failed,
                    Err(InstructionError::Unclosed) => return SubsetEnd::InInstruction,
                }
            } else if self.eat("%") {
                match self.name().filter(|_| self.eat(";")) {
                    Some(name) => self.include_parameter(name, parameter_depth),
                    None => SubsetEnd::Failed,
                }
            } else {
                let kind = if self.eat("<!ENTITY") {
                    Declaration::Entity
                } else if self.eat("<!ATTLIST") {
                    Declaration::AttributeList
                } else if self.eat("<!ELEMENT") {
                    Declaration::Element
                } else if self.eat("<!NOTATION") && self.markup_declaration(false) {
                    continue;
                } else {
                    return SubsetEnd::Failed;
                };
                let mut quote = None;
                if parameter_depth != 0 && self.declaration_end(&mut quote).is_none() {
                    return SubsetEnd::InDeclaration {
                        kind,
                        start: self.rest.into(),
                        quote,
                    };
                }
                if !self.declaration_body(kind) {
                    return SubsetEnd::Failed;
                }
                continue;
            };
            match end {
                SubsetEnd::Complete => {}
                SubsetEnd::InComment if self.until("--").is_some() => {
                    if !self.eat(">") {
                        return SubsetEnd::Failed;
                    }
                }
                SubsetEnd::InInstruction if self.until("?>").is_some() => {}
                SubsetEnd::InDeclaration { kind, start, quote } => {
                    match self.continue_declaration(kind, &start, quote) {
                        SubsetEnd::Complete => {}
                        end => return end,
                    }
                }
                _ => return end,
            }
        }
    }

    fn declaration_end(&self, quote: &mut Option<char>) -> Option<usize> {
        for (i, c) in self.rest.char_indices() {
            match *quote {
                Some(q) if c == q => *quote = None,
                None if matches!(c, '"' | '\'') => *quote = Some(c),
                None if c == '>' => return Some(i + 1),
                _ => {}
            }
        }
        None
    }

    /// Qt inserts a space after a parameter replacement in the subset,
    /// even inside a quoted value.
    fn continue_declaration(
        &mut self,
        kind: Declaration,
        start: &str,
        mut quote: Option<char>,
    ) -> SubsetEnd {
        let end = self.declaration_end(&mut quote);
        let (tail, rest) = self.rest.split_at(end.unwrap_or(self.rest.len()));
        let bytes = start.len() + 1 + tail.len();
        if bytes > MAX_PRESET_XML_BYTES - self.declared.parameter_bytes {
            return SubsetEnd::Failed;
        }
        self.declared.parameter_bytes += bytes;
        let text = [start, " ", tail].concat();
        self.rest = rest;
        if end.is_none() {
            return SubsetEnd::InDeclaration {
                kind,
                start: text.into(),
                quote,
            };
        }
        let mut s = Scan {
            rest: &text,
            declared: mem::take(&mut self.declared),
        };
        let read = s.declaration_body(kind);
        self.declared = s.declared;
        if read {
            SubsetEnd::Complete
        } else {
            SubsetEnd::Failed
        }
    }

    fn declaration_body(&mut self, kind: Declaration) -> bool {
        if !matches!(kind, Declaration::Entity) {
            self.declared.has_unchecked_dtd_markup = true;
        }
        match kind {
            Declaration::Entity => self.entity_declaration(),
            Declaration::AttributeList => self.attribute_list(),
            Declaration::Element => self.element(),
        }
    }

    /// An element type takes ANY, EMPTY or a content model in parentheses,
    /// which this scan skips.
    fn element(&mut self) -> bool {
        if !(self.space() && self.name().is_some() && self.space()) {
            return false;
        }
        match self.name() {
            Some("ANY" | "EMPTY") => {
                self.space();
                self.eat(">")
            }
            Some(_) => false,
            None => self.rest.starts_with('(') && self.markup_declaration(false),
        }
    }

    /// Each attribute of an element has a name, a type and a default. This
    /// scan skips an enumerated type with the rest of the declaration.
    fn attribute_list(&mut self) -> bool {
        if !(self.space() && self.name().is_some()) {
            return false;
        }
        loop {
            let spaced = self.space();
            if self.eat(">") {
                return true;
            }
            if !(spaced && self.name().is_some() && self.space()) {
                return false;
            }
            let attribute_type = self.name();
            let spaced = self.space();
            if self.rest.starts_with('(') && matches!(attribute_type, None | Some("NOTATION")) {
                return self.markup_declaration(true);
            }
            if attribute_type.is_none() || !spaced {
                return false;
            }
            if self.eat("#REQUIRED") || self.eat("#IMPLIED") {
                continue;
            }
            if self.eat("#FIXED") && !self.space() {
                return false;
            }
            if !self
                .quoted()
                .is_some_and(|value| !value.contains('<') && first_bad_reference(value).is_none())
            {
                return false;
            }
        }
    }

    fn entity_declaration(&mut self) -> bool {
        if !self.space() {
            return false;
        }
        let parameter = self.eat("%");
        if parameter && !self.space() {
            return false;
        }
        let Some(name) = self.name() else {
            return false;
        };
        if !self.space() {
            return false;
        }
        let value = if self.rest.starts_with(['"', '\'']) {
            let Some(value) = self
                .quoted()
                .and_then(|v| self.declared.entity_value(v, parameter))
            else {
                return false;
            };
            Some(value)
        } else if self.external_id() {
            None
        } else {
            return false;
        };
        let spaced = self.space();
        if value.is_none() && !parameter && spaced && self.eat("NDATA") {
            if !(self.space() && self.name().is_some()) {
                return false;
            }
            self.space();
        }
        if !self.eat(">") {
            return false;
        }

        // Qt keeps the first declaration across general and parameter entities.
        let entry = self.declared.names.entry(name.into());
        let entity = entry.or_insert_with(|| match (parameter, value.as_deref()) {
            (false, _) => Entity::General,
            (true, None) => Entity::ExternalParameter,
            (true, Some(v)) => {
                self.declared.internal_parameters += 1;
                let text = replacement_text(v);
                Entity::Parameter {
                    general: if text.contains('%') {
                        GeneralReplacement::Expand
                    } else {
                        Reference::Complete
                            .read(&text)
                            .map_or(GeneralReplacement::Invalid, GeneralReplacement::EndsWith)
                    },
                    text,
                    scanned: None,
                }
            }
        });
        if parameter && value.is_some() && matches!(entity, Entity::ExternalParameter) {
            *entity = Entity::UnsupportedParameter;
        }
        true
    }

    /// Qt can open a comment, instruction or entity declaration in a
    /// replacement and close it after the reference.
    fn include_parameter(&mut self, name: &str, parameter_depth: u8) -> SubsetEnd {
        let declarations = self.declared.internal_parameters;
        let Some(entity) = self.declared.names.get(name) else {
            return SubsetEnd::Complete;
        };
        if matches!(entity, Entity::General | Entity::ExternalParameter) {
            return SubsetEnd::Complete;
        }
        let Entity::Parameter { text, scanned, .. } = entity else {
            self.declared.may_declare_any_name = true;
            return SubsetEnd::Complete;
        };
        if parameter_depth >= declarations {
            return SubsetEnd::Failed;
        }
        if let Some(previous) = scanned {
            if previous.declarations == declarations && previous.depth == parameter_depth {
                return previous.end.clone();
            }
        }
        if text.len() > MAX_PRESET_XML_BYTES - self.declared.parameter_bytes {
            return SubsetEnd::Failed;
        }
        self.declared.parameter_bytes += text.len();
        let text = Rc::clone(text);
        let mut s = Scan {
            rest: &text,
            declared: mem::take(&mut self.declared),
        };
        let end = s.subset(parameter_depth + 1);
        self.declared = s.declared;
        if let Some(Entity::Parameter { scanned, .. }) = self.declared.names.get_mut(name) {
            *scanned = Some(ParameterScan {
                declarations,
                depth: parameter_depth,
                end: end.clone(),
            });
        }
        end
    }

    /// The quoted values of an attribute list are attribute values. Those of
    /// the other declarations may hold `<`. QDom fails a `%` outside them.
    fn markup_declaration(&mut self, attribute_list: bool) -> bool {
        self.declared.has_unchecked_dtd_markup = true;
        loop {
            let Some(i) = self.rest.find(['>', '<', '"', '\'', '%']) else {
                return false;
            };
            self.rest = &self.rest[i..];
            if self.eat(">") {
                return true;
            }
            let quoted = self.quoted();
            if !quoted.is_some_and(|value| {
                !attribute_list || !value.contains('<') && first_bad_reference(value).is_none()
            }) {
                return false;
            }
        }
    }

    fn start_tag_completes(&mut self) -> bool {
        let tag = self.rest;
        let completes = loop {
            self.space();
            if self.rest.starts_with(['>', '/']) {
                break true;
            }
            if self.name().is_none() || self.attribute_value().is_none() {
                break false;
            }
        };
        self.rest = tag;
        completes
    }

    /// The attributes of a start tag up to its `>` or `/`, where QDom has made
    /// the element, or `None` when QDom fails first. QDom needs no whitespace
    /// between attributes and keeps the last of a repeated one.
    fn start_tag(&mut self) -> Result<Option<BTreeMap<String, String>>, KritaError> {
        let mut attributes = BTreeMap::new();
        loop {
            self.space();
            if self.rest.starts_with(['>', '/']) {
                return Ok(Some(attributes));
            }
            let Some(name) = self.name() else {
                return Ok(None);
            };
            let Some(value) = self.quoted_value() else {
                return Ok(None);
            };
            let Some(value) = self.read(value, "<")? else {
                return Ok(None);
            };
            attributes.insert(name.to_string(), value);
        }
    }

    fn brush(&mut self) -> Result<Option<BrushDefinition>, KritaError> {
        let root = self.rest;
        if self.name() != Some("Brush") {
            return Ok(None);
        }
        if !self.start_tag_completes() {
            return Ok(None);
        }
        let Some(attributes) = self.start_tag()? else {
            return Ok(None);
        };
        let len = root.len() + 1;
        if len > MAX_PRESET_XML_BYTES {
            return Err(too_large(WHAT, len, MAX_PRESET_XML_BYTES));
        }
        let generator = self.content(root)?;
        definition(attributes, generator).map(Some)
    }

    fn content(&mut self, root: &'a str) -> Result<Option<BTreeMap<String, String>>, KritaError> {
        let mut generator = None;
        if !self.eat(">") {
            return Ok(None);
        }
        let mut open_name_starts: Vec<u32> = Vec::new();
        loop {
            let text = self.rest.split('<').next().unwrap_or_default();
            if self.read(text, "]]>")?.is_none() {
                break;
            }
            self.rest = &self.rest[text.len()..];
            let read = if self.rest.is_empty() {
                false
            } else if self.eat("<!--") {
                self.comment()
            } else if self.eat("<![CDATA[") {
                self.until("]]>").is_some()
            } else if self.eat("<?") {
                self.instruction(false).is_ok()
            } else if self.eat("</") {
                let parent = open_name_starts.last().map_or("Brush", |&at| {
                    let name = &root[at as usize..];
                    &name[..name_len(name)]
                });
                let closed = self.name() == Some(parent) && {
                    self.space();
                    self.eat(">")
                };
                if closed && open_name_starts.pop().is_none() {
                    break;
                }
                closed
            } else {
                self.eat("<");
                let at = u32::try_from(root.len() - self.rest.len())
                    .map_err(|_| too_large(WHAT, root.len(), MAX_PRESET_XML_BYTES))?;
                let Some(name) = self.name() else {
                    break;
                };
                let Some(attributes) = self.start_tag()? else {
                    break;
                };
                if open_name_starts.is_empty() && name == "MaskGenerator" && generator.is_none() {
                    generator = Some(attributes);
                }
                let opened = self.eat(">");
                if opened {
                    open_name_starts.push(at);
                }
                opened || self.eat("/>")
            };
            if !read {
                break;
            }
        }
        Ok(generator)
    }
}

/// The length of the XML name at the start of `text`, by the classes of
/// Qt 5's XML reader. Qt reads UTF-16 code units, so a character past U+FFFF
/// is no name character.
fn name_len(text: &str) -> usize {
    text.char_indices()
        .find(|&(i, c)| !name_char(c, i == 0))
        .map_or(text.len(), |(i, _)| i)
}

fn name_char(c: char, first: bool) -> bool {
    use GeneralCategory::*;
    match c {
        'a'..='z' | 'A'..='Z' | '_' | ':' => true,
        '0'..='9' | '-' | '.' => !first,
        '\0'..='\x7f' | '\u{10000}'.. => false,
        _ => match get_general_category(c) {
            UppercaseLetter | LowercaseLetter | TitlecaseLetter | ModifierLetter | OtherLetter
            | LetterNumber => true,
            DecimalNumber | OtherNumber | NonspacingMark | SpacingMark | EnclosingMark => !first,
            _ => false,
        },
    }
}

pub(super) fn is_name(text: &str) -> bool {
    !text.is_empty() && name_len(text) == text.len()
}

pub(super) fn first_bad_reference(text: &str) -> Option<usize> {
    text.match_indices('&').map(|(i, _)| i).find(|&i| {
        !text[i + 1..].split_once(';').is_some_and(|(reference, _)| {
            match reference.starts_with('#') {
                true => char_reference(reference).is_some(),
                false => is_name(reference),
            }
        })
    })
}

fn replacement_text(value: &str) -> Rc<str> {
    if !value.contains('&') {
        return value.into();
    }
    let mut parts = value.split('&');
    let mut text = parts.next().unwrap_or_default().to_string();
    for part in parts {
        match part
            .split_once(';')
            .and_then(|(reference, rest)| Some((char_reference(reference)?, rest)))
        {
            Some((code, rest)) => {
                text.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
                text.push_str(rest);
            }
            None => {
                text.push('&');
                text.push_str(part);
            }
        }
    }
    text.into()
}

/// QDom reads a `#` reference only from ASCII digits that fit 32 bits.
/// `from_str_radix` alone also takes a leading `+`.
pub(super) fn char_reference(reference: &str) -> Option<u32> {
    let (digits, radix) = match reference.strip_prefix("#x") {
        Some(hex) => (hex, 16),
        None => (reference.strip_prefix('#')?, 10),
    };
    match digits.chars().all(|c| c.is_digit(radix)) {
        true => u32::from_str_radix(digits, radix).ok(),
        false => None,
    }
}

/// Qt computes two UTF-16 units for references above U+FFFF, even when
/// the value exceeds U+10FFFF and the first unit wraps.
pub(super) fn qt_utf16(code: u32) -> impl Iterator<Item = u16> {
    let (high, low) = match code {
        0x10000.. => (
            Some(((code >> 10) + 0xd7c0) as u16),
            ((code & 0x3ff) + 0xdc00) as u16,
        ),
        _ => (None, code as u16),
    };
    high.into_iter().chain([low])
}

/// Parses a `brush_definition` value, such as a preset's own or the
/// `MaskingBrush/Preset/brush_definition` param of its masked brush, as
/// Krita 5 reads it with Qt 5's QDom. After the root opens as `<Brush>`, an
/// XML error ends the reading and keeps what came before it: the `<Brush>`
/// attributes and a `<MaskGenerator>` whose start tag completed. A repeated
/// attribute keeps its last value and an unknown entity reads as empty text.
/// A text in which Krita finds no brush is [`KritaError::Malformed`], and so
/// is one whose start tags or character data refer to an entity its document
/// type declares before QDom's first error. The reader checks only part
/// of the DTD grammar (#308). It rejects the internal subset if copying
/// and scanning parameter replacements would exceed [`MAX_PRESET_XML_BYTES`]
/// in total. A `text` over [`MAX_PRESET_XML_BYTES`] is [`KritaError::TooLarge`].
pub fn parse_brush_definition(text: &str) -> Result<BrushDefinition, KritaError> {
    if text.len() > MAX_PRESET_XML_BYTES {
        return Err(too_large(WHAT, text.len(), MAX_PRESET_XML_BYTES));
    }
    read_brush(text)?.ok_or_else(|| malformed("brush_definition has no <Brush> Krita reads"))
}

fn definition(
    mut attributes: BTreeMap<String, String>,
    generator: Option<BTreeMap<String, String>>,
) -> Result<BrushDefinition, KritaError> {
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
            "<Brush type=\"auto_brush\" spacing=\"wide\"/>",
            "<Brush type=\"auto_brush\" spacing=\"nan\"/>",
            "<Brush type=\"auto_brush\"><MaskGenerator spikes=\"-1\"/></Brush>",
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
