mod common;

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use brushkit_preview::krita::parse_kpp;
use common::{png_chunk, png_with_texts, text_chunk, zlib_stored};

const ONE_STREAM_MAX_SLOWDOWN: u32 = 50;
const EMPTY_STREAMS_MAX_SLOWDOWN: u32 = 10;
/// On Apple silicon `zlib-rs` measures 6 in debug and 11 in release, and
/// `miniz_oxide` 11 and 21. On x86-64 both measure 7 or less.
const CORRUPT_STREAMS_MAX_SLOWDOWN: u32 = if cfg!(debug_assertions) { 8 } else { 15 };
const CHUNKS: usize = 4 << 10;
const GROWTH: usize = 16;
const GROWTH_MAX_SLOWDOWN: u32 = GROWTH as u32 / 4;
const ROUNDS: usize = 10;
const UNINFLATED_KEYWORD: &str = "presex";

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

fn fixed_empty(bits: &mut Bits) {
    bits.put(0, 1); // Not the final block.
    bits.put(1, 2); // Fixed Huffman.
    bits.put(0, 7); // End of block, fixed code 0000000.
}

/// Literal 0, end of block and the two distances have length 1, so every
/// code is complete.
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

fn spaced_preset(stream_len: usize) -> Vec<u8> {
    const ZLIB_HEADER_AND_ADLER32: usize = 2 + 4;
    const STORED_BLOCK_HEADER: usize = 5;
    const STORED_BLOCK_MAX: usize = 0xFFFF;
    let blocks_len = stream_len - ZLIB_HEADER_AND_ADLER32;
    let blocks = blocks_len.div_ceil(STORED_BLOCK_HEADER + STORED_BLOCK_MAX);
    let (open, close) = PRESET.split_at(PRESET.find("</").expect("a closing tag"));
    let spaces = " ".repeat(blocks_len - STORED_BLOCK_HEADER * blocks - PRESET.len());
    zlib_stored(format!("{open}{spaces}{close}").as_bytes())
}

fn ztxt(keyword: &str, stream: &[u8]) -> Vec<u8> {
    text_chunk(b"zTXt", keyword, &[&[0], stream].concat())
}

fn kpp(texts: &[&[u8]]) -> Vec<u8> {
    let version = text_chunk(b"tEXt", "version", b"2.2");
    png_with_texts(&[&version, &texts.concat()[..]].concat())
}

fn good_preset() -> Vec<u8> {
    ztxt("preset", &zlib_stored(PRESET.as_bytes()))
}

static TIMING: Mutex<()> = Mutex::new(());

#[cfg(unix)]
fn thread_cpu_or_wall_time() -> Duration {
    use nix::time::{clock_gettime, ClockId};
    clock_gettime(ClockId::CLOCK_THREAD_CPUTIME_ID)
        .expect("thread CPU clock")
        .into()
}

#[cfg(not(unix))]
fn thread_cpu_or_wall_time() -> Duration {
    use std::{sync::LazyLock, time::Instant};
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed()
}

fn parse_time(bytes: &[u8]) -> Duration {
    let start = thread_cpu_or_wall_time();
    let preset = parse_kpp(bytes).expect("parses");
    let elapsed = thread_cpu_or_wall_time() - start;
    assert_eq!(preset.name, "crafted");
    elapsed
}

fn assert_linear(what: &str, max_slowdown: u32, crafted: &[u8], baseline: &[u8]) {
    assert_eq!(crafted.len(), baseline.len(), "{what}: baseline size");
    assert_slowdown(what, max_slowdown, crafted, baseline, 1);
}

fn assert_slowdown(
    what: &str,
    max_slowdown: u32,
    crafted: &[u8],
    baseline: &[u8],
    baseline_parses: usize,
) {
    let _alone = TIMING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut baseline_time = Duration::MAX;
    let mut crafted_time = Duration::MAX;
    for _ in 0..ROUNDS {
        baseline_time = baseline_time.min((0..baseline_parses).map(|_| parse_time(baseline)).sum());
        crafted_time = crafted_time.min(parse_time(crafted));
    }
    assert!(
        crafted_time < max_slowdown * baseline_time,
        "{what} took {crafted_time:?}, {baseline_parses} baseline parses {baseline_time:?}"
    );
}

fn assert_linear_in_chunks(what: &str, chunk: impl Fn(usize) -> Vec<u8>) {
    let file = |chunks| {
        let chunks: Vec<_> = (0..chunks).flat_map(&chunk).collect();
        kpp(&[&chunks, &good_preset()])
    };
    assert_slowdown(
        &format!("{} {what}", GROWTH * CHUNKS),
        GROWTH_MAX_SLOWDOWN,
        &file(GROWTH * CHUNKS),
        &file(CHUNKS),
        GROWTH,
    );
}

