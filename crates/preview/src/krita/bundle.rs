//! Krita resource bundles, `.bundle`: a zip with a manifest of its resources.

use super::brush::{
    first_bad_reference, is_name, qt_entity, qt_input_after_prolog, qt_reads_after_root, Declared,
};
use super::kpp::{self, KppPreset, Resource};
use super::mypaint::{self, MyPaintPreset};
use super::xml::{self, Text};
use super::{malformed, too_large, KritaError};
use crate::procreate::{Zip, ZipReadError, MAX_ENTRY_BYTES};
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Prefix, PrefixDeclaration};
use quick_xml::Reader;
use std::char::REPLACEMENT_CHARACTER;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

/// The most bytes of a bundle's `META-INF/manifest.xml`. The largest of 9 real
/// manifests is 71,798 bytes, for 465 entries.
pub const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;
/// The most bytes of a bundle's `meta.xml`. The largest of 9 real ones is
/// 1,043 bytes.
pub const MAX_META_BYTES: usize = 1024 * 1024;

const MANIFEST: &str = "META-INF/manifest.xml";
const META: &str = "meta.xml";
const MANIFEST_NS: &[u8] = b"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const QT_READ_BYTES: usize = 1024;
const BOM: &[u8] = b"\xef\xbb\xbf";

/// A preset read from a bundle. A reader returns one at a time, so the size
/// of the `Kpp` variant costs nothing worth a box.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Preset {
    Kpp(KppPreset),
    MyPaint(MyPaintPreset),
}

/// A Krita bundle, opened without reading its members. Presets and resources
/// are read one at a time, when asked for.
///
/// The bundle borrows the file's bytes, so keep them alive while you use it.
#[derive(Debug)]
pub struct Bundle<'a> {
    zip: Zip<'a>,
    resources: Vec<BundleResource>,
    meta: BundleMeta,
}

/// A resource the manifest lists and the zip holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleResource {
    /// The manifest's `media-type`, such as `paintoppresets`, `brushes` or
    /// `patterns`.
    pub resource_type: String,
    /// The member's path in the zip, such as `brushes/tip.png`.
    pub path: String,
    /// The manifest's `md5sum`, hex. Neither Krita nor this reader checks it
    /// against the member.
    pub md5: String,
    pub tags: Vec<String>,
}

/// The bundle's `meta.xml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BundleMeta {
    /// The text of each element under the root by its tag name, such as
    /// `dc:title` or `meta:generator`. When a name repeats, the first wins, as
    /// in Krita.
    pub elements: BTreeMap<String, String>,
    /// The `meta:name` and `meta:value` of each `meta:meta-userdefined`, in
    /// file order. Krita reads a name of `tag` as a bundle tag.
    pub user_defined: Vec<(String, String)>,
}

/// Where a preset's file tip is, as [`Bundle::resolve_tip`] finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TipSource<'p> {
    /// A resource the preset embeds.
    Embedded(&'p Resource),
    /// A resource of the bundle, read.
    Bundled { path: String, bytes: Vec<u8> },
    /// Neither the preset nor the bundle carries the tip. A preset links such
    /// a tip when Krita itself ships it, and Krita paints the preset with its
    /// default round tip when it cannot find it either.
    Missing,
}

impl<'a> Bundle<'a> {
    /// Opens a bundle: the zip, `META-INF/manifest.xml` and `meta.xml`, which
    /// Krita requires. The zip opens with the guards of [`Zip::open`].
    ///
    /// Both XML members are read as UTF-8. Invalid bytes become U+FFFD.
    /// Qt carries an incomplete sequence across a 1,024-byte read boundary.
    /// If the next read cannot complete it, the prefix becomes one U+FFFD.
    /// A prefix still incomplete at EOF is dropped. The decoded text must
    /// fit the member's size limit.
    ///
    /// If a member declares another encoding, invalid UTF-8 fails the read
    /// instead. Text in that encoding may read differently from Krita.
    ///
    /// In UTF-8 members, undeclared entity names read as empty text.
    /// The reader supports predefined entities but does not expand DTD entities.
    ///
    /// The resource list follows Krita's: a manifest entry without a
    /// `full-path`, `media-type` or `md5sum` is skipped, an entry whose member
    /// the zip lacks is dropped, and of two entries with one type and path
    /// the last wins.
    pub fn open(bytes: &'a [u8]) -> Result<Self, KritaError> {
        let mut zip = Zip::open(bytes).map_err(KritaError::Malformed)?;
        let manifest = read_text(&mut zip, MANIFEST, MAX_MANIFEST_BYTES)?;
        let mut resources = parse_manifest(&manifest)?;
        resources.retain(|resource| zip.contains(&resource.path));
        let meta = parse_meta(&read_text(&mut zip, META, MAX_META_BYTES)?)?;
        Ok(Bundle {
            zip,
            resources,
            meta,
        })
    }

