mod common;
mod counting_alloc;

use brushkit_preview::krita::parse_kpp;
use common::{png_with_texts, text_chunk, zlib_stored};
use counting_alloc::allocations;

const CHUNKS: usize = 1000;
const PRESET: &[u8] = br#"<Preset name="crafted" paintopid="paintbrush"></Preset>"#;

fn allocations_to_parse(empty_presets: usize) -> usize {
    let empty_stream = [&[0], &zlib_stored(&[])[..]].concat();
    let texts = [
        text_chunk(b"tEXt", "version", b"2.2"),
        text_chunk(b"zTXt", "preset", &empty_stream).repeat(empty_presets),
        text_chunk(b"tEXt", "preset", PRESET),
    ];
    let kpp = png_with_texts(&texts.concat());
    let before = allocations();
    let preset = parse_kpp(&kpp).expect("parses");
    let count = allocations() - before;
    assert_eq!(preset.name, "crafted");
    count
}

#[test]
fn parse_kpp_allocates_as_often_for_many_empty_presets_as_for_one() {
    let one = allocations_to_parse(1);
    let many = allocations_to_parse(CHUNKS);
    assert_eq!(
        many, one,
        "{CHUNKS} empty zTXt presets took {many} allocations, one took {one}"
    );
}
