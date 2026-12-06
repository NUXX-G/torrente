#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = torrente_sam::parse_reply(s);
        let _ = torrente_sam::Destination::from_b64(s);
        let _ = torrente_sam::PrivateKey::from_b64(s);
        let _ = torrente_sam::b32_to_hash(s);
    }
    let _ = torrente_sam::Destination::from_bytes(data);
});