    /// Every resource of the bundle, in manifest order.
    pub fn resources(&self) -> &[BundleResource] {
        &self.resources
    }

    /// The resources of type `paintoppresets`, the presets Krita lists. A
    /// MyPaint thumbnail has no manifest entry, so it is not one of them.
    pub fn presets(&self) -> impl Iterator<Item = &BundleResource> {
        self.resources
            .iter()
            .filter(|resource| resource.resource_type == "paintoppresets")
    }

    pub fn meta(&self) -> &BundleMeta {
        &self.meta
    }

    /// Reads the preset at `path`, a zip member. A `.kpp` reads as
    /// [`Preset::Kpp`]. A `.myb` reads as [`Preset::MyPaint`] with the
    /// `<name>_prev.png` next to it as its thumbnail, unless it is a PNG,
    /// which Krita reads as a `.kpp`. Any other extension is
    /// [`KritaError::Unsupported`].
    pub fn read_preset(&mut self, path: &str) -> Result<Preset, KritaError> {
        let extension = path
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase());
        if !matches!(extension.as_deref(), Some("kpp" | "myb")) {
            return Err(KritaError::Unsupported(format!("preset {path}")));
        }
        let bytes = read_required(&mut self.zip, path, kpp::MAX_PRESET_FILE_BYTES)?;
        if extension.as_deref() == Some("kpp") || bytes.starts_with(PNG_SIGNATURE) {
            return kpp::parse_owned(bytes).map(Preset::Kpp);
        }
        let mut preset = mypaint::parse_myb(path, &bytes)?;
        let thumbnail = match path.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{}_prev.png", preset.name),
            None => format!("{}_prev.png", preset.name),
        };
        if self.zip.contains(&thumbnail) {
            preset.thumbnail = Some(read(&mut self.zip, &thumbnail, kpp::MAX_PRESET_FILE_BYTES)?);
        }
        Ok(Preset::MyPaint(preset))
    }

    /// The bytes of the member at `path`, of at most [`MAX_ENTRY_BYTES`], or
    /// `None` when the zip has no such member. `preview.png` is the bundle's
    /// thumbnail.
    pub fn read_member(&mut self, path: &str) -> Result<Option<Vec<u8>>, KritaError> {
        if !self.zip.contains(path) {
            return Ok(None);
        }
        read(&mut self.zip, path, MAX_ENTRY_BYTES).map(Some)
    }

    /// Finds the file tip of `preset` as Krita finds it: by md5 first, then by
    /// file name, among the `brushes` resources the preset embeds and then
    /// those of this bundle. `None` when the preset's tip is not a file. A
    /// bundle written by another Krita installation can link tips that only
    /// Krita ships, and those are [`TipSource::Missing`].
    ///
    /// An embedded brush matches the md5 as in [`KppPreset::embedded_tip`].
    /// The bundle's md5 is the one its manifest declares, in upper or lower
    /// case. A link md5 other than a full lowercase MD5 matches neither, so
    /// that tip is found by its file name. Krita hashes each resource when it
    /// installs the bundle, so a tip whose manifest md5 is wrong is still
    /// found here by its file name, as long as that matches.
    pub fn resolve_tip<'p>(
        &mut self,
        preset: &'p KppPreset,
    ) -> Result<Option<TipSource<'p>>, KritaError> {
        let Some((md5, file_name)) = preset.tip_link() else {
            return Ok(None);
        };
        if let Some(md5) = md5 {
            if let Some(resource) = preset.embedded_brush_with_md5(md5, file_name) {
                return Ok(Some(TipSource::Embedded(resource)));
            }
            if let Some(path) = self.brush_path(|r| r.md5.eq_ignore_ascii_case(md5)) {
                return self.bundled(path);
            }
        }
        if let Some(resource) = preset.embedded_brush_named(file_name) {
            return Ok(Some(TipSource::Embedded(resource)));
        }
        if !file_name.is_empty() {
            let named = |r: &BundleResource| r.path.rsplit('/').next() == Some(file_name);
            if let Some(path) = self.brush_path(named) {
                return self.bundled(path);
            }
        }
        Ok(Some(TipSource::Missing))
    }

    fn brush_path(&self, matches: impl Fn(&BundleResource) -> bool) -> Option<String> {
        self.resources
            .iter()
            .find(|r| r.resource_type == "brushes" && matches(r))
            .map(|r| r.path.clone())
    }

    fn bundled<'p>(&mut self, path: String) -> Result<Option<TipSource<'p>>, KritaError> {
        let bytes = read(&mut self.zip, &path, MAX_ENTRY_BYTES)?;
        Ok(Some(TipSource::Bundled { path, bytes }))
    }
}

