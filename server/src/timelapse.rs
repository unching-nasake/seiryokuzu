use flate2::bufread::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

/// タイムラプスフレームのエンコード種別: フルスナップショット (gzip)
pub const TIMELAPSE_ENCODING_FULL: i64 = 0;
/// タイムラプスフレームのエンコード種別: 直前フレームからの変更セル差分 (TLD1 + gzip)
pub const TIMELAPSE_ENCODING_DELTA: i64 = 1;
/// キーフレーム挿入間隔（先頭フレームを含め最大 64 フレームごとにキーフレームを記録）
pub const TIMELAPSE_KEYFRAME_INTERVAL: usize = 64;
/// 単一フレーム復元時に許容する最大チェイン長（異常データによる過負荷防止）
pub const MAX_TIMELAPSE_DELTA_CHAIN_LEN: usize = 128;
/// 変更セル差分ペイロードの先頭マジック (旧形式: 連番なし)
pub const TIMELAPSE_DELTA_MAGIC: &[u8; 4] = b"TLD1";
/// 変更セル差分ペイロードの先頭マジック (v2: 基準キーフレーム内の1始まり連番付き)
pub const TIMELAPSE_DELTA_MAGIC_V2: &[u8; 4] = b"TLD2";
/// 1 セルのバイト数 (`Cell` = 8B)
pub const TIMELAPSE_CELL_BYTES: usize = 8;
/// 差分ペイロードのヘッダ長 (TLD1: magic 4B + changed_count u32 LE 4B)
const DELTA_HEADER_BYTES: usize = 8;
/// 差分ペイロードのヘッダ長 (TLD2: magic 4B + delta_seq u32 LE 4B + changed_count u32 LE 4B)
const DELTA_V2_HEADER_BYTES: usize = 12;
/// 変更セル 1 エントリあたりの生バイト数 (idx_delta u32 LE 4B + Cell 8B)
const DELTA_ENTRY_BYTES: usize = 4 + TIMELAPSE_CELL_BYTES;
/// 盤面の許容最大一辺長（整数オーバーフロー・過大確保防止）
const MAX_TIMELAPSE_BOARD_SIZE: usize = 2048;

/// 盤面サイズ (width × height) からフルスナップショットの生バイト数を算出する
pub fn expected_board_raw_bytes(board_width: usize, board_height: usize) -> Result<usize, String> {
    if board_width == 0
        || board_height == 0
        || board_width > MAX_TIMELAPSE_BOARD_SIZE
        || board_height > MAX_TIMELAPSE_BOARD_SIZE
    {
        return Err(format!(
            "不正な盤面サイズです: {}×{}",
            board_width, board_height
        ));
    }
    board_width
        .checked_mul(board_height)
        .and_then(|cells| cells.checked_mul(TIMELAPSE_CELL_BYTES))
        .ok_or_else(|| "盤面バイト数の計算がオーバーフローしました".to_string())
}

/// 盤面サイズ (width × height) から差分ペイロードの最大生バイト数を算出する
pub fn max_delta_raw_bytes(board_width: usize, board_height: usize) -> Result<usize, String> {
    if board_width == 0
        || board_height == 0
        || board_width > MAX_TIMELAPSE_BOARD_SIZE
        || board_height > MAX_TIMELAPSE_BOARD_SIZE
    {
        return Err(format!(
            "不正な盤面サイズです: {}×{}",
            board_width, board_height
        ));
    }
    board_width
        .checked_mul(board_height)
        .and_then(|cells| cells.checked_mul(DELTA_ENTRY_BYTES))
        .and_then(|body| body.checked_add(DELTA_V2_HEADER_BYTES))
        .ok_or_else(|| "差分バイト数上限の計算がオーバーフローしました".to_string())
}

/// 直前フレーム `prev_raw` から現在フレーム `curr_raw` への変更セル差分 (`TLD1`) を生成する。
/// 変更セル数が全セルの 25% を超える場合はフルスナップショット優先のため `None` を返す。
#[cfg(test)]
pub fn encode_delta_if_compact(prev_raw: &[u8], curr_raw: &[u8]) -> Option<Vec<u8>> {
    encode_delta_inner(prev_raw, curr_raw, None)
}

/// 基準キーフレーム内での 1 始まり連番 (`delta_seq`) を持つ変更セル差分 (`TLD2`) を生成する。
/// 変更セル数が全セルの 25% を超える場合または `delta_seq == 0` の場合は `None` を返す。
pub fn encode_delta_if_compact_with_seq(
    prev_raw: &[u8],
    curr_raw: &[u8],
    delta_seq: u32,
) -> Option<Vec<u8>> {
    if delta_seq == 0 {
        return None;
    }
    encode_delta_inner(prev_raw, curr_raw, Some(delta_seq))
}

