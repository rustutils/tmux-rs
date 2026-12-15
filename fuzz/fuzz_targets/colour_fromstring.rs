#![no_main]

mod sandbox;

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    sandbox::enable("colour_fromstring");

    // Colour::parse takes &str, so we need valid UTF-8.
    if let Ok(s) = std::str::from_utf8(data) {
        // Returns a colour or None on error. Either is fine.
        let _ = tmux_rs_new::Colour::parse(s);
    }
});
