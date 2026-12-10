//! The text chunks of a PNG, found by walking its chunks without decoding the
//! image. A `.kpp` keeps its preset in them.

use super::{malformed, too_large, KritaError};
use flate2::read::ZlibDecoder;
use std::io::Read;

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// One `tEXt`, `zTXt` or `iTXt` chunk, the bytes after its keyword.
#[derive(Clone, Copy)]
enum TextChunk<'a> {
    Text(&'a [u8]),
    Compressed(&'a [u8]),
    International(&'a [u8]),
}

/// One pair of Qt's description, as `qt_getImageTextFromDescription` reads
/// it: `line`, then ": " and the text of `chunk` when the pair holds it.
#[derive(Clone, Copy)]
pub(super) struct QtText<'a> {
    line: &'a [u8],
    chunk: Option<TextChunk<'a>>,
}

/// For each of `keys`, its text as Qt's `QImageReader::text` returns it
/// before it decodes the image. Qt has read only the text chunks before the
/// first `IDAT` then. Its `QPngHandler` joins them into one description of
/// `keyword: text` pairs, the text simplified, with a blank line between
/// pairs. `qt_getImageTextFromDescription` splits that on blank lines and
/// keeps the last value of a repeated key.
pub(super) fn find<'a, const N: usize>(
    png: &'a [u8],
    keys: [&str; N],
) -> Result<[Option<QtText<'a>>; N], KritaError> {
    let mut rest = png
        .strip_prefix(SIGNATURE)
        .ok_or_else(|| malformed("not a PNG"))?;
    let mut found = [None; N];
    while !rest.is_empty() {
        let truncated = || {
            malformed(format!(
                "PNG chunk at byte {} is truncated",
                png.len() - rest.len()
            ))
        };
        let header = rest.get(..8).ok_or_else(truncated)?;
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        if len > 0x7FFF_FFFF {
            return Err(malformed(format!(
                "PNG chunk length {len} is over 2^31 - 1"
            )));
        }
        let end = 8 + len as usize + 4;
        let data = &rest.get(..end).ok_or_else(truncated)?[8..end - 4];
        let chunk: fn(&'a [u8]) -> TextChunk<'a> = match &header[4..8] {
            b"tEXt" => TextChunk::Text,
            b"zTXt" => TextChunk::Compressed,
            b"iTXt" => TextChunk::International,
            b"IDAT" | b"IEND" => break,
            _ => {
                rest = &rest[end..];
                continue;
            }
        };
        // libpng drops a text chunk whose keyword has no terminator.
        if let Some((keyword, text)) = split_nul(data) {
            let mut keep = |text: QtText<'a>| {
                let key = text.key();
                if let Some(i) = keys.iter().position(|k| Some(k.as_bytes()) == key) {
                    found[i] = Some(text);
                }
            };
            let mut line = keyword;
            while let Some(blank) = line.windows(2).position(|w| w == b"\n\n") {
                keep(QtText {
                    line: &line[..blank],
                    chunk: None,
                });
                line = &line[blank + 2..];
            }
            keep(QtText {
                line,
                chunk: Some(chunk(text)),
            });
        }
        rest = &rest[end..];
    }
    Ok(found)
}

impl<'a> QtText<'a> {
    fn pair(&self) -> impl Iterator<Item = &'a u8> {
        let join: &'static [u8] = if self.chunk.is_some() { b": " } else { b"" };
        self.line.iter().chain(join)
    }

    /// The pair up to its first `:`, or the whole pair when there is none.
    /// `None` for a pair with a space before its first `:` or with a `:` and
    /// no space, which Qt keeps as `Description`.
    fn key(&self) -> Option<&'a [u8]> {
        let colon = self.pair().position(|&b| b == b':');
        let space = self.pair().position(|&b| b == b' ');
        match colon {
            Some(colon) if space.is_none_or(|space| space < colon) => None,
            _ => Some(&self.line[..colon.unwrap_or(self.line.len())]),
        }
    }

    /// The pair from two characters after its first `:`, or from its second
    /// character when there is none, as Qt's `mid(index + 2)` reads with an
    /// index of -1.
    pub(super) fn read(&self, what: &str, limit: usize) -> Result<String, KritaError> {
        let colon = self.pair().position(|&b| b == b':');
        let lead = || self.pair().skip(colon.map_or(1, |colon| colon + 2));
        let lead_len = lead().count();
        if lead_len > limit {
            return Err(too_large(what, lead_len, limit));
        }
        let lead: String = lead().map(|&b| char::from(b)).collect();
        let Some(chunk) = self.chunk else {
            return Ok(simplified(&lead));
        };
        let text = match chunk.read(what, limit - lead_len) {
            Err(KritaError::TooLarge { size, .. }) => {
                return Err(too_large(what, size + lead_len as u64, limit))
            }
            text => simplified(&text?),
        };
        if lead.is_empty() {
            return Ok(text);
        }
        Ok(simplified(&(lead + &text)))
    }
}