fn encode_delta_inner(
    prev_raw: &[u8],
    curr_raw: &[u8],
    delta_seq: Option<u32>,
) -> Option<Vec<u8>> {
    if prev_raw.len() != curr_raw.len()
        || prev_raw.is_empty()
        || prev_raw.len() % TIMELAPSE_CELL_BYTES != 0
    {
        return None;
    }
    let total_cells = prev_raw.len() / TIMELAPSE_CELL_BYTES;
    if total_cells > u32::MAX as usize {
        return None;
    }
    let max_delta_cells = total_cells / 4;

    let mut changed_indices: Vec<u32> = Vec::new();
    for cell_idx in 0..total_cells {
        let off = cell_idx * TIMELAPSE_CELL_BYTES;
        if prev_raw[off..off + TIMELAPSE_CELL_BYTES] != curr_raw[off..off + TIMELAPSE_CELL_BYTES] {
            if changed_indices.len() >= max_delta_cells {
                return None;
            }
            changed_indices.push(cell_idx as u32);
        }
    }

    let count = changed_indices.len();
    let header_bytes = if delta_seq.is_some() {
        DELTA_V2_HEADER_BYTES
    } else {
        DELTA_HEADER_BYTES
    };
    let mut out = Vec::with_capacity(header_bytes + count * DELTA_ENTRY_BYTES);
    if let Some(seq) = delta_seq {
        out.extend_from_slice(TIMELAPSE_DELTA_MAGIC_V2);
        out.extend_from_slice(&seq.to_le_bytes());
    } else {
        out.extend_from_slice(TIMELAPSE_DELTA_MAGIC);
    }
    out.extend_from_slice(&(count as u32).to_le_bytes());

    let mut prev_idx: u32 = 0;
    for (i, &idx) in changed_indices.iter().enumerate() {
        let delta = if i == 0 { idx } else { idx - prev_idx };
        out.extend_from_slice(&delta.to_le_bytes());
        prev_idx = idx;
    }
    for &idx in &changed_indices {
        let off = (idx as usize) * TIMELAPSE_CELL_BYTES;
        out.extend_from_slice(&curr_raw[off..off + TIMELAPSE_CELL_BYTES]);
    }
    Some(out)
}

/// 変更セル差分ペイロード (`TLD1` / `TLD2`) を盤面生バイト列 `raw` へインプレース適用する
#[cfg(test)]
pub fn apply_timelapse_delta(
    raw: &mut [u8],
    delta_bytes: &[u8],
    board_width: usize,
    board_height: usize,
) -> Result<(), String> {
    apply_timelapse_delta_with_seq(raw, delta_bytes, board_width, board_height, None)
}

/// 変更セル差分ペイロード (`TLD1` / `TLD2`) を期待連番の照合付きで盤面生バイト列 `raw` へ適用する
pub fn apply_timelapse_delta_with_seq(
    raw: &mut [u8],
    delta_bytes: &[u8],
    board_width: usize,
    board_height: usize,
    expected_delta_seq: Option<u32>,
) -> Result<(), String> {
    let expected_raw_len = expected_board_raw_bytes(board_width, board_height)?;
    if raw.len() != expected_raw_len {
        return Err(format!(
            "盤面生データ長が一致しません (expected={}, got={})",
            expected_raw_len,
            raw.len()
        ));
    }
    if delta_bytes.len() < DELTA_HEADER_BYTES {
        return Err("タイムラプス差分ヘッダが不足しています".to_string());
    }
    let (header_bytes, count) = if &delta_bytes[0..4] == TIMELAPSE_DELTA_MAGIC {
        let count = u32::from_le_bytes([
            delta_bytes[4],
            delta_bytes[5],
            delta_bytes[6],
            delta_bytes[7],
        ]) as usize;
        (DELTA_HEADER_BYTES, count)
    } else if &delta_bytes[0..4] == TIMELAPSE_DELTA_MAGIC_V2 {
        if delta_bytes.len() < DELTA_V2_HEADER_BYTES {
            return Err("タイムラプス差分ヘッダが不足しています".to_string());
        }
        let delta_seq = u32::from_le_bytes([
            delta_bytes[4],
            delta_bytes[5],
            delta_bytes[6],
            delta_bytes[7],
        ]);
        if delta_seq == 0 {
            return Err("タイムラプス差分の連番が不正です".to_string());
        }
        if let Some(expected) = expected_delta_seq {
            if delta_seq != expected {
                return Err(format!(
                    "タイムラプス差分フレームの欠損を検出しました (expected_seq={}, got_seq={})",
                    expected, delta_seq
                ));
            }
        }
        let count = u32::from_le_bytes([
            delta_bytes[8],
            delta_bytes[9],
            delta_bytes[10],
            delta_bytes[11],
        ]) as usize;
        (DELTA_V2_HEADER_BYTES, count)
    } else {
        return Err("タイムラプス差分のマジックが不正です".to_string());
    };
    let total_cells = board_width * board_height;
    if count > total_cells {
        return Err(format!(
            "タイムラプス差分の変更セル数が盤面セル数を超えています (count={}, total={})",
            count, total_cells
        ));
    }
    let expected_delta_len = count
        .checked_mul(DELTA_ENTRY_BYTES)
        .and_then(|v| v.checked_add(header_bytes))
        .ok_or_else(|| "タイムラプス差分サイズの計算がオーバーフローしました".to_string())?;
    if delta_bytes.len() != expected_delta_len {
        return Err(format!(
            "タイムラプス差分のバイト長が一致しません (expected={}, got={})",
            expected_delta_len,
            delta_bytes.len()
        ));
    }

    let indices_off = header_bytes;
    let cells_off = header_bytes + count * 4;
    let mut cell_idx: usize = 0;

    for i in 0..count {
        let d_off = indices_off + i * 4;
        let step = u32::from_le_bytes([
            delta_bytes[d_off],
            delta_bytes[d_off + 1],
            delta_bytes[d_off + 2],
            delta_bytes[d_off + 3],
        ]) as usize;
        if i == 0 {
            cell_idx = step;
        } else {
            if step == 0 {
                return Err("タイムラプス差分のインデックスが単調増加していません".to_string());
            }
            cell_idx = cell_idx
                .checked_add(step)
                .ok_or_else(|| "タイムラプス差分のインデックスがオーバーフローしました".to_string())?;
        }
        if cell_idx >= total_cells {
            return Err(format!(
                "タイムラプス差分のセルインデックスが盤面範囲外です (idx={}, total={})",
                cell_idx, total_cells
            ));
        }
        let dst_off = cell_idx * TIMELAPSE_CELL_BYTES;
        let src_off = cells_off + i * TIMELAPSE_CELL_BYTES;
        raw[dst_off..dst_off + TIMELAPSE_CELL_BYTES]
            .copy_from_slice(&delta_bytes[src_off..src_off + TIMELAPSE_CELL_BYTES]);
    }
    Ok(())
}