fn read(zip: &mut Zip, path: &str, limit: usize) -> Result<Vec<u8>, KritaError> {
    zip.read_entry_within(path, limit).map_err(|e| match e {
        ZipReadError::OverLimit {
            name,
            declared,
            limit,
        } => KritaError::TooLarge {
            what: name,
            size: declared,
            limit: limit as u64,
        },
        ZipReadError::Failed(msg) => KritaError::Malformed(msg),
    })
}

fn read_required(zip: &mut Zip, path: &str, limit: usize) -> Result<Vec<u8>, KritaError> {
    if !zip.contains(path) {
        return Err(KritaError::MissingMember(path.to_string()));
    }
    read(zip, path, limit)
}

fn read_text(zip: &mut Zip, path: &str, limit: usize) -> Result<String, KritaError> {
    let mut bytes = read_required(zip, path, limit)?;
    if declares_other_encoding(&bytes) {
        return String::from_utf8(bytes).map_err(|e| xml::error(path, e.utf8_error()));
    }
    apply_qt_read_boundaries(&mut bytes);
    let invalid = match String::from_utf8(bytes) {
        Ok(mut text) => {
            text.truncate(xml::qt_input(&text).len());
            return Ok(text);
        }
        Err(e) => e,
    };
    let bytes = invalid.as_bytes();
    let (mut valid_bytes, mut replacements) = (0, 0);
    for chunk in bytes.utf8_chunks() {
        let n = xml::qt_input(chunk.valid()).len();
        valid_bytes += n;
        if n < chunk.valid().len() {
            break;
        }
        replacements += chunk.invalid().len();
    }
    let len = valid_bytes + replacements * REPLACEMENT_CHARACTER.len_utf8();
    if len > limit {
        return Err(too_large(path, len, limit));
    }
    let mut text = String::with_capacity(len);
    for chunk in bytes[..valid_bytes + replacements].utf8_chunks() {
        text.push_str(chunk.valid());
        text.extend(std::iter::repeat_n(
            REPLACEMENT_CHARACTER,
            chunk.invalid().len(),
        ));
    }
    Ok(text)
}

enum Entities {
    Utf8(Declared),
    OtherEncoding,
}

