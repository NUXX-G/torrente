#![no_main]
use libfuzzer_sys::fuzz_target;
use torrente_bt::Network;

fuzz_target!(|data: &[u8]| {
    let _ = torrente_bt::tracker::parse_announce_response(data, Network::I2p);
    let _ = torrente_bt::tracker::parse_announce_response(data, Network::Clear);
    if let Some((_, _, body)) = torrente_bt::udp_tracker::parse_header(data) {
        let _ = torrente_bt::udp_tracker::parse_connect(body);
        let _ = torrente_bt::udp_tracker::parse_announce(body);
        let _ = torrente_bt::udp_clear::parse_announce_ip(body, false);
        let _ = torrente_bt::udp_clear::parse_announce_ip(body, true);
    }
});