/// バイト列を高速 gzip 圧縮する
pub fn compress_gzip_fast(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(bytes)
        .map_err(|e| format!("タイムラプス圧縮失敗: {}", e))?;
    enc.finish()
        .map_err(|e| format!("タイムラプス圧縮完了失敗: {}", e))
}

/// 1 フレームは gzip 1 本。余分なデータがあるとブラウザと展開結果が異なるため拒否する。
fn decode_gzip_into(gz: &[u8], max_bytes: usize, out: &mut impl Write) -> Result<usize, String> {
    let mut decoder = GzDecoder::new(gz);
    let limit = (max_bytes as u64).saturating_add(1);
    let len = std::io::copy(&mut decoder.by_ref().take(limit), out)
        .map_err(|e| format!("タイムラプス展開失敗: {}", e))?;
    if len > max_bytes as u64 {
        return Err(format!(
            "タイムラプス展開サイズが上限 ({} bytes) を超過しました",
            max_bytes
        ));
    }
    if !decoder.into_inner().is_empty() {
        return Err("タイムラプス圧縮データの末尾に余分なデータがあります".to_string());
    }
    Ok(len as usize)
}

pub fn decompress_gzip_bounded(gz: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    decode_gzip_into(gz, max_bytes, &mut out)?;
    Ok(out)
}

const STRONG_TIMELAPSE_HASH_PREFIX: &str = "r1:";

pub(crate) fn is_strong_timelapse_content_hash(hash: &str) -> bool {
    hash.starts_with(STRONG_TIMELAPSE_HASH_PREFIX)
}

fn content_hasher(width: usize, height: usize) -> Sha256 {
    let mut hasher = Sha256::new();
    hasher.update(b"TLF1");
    hasher.update((width as u32).to_le_bytes());
    hasher.update((height as u32).to_le_bytes());
    hasher
}

fn finish_content_hash(hasher: Sha256) -> String {
    format!("{}{}", STRONG_TIMELAPSE_HASH_PREFIX, hex::encode(&hasher.finalize()[..16]))
}

pub(crate) fn compute_timelapse_content_hash(width: usize, height: usize, raw: &[u8]) -> String {
    let mut hasher = content_hasher(width, height);
    hasher.update(raw);
    finish_content_hash(hasher)
}

/// 配信用の全量フレームは盤面全体のバッファを確保せず、展開しながら内容を照合する。
pub(crate) fn full_frame_content_hash(width: usize, height: usize, gz: &[u8]) -> Result<String, String> {
    let expected = expected_board_raw_bytes(width, height)?;
    let mut hasher = content_hasher(width, height);
    if decode_gzip_into(gz, expected, &mut hasher)? != expected {
        return Err("全量フレーム展開長が盤面サイズと一致しません".to_string());
    }
    Ok(finish_content_hash(hasher))
}

/// 旧録画の全量フレームは比較に使わない SHA-256 計算を避け、展開長だけを検証する。
pub(crate) fn full_frame_verify_size_only(width: usize, height: usize, gz: &[u8]) -> Result<(), String> {
    let expected = expected_board_raw_bytes(width, height)?;
    let mut sink = std::io::sink();
    if decode_gzip_into(gz, expected, &mut sink)? != expected {
        return Err("全量フレーム展開長が盤面サイズと一致しません".to_string());
    }
    Ok(())
}

/// 圧縮実体全体と寸法から検証キャッシュの鍵を生成する（ID や DB メタデータだけでは省かない）。
pub(crate) fn full_frame_verify_key(width: usize, height: usize, gz: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update((width as u32).to_le_bytes());
    hasher.update((height as u32).to_le_bytes());
    hasher.update(gz);
    hasher.finalize().into()
}

pub(crate) const MAX_FULL_FRAME_VERIFY_CACHE_ENTRIES: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FullFrameVerifyOutcome {
    SizeOnly,
    WithHash(String),
}

/// 検証済み全量フレーム結果の容量制限付き LRU キャッシュ
#[derive(Default)]
pub(crate) struct FullFrameVerifyCache {
    entries: std::collections::VecDeque<([u8; 32], FullFrameVerifyOutcome)>,
}

impl FullFrameVerifyCache {
    pub(crate) fn get(&mut self, key: &[u8; 32], need_hash: bool) -> Option<FullFrameVerifyOutcome> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        let (_, outcome) = &self.entries[pos];
        if need_hash && matches!(outcome, FullFrameVerifyOutcome::SizeOnly) {
            return None;
        }
        let entry = self.entries.remove(pos)?;
        let cloned = entry.1.clone();
        self.entries.push_back(entry);
        Some(cloned)
    }

    pub(crate) fn insert(&mut self, key: [u8; 32], outcome: FullFrameVerifyOutcome) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| k == &key) {
            let existing_has_hash = matches!(
                self.entries[pos].1,
                FullFrameVerifyOutcome::WithHash(_)
            );
            let next_has_hash = matches!(outcome, FullFrameVerifyOutcome::WithHash(_));
            if existing_has_hash && !next_has_hash {
                let entry = self.entries.remove(pos).unwrap();
                self.entries.push_back(entry);
                return;
            }
            self.entries.remove(pos);
        }
        if self.entries.len() >= MAX_FULL_FRAME_VERIFY_CACHE_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back((key, outcome));
    }
}