/// `text` as Qt's `QString::simplified` returns it: no whitespace at either
/// end and each run inside as one space. Qt's whitespace is `QChar::isSpace`,
/// the same set as `char::is_whitespace`.
fn simplified(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

impl TextChunk<'_> {
    /// The chunk's text, at most `limit` bytes before decoding. `tEXt` and
    /// `zTXt` are Latin-1 and `iTXt` is UTF-8 without a leading BOM, as Qt's
    /// `QString::fromUtf8` reads them.
    fn read(self, what: &str, limit: usize) -> Result<String, KritaError> {
        match self {
            TextChunk::Text(text) => {
                if text.len() > limit {
                    return Err(too_large(what, text.len(), limit));
                }
                Ok(latin1(text))
            }
            TextChunk::Compressed(data) => match data.split_first() {
                Some((0, stream)) => Ok(latin1(&inflate(stream, what, limit)?)),
                _ => Err(malformed(format!("{what}: unknown zTXt compression"))),
            },
            TextChunk::International(data) => {
                let (flags, rest) = data
                    .split_at_checked(2)
                    .ok_or_else(|| malformed(format!("{what}: iTXt is truncated")))?;
                let (_language, rest) = split_nul(rest)
                    .ok_or_else(|| malformed(format!("{what}: iTXt is truncated")))?;
                let (_translated, text) = split_nul(rest)
                    .ok_or_else(|| malformed(format!("{what}: iTXt is truncated")))?;
                let text = match flags {
                    [0, _] => {
                        if text.len() > limit {
                            return Err(too_large(what, text.len(), limit));
                        }
                        text.to_vec()
                    }
                    [1, 0] => inflate(text, what, limit)?,
                    _ => return Err(malformed(format!("{what}: unknown iTXt compression"))),
                };
                let mut text = String::from_utf8(text)
                    .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
                if text.starts_with('\u{feff}') {
                    text.remove(0);
                }
                Ok(text)
            }
        }
    }
}