impl Entities {
    fn before_root<'a>(member: &'a str, what: &str) -> Result<(&'a str, Self), KritaError> {
        let text = member.strip_prefix('\u{feff}').unwrap_or(member);
        if declares_other_encoding(member.as_bytes()) {
            return Ok((text, Self::OtherEncoding));
        }
        let (root, declared) = qt_input_after_prolog(text)
            .ok_or_else(|| malformed(format!("{what} fails before its root")))?;
        Ok((root, Self::Utf8(declared)))
    }

    fn after_root(&self, text: &str, root_end: u64, what: &str) -> Result<(), KritaError> {
        if matches!(self, Self::Utf8(_)) && !qt_reads_after_root(&text[root_end as usize..]) {
            return Err(malformed(format!("{what} fails after its root")));
        }
        Ok(())
    }

    fn resolve(&self, name: &str) -> Option<&'static str> {
        match self {
            Self::Utf8(declared) => qt_entity(name, declared),
            Self::OtherEncoding => resolve_predefined_entity(name),
        }
    }

    fn is_manifest_namespace(&self, value: &str) -> bool {
        if !value.contains('&') {
            return value.as_bytes() == MANIFEST_NS;
        }
        xml::attribute_value(value, MANIFEST, |name| self.resolve(name))
            .is_ok_and(|ns| ns.as_bytes() == MANIFEST_NS)
    }

    fn read_text(
        &self,
        event: &Event,
        text: Option<&mut Text>,
        what: &str,
    ) -> Result<(), KritaError> {
        // QDom ends the text node even when the reference contributes no text.
        if matches!(event, Event::GeneralRef(r)
            if r.decode().is_ok_and(|name| self.resolve(&name) == Some("")))
        {
            if let Some(text) = text {
                text.end_node();
            }
        } else if let Some(text) = text {
            text.push(event, what)?;
        } else if let Event::GeneralRef(r) = event {
            xml::reference(r, what)?;
        }
        Ok(())
    }
}

fn apply_qt_read_boundaries(bytes: &mut Vec<u8>) {
    const INVALID_UTF8_BYTE: u8 = 0xff;
    let end = pending_utf8_sequence(bytes).map_or(bytes.len(), |seq| seq.start);
    let (mut read, mut write) = (0, 0);
    let mut keep_prefix = |prefix: &mut [u8], resume_at: usize| {
        prefix.copy_within(read.., write);
        write += prefix.len() - read;
        read = resume_at;
    };
    let mut header_done = false;
    for start in (QT_READ_BYTES..=end).step_by(QT_READ_BYTES) {
        header_done = header_done || finishes_header(&bytes[start - QT_READ_BYTES..start]);
        let mut first = start;
        if let Some(sequence) = pending_utf8_sequence(&bytes[..start]) {
            let lead = sequence.start;
            if bytes
                .get(sequence)
                .is_some_and(|s| std::str::from_utf8(s).is_ok())
            {
                first = lead;
            } else {
                bytes[lead] = INVALID_UTF8_BYTE;
                keep_prefix(&mut bytes[..=lead], start);
            }
        }
        if !header_done && bytes[first..].starts_with(BOM) {
            keep_prefix(&mut bytes[..first], first + BOM.len());
            header_done = true;
        }
        header_done |= first < start;
    }
    keep_prefix(&mut bytes[..end], end);
    bytes.truncate(write);
}