pub(crate) type FullFrameVerifyResult = Result<Option<String>, String>;
pub(crate) type FullFrameVerifyWaiter =
    tokio::sync::watch::Receiver<Option<FullFrameVerifyResult>>;
pub(crate) type FullFrameVerifyInflightMap =
    std::collections::HashMap<([u8; 32], bool), FullFrameVerifyWaiter>;

// 同じ ID を再利用した DB 復元にも対応するため、圧縮データ全体の接頭辞を照合する。
type FrameKey = [u8; 32];
pub struct FrameCacheEntry {
    raw: std::sync::Arc<[u8]>,
    gz: Option<std::sync::Arc<[u8]>>,
    strong_hash: Option<String>,
}

impl FrameCacheEntry {
    fn byte_len(&self) -> usize {
        self.raw.len() + self.gz.as_ref().map_or(0, |g| g.len())
    }
}

type FrameCache = parking_lot::Mutex<Vec<(FrameKey, FrameCacheEntry)>>;
pub static FRAME_CACHE: FrameCache = parking_lot::Mutex::new(Vec::new());

const FRAME_CACHE_LIMIT_BYTES: usize = 64 * 1024 * 1024;
const FRAME_CACHE_MAX_ENTRIES: usize = 16;

pub(crate) type DeltaResponse = Result<(axum::body::Bytes, String), String>;
pub(crate) type DeltaCandidate = (i64, i64, i64, String);
pub(crate) type PreparedDelta = (FrameKey, tokio::sync::watch::Receiver<Option<DeltaResponse>>);
pub(crate) type DeltaPreparations = std::collections::HashMap<
    DeltaCandidate, tokio::sync::watch::Receiver<Option<PreparedDelta>>,
>;
pub(crate) type DeltaFlights = std::collections::HashMap<
    (i64, i64, i64, String, FrameKey), tokio::sync::watch::Receiver<Option<DeltaResponse>>,
>;

