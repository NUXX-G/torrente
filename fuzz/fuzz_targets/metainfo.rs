#![no_main]
use libfuzzer_sys::fuzz_target;
use torrente_bt::Metainfo;

fuzz_target!(|data: &[u8]| {
    if let Ok(m) = Metainfo::from_bytes(data) {
        // Invariants of any accepted torrent.
        assert!(m.total_length > 0);
        assert_eq!(m.num_pieces() as u64, m.total_length.div_ceil(m.piece_length));
        for f in &m.files {
            assert!(!f.path.is_absolute());
            assert!(f.path.components().all(|c| matches!(c, std::path::Component::Normal(_))));
        }
    }
    let _ = Metainfo::from_info_bytes(data);
});
