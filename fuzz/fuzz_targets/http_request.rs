#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(async {
        let mut r = tokio::io::BufReader::new(data);
        let _ = torrente_http::read_request(&mut r, torrente_http::Limits::default()).await;
    });
});
