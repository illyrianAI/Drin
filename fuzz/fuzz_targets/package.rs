#![no_main]
//! `.dpx` bytes through the section walker and the complete install check (signature, manifest, imports, compile).
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = plugin_host::package::walk(data);
    let _ = plugin_host::package::parse(data);
    let _ = extensions::inspect_bytes(data.to_vec(), &[], &extensions::PolicyState::Absent);
});
