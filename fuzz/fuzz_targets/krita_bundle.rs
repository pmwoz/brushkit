#![no_main]
use libfuzzer_sys::fuzz_target;

mod krita_checks;

fuzz_target!(|data: &[u8]| krita_checks::bundle(data));