/// Qt checks continuation byte shape before it checks the scalar value.
/// Even E0 80 can be pending.
fn pending_utf8_sequence(bytes: &[u8]) -> Option<Range<usize>> {
    let tail = bytes.len().saturating_sub(3);
    let lead = tail
        + bytes[tail..]
            .iter()
            .rposition(|b| !matches!(b, 0x80..=0xbf))?;
    let needed = match bytes[lead] {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    (bytes.len() - lead < needed).then_some(lead..lead + needed)
}

/// Qt 5.15.7 drops a later block's initial BOM until the scalar decoder
/// succeeds once. On arm64 its ASCII loop skips eight bytes at a time.
/// ASCII between non-ASCII bytes in a group or in a short tail reaches
/// the scalar decoder. Invalid bytes alone never finish the header.
fn finishes_header(read: &[u8]) -> bool {
    if read.is_ascii() {
        return false;
    }
    if read.utf8_chunks().any(|chunk| !chunk.valid().is_ascii()) {
        return true;
    }
    let mut rest = read;
    while let Some(group) = rest.first_chunk::<8>() {
        let other = |b: &u8| !b.is_ascii();
        let (Some(first), Some(last)) =
            (group.iter().position(other), group.iter().rposition(other))
        else {
            rest = &rest[group.len()..];
            continue;
        };
        if group[first..=last].iter().any(u8::is_ascii) {
            return true;
        }
        rest = &rest[last + 1..];
    }
    rest.iter().any(u8::is_ascii)
}

fn declares_other_encoding(bytes: &[u8]) -> bool {
    let Ok(Event::Decl(decl)) = Reader::from_reader(bytes).read_event() else {
        return false;
    };
    decl.encoding()
        .is_some_and(|name| !name.is_ok_and(|name| name.eq_ignore_ascii_case(b"utf-8")))
}

fn check_markup(
    event: &Event,
    before_root: bool,
    what: &str,
    check_non_ascii: bool,
) -> Result<(), KritaError> {
    let check_name = |name: &[u8]| {
        if std::str::from_utf8(name).is_ok_and(is_name) {
            Ok(())
        } else {
            Err(malformed(format!("{what} has an invalid name")))
        }
    };
    match event {
        Event::Start(e) | Event::Empty(e) => {
            check_name(e.name().as_ref())?;
            for attribute in e.attributes().with_checks(false) {
                let attribute = attribute.map_err(|e| xml::error(what, e))?;
                check_name(attribute.key.as_ref())?;
                if attribute.value.contains(&b'<') {
                    return Err(malformed(format!(
                        "{what} attribute contains a literal '<'"
                    )));
                }
                let value =
                    std::str::from_utf8(&attribute.value).map_err(|e| xml::error(what, e))?;
                if (check_non_ascii || value.is_ascii()) && first_bad_reference(value).is_some() {
                    return Err(malformed(format!(
                        "{what} attribute has a malformed reference"
                    )));
                }
            }
        }
        Event::PI(pi) => {
            check_name(pi.target().split(|&b| b == b'?').next().unwrap_or_default())?;
        }
        Event::Text(t) if before_root && !t.iter().all(u8::is_ascii_whitespace) => {
            return Err(malformed(format!("{what} has text before its root")));
        }
        Event::Text(t) if t.windows(3).any(|s| s == b"]]>") => {
            return Err(malformed(format!("{what} has ']]>' outside CDATA")));
        }
        _ => {}
    }
    Ok(())
}

/// Reads the manifest as Krita does, with namespaces: the root must be
/// `manifest` in the OpenDocument manifest namespace, and each `file-entry`
/// child in that namespace is an entry, its attributes in that namespace too.
fn parse_manifest(member: &str) -> Result<Vec<BundleResource>, KritaError> {
    let (text, entities) = Entities::before_root(member, MANIFEST)?;
    let mut reader = Reader::from_str(text);
    let mut entries: Vec<BundleResource> = Vec::new();
    let mut index = HashMap::new();
    let mut depth = 0usize;
    let mut root: Option<ManifestPrefixes> = None;
    // The entry being read, whether its first `tags` was seen, whether that
    // `tags` is open, and the text of the `tag` being read.
    let mut entry: Option<BundleResource> = None;
    let (mut tags_seen, mut in_tags) = (false, false);
    let mut tag: Option<Text> = None;
    loop {
        let event = reader.read_event().map_err(|e| xml::error(MANIFEST, e))?;
        let is_entry = match (&event, &root) {
            (Event::Start(e) | Event::Empty(e), Some(parent)) if depth == 1 => {
                e.local_name().as_ref() == b"file-entry" && parent.includes_entry(e, &entities)?
            }
            _ => false,
        };
        check_markup(
            &event,
            root.is_none(),
            MANIFEST,
            is_entry || matches!(entities, Entities::Utf8(_)),
        )?;
        entities.read_text(&event, tag.as_mut(), MANIFEST)?;
        match &event {
            Event::Start(e) | Event::Empty(e) => {
                let local = e.local_name();
                match (depth, &root) {
                    (0, _) => {
                        let prefixes = manifest_prefixes(e, &entities)?;
                        if local.as_ref() != b"manifest" || !prefixes.contains(e.name().prefix()) {
                            return Err(malformed(format!("{MANIFEST} root is not a manifest")));
                        }
                        root = Some(prefixes);
                    }
                    (1, Some(parent)) if is_entry => {
                        entry = file_entry(&parent.named, e, &entities)?;
                        tags_seen = false;
                    }
                    (2, _) if entry.is_some() && local.as_ref() == b"tags" && !tags_seen => {
                        tags_seen = true;
                        in_tags = matches!(event, Event::Start(_));
                    }
                    (3, _) if in_tags && local.as_ref() == b"tag" && tag.is_none() => {
                        tag = Some(Text::default());
                    }
                    _ => {}
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => depth -= 1,
            Event::Eof => break,
            _ => {}
        }
        // An element closes when the depth returns to where it opened.
        if depth == 3 && !matches!(event, Event::Start(_)) {
            if let (Some(text), Some(entry)) = (tag.take(), &mut entry) {
                entry.tags.push(text.finish());
            }
        }
        if depth == 2 && !matches!(event, Event::Start(_)) {
            in_tags = false;
        }
        if depth == 1 && !matches!(event, Event::Start(_)) {
            if let Some(entry) = entry.take() {
                let key = (entry.resource_type.clone(), entry.path.clone());
                match index.get(&key) {
                    Some(&i) => entries[i] = entry,
                    None => {
                        index.insert(key, entries.len());
                        entries.push(entry);
                    }
                }
            }
        }
        if depth == 0 && root.is_some() {
            entities.after_root(text, reader.buffer_position(), MANIFEST)?;
            break;
        }
    }
    if depth > 0 || root.is_none() {
        return Err(malformed(format!("{MANIFEST} is not a complete document")));
    }
    Ok(entries)
}

#[derive(Default)]
struct ManifestPrefixes {
    named: HashSet<Vec<u8>>,
    default: bool,
}

impl ManifestPrefixes {
    fn contains(&self, prefix: Option<Prefix>) -> bool {
        prefix.map_or(self.default, |p| self.named.contains(p.as_ref()))
    }

    /// Qt applies the last declaration of the element's prefix to the
    /// element name, even when the declaration follows the attributes.
    fn includes_entry(&self, entry: &BytesStart, entities: &Entities) -> Result<bool, KritaError> {
        let prefix = entry.name().prefix();
        let binding = prefix.map_or(PrefixDeclaration::Default, |p| {
            PrefixDeclaration::Named(p.into_inner())
        });
        let mut in_manifest = self.contains(prefix);
        for attribute in entry.attributes().with_checks(false) {
            let attribute = attribute.map_err(|e| xml::error(MANIFEST, e))?;
            if attribute.key.as_namespace_binding() == Some(binding) {
                let value =
                    std::str::from_utf8(&attribute.value).map_err(|e| xml::error(MANIFEST, e))?;
                in_manifest = entities.is_manifest_namespace(value);
            }
        }
        Ok(in_manifest)
    }
}

fn manifest_prefixes(
    root: &BytesStart,
    entities: &Entities,
) -> Result<ManifestPrefixes, KritaError> {
    let mut prefixes = ManifestPrefixes::default();
    for attribute in root.attributes().with_checks(false) {
        let attribute = attribute.map_err(|e| xml::error(MANIFEST, e))?;
        let Some(binding) = attribute.key.as_namespace_binding() else {
            continue;
        };
        let value = std::str::from_utf8(&attribute.value).map_err(|e| xml::error(MANIFEST, e))?;
        let in_manifest = entities.is_manifest_namespace(value);
        match binding {
            PrefixDeclaration::Default => prefixes.default = in_manifest,
            PrefixDeclaration::Named(prefix) if in_manifest => {
                prefixes.named.insert(prefix.to_vec());
            }
            PrefixDeclaration::Named(prefix) => {
                prefixes.named.remove(prefix);
            }
        }
    }
    Ok(prefixes)
}

/// The entry a `file-entry` element declares, `None` for the bundle's root
/// entry and for one that lacks a path, type or md5. Qt keeps the last value
/// of a repeated attribute in the same namespace. A declaration on the
/// entry affects only attributes that follow it.
fn file_entry(
    parent: &HashSet<Vec<u8>>,
    element: &BytesStart,
    entities: &Entities,
) -> Result<Option<BundleResource>, KritaError> {
    let (mut path, mut resource_type, mut md5) = (None, None, None);
    let mut bindings = HashMap::new();
    for attribute in element.attributes().with_checks(false) {
        let attribute = attribute.map_err(|e| xml::error(MANIFEST, e))?;
        let value = std::str::from_utf8(&attribute.value).map_err(|e| xml::error(MANIFEST, e))?;
        if let Some(PrefixDeclaration::Named(prefix)) = attribute.key.as_namespace_binding() {
            bindings.insert(prefix, entities.is_manifest_namespace(value));
            continue;
        }
        let (local, Some(prefix)) = attribute.key.decompose() else {
            continue;
        };
        let in_manifest = bindings
            .get(prefix.as_ref())
            .copied()
            .unwrap_or_else(|| parent.contains(prefix.as_ref()));
        if !in_manifest {
            continue;
        }
        let slot = match local.as_ref() {
            b"full-path" => &mut path,
            b"media-type" => &mut resource_type,
            b"md5sum" => &mut md5,
            _ => continue,
        };
        *slot = Some(xml::attribute_value(value, MANIFEST, |name| {
            entities.resolve(name)
        })?);
    }
    let (Some(path), Some(resource_type), Some(md5)) = (path, resource_type, md5) else {
        return Ok(None);
    };
    Ok(Some(BundleResource {
        resource_type,
        path,
        md5,
        tags: Vec::new(),
    }))
}

/// Reads `meta.xml` as Krita does, by qualified tag names: Krita bundles
/// before 5 declare no namespaces.
fn parse_meta(member: &str) -> Result<BundleMeta, KritaError> {
    let (text, entities) = Entities::before_root(member, META)?;
    let mut reader = Reader::from_str(text);
    let mut meta = BundleMeta::default();
    let mut depth = 0usize;
    let mut root = false;
    let mut open: Option<(String, Text)> = None;
    loop {
        let event = reader.read_event().map_err(|e| xml::error(META, e))?;
        check_markup(&event, !root, META, matches!(entities, Entities::Utf8(_)))?;
        entities.read_text(&event, open.as_mut().map(|(_, text)| text), META)?;
        match &event {
            Event::Start(e) | Event::Empty(e) => {
                match depth {
                    0 if e.name().as_ref() == b"meta:meta" => root = true,
                    0 => return Err(malformed(format!("{META} root is not meta:meta"))),
                    1 if e.name().as_ref() == b"meta:meta-userdefined" => {
                        // Qt keeps the last value of a repeated attribute.
                        let (mut name, mut value) = (String::new(), String::new());
                        for attribute in e.attributes().with_checks(false) {
                            let attribute = attribute.map_err(|e| xml::error(META, e))?;
                            let raw = std::str::from_utf8(&attribute.value)
                                .map_err(|e| xml::error(META, e))?;
                            let read =
                                xml::attribute_value(raw, META, |name| entities.resolve(name))?;
                            match attribute.key.as_ref() {
                                b"meta:name" => name = read,
                                b"meta:value" => value = read,
                                _ => {}
                            }
                        }
                        meta.user_defined.push((name, value));
                    }
                    1 => open = Some((xml::name(e.name().as_ref()), Text::default())),
                    _ => {}
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => depth -= 1,
            Event::Eof => break,
            _ => {}
        }
        if depth == 1 && !matches!(event, Event::Start(_)) {
            if let Some((name, text)) = open.take() {
                meta.elements.entry(name).or_insert_with(|| text.finish());
            }
        }
        if depth == 0 && root {
            entities.after_root(text, reader.buffer_position(), META)?;
            break;
        }
    }
    if depth > 0 || !root {
        return Err(malformed(format!("{META} is not a complete document")));
    }
    Ok(meta)
}
