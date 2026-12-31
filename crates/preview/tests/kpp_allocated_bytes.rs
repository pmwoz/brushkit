mod common;
mod counting_alloc;

use brushkit_preview::krita::parse_kpp;
use common::{png_with_texts, text_chunk, zlib_stored};
use counting_alloc::requested;

const CHUNKS: usize = 32 << 10;
const GROWTH: usize = 16;
const MAX_BYTES_PER_CHUNK: usize = 1 << 10;
const PRESET: &[u8] = br#"<Preset name="crafted" paintopid="paintbrush"></Preset>"#;

fn bytes_to_parse(chunk: &[u8], chunks: usize) -> u64 {
    let texts = [
        text_chunk(b"tEXt", "version", b"2.2"),
        chunk.repeat(chunks),
        text_chunk(b"tEXt", "preset", PRESET),
    ];
    let kpp = png_with_texts(&texts.concat());
    let before = requested();
    let preset = parse_kpp(&kpp).expect("parses");
    let bytes = requested() - before;
    assert_eq!(preset.name, "crafted");
    bytes
}

#[test]
fn parse_kpp_allocates_linearly_in_the_number_of_text_chunks() {
    let empty_stream = [&[0], &zlib_stored(&[])[..]].concat();
    let cases = [
        ("unread tEXt chunks", text_chunk(b"tEXt", "presex", &[])),
        ("unread zTXt chunks", text_chunk(b"zTXt", "presex", &[])),
        ("unread iTXt chunks", text_chunk(b"iTXt", "presex", &[])),
        (
            "empty zTXt presets",
            text_chunk(b"zTXt", "preset", &empty_stream),
        ),
        ("corrupt zTXt presets", text_chunk(b"zTXt", "preset", &[0])),
    ];
    for (name, chunk) in cases {
        let small = bytes_to_parse(&chunk, CHUNKS);
        assert!(
            small <= (MAX_BYTES_PER_CHUNK * CHUNKS) as u64,
            "{name}: {CHUNKS} chunks requested {small} bytes, over {MAX_BYTES_PER_CHUNK} each"
        );
        let large = bytes_to_parse(&chunk, GROWTH * CHUNKS);
        assert!(
            large <= GROWTH as u64 * small,
            "{name}: {CHUNKS} chunks requested {small} bytes, {GROWTH} times as many {large}"
        );
    }
}
