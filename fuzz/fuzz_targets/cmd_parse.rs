#![no_main]

mod sandbox;

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    sandbox::enable("cmd_parse");

    // Any bytes: the parser reads bytes, as 3.8's does.
    tmux_rs_new::cmd::parse::fuzz_cmd_parse(data);
});
