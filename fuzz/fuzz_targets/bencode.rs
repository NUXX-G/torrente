#![no_main]
use libfuzzer_sys::fuzz_target;
use torrente_bt::bencode;

fuzz_target!(|data: &[u8]| {
    if let Ok(v) = bencode::decode(data) {
        // Valid input must re-encode to something that decodes to the same value.
        let again = bencode::decode(&v.encode()).expect("re-encoded value decodes");
        assert_eq!(again, v);
    }
    let _ = bencode::decode_prefix(data, bencode::Limits::default());
});
