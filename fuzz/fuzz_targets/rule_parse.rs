#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        if s.len() <= 4096 {
            let _ = leviathan_strategy::compile_rule(s);
        }
    }
});
