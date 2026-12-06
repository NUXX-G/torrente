//! Benchmarks of the hot paths that do not depend on the network: bencode / metainfo
//! parsing, piece hashing, the piece picker and the wire codec.
//!
//! `cargo bench -p torrente-bt` (results in `target/criterion`).

use std::collections::HashSet;
use std::hint::black_box;

use bytes::Bytes;
use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use sha1::{Digest, Sha1};
use torrente_bt::bencode::{self, Value};
use torrente_bt::pieces::{Bitfield, BlockResult, PieceManager};
use torrente_bt::wire::Message;
use torrente_bt::Metainfo;

/// A multi-file torrent with `files` files of `file_len` bytes (256 KiB pieces).
fn sample_torrent(files: usize, file_len: u64) -> Vec<u8> {
    let pieces = (files as u64 * file_len).div_ceil(256 * 1024) as usize;
    let file_list = (0..files)
        .map(|i| {
            Value::dict([
                ("length", Value::Int(file_len as i64)),
                (
                    "path",
                    Value::List(vec![
                        Value::bytes("folder"),
                        Value::bytes(format!("file {i:05}.bin")),
                    ]),
                ),
            ])
        })
        .collect();
    let info = Value::dict([
        ("files", Value::List(file_list)),
        ("name", Value::bytes("bench set")),
        ("piece length", Value::Int(256 * 1024)),
        ("pieces", Value::Bytes(vec![7u8; pieces * 20])),
    ]);
    Value::dict([
        ("announce", Value::bytes("http://tracker.example.i2p/a")),
        ("info", info),
    ])
    .encode()
}

fn parsing(c: &mut Criterion) {
    let mut g = c.benchmark_group("parse");
    // ~1 GB in 10 files, and ~10 GB in 2000 files.
    for (files, file_len) in [(10usize, 100_000_000u64), (2_000, 5_000_000)] {
        let raw = sample_torrent(files, file_len);
        let pieces = (raw.len() / 20) / 1000 * 1000;
        g.throughput(Throughput::Bytes(raw.len() as u64));
        g.bench_with_input(
            BenchmarkId::new("bencode", format!("{files}f-{}k", pieces / 1000)),
            &raw,
            |b, raw| b.iter(|| bencode::decode(black_box(raw)).unwrap()),
        );
        g.bench_with_input(
            BenchmarkId::new("metainfo", format!("{files}f-{}k", pieces / 1000)),
            &raw,
            |b, raw| b.iter(|| Metainfo::from_bytes(black_box(raw)).unwrap()),
        );
    }
    g.finish();
}

fn hashing(c: &mut Criterion) {
    let mut g = c.benchmark_group("hash");
    for size in [256 * 1024usize, 4 * 1024 * 1024] {
        let data = vec![0xa5u8; size];
        g.throughput(Throughput::Bytes(size as u64));
        g.bench_with_input(BenchmarkId::new("sha1_piece", size), &data, |b, d| {
            b.iter(|| Sha1::digest(black_box(d)))
        });
    }
    g.finish();
}

fn picker(c: &mut Criterion) {
    let mut g = c.benchmark_group("picker");
    for n in [1_000u32, 20_000] {
        let piece_len = 256 * 1024u64;
        // A swarm of 30 peers with random halves of the torrent.
        let peers: Vec<Bitfield> = (0..30)
            .map(|p| {
                let mut bf = Bitfield::new(n);
                for i in 0..n {
                    if (i.wrapping_mul(2654435761).wrapping_add(p * 97)) % 2 == 0 {
                        bf.set(i);
                    }
                }
                bf
            })
            .collect();
        let fresh = || {
            let mut pm = PieceManager::new(n, piece_len, n as u64 * piece_len, 16 << 20);
            for bf in &peers {
                pm.peer_bitfield(bf);
            }
            pm
        };
        g.bench_function(BenchmarkId::new("pick_64_rarest", n), |b| {
            b.iter_batched(
                fresh,
                |mut pm| pm.pick(&peers[0], 64, false, &HashSet::new()),
                criterion::BatchSize::LargeInput,
            )
        });
        g.bench_function(BenchmarkId::new("pick_64_sequential", n), |b| {
            b.iter_batched(
                fresh,
                |mut pm| pm.pick(&peers[0], 64, true, &HashSet::new()),
                criterion::BatchSize::LargeInput,
            )
        });
        // Full cycle of one piece: pick its 16 blocks, receive them, complete.
        g.bench_function(BenchmarkId::new("piece_cycle", n), |b| {
            let block = vec![0u8; 16 * 1024];
            b.iter_batched(
                fresh,
                |mut pm| {
                    let reqs = pm.pick(&peers[0], 16, false, &HashSet::new());
                    let mut done = 0;
                    for r in reqs {
                        if let BlockResult::Complete(_) =
                            pm.on_block(r.piece, r.offset, &block[..r.len as usize])
                        {
                            done += 1;
                        }
                    }
                    done
                },
                criterion::BatchSize::LargeInput,
            )
        });
    }
    g.finish();
}

fn wire(c: &mut Criterion) {
    let mut g = c.benchmark_group("wire");
    let block = Bytes::from(vec![1u8; 16 * 1024]);
    let msg = Message::Piece {
        index: 7,
        begin: 16 * 1024,
        data: block.clone(),
    };
    let encoded = msg.encode();
    g.throughput(Throughput::Bytes(encoded.len() as u64));
    g.bench_function("encode_piece_16k", |b| b.iter(|| black_box(&msg).encode()));
    // `decode` takes the body after the 4-byte length prefix.
    let body = encoded.slice(4..);
    g.bench_function("decode_piece_16k", |b| {
        b.iter(|| Message::decode(black_box(body.clone())).unwrap())
    });
    g.finish();
}

criterion_group!(benches, parsing, hashing, picker, wire);
criterion_main!(benches);
