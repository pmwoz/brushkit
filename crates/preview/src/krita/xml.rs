//! Helpers over quick-xml's event stream. The readers walk events instead of
//! building a tree, so a document costs what its values cost and nesting
//! depth costs no stack. quick-xml expands no DTD: a document type is skipped,
//! and a reference to an entity it would declare fails.

use super::brush::{char_reference, qt_utf16};
use super::{malformed, KritaError};
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::attributes::Attributes;
use quick_xml::events::{BytesRef, Event};
use std::collections::BTreeMap;

pub(super) fn error(what: &str, e: impl std::fmt::Display) -> KritaError {
    malformed(format!("{what}: {e}"))
}

/// The text Qt 5's XML reader reads: it takes U+FFFE and U+FFFF as the end of
/// its input.
pub(super) fn qt_input(text: &str) -> &str {
    text.split(['\u{fffe}', '\u{ffff}'])
        .next()
        .unwrap_or_default()
}

/// The qualified name of an element or attribute.
pub(super) fn name(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub(super) fn attributes(
    attributes: &mut Attributes,
    what: &str,
    entity: impl Fn(&str) -> Option<&'static str>,
) -> Result<BTreeMap<String, String>, KritaError> {
    let mut values = BTreeMap::new();
    for attribute in attributes {
        let attribute = attribute.map_err(|e| error(what, e))?;
        let value = std::str::from_utf8(&attribute.value).map_err(|e| error(what, e))?;
        values.insert(
            name(attribute.key.as_ref()),
            attribute_value(value, what, &entity)?,
        );
    }
    Ok(values)
}

/// An attribute value as QDom reads it. QDom joins the UTF-16 units of its
/// references, so two surrogate references can form one character. A lone
/// surrogate reads as U+FFFD.
pub(super) fn attribute_value(
    value: &str,
    what: &str,
    entity: impl Fn(&str) -> Option<&'static str>,
) -> Result<String, KritaError> {
    if !value.contains('&') {
        return Ok(value.to_owned());
    }
    let mut parts = value.split('&');
    let mut units: Vec<u16> = parts.next().unwrap_or_default().encode_utf16().collect();
    for part in parts {
        let (name, rest) = part
            .split_once(';')
            .ok_or_else(|| malformed(format!("{what}: unterminated reference")))?;
        let unknown = || malformed(format!("{what}: unknown reference &{name};"));
        if name.starts_with('#') {
            units.extend(qt_utf16(char_reference(name).ok_or_else(unknown)?));
        } else {
            units.extend(entity(name).ok_or_else(unknown)?.encode_utf16());
        }
        units.extend(rest.encode_utf16());
    }
    Ok(String::from_utf16_lossy(&units))
}

pub(super) fn reference(reference: &BytesRef, what: &str) -> Result<u32, KritaError> {
    let name = reference.decode().map_err(|e| error(what, e))?;
    match name.starts_with('#') {
        true => char_reference(&name),
        false => resolve_predefined_entity(&name)
            .and_then(|text| text.chars().next())
            .map(u32::from),
    }
    .ok_or_else(|| malformed(format!("{what}: unknown reference &{name};")))
}

/// The text of an element as Qt's `QDomElement::text` returns it: its text
/// and CDATA nodes and those of its descendants, in order. Qt drops a text
/// node of only whitespace when it parses, so this does too. Qt's whitespace
/// is `QChar::isSpace`, the same set as `char::is_whitespace`, so U+00A0 and
/// the other Unicode spaces count.
///
/// QDom joins UTF-16 nodes, so surrogate references separated by a comment
/// can still form one character.
#[derive(Default)]
pub(super) struct Text {
    units: Vec<u16>,
    node_start: usize,
}

impl Text {
    pub(super) fn push(&mut self, event: &Event, what: &str) -> Result<(), KritaError> {
        match event {
            Event::Text(text) => self
                .units
                .extend(text.decode().map_err(|e| error(what, e))?.encode_utf16()),
            Event::GeneralRef(r) => self.units.extend(qt_utf16(reference(r, what)?)),
            Event::CData(data) => {
                self.end_node();
                self.units
                    .extend(data.decode().map_err(|e| error(what, e))?.encode_utf16());
                self.node_start = self.units.len();
            }
            _ => self.end_node(),
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> String {
        self.end_node();
        String::from_utf16_lossy(&self.units)
    }

    pub(super) fn end_node(&mut self) {
        let node = &self.units[self.node_start..];
        if char::decode_utf16(node.iter().copied()).all(|c| c.is_ok_and(char::is_whitespace)) {
            self.units.truncate(self.node_start);
        }
        self.node_start = self.units.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quick_xml::Reader;

    fn text(xml: &str) -> Result<String, KritaError> {
        let mut reader = Reader::from_str(xml);
        let mut text = Text::default();
        let mut depth = 0;
        loop {
            let event = reader.read_event().map_err(|e| error("t", e))?;
            match &event {
                Event::Eof => return Ok(text.finish()),
                Event::Start(_) => depth += 1,
                Event::End(_) => depth -= 1,
                _ => {}
            }
            if depth > 0 {
                text.push(&event, "t")?;
            }
        }
    }

    #[test]
    fn text_joins_nodes_and_drops_whitespace_only_ones() {
        assert_eq!(
            text("<p>\n <![CDATA[a<b]]>\n <i> x &amp; y </i>&#x7a;</p>").unwrap(),
            "a<b x & y z"
        );
    }

    #[test]
    fn unknown_entities_fail_and_a_doctype_declares_none() {
        let xml = "<!DOCTYPE p [<!ENTITY e \"boom\">]><p>&e;</p>";
        assert!(matches!(text(xml), Err(KritaError::Malformed(_))));
    }
}
