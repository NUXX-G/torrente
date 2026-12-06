#![no_main]
use libfuzzer_sys::fuzz_target;
use torrente_bt::wire::{read_message, Handshake, Message};

fuzz_target!(|data: &[u8]| {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    rt.block_on(async {
        let mut r = data;
        while let Ok(m) = read_message(&mut r).await {
            let _ = Message::decode(m.encode().slice(4..));
        }
    });
    if data.len() >= 68 {
        let _ = Handshake::decode(data[..68].try_into().unwrap());
    }
});
