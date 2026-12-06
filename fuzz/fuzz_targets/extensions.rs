#![no_main]
use libfuzzer_sys::fuzz_target;
use torrente_bt::ext;

fuzz_target!(|data: &[u8]| {
    let _ = ext::parse_handshake(data);
    let _ = ext::MetadataMsg::decode(data);
    let _ = ext::decode_pex(data);
    let _ = ext::decode_dht_ports(data);
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = torrente_bt::Magnet::parse(s);
    }
});