fn split_nul(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let nul = bytes.iter().position(|&b| b == 0)?;
    Some((&bytes[..nul], &bytes[nul + 1..]))
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// Inflates a zlib stream and stops past `limit` bytes. The buffer grows only
/// while the output fits, so it never holds more than `limit` bytes of
/// capacity when `limit` is a power of two.
fn inflate(stream: &[u8], what: &str, limit: usize) -> Result<Vec<u8>, KritaError> {
    let mut decoder = ZlibDecoder::new(stream);
    let mut out = Vec::new();
    let mut chunk = [0; 32 * 1024];
    loop {
        let n = decoder
            .read(&mut chunk)
            .map_err(|e| malformed(format!("{what}: {e}")))?;
        if n == 0 {
            return Ok(out);
        }
        if out.len() + n > limit {
            return Err(too_large(what, out.len() + n, limit));
        }
        out.extend_from_slice(&chunk[..n]);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    pub(in crate::krita) fn zlib(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    pub(in crate::krita) fn png(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut out = SIGNATURE.to_vec();
        for (kind, data) in chunks.iter().copied().chain([(b"IEND", &[][..])]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let mut crc = flate2::Crc::new();
            crc.update(kind);
            crc.update(data);
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            out.extend_from_slice(&crc.sum().to_be_bytes());
        }
        out
    }

    pub(in crate::krita) fn bad_last_crc(mut png: Vec<u8>, kind: &[u8; 4]) -> Vec<u8> {
        let (mut at, mut crc) = (SIGNATURE.len(), None);
        while at < png.len() {
            let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            if &png[at + 4..at + 8] == kind {
                crc = Some(at + 8 + len);
            }
            at += 12 + len;
        }
        png[crc.unwrap()] ^= 1;
        png
    }

    fn read(png: &[u8], key: &str) -> Result<Option<String>, KritaError> {
        let [chunk] = find(png, [key])?;
        chunk.map(|c| c.read(key, 64)).transpose()
    }

    #[test]
    fn reads_all_three_text_chunks() {
        let mut ztxt = b"z\0\0".to_vec();
        ztxt.extend(zlib(b"caf\xe9"));
        let mut itxt = b"i\0\x01\0en\0\0".to_vec();
        itxt.extend(zlib("żółw".as_bytes()));
        let png = png(&[
            (b"tEXt", b"t\0caf\xe9"),
            (b"zTXt", &ztxt),
            (b"iTXt", &itxt),
            (b"iTXt", b"u\0\0\0\0\0plain"),
        ]);
        assert_eq!(read(&png, "t").unwrap().unwrap(), "café");
        assert_eq!(read(&png, "z").unwrap().unwrap(), "café");
        assert_eq!(read(&png, "i").unwrap().unwrap(), "żółw");
        assert_eq!(read(&png, "u").unwrap().unwrap(), "plain");
        assert_eq!(read(&png, "missing").unwrap(), None);
    }

    #[test]
    fn an_itxt_text_drops_one_leading_bom() {
        let mut itxt = b"i\0\x01\0\0\0".to_vec();
        itxt.extend(zlib("\u{feff}\u{feff}x".as_bytes()));
        let png = png(&[(b"iTXt", &itxt), (b"tEXt", b"t\0\xef\xbb\xbfx")]);
        assert_eq!(read(&png, "i").unwrap().unwrap(), "\u{feff}x");
        assert_eq!(read(&png, "t").unwrap().unwrap(), "\u{ef}\u{bb}\u{bf}x");
    }

    #[test]
    fn the_last_chunk_of_a_key_wins() {
        let png = png(&[(b"tEXt", b"k\0first"), (b"tEXt", b"k\0last")]);
        assert_eq!(read(&png, "k").unwrap().unwrap(), "last");
    }

    #[test]
    fn keys_and_values_are_the_ones_qimagereader_text_derives() {
        // The expected texts are what Qt 5.15.7's QImageReader::text returned
        // for the same keywords.
        type Texts<'a> = &'a [(&'a [u8], &'a [u8])];
        let cases: [(Texts, Option<&str>); 16] = [
            (&[(b"preset:", b"P")], Some("P")),
            (&[(b"preset:x", b"P")], Some(": P")),
            (&[(b"preset:\xe9", b"P")], Some(": P")),
            (&[(b"preset:a b", b"P")], Some("b: P")),
            (&[(b"preset:", b"  \n<P\n\n a>\t ")], Some("<P a>")),
            (&[(b"pre set", b"S")], None),
            (&[(b"preset", b"E"), (b"pre set", b"S")], Some("E")),
            (&[(b"preset", b"E"), (b"preset ", b"S")], Some("E")),
            (&[(b"preset", b"E"), (b"preset:", b"L")], Some("L")),
            (&[(b"preset", b"E"), (b":preset", b"L")], Some("E")),
            (&[(b"x\n\npreset", b"P")], Some("P")),
            (&[(b"\n\npreset", b"P")], Some("P")),
            (&[(b"preset", b"E"), (b"preset\n\nx", b"v")], Some("reset")),
            (&[(b"preset", b"E"), (b"preset\n\n\n", b"v")], Some("reset")),
            (
                &[(b"preset", b"E"), (b"preset: Piece\n\nx", b"v")],
                Some("Piece"),
            ),
            (&[(b"preset", b"E"), (b"preset:y\n\nx", b"v")], Some("E")),
        ];
        for (texts, expected) in cases {
            let chunks: Vec<Vec<u8>> = texts
                .iter()
                .map(|(k, t)| [k, &b"\0"[..], t].concat())
                .collect();
            let chunks: Vec<_> = chunks.iter().map(|c| (b"tEXt", c.as_slice())).collect();
            let png = png(&chunks);
            assert_eq!(
                read(&png, "preset").unwrap().as_deref(),
                expected,
                "{:?}",
                texts
                    .iter()
                    .map(|(keyword, _)| latin1(keyword))
                    .collect::<Vec<_>>()
            );
        }
        let png = png(&[(b"tEXt", b"version:x\x005.0")]);
        assert_eq!(read(&png, "version").unwrap().unwrap(), ": 5.0");
    }

    #[test]
    fn chunks_after_iend_are_not_read() {
        let mut bytes = png(&[]);
        bytes.extend_from_slice(&png(&[(b"tEXt", b"k\0v")])[8..]);
        assert_eq!(read(&bytes, "k").unwrap(), None);
    }

    #[test]
    fn text_over_the_limit_is_too_large() {
        let long = [b'a'; 65];
        let mut text = b"k\0".to_vec();
        text.extend_from_slice(&long);
        let mut ztxt = b"k\0\0".to_vec();
        ztxt.extend(zlib(&long));
        for png in [png(&[(b"tEXt", &text)]), png(&[(b"zTXt", &ztxt)])] {
            assert!(matches!(read(&png, "k"), Err(KritaError::TooLarge { .. })));
        }
        let tail = [b"k:x".as_slice(), &[b'a'; 59], b"\0", &[b'b'; 4]].concat();
        let fits = [b"k:x".as_slice(), &[b'a'; 59], b"\0", &[b'b'; 3]].concat();
        let too_large = read(&png(&[(b"tEXt", &tail)]), "k");
        assert!(matches!(
            too_large,
            Err(KritaError::TooLarge { size: 65, .. })
        ));
        assert_eq!(
            read(&png(&[(b"tEXt", &fits)]), "k").unwrap().unwrap().len(),
            64
        );
    }

    #[test]
    fn broken_pngs_are_malformed() {
        let ok = png(&[(b"tEXt", b"k\0v")]);
        let mut huge = ok.clone();
        huge[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
        let mut bad_method = b"k\0\x01".to_vec();
        bad_method.extend(zlib(b"v"));
        for bad in [
            b"not a png".to_vec(),
            ok[..ok.len() - 13].to_vec(),
            ok[..12].to_vec(),
            huge,
            png(&[(b"zTXt", &bad_method)]),
            png(&[(b"zTXt", b"k\0\0not zlib")]),
            png(&[(b"iTXt", b"k\0\x01")]),
        ] {
            assert!(
                matches!(read(&bad, "k"), Err(KritaError::Malformed(_))),
                "{bad:?}"
            );
        }
    }
}
