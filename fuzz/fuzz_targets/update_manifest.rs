#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // The update manifest is attacker-controlled input parsed before any
    // signature verification. It must reject malformed input without panicking.
    let _ = meridian_update::manifest::validate(data);
});