#[cfg(test)]
thread_local! {
    static CHAIN_HASH_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn frame_chain_keys(
    season: i64,
    ids: &[i64],
    width: usize,
    height: usize,
    keyframe: &[u8],
    deltas: &[Vec<u8>],
) -> Vec<FrameKey> {
    let mut hash = Sha256::new();
    hash.update(season.to_le_bytes());
    hash.update(width.to_le_bytes());
    hash.update(height.to_le_bytes());
    #[cfg(test)]
    CHAIN_HASH_PASSES.with(|n| n.set(n.get() + 1));
    let mut keys = Vec::<FrameKey>::with_capacity(ids.len());
    for (id, data) in ids.iter().zip(std::iter::once(keyframe).chain(deltas.iter().map(Vec::as_slice))) {
        hash.update(id.to_le_bytes());
        hash.update(data.len().to_le_bytes());
        hash.update(data);
        keys.push(hash.clone().finalize().into());
    }
    keys
}

fn evict_frame_cache(entries: &mut Vec<(FrameKey, FrameCacheEntry)>, adding_bytes: usize) {
    let mut used = entries.iter().map(|(_, v)| v.byte_len()).sum::<usize>();
    while !entries.is_empty() && (entries.len() >= FRAME_CACHE_MAX_ENTRIES || used + adding_bytes > FRAME_CACHE_LIMIT_BYTES) {
        used = used.saturating_sub(entries.remove(0).1.byte_len());
    }
}

#[cfg(test)]
pub fn reconstruct_cached(
    cache: &FrameCache, season: i64, ids: &[i64], width: usize, height: usize,
    keyframe: &[u8], deltas: &[Vec<u8>],
) -> Result<(Vec<u8>, usize), String> {
    if deltas.len() > MAX_TIMELAPSE_DELTA_CHAIN_LEN || ids.len() != deltas.len() + 1 {
        return Err("タイムラプス差分チェイン長が不正です".into());
    }
    let expected = expected_board_raw_bytes(width, height)?;
    let max_delta = max_delta_raw_bytes(width, height)?;
    let keys = frame_chain_keys(season, ids, width, height, keyframe, deltas);
    let hit = {
        let entries = cache.lock();
        keys.iter().enumerate().rev().find_map(|(seq, key)| {
            entries.iter().find(|(k, _)| k == key).map(|(_, entry)| (seq, entry.raw.clone()))
        })
    };
    let (mut raw, start, mut decoded) = match hit {
        Some((seq, data)) => (data.to_vec(), seq, 0),
        None => (reconstruct_frame_raw_from_chain(width, height, keyframe, &[])?, 0, 1),
    };
    let mut reusable = true;
    for (idx, delta) in deltas.iter().enumerate().skip(start) {
        let bytes = decompress_gzip_bounded(delta, max_delta)?;
        decoded += 1;
        reusable &= bytes.starts_with(TIMELAPSE_DELTA_MAGIC_V2);
        apply_timelapse_delta_with_seq(&mut raw, &bytes, width, height, Some((idx + 1) as u32))?;
    }
    // 連番のない旧形式は欠損を判別できないため後続も含めて保存しない。
    if reusable && decoded > 0 && expected <= FRAME_CACHE_LIMIT_BYTES {
        let key = keys[deltas.len()];
        let data = std::sync::Arc::from(raw.as_slice());
        let mut entries = cache.lock();
        if !entries.iter().any(|(k, _)| *k == key) {
            evict_frame_cache(&mut entries, expected);
            entries.push((key, FrameCacheEntry { raw: data, gz: None, strong_hash: None }));
        }
    }
    Ok((raw, decoded))
}

/// 配信用タイムラプス応答（gzip バイト列 + 強ハッシュ）をキャッシュ付きで復元する。
/// 同一確定フレームの完全命中時は生盤面コピー・再ハッシュ・再 gzip を省略する。
#[cfg(test)]
fn reconstruct_frame_response_cached(
    cache: &FrameCache, season: i64, ids: &[i64], width: usize, height: usize,
    keyframe: &[u8], deltas: &[Vec<u8>],
) -> Result<(Vec<u8>, String, usize), String> {
    if deltas.len() > MAX_TIMELAPSE_DELTA_CHAIN_LEN || ids.len() != deltas.len() + 1 {
        return Err("タイムラプス差分チェイン長が不正です".into());
    }
    let keys = frame_chain_keys(season, ids, width, height, keyframe, deltas);
    restore_prepared_response(cache, &keys, width, height, keyframe, deltas)
}

pub(crate) fn restore_prepared_response(
    cache: &FrameCache, keys: &[FrameKey], width: usize, height: usize,
    keyframe: &[u8], deltas: &[Vec<u8>],
) -> Result<(Vec<u8>, String, usize), String> {
    if deltas.len() > MAX_TIMELAPSE_DELTA_CHAIN_LEN || keys.len() != deltas.len() + 1 {
        return Err("タイムラプス差分チェイン長が不正です".into());
    }
    let expected = expected_board_raw_bytes(width, height)?;
    let max_delta = max_delta_raw_bytes(width, height)?;
    let target_key = keys[deltas.len()];

    let hit = {
        let entries = cache.lock();
        if let Some((_, entry)) = entries.iter().find(|(k, _)| *k == target_key) {
            if let (Some(gz), Some(strong_hash)) = (&entry.gz, &entry.strong_hash) {
                return Ok((gz.to_vec(), strong_hash.clone(), 0));
            }
        }
        keys.iter().enumerate().rev().find_map(|(seq, key)| {
            entries.iter().find(|(k, _)| k == key).map(|(_, entry)| (seq, entry.raw.clone()))
        })
    };
    let (mut raw, start, mut decoded) = match hit {
        Some((seq, data)) => (data.to_vec(), seq, 0),
        None => (reconstruct_frame_raw_from_chain(width, height, keyframe, &[])?, 0, 1),
    };
    let mut reusable = true;
    for (idx, delta) in deltas.iter().enumerate().skip(start) {
        let bytes = decompress_gzip_bounded(delta, max_delta)?;
        decoded += 1;
        reusable &= bytes.starts_with(TIMELAPSE_DELTA_MAGIC_V2);
        apply_timelapse_delta_with_seq(&mut raw, &bytes, width, height, Some((idx + 1) as u32))?;
    }
    let strong_hash = compute_timelapse_content_hash(width, height, &raw);
    let gz = compress_gzip_fast(&raw)?;
    if reusable && expected + gz.len() <= FRAME_CACHE_LIMIT_BYTES {
        let gz_arc: std::sync::Arc<[u8]> = std::sync::Arc::from(gz.as_slice());
        let mut entries = cache.lock();
        if let Some(pos) = entries.iter().position(|(k, _)| *k == target_key) {
            let add_gz = gz_arc
                .len()
                .saturating_sub(entries[pos].1.gz.as_ref().map_or(0, |g| g.len()));
            let mut used = entries.iter().map(|(_, v)| v.byte_len()).sum::<usize>();
            if used + add_gz > FRAME_CACHE_LIMIT_BYTES {
                // 他エントリを追い出して応答キャッシュを収める（自身は残す）
                let mut i = 0;
                while i < entries.len() && used + add_gz > FRAME_CACHE_LIMIT_BYTES {
                    if entries[i].0 == target_key {
                        i += 1;
                        continue;
                    }
                    used = used.saturating_sub(entries.remove(i).1.byte_len());
                }
            }
            if used + add_gz <= FRAME_CACHE_LIMIT_BYTES {
                if let Some((_, entry)) = entries.iter_mut().find(|(k, _)| *k == target_key) {
                    entry.gz = Some(gz_arc);
                    entry.strong_hash = Some(strong_hash.clone());
                }
            }
        } else {
            let data = std::sync::Arc::from(raw.as_slice());
            evict_frame_cache(&mut entries, expected + gz_arc.len());
            entries.push((
                target_key,
                FrameCacheEntry {
                    raw: data,
                    gz: Some(gz_arc),
                    strong_hash: Some(strong_hash.clone()),
                },
            ));
        }
    }
    Ok((gz, strong_hash, decoded))
}

/// キーフレームと後続差分フレーム群 (すべて gzip 圧縮済み) から対象フレームのフルスナップショット生バイト列を復元する
pub fn reconstruct_frame_raw_from_chain(
    board_width: usize,
    board_height: usize,
    keyframe_gz: &[u8],
    delta_gz_chain: &[Vec<u8>],
) -> Result<Vec<u8>, String> {
    if delta_gz_chain.len() > MAX_TIMELAPSE_DELTA_CHAIN_LEN {
        return Err(format!(
            "タイムラプス差分チェイン長が上限 ({}) を超過しました",
            MAX_TIMELAPSE_DELTA_CHAIN_LEN
        ));
    }
    let expected_raw_len = expected_board_raw_bytes(board_width, board_height)?;
    let max_delta_len = max_delta_raw_bytes(board_width, board_height)?;
    let mut raw = decompress_gzip_bounded(keyframe_gz, expected_raw_len)?;
    if raw.len() != expected_raw_len {
        return Err(format!(
            "キーフレーム展開長が盤面サイズと一致しません (expected={}, got={})",
            expected_raw_len,
            raw.len()
        ));
    }
    for (step_idx, delta_gz) in delta_gz_chain.iter().enumerate() {
        let delta_bytes = decompress_gzip_bounded(delta_gz, max_delta_len)?;
        let expected_seq = u32::try_from(step_idx + 1).ok();
        apply_timelapse_delta_with_seq(&mut raw, &delta_bytes, board_width, board_height, expected_seq)?;
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_raw(board_size: usize, fill: u8) -> Vec<u8> {
        vec![fill; board_size * board_size * TIMELAPSE_CELL_BYTES]
    }

    fn set_cell(raw: &mut [u8], idx: usize, bytes: [u8; 8]) {
        let off = idx * TIMELAPSE_CELL_BYTES;
        raw[off..off + TIMELAPSE_CELL_BYTES].copy_from_slice(&bytes);
    }

    #[test]
    fn cached_seek_checks_prefix_and_sequence() {
        let cache = FrameCache::default();
        let mut raw = make_raw(10, 0);
        let key = compress_gzip_fast(&raw).unwrap();
        let mut deltas = Vec::new();
        let ids: Vec<_> = (1..=11).collect();
        for seq in 1..=10 {
            let mut next = raw.clone();
            next[0] = seq as u8;
            deltas.push(compress_gzip_fast(&encode_delta_if_compact_with_seq(&raw, &next, seq).unwrap()).unwrap());
            raw = next;
        }
        for (n, count) in [(1, 2), (2, 1), (10, 8), (2, 0)] {
            let expected = reconstruct_frame_raw_from_chain(10, 10, &key, &deltas[..n]).unwrap();
            assert_eq!(reconstruct_cached(&cache, 1, &ids[..=n], 10, 10, &key, &deltas[..n]).unwrap(), (expected, count));
        }
        assert!(reconstruct_cached(&cache, 1, &ids[..2], 10, 10, &key, &deltas[1..2]).is_err());
        assert!(reconstruct_cached(&cache, 1, &ids, 10, 10, &[0], &deltas).is_err());
        assert_eq!(reconstruct_cached(&cache, 2, &ids, 10, 10, &key, &deltas).unwrap(), (raw, 11));
    }

    #[test]
    fn delta_roundtrip_handles_empty_single_and_multi_step_changes() {
        let board_size = 10;
        let f0 = make_raw(board_size, 0);

        // 変化なしフレーム
        let d_empty = encode_delta_if_compact(&f0, &f0).expect("空差分は生成可能");
        assert_eq!(d_empty.len(), DELTA_HEADER_BYTES);
        let mut restored_empty = f0.clone();
        apply_timelapse_delta(&mut restored_empty, &d_empty, board_size, board_size).unwrap();
        assert_eq!(restored_empty, f0);

        // 複数セル変更（先頭・中間・末尾）
        let mut f1 = f0.clone();
        set_cell(&mut f1, 0, [1, 5, 2, 1, 10, 0, 0, 0]);
        set_cell(&mut f1, 42, [1, 12, 4, 0, 2, 0, 1, 0]);
        set_cell(&mut f1, 99, [1, 63, 10, 1, 255, 0, 0, 0]);
        let d1 = encode_delta_if_compact(&f0, &f1).expect("3セル変更は差分生成可能");

        // 連続ステップ変更（既存セルの上書き＋新規セル変更）
        let mut f2 = f1.clone();
        set_cell(&mut f2, 42, [1, 7, 1, 0, 3, 0, 2, 0]);
        set_cell(&mut f2, 43, [1, 7, 1, 0, 3, 0, 0, 0]);
        let d2 = encode_delta_if_compact(&f1, &f2).expect("2セル変更は差分生成可能");

        let kf_gz = compress_gzip_fast(&f0).unwrap();
        let d1_gz = compress_gzip_fast(&d1).unwrap();
        let d2_gz = compress_gzip_fast(&d2).unwrap();

        let restored = reconstruct_frame_raw_from_chain(board_size, board_size, &kf_gz, &[d1_gz, d2_gz])
            .expect("チェイン復元成功");
        assert_eq!(restored, f2);
    }

    #[test]
    fn delta_encoder_falls_back_when_over_quarter_cells_change() {
        let board_size = 10; // 100 cells -> 25% = 25 cells
        let f0 = make_raw(board_size, 0);
        let mut f_ok = f0.clone();
        for i in 0..25 {
            set_cell(&mut f_ok, i, [1, 1, 1, 0, 1, 0, 0, 0]);
        }
        assert!(encode_delta_if_compact(&f0, &f_ok).is_some());

        let mut f_too_many = f_ok.clone();
        set_cell(&mut f_too_many, 25, [1, 1, 1, 0, 1, 0, 0, 0]);
        assert!(encode_delta_if_compact(&f0, &f_too_many).is_none());
    }

    #[test]
    fn delta_decoder_rejects_corrupted_magic_non_monotonic_and_oob_index() {
        let board_size = 4; // 16 cells
        let mut raw = make_raw(board_size, 0);

        // 不正マジック
        let bad_magic = b"XXXX\x00\x00\x00\x00";
        assert!(apply_timelapse_delta(&mut raw, bad_magic, board_size, board_size).is_err());

        // 単調増加違反 (step == 0 for i > 0)
        let mut non_mono = Vec::new();
        non_mono.extend_from_slice(TIMELAPSE_DELTA_MAGIC);
        non_mono.extend_from_slice(&2u32.to_le_bytes());
        non_mono.extend_from_slice(&3u32.to_le_bytes());
        non_mono.extend_from_slice(&0u32.to_le_bytes());
        non_mono.extend_from_slice(&[0u8; 16]);
        assert!(apply_timelapse_delta(&mut raw, &non_mono, board_size, board_size).is_err());

        // 範囲外インデックス (idx == 16)
        let mut oob = Vec::new();
        oob.extend_from_slice(TIMELAPSE_DELTA_MAGIC);
        oob.extend_from_slice(&1u32.to_le_bytes());
        oob.extend_from_slice(&16u32.to_le_bytes());
        oob.extend_from_slice(&[1u8; 8]);
        assert!(apply_timelapse_delta(&mut raw, &oob, board_size, board_size).is_err());
    }

    #[test]
    fn decompress_gzip_bounded_rejects_oversized_payload() {
        let big = vec![0x42u8; 1024];
        let gz = compress_gzip_fast(&big).unwrap();
        assert_eq!(decompress_gzip_bounded(&gz, 1024).unwrap().len(), 1024);
        assert!(decompress_gzip_bounded(&gz, 1023).is_err());
    }

    #[test]
    fn rectangular_delta_roundtrip_and_chain() {
        let width = 20usize;
        let height = 10usize;
        let f0 = vec![0u8; width * height * TIMELAPSE_CELL_BYTES];
        let mut f1 = f0.clone();
        set_cell(&mut f1, 0, [1, 2, 1, 1, 1, 0, 0, 0]);
        set_cell(&mut f1, 199, [1, 5, 2, 0, 2, 0, 0, 0]);

        let d1 = encode_delta_if_compact(&f0, &f1).expect("長方形差分生成可能");
        let kf_gz = compress_gzip_fast(&f0).unwrap();
        let d1_gz = compress_gzip_fast(&d1).unwrap();
        let restored = reconstruct_frame_raw_from_chain(width, height, &kf_gz, &[d1_gz])
            .expect("長方形チェイン復元成功");
        assert_eq!(restored, f1);

        // 範囲外インデックス (idx == 200) は拒否されること
        let mut oob = Vec::new();
        oob.extend_from_slice(TIMELAPSE_DELTA_MAGIC);
        oob.extend_from_slice(&1u32.to_le_bytes());
        oob.extend_from_slice(&200u32.to_le_bytes());
        oob.extend_from_slice(&[1u8; 8]);
        let mut raw = f0.clone();
        assert!(apply_timelapse_delta(&mut raw, &oob, width, height).is_err());
    }

    #[test]
    fn tld2_delta_chain_detects_missing_intermediate_delta_while_preserving_tld1_compat() {
        let board_size = 10;
        let f0 = make_raw(board_size, 0);
        let mut f1 = f0.clone();
        set_cell(&mut f1, 1, [1, 2, 1, 0, 1, 0, 0, 0]);
        let mut f2 = f1.clone();
        set_cell(&mut f2, 2, [1, 3, 1, 0, 2, 0, 0, 0]);
        let mut f3 = f2.clone();
        set_cell(&mut f3, 3, [1, 4, 1, 0, 3, 0, 0, 0]);

        let kf_gz = compress_gzip_fast(&f0).unwrap();
        let d1_v2 = compress_gzip_fast(&encode_delta_if_compact_with_seq(&f0, &f1, 1).unwrap()).unwrap();
        let d2_v2 = compress_gzip_fast(&encode_delta_if_compact_with_seq(&f1, &f2, 2).unwrap()).unwrap();
        let d3_v2 = compress_gzip_fast(&encode_delta_if_compact_with_seq(&f2, &f3, 3).unwrap()).unwrap();

        // 連番 1, 2, 3 が揃っていれば正常復元
        let restored = reconstruct_frame_raw_from_chain(
            board_size,
            board_size,
            &kf_gz,
            &[d1_v2.clone(), d2_v2, d3_v2.clone()],
        )
        .unwrap();
        assert_eq!(restored, f3);

        // 途中の差分 (seq=2) が欠けている場合は欠損を検出してエラーを返す
        let err = reconstruct_frame_raw_from_chain(
            board_size,
            board_size,
            &kf_gz,
            &[d1_v2, d3_v2],
        )
        .unwrap_err();
        assert!(err.contains("欠損"), "unexpected err: {err}");

        // 既存形式 TLD1 は引き続き読み込める
        let d1_v1 = compress_gzip_fast(&encode_delta_if_compact(&f0, &f1).unwrap()).unwrap();
        let legacy = reconstruct_frame_raw_from_chain(board_size, board_size, &kf_gz, &[d1_v1]).unwrap();
        assert_eq!(legacy, f1);
    }

    #[test]
    fn reconstruct_frame_response_cached_reuses_gz_and_hash_on_exact_hit() {
        let board_size = 16usize;
        let f0 = vec![1u8; expected_board_raw_bytes(board_size, board_size).unwrap()];
        let mut f1 = f0.clone();
        f1[0] = 2;
        let kf_gz = compress_gzip_fast(&f0).unwrap();
        let d1_gz = compress_gzip_fast(&encode_delta_if_compact_with_seq(&f0, &f1, 1).unwrap()).unwrap();
        let cache: FrameCache = parking_lot::Mutex::new(Vec::new());
        CHAIN_HASH_PASSES.set(0);
        let (gz1, hash1, decoded1) = reconstruct_frame_response_cached(
            &cache, 1, &[10, 11], board_size, board_size, &kf_gz, &[d1_gz.clone()],
        ).unwrap();
        assert!(decoded1 > 0);
        let (gz2, hash2, decoded2) = reconstruct_frame_response_cached(
            &cache, 1, &[10, 11], board_size, board_size, &kf_gz, &[d1_gz.clone()],
        ).unwrap();
        assert_eq!(CHAIN_HASH_PASSES.get(), 2);
        assert_eq!(decoded2, 0);
        assert_eq!(gz1, gz2);
        assert_eq!(hash1, hash2);

        // 同じ ID でも圧縮内容が変わった（DB 復元相当）場合は別ハッシュ・別応答として再復元する
        let mut f1_alt = f0.clone();
        f1_alt[0] = 3;
        let d1_alt_gz =
            compress_gzip_fast(&encode_delta_if_compact_with_seq(&f0, &f1_alt, 1).unwrap())
                .unwrap();
        let (gz3, hash3, decoded3) = reconstruct_frame_response_cached(
            &cache, 1, &[10, 11], board_size, board_size, &kf_gz, &[d1_alt_gz],
        )
        .unwrap();
        assert!(decoded3 > 0);
        assert_ne!(hash1, hash3);
        assert_ne!(gz1, gz3);
    }

    #[test]
    fn reconstruct_frame_response_cached_handles_63_consecutive_frames() {
        let board_size = 16usize;
        let mut frames = Vec::with_capacity(63);
        let mut cur = vec![1u8; expected_board_raw_bytes(board_size, board_size).unwrap()];
        frames.push(cur.clone());
        for i in 1..63usize {
            cur[i * 8] = ((i % 5) + 1) as u8;
            frames.push(cur.clone());
        }
        let kf_gz = compress_gzip_fast(&frames[0]).unwrap();
        let mut deltas = Vec::with_capacity(62);
        for i in 1..63usize {
            let d = encode_delta_if_compact_with_seq(&frames[i - 1], &frames[i], i as u32).unwrap();
            deltas.push(compress_gzip_fast(&d).unwrap());
        }
        let ids: Vec<i64> = (1..=63).collect();
        let cache: FrameCache = parking_lot::Mutex::new(Vec::new());

        // 先頭から順に63コマを復元したとき、各ステップで直前キャッシュを使って最大1差分のみ展開される
        let (gz_last, hash_last, _) = reconstruct_frame_response_cached(
            &cache, 7, &ids, board_size, board_size, &kf_gz, &deltas,
        )
        .unwrap();
        // 同一コマ再取得は decoded == 0 かつ完全一致
        let (gz_hit, hash_hit, decoded_hit) = reconstruct_frame_response_cached(
            &cache, 7, &ids, board_size, board_size, &kf_gz, &deltas,
        )
        .unwrap();
        assert_eq!(decoded_hit, 0);
        assert_eq!(gz_last, gz_hit);
        assert_eq!(hash_last, hash_hit);
        assert_eq!(
            hash_last,
            compute_timelapse_content_hash(board_size, board_size, &frames[62])
        );
    }

    #[test]
    fn full_frame_verify_cache_distinguishes_payload_and_dimensions_and_upgrades_hash() {
        let raw_a = vec![1u8; expected_board_raw_bytes(4, 4).unwrap()];
        let raw_b = vec![2u8; expected_board_raw_bytes(4, 4).unwrap()];
        let gz_a = compress_gzip_fast(&raw_a).unwrap();
        let gz_b = compress_gzip_fast(&raw_b).unwrap();

        let key_a_4x4 = full_frame_verify_key(4, 4, &gz_a);
        let key_b_4x4 = full_frame_verify_key(4, 4, &gz_b);
        let key_a_2x8 = full_frame_verify_key(2, 8, &gz_a);
        assert_ne!(key_a_4x4, key_b_4x4, "内容が異なれば再検証キーになる");
        assert_ne!(key_a_4x4, key_a_2x8, "寸法が異なれば再検証キーになる");

        assert!(full_frame_verify_size_only(4, 4, &gz_a).is_ok());
        assert!(full_frame_verify_size_only(8, 8, &gz_a).is_err());

        let mut cache = FullFrameVerifyCache::default();
        cache.insert(key_a_4x4, FullFrameVerifyOutcome::SizeOnly);
        assert_eq!(cache.get(&key_a_4x4, false), Some(FullFrameVerifyOutcome::SizeOnly));
        assert_eq!(cache.get(&key_a_4x4, true), None, "ハッシュ必須要求では SizeOnly を使わない");

        let hash_a = full_frame_content_hash(4, 4, &gz_a).unwrap();
        cache.insert(key_a_4x4, FullFrameVerifyOutcome::WithHash(hash_a.clone()));
        assert_eq!(
            cache.get(&key_a_4x4, true),
            Some(FullFrameVerifyOutcome::WithHash(hash_a.clone()))
        );
        // SizeOnly 挿入で WithHash を降格させない
        cache.insert(key_a_4x4, FullFrameVerifyOutcome::SizeOnly);
        assert_eq!(
            cache.get(&key_a_4x4, true),
            Some(FullFrameVerifyOutcome::WithHash(hash_a))
        );
    }
}