#[test]
#[cfg_attr(not(any(unix, debug_assertions)), ignore = "needs a thread CPU clock")]
fn empty_fixed_huffman_blocks_inflate_in_linear_time() {
    let crafted = empty_blocks_then_preset(fixed_empty, 256 << 10);
    assert_linear(
        "a zTXt preset of empty fixed-Huffman blocks",
        ONE_STREAM_MAX_SLOWDOWN,
        &kpp(&[&ztxt("preset", &crafted)]),
        &kpp(&[&ztxt("preset", &spaced_preset(crafted.len()))]),
    );
}

#[test]
#[cfg_attr(not(unix), ignore = "needs a thread CPU clock")]
fn empty_dynamic_huffman_blocks_inflate_in_linear_time() {
    let crafted = empty_blocks_then_preset(dynamic_empty, 384 << 10);
    assert_linear(
        "a zTXt preset of empty dynamic-Huffman blocks",
        ONE_STREAM_MAX_SLOWDOWN,
        &kpp(&[&ztxt("preset", &crafted)]),
        &kpp(&[&ztxt("preset", &spaced_preset(crafted.len()))]),
    );
}

#[test]
#[cfg_attr(not(any(unix, debug_assertions)), ignore = "needs a thread CPU clock")]
fn many_empty_presets_inflate_in_linear_time() {
    // zlib's own stream of no bytes: one empty fixed-Huffman block.
    const EMPTY: [u8; 8] = [0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01];
    let texts = |keyword| {
        let one = ztxt(keyword, &EMPTY);
        one.repeat((8 << 20) / one.len())
    };
    assert_linear(
        "empty zTXt presets",
        EMPTY_STREAMS_MAX_SLOWDOWN,
        &kpp(&[&texts("preset"), &good_preset()]),
        &kpp(&[&texts(UNINFLATED_KEYWORD), &good_preset()]),
    );
}

#[test]
#[cfg_attr(not(unix), ignore = "needs a thread CPU clock")]
fn many_corrupt_presets_after_a_good_one_inflate_in_linear_time() {
    let texts = |keyword| {
        let one = ztxt(keyword, &[]);
        one.repeat((16 << 20) / one.len())
    };
    assert_linear(
        "corrupt zTXt presets after a good one",
        CORRUPT_STREAMS_MAX_SLOWDOWN,
        &kpp(&[&good_preset(), &texts("preset")]),
        &kpp(&[&good_preset(), &texts(UNINFLATED_KEYWORD)]),
    );
}

fn unsorted(i: usize) -> String {
    format!("{:06}", i * 20_021 % (GROWTH * CHUNKS))
}

#[test]
fn many_unread_chunks_are_walked_in_linear_time() {
    let cases = [
        (b"tEXt", false),
        (b"zTXt", false),
        (b"iTXt", false),
        (b"prVt", false),
        (b"tEXt", true),
        (b"zTXt", true),
        (b"iTXt", true),
    ];
    for (kind, wrong_crc) in cases {
        let crc = if wrong_crc { " with a wrong CRC" } else { "" };
        let what = format!("unread {} chunks{crc}", kind.escape_ascii());
        assert_linear_in_chunks(&what, |i| {
            let mut chunk = text_chunk(kind, &format!("{i:06}"), &[]);
            *chunk.last_mut().expect("a CRC") ^= u8::from(wrong_crc);
            chunk
        });
    }

    assert_linear_in_chunks("unread chunks in no sorted order", |i| {
        let kind = [b"tEXt", b"zTXt", b"iTXt", b"prVt"][i % 4];
        text_chunk(kind, &unsorted(i), &[])
    });

    let no_end = |i| format!("{i:06}").into_bytes();
    let over_79_bytes = |i| format!("{i:080}\0").into_bytes();
    type Data = fn(usize) -> Vec<u8>;
    let dropped: [(_, _, Data); 5] = [
        (b"tEXt", "under 2 bytes", |i| vec![i as u8]),
        (b"zTXt", "whose keyword has no end", no_end),
        (b"iTXt", "whose keyword has no end", no_end),
        (b"zTXt", "whose keyword is over 79 bytes", over_79_bytes),
        (b"iTXt", "whose keyword is over 79 bytes", over_79_bytes),
    ];
    for (kind, fault, data) in dropped {
        let what = format!("{} chunks {fault}", kind.escape_ascii());
        assert_linear_in_chunks(&what, |i| png_chunk(kind, &data(i)));
    }
}

#[test]
fn many_distinct_presets_inflate_in_linear_time() {
    assert_linear_in_chunks("distinct valid zTXt presets", |i| {
        ztxt("preset", &zlib_stored(unsorted(i).as_bytes()))
    });
    assert_linear_in_chunks("distinct corrupt zTXt presets", |i| {
        ztxt("preset", unsorted(i).as_bytes())
    });
    assert_linear_in_chunks(
        "distinct zTXt presets with a wrong checksum after a good one",
        |i| {
            if i == 0 {
                return good_preset();
            }
            let mut stream = zlib_stored(unsorted(i).as_bytes());
            *stream.last_mut().expect("a checksum") ^= 1;
            ztxt("preset", &stream)
        },
    );
}
