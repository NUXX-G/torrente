#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = torrente_bt::tracker::parse_announce_response(data);
    if let Some((_, _, body)) = torrente_bt::udp_tracker::parse_header(data) {
        let _ = torrente_bt::udp_tracker::parse_connect(body);
        let _ = torrente_bt::udp_tracker::parse_announce(body);
    }
});
