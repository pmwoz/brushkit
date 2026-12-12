//! Helpers over quick-xml's event stream. The readers walk events instead of
//! building a tree, so a document costs what its values cost and nesting
//! depth costs no stack. quick-xml expands no DTD: a document type is skipped,
//! and a reference to an entity it would declare fails.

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

/// An element's attributes by qualified name, their values unescaped.
pub(super) fn attributes(
    attributes: &mut Attributes,
    what: &str,
    entity: impl Fn(&str) -> Option<&'static str>,
) -> Result<BTreeMap<String, String>, KritaError> {
    let mut values = BTreeMap::new();
    for attribute in attributes {
        let attribute = attribute.map_err(|e| error(what, e))?;
        let value = attribute
            .unescape_value_with(&entity)
            .map_err(|e| error(what, e))?;
        values.insert(name(attribute.key.as_ref()), value.into_owned());
    }
    Ok(values)
}

/// The text a reference stands for: a character reference or one of the five
/// predefined entities.
pub(super) fn reference(reference: &BytesRef, what: &str) -> Result<String, KritaError> {
    if let Some(c) = reference.resolve_char_ref().map_err(|e| error(what, e))? {
        return Ok(c.into());
    }
    let entity = reference.decode().map_err(|e| error(what, e))?;
    resolve_predefined_entity(&entity)
        .map(str::to_string)
        .ok_or_else(|| malformed(format!("{what}: unknown entity &{entity};")))
}

/// The text of an element as Qt's `QDomElement::text` returns it: its text
/// and CDATA nodes and those of its descendants, in order. Qt drops a text
/// node of only whitespace when it parses, so this does too. Qt's whitespace
/// is `QChar::isSpace`, the same set as `char::is_whitespace`, so U+00A0 and
/// the other Unicode spaces count.
#[derive(Default)]
pub(super) struct Text {
    out: String,
    node: String,
}

impl Text {
    /// Takes the next event inside the element.
    pub(super) fn push(&mut self, event: &Event, what: &str) -> Result<(), KritaError> {
        match event {
            Event::Text(text) => self
                .node
                .push_str(&text.decode().map_err(|e| error(what, e))?),
            Event::GeneralRef(r) => self.node.push_str(&reference(r, what)?),
            Event::CData(data) => {
                self.flush();
                self.out
                    .push_str(&data.decode().map_err(|e| error(what, e))?);
            }
            _ => self.flush(),
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> String {
        self.flush();
        self.out
    }

    fn flush(&mut self) {
        if !self.node.chars().all(char::is_whitespace) {
            self.out.push_str(&self.node);
        }
        self.node.clear();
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
