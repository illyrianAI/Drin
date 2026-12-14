#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = extensions::Manifest::parse(data);
    let _ = extensions::policy::parse(data);
});
