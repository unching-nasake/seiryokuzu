use super::*;

fn pool(threads: usize) -> rayon::ThreadPool {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap()
}

#[test]
fn encode_tick_matches_serial_blobs_and_snapshot_in_private_pools() {
    let mut board = Board::from_terrain(500, 500, &vec![1; 250_000]);
    let mut restored = Board::from_terrain(500, 500, &vec![1; 250_000]);
    // 3種類の ID 集合をずらし、各種類の抽出も並列化できる量にする。
    let cells: Vec<_> = (0..100).step_by(2).collect();
    let painters: Vec<_> = (1..100).step_by(2).collect();
    let dev: Vec<_> = (0..100).filter(|id| id % 3 != 1).collect();
    for id in 0..100 {
        let x = id % 10 * CHUNK_SIZE + id % CHUNK_SIZE;
        let y = id / 10 * CHUNK_SIZE + (id * 7) % CHUNK_SIZE;
        let idx = board.idx(x, y);
        if cells.contains(&id) {
            board.cells[idx].faction_id = id as u16 + 1;
            board.cells[idx].layers = 2;
        }
        if painters.contains(&id) {
            board.cell_painters[idx] = 0x1234_5600 + id as u32;
        }
        if dev.contains(&id) {
            board.cell_development[idx] = id as u8 + 1;
        }
    }

    let run = |threads| {
        pool(threads).install(|| {
            encode_tick(
                board.width,
                board.height,
                &board.cells,
                &board.cell_painters,
                &board.cell_development,
                (&cells, &painters, &dev),
                None,
            )
            .unwrap()
        })
    };
    let serial = run(1);
    let parallel = run(2);
    assert_eq!(serial.mode, SnapshotMode::Serial);
    assert_eq!(parallel.mode, SnapshotMode::Parallel);
    for (expected, left, right) in [
        (&cells, &serial.chunk_payloads, &parallel.chunk_payloads),
        (
            &painters,
            &serial.painter_chunk_payloads,
            &parallel.painter_chunk_payloads,
        ),
        (
            &dev,
            &serial.dev_chunk_payloads,
            &parallel.dev_chunk_payloads,
        ),
    ] {
        assert!(left.iter().map(|v| v.0).eq(expected.iter().copied()));
        assert_eq!(left, right);
    }
    for (id, bytes) in &parallel.chunk_payloads {
        restored.load_chunk_bytes(*id, bytes).unwrap();
    }
    for (id, bytes) in &parallel.painter_chunk_payloads {
        restored.load_painter_chunk_bytes(*id, bytes).unwrap();
    }
    for (id, bytes) in &parallel.dev_chunk_payloads {
        restored.load_development_chunk_bytes(*id, bytes).unwrap();
    }
    assert_eq!(restored.cells, board.cells);
    assert_eq!(restored.cell_painters, board.cell_painters);
    assert_eq!(restored.cell_development, board.cell_development);
    for encoded in [serial, parallel] {
        let raw = crate::timelapse::decompress_gzip_bounded(
            &encoded.tl_snapshot_gz,
            board.as_bytes_le().len(),
        )
        .unwrap();
        assert_eq!(raw, board.as_bytes_le().as_ref());
    }
}

#[test]
fn encode_tick_skips_join_for_cache_hits_and_empty_chunks() {
    let board = Board::from_terrain(500, 200, &vec![1; 100_000]);
    pool(2).install(|| {
        let mut empty = encode_tick(
            board.width,
            board.height,
            &board.cells,
            &board.cell_painters,
            &board.cell_development,
            (&[], &[], &[]),
            None,
        )
        .unwrap();
        assert_eq!(empty.mode, SnapshotMode::Serial);
        assert!(empty.chunk_payloads.is_empty());
        assert!(empty.painter_chunk_payloads.is_empty());
        assert!(empty.dev_chunk_payloads.is_empty());
        // gzip の MTIME を変え、再圧縮した同一内容との取り違えを検出する。
        empty.tl_snapshot_gz[4] ^= 1;
        let cached = encode_tick(
            board.width,
            board.height,
            &board.cells,
            &board.cell_painters,
            &board.cell_development,
            (&[0, 39], &[1], &[2]),
            Some(&empty.tl_snapshot_gz),
        )
        .unwrap();
        assert_eq!(cached.mode, SnapshotMode::Cached);
        assert_eq!(cached.tl_snapshot_gz, empty.tl_snapshot_gz);
        assert_eq!(cached.chunk_payloads.len(), 2);
        assert_eq!(cached.painter_chunk_payloads.len(), 1);
        assert_eq!(cached.dev_chunk_payloads.len(), 1);
    });
}
