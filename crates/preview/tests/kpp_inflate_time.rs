//! `parse_kpp` on `.kpp` files whose compressed texts cost inflate work but
//! inflate to almost nothing. Each file is timed against a baseline: the same
//! chunks under the keyword `presex`, which the reader walks and checks
//! without inflating them.

mod common;

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use brushkit_preview::krita::parse_kpp;
use common::{png_with_texts, text_chunk, zlib_stored};

/// A crafted file may take [`TIMES`] its baseline's time plus [`SLACK`].
/// Many small chunks cost their baseline a CRC each, so the factor bounds the
/// decode check per chunk. One large chunk costs its baseline almost nothing,
/// so the slack bounds its inflate. Each test's size keeps the crafted file
/// well inside the bound with zlib-rs in a debug build and outside it with
/// miniz_oxide.
const TIMES: u32 = 6;
const SLACK: Duration = Duration::from_millis(60);

const PRESET: &str = r#"<Preset name="crafted" paintopid="paintbrush"></Preset>"#;

/// Bits written least significant first, as DEFLATE packs them.
#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    acc: u32,
    len: u32,
}

impl Bits {
    fn put(&mut self, value: u32, count: u32) {
        self.acc |= value << self.len;
        self.len += count;
        while self.len >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.len -= 8;
        }
    }
}

/// An empty fixed-Huffman block, 10 bits.
fn fixed_empty(bits: &mut Bits) {
    bits.put(0, 1); // Not the final block.
    bits.put(1, 2); // Fixed Huffman.
    bits.put(0, 7); // End of block, fixed code 0000000.
}

/// An empty dynamic-Huffman block, 92 bits. Literal 0, end of block and the
/// two distances have length 1, so every code is complete.
fn dynamic_empty(bits: &mut Bits) {
    bits.put(0, 1); // Not the final block.
    bits.put(2, 2); // Dynamic Huffman.
    bits.put(0, 5); // 257 literal and length codes.
    bits.put(2 - 1, 5); // Distance codes.
    bits.put(18 - 4, 4); // Code length codes, in their order up to 1.
    for symbol in [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1] {
        bits.put(u32::from(symbol == 1 || symbol == 18), 3);
    }
    // Code length 1 is "0" and a run of zeros, 18, is "1".
    bits.put(0, 1); // Literal 0.
    bits.put(1, 1); // Literals 1 to 138.
    bits.put(138 - 11, 7);
    bits.put(1, 1); // Literals 139 to 255.
    bits.put(117 - 11, 7);
    bits.put(0, 1); // End of block.
    bits.put(0, 1); // Distance 0.
    bits.put(0, 1); // Distance 1.
    bits.put(1, 1); // End of block, "1" as literal 0 is "0".
}

/// A zlib stream of empty `block`s in about `bytes`, then a final stored
/// block of [`PRESET`].
fn empty_blocks_then_preset(block: fn(&mut Bits), bytes: usize) -> Vec<u8> {
    let mut four = Bits::default();
    for _ in 0..4 {
        block(&mut four);
    }
    assert_eq!(four.len, 0, "four blocks end on a byte");
    let stored = zlib_stored(PRESET.as_bytes());
    let blocks = four.out.repeat(bytes / four.out.len());
    [&stored[..2], &blocks, &stored[2..]].concat()
}

fn ztxt(keyword: &str, stream: &[u8]) -> Vec<u8> {
    text_chunk(b"zTXt", keyword, &[&[0], stream].concat())
}

/// A version 2.2 `.kpp` with `texts` after its version.
fn kpp(texts: &[&[u8]]) -> Vec<u8> {
    let version = text_chunk(b"tEXt", "version", b"2.2");
    png_with_texts(&[&version, &texts.concat()[..]].concat())
}

fn good_preset() -> Vec<u8> {
    ztxt("preset", &zlib_stored(PRESET.as_bytes()))
}

/// The tests time one file at a time, so they do not share a core.
static TIMING: Mutex<()> = Mutex::new(());

fn fastest_parse(bytes: &[u8]) -> Duration {
    (0..3)
        .map(|_| {
            let start = Instant::now();
            let preset = parse_kpp(bytes).expect("parses");
            let elapsed = start.elapsed();
            assert_eq!(preset.name, "crafted");
            elapsed
        })
        .min()
        .expect("three runs")
}

fn assert_linear(what: &str, crafted: &[u8], baseline: &[u8]) {
    let _alone = TIMING.lock().unwrap_or_else(PoisonError::into_inner);
    let baseline_time = fastest_parse(baseline);
    let crafted_time = fastest_parse(crafted);
    assert!(
        crafted_time < TIMES * baseline_time + SLACK,
        "{what} took {crafted_time:?}, the same bytes uninflated {baseline_time:?}"
    );
}

#[test]
fn empty_fixed_huffman_blocks_inflate_in_linear_time() {
    let text = |keyword| ztxt(keyword, &empty_blocks_then_preset(fixed_empty, 256 << 10));
    assert_linear(
        "a zTXt preset of empty fixed-Huffman blocks",
        &kpp(&[&text("preset")]),
        &kpp(&[&text("presex"), &good_preset()]),
    );
}

#[test]
#[cfg_attr(
    target_family = "wasm",
    ignore = "wasm inflates a dynamic-Huffman block almost twice as slowly as native, past the slack"
)]
fn empty_dynamic_huffman_blocks_inflate_in_linear_time() {
    let text = |keyword| ztxt(keyword, &empty_blocks_then_preset(dynamic_empty, 384 << 10));
    assert_linear(
        "a zTXt preset of empty dynamic-Huffman blocks",
        &kpp(&[&text("preset")]),
        &kpp(&[&text("presex"), &good_preset()]),
    );
}

#[test]
fn many_empty_presets_inflate_in_linear_time() {
    // zlib's own stream of no bytes: one empty fixed-Huffman block.
    const EMPTY: [u8; 8] = [0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01];
    let texts = |keyword| {
        let one = ztxt(keyword, &EMPTY);
        one.repeat((8 << 20) / one.len())
    };
    assert_linear(
        "empty zTXt presets",
        &kpp(&[&texts("preset"), &good_preset()]),
        &kpp(&[&texts("presex"), &good_preset()]),
    );
}

#[test]
fn many_corrupt_presets_after_a_good_one_inflate_in_linear_time() {
    let texts = |keyword| {
        let one = ztxt(keyword, &[]);
        one.repeat((16 << 20) / one.len())
    };
    assert_linear(
        "corrupt zTXt presets after a good one",
        &kpp(&[&good_preset(), &texts("preset")]),
        &kpp(&[&good_preset(), &texts("presex")]),
    );
}
