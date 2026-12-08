//! A zlib tip (compression 2) allocates no more than it can hold: neither the
//! declared size of a short stream nor the inflated size of a long one.
mod counting_alloc;

use brushkit_abr::{parse_abr, parse_abr_all_deferred_without_patterns};
use counting_alloc::{live, peak, reset_peak};
use flate2::{write::ZlibEncoder, Compression};
use std::io::Write;

const LIMIT: usize = 4 << 20;

/// A v6 subversion-2 `.abr` with one zlib tip. The entry puts its rect at
/// byte 301, the only place the parser looks for a zlib tip.
fn zlib_abr(width: u32, height: u32, inflates_to: usize) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    let chunk = vec![0u8; 1 << 16];
    let mut left = inflates_to;
    while left > 0 {
        let n = left.min(chunk.len());
        encoder.write_all(&chunk[..n]).unwrap();
        left -= n;
    }
    let mut entry = vec![0u8; 301];
    for bound in [0, 0, height as i32, width as i32] {
        entry.extend_from_slice(&bound.to_be_bytes());
    }
    entry.extend_from_slice(&8u16.to_be_bytes());
    entry.push(2);
    entry.extend(encoder.finish().unwrap());
    let mut payload = (entry.len() as u32).to_be_bytes().to_vec();
    payload.extend(entry);
    payload.resize(payload.len().next_multiple_of(4), 0);

    let mut file = Vec::new();
    file.extend_from_slice(&6u16.to_be_bytes());
    file.extend_from_slice(&2u16.to_be_bytes());
    file.extend_from_slice(b"8BIMsamp");
    file.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    file.extend(payload);
    file
}

/// Peak growth, in bytes, while `f` runs. The result is dropped inside.
fn peak_of<T>(f: impl FnOnce() -> T) -> usize {
    let before = live();
    reset_peak();
    drop(f());
    peak() - before
}

#[test]
fn a_zlib_tip_allocates_at_most_what_its_stream_and_size_allow() {
    // 64 MiB of output behind a 1x1 tip: only the tip's byte is kept.
    let long = zlib_abr(1, 1, 64 << 20);
    // 1 KiB of output behind a 64 MiB tip: the reservation follows the input.
    let short = zlib_abr(8192, 8192, 1024);
    for (name, bytes) in [("long stream", &long), ("short stream", &short)] {
        let eager = peak_of(|| parse_abr(bytes));
        let deferred = parse_abr_all_deferred_without_patterns(bytes).unwrap();
        let decode = peak_of(|| deferred.decode_tip(0));
        assert!(
            eager <= LIMIT && decode <= LIMIT,
            "{name}: parse_abr peak {eager}, decode_tip peak {decode}, limit {LIMIT}"
        );
    }
}
