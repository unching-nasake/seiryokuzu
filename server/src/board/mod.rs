mod action;
mod auto_paint;
mod cell;
mod cession;
mod economy;
mod encirclement;
mod rules;
mod secession;
#[cfg(test)]
mod tests;

pub use action::*;
pub use auto_paint::*;
pub use cell::{Cell, MAX_FACTION_ID};
pub use cession::*;
pub(crate) use cession::{for_each_adjacent_sea_region, is_cell_coastal_4};
pub use economy::*;
pub use encirclement::*;
pub use rules::*;

use cell::FactionChunkIndex;
use parking_lot::RwLock;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// 盤面全走査を rayon 並列実行する最小セル数閾値（500×500 以上で並列化）
pub const PARALLEL_SCAN_MIN_CELLS: usize = 100_000;
/// 盤面並列走査の標準チャンク行数
pub const PARALLEL_SCAN_ROWS_PER_CHUNK: usize = 25;

/// 盤面全走査を rayon 並列実行すべきか判定する（最小セル数閾値かつ複数スレッド有効時のみ）
#[inline]
pub fn should_use_parallel_scan(cell_count: usize) -> bool {
    cell_count >= PARALLEL_SCAN_MIN_CELLS && rayon::current_num_threads() > 1
}

/// 盤面の陸・海ビット列（cell.is_land()）から算出した軽量フィンガープリント
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerrainFingerprint {
    pub width: usize,
    pub height: usize,
    pub land_count: usize,
    pub hash_lo: u64,
    pub hash_hi: u64,
}

/// 盤面の `cell.is_land()` 列を1パスで走査して `TerrainFingerprint` と海域有無を算出するビルダー
pub struct TerrainFingerprintBuilder {
    width: usize,
    height: usize,
    has_sea: bool,
    land_count: usize,
    hash_lo: u64,
    hash_hi: u64,
    word: u64,
    bit: u32,
}

impl TerrainFingerprintBuilder {
    pub fn new(width: usize, height: usize, total: usize) -> Self {
        Self {
            width,
            height,
            has_sea: false,
            land_count: 0,
            hash_lo: 0xcbf29ce484222325 ^ (width as u64) ^ ((height as u64).rotate_left(17)),
            hash_hi: 0x9e3779b97f4a7c15 ^ (total as u64),
            word: 0,
            bit: 0,
        }
    }

    #[inline]
    pub fn push(&mut self, is_land: bool) {
        if is_land {
            self.land_count += 1;
            self.word |= 1u64 << self.bit;
        } else {
            self.has_sea = true;
        }
        self.bit += 1;
        if self.bit == 64 {
            self.hash_lo = (self.hash_lo ^ self.word).wrapping_mul(0x100000001b3);
            self.hash_hi = self.hash_hi.rotate_left(13) ^ self.word.wrapping_mul(0xbf58476d1ce4e5b9);
            self.hash_hi ^= self.hash_hi >> 30;
            self.word = 0;
            self.bit = 0;
        }
    }

    pub fn finish(mut self) -> (TerrainFingerprint, bool) {
        if self.bit > 0 {
            let tail = self.word ^ ((self.bit as u64) << 56);
            self.hash_lo = (self.hash_lo ^ tail).wrapping_mul(0x100000001b3);
            self.hash_hi = self.hash_hi.rotate_left(13) ^ tail.wrapping_mul(0xbf58476d1ce4e5b9);
            self.hash_hi ^= self.hash_hi >> 30;
        }
        (
            TerrainFingerprint {
                width: self.width,
                height: self.height,
                land_count: self.land_count,
                hash_lo: self.hash_lo,
                hash_hi: self.hash_hi,
            },
            self.has_sea,
        )
    }
}

/// 海域ラベリング（斜め1pxの陸壁を海がすり抜けないよう4近傍連結成分）
pub(crate) fn compute_sea_region_ids<T>(
    cells: &[T],
    width: usize,
    height: usize,
    is_land: impl Fn(&T) -> bool,
) -> Vec<u32> {
    let total = cells.len();
    let mut sea_region_id = vec![0u32; total];
    let mut next_sea_id: u32 = 0;
    let mut bfs_queue: VecDeque<usize> = VecDeque::new();
    for start in 0..total {
        if is_land(&cells[start]) || sea_region_id[start] != 0 {
            continue;
        }
        next_sea_id += 1;
        sea_region_id[start] = next_sea_id;
        bfs_queue.push_back(start);
        while let Some(idx) = bfs_queue.pop_front() {
            let x = idx % width;
            let y = idx / width;
            if x > 0 {
                let nidx = idx - 1;
                if sea_region_id[nidx] == 0 && !is_land(&cells[nidx]) {
                    sea_region_id[nidx] = next_sea_id;
                    bfs_queue.push_back(nidx);
                }
            }
            if x + 1 < width {
                let nidx = idx + 1;
                if sea_region_id[nidx] == 0 && !is_land(&cells[nidx]) {
                    sea_region_id[nidx] = next_sea_id;
                    bfs_queue.push_back(nidx);
                }
            }
            if y > 0 {
                let nidx = idx - width;
                if sea_region_id[nidx] == 0 && !is_land(&cells[nidx]) {
                    sea_region_id[nidx] = next_sea_id;
                    bfs_queue.push_back(nidx);
                }
            }
            if y + 1 < height {
                let nidx = idx + width;
                if sea_region_id[nidx] == 0 && !is_land(&cells[nidx]) {
                    sea_region_id[nidx] = next_sea_id;
                    bfs_queue.push_back(nidx);
                }
            }
        }
    }
    sea_region_id
}

/// 海域ラベリングを構築する
pub fn build_terrain_topology(
    cells: &[Cell],
    width: usize,
    height: usize,
    fingerprint: TerrainFingerprint,
    has_sea: bool,
) -> Arc<TerrainTopology> {
    let sea_region_id = if has_sea {
        compute_sea_region_ids(cells, width, height, Cell::is_land)
    } else {
        Vec::new()
    };
    // 境界の海も陸側のチャンクに登録する。
    let cols = width.div_ceil(CHUNK_SIZE);
    let mut coastal_regions = vec![Vec::new(); cols * height.div_ceil(CHUNK_SIZE)];
    if has_sea {
        for (i, cell) in cells.iter().enumerate() {
            if !cell.is_land() {
                continue;
            }
            let (x, y) = (i % width, i / width);
            let regions = &mut coastal_regions[y / CHUNK_SIZE * cols + x / CHUNK_SIZE];
            for_each_adjacent_sea_region(&sea_region_id, width, height, x, y, |id| {
                if regions.last() != Some(&id) {
                    regions.push(id);
                }
            });
        }
        for regions in &mut coastal_regions {
            regions.sort_unstable();
            regions.dedup();
        }
    }
    Arc::new(TerrainTopology {
        coastal_regions,
        fingerprint,
        has_sea,
        sea_region_id,
    })
}

/// シーズン中不変な海域（4近傍）ラベリングのキャッシュ
pub struct TerrainTopology {
    pub fingerprint: TerrainFingerprint,
    pub has_sea: bool,
    coastal_regions: Vec<Vec<u32>>,
    pub sea_region_id: Vec<u32>,
}

/// チャンクの一辺（選択可能マップサイズ 250/500/1000 のすべてを割り切る 50）
pub const CHUNK_SIZE: usize = 50;
pub const CHUNK_CELL_COUNT: usize = CHUNK_SIZE * CHUNK_SIZE; // 2_500
pub const CHUNK_BYTE_LEN: usize = CHUNK_CELL_COUNT * std::mem::size_of::<Cell>(); // 20_000
/// 塗りプレイヤーサイドカー配列の1チャンクあたりのバイト長 (2,500 × 4B = 10,000B)
pub const PAINTER_CHUNK_BYTE_LEN: usize = CHUNK_CELL_COUNT * std::mem::size_of::<u32>();
/// マス開発度サイドカー配列の1チャンクあたりのバイト長 (2,500 × 1B = 2,500B)
pub const DEV_CHUNK_BYTE_LEN: usize = CHUNK_CELL_COUNT;

/// 可変サイズ (width × height) 対応のインメモリ盤面とダーティチャンク管理
pub struct Board {
    pub width: usize,
    pub height: usize,
    pub chunks_x: usize,
    pub chunks_y: usize,
    pub total_chunks: usize,
    pub cells: Vec<Cell>,
    /// マスごとの「現在領有している勢力で最初に塗ったプレイヤーID」(0 = 未記録)
    pub cell_painters: Vec<u32>,
    /// マスごとの開発度 (0..=255)
    pub cell_development: Vec<u8>,
    /// マスごとの包囲経過状態（セルインデックス -> CellEncirclement、非包囲セルはエントリなし）
    pub cell_encirclement: HashMap<usize, CellEncirclement>,
    /// ティック間に解除された cell_encirclement のセルインデックス集合（DB 同期用）
    encirclement_cleared_cells: RwLock<HashSet<usize>>,
    /// 盤面上に 1 マス以上塗抹履歴を持つユーザーID集合（脱退・追放時の不要な全盤面走査スキップ用）
    painted_user_ids: RwLock<HashSet<u32>>,
    dirty_chunks: Vec<AtomicBool>,
    painter_dirty_chunks: Vec<AtomicBool>,
    development_dirty_chunks: Vec<AtomicBool>,
    /// 自動塗り用の一時盤面だけに設定する、操作勢力・対象勢力ごとの支援元。
    pub(crate) disable_alliance_support: bool,
    pub(crate) support: HashMap<(u16,u16),Arc<[u16]>>,
    faction_index: RwLock<FactionChunkIndex>,
    index_dirty_chunks: Vec<AtomicBool>,
    has_dirty_index: AtomicBool,
    terrain_topology: RwLock<Option<Arc<TerrainTopology>>>,
}

impl Board {
    /// 地形配列と盤面サイズ (width × height) から新規盤面を生成
    pub fn from_terrain(width: usize, height: usize, terrain: &[u8]) -> Self {
        assert!(width >= CHUNK_SIZE && width.is_multiple_of(CHUNK_SIZE));
        assert!(height >= CHUNK_SIZE && height.is_multiple_of(CHUNK_SIZE));
        let total_cells = width * height;
        assert_eq!(terrain.len(), total_cells);
        let chunks_x = width / CHUNK_SIZE;
        let chunks_y = height / CHUNK_SIZE;
        let total_chunks = chunks_x * chunks_y;
        let mut cells = vec![Cell::default(); total_cells];
        for (cell, &t) in cells.iter_mut().zip(terrain.iter()) {
            cell.terrain = t;
        }
        let cell_painters = vec![0u32; total_cells];
        let cell_development = vec![0u8; total_cells];
        let dirty_chunks = (0..total_chunks).map(|_| AtomicBool::new(true)).collect();
        let painter_dirty_chunks = (0..total_chunks).map(|_| AtomicBool::new(false)).collect();
        let development_dirty_chunks = (0..total_chunks).map(|_| AtomicBool::new(false)).collect();
        let index_dirty_chunks = (0..total_chunks).map(|_| AtomicBool::new(false)).collect();
        Self {
            width,
            height,
            chunks_x,
            chunks_y,
            total_chunks,
            cells,
            cell_painters,
            cell_development,
            cell_encirclement: HashMap::new(),
            encirclement_cleared_cells: RwLock::new(HashSet::new()),
            painted_user_ids: RwLock::new(HashSet::new()),
            dirty_chunks,
            painter_dirty_chunks,
            development_dirty_chunks,
            disable_alliance_support: false,
            support: HashMap::new(),
            faction_index: RwLock::new(FactionChunkIndex::new(total_chunks)),
            index_dirty_chunks,
            has_dirty_index: AtomicBool::new(false),
            terrain_topology: RwLock::new(None),
        }
    }

    /// 既存のセル配列から盤面を構築する（塗りプレイヤー配列は全0・ダーティフラグは全て false）
    #[cfg(test)]
    pub fn from_cells(width: usize, height: usize, cells: Vec<Cell>) -> Self {
        let len = cells.len();
        Self::from_cells_and_painters(width, height, cells, vec![0u32; len])
    }

    /// 既存のセル配列と塗りプレイヤー配列から盤面を構築する（ダーティフラグは全て false）
    #[cfg(test)]
    pub fn from_cells_and_painters(
        width: usize,
        height: usize,
        cells: Vec<Cell>,
        cell_painters: Vec<u32>,
    ) -> Self {
        let board = Self::for_simulation(width, height, cells, cell_painters, HashMap::new());
        board.sync_painted_user_ids_from_painters();
        board
    }

    /// 一時計算専用。塗り履歴の照会に使わないためユーザー集合を構築しない。
    pub(crate) fn for_simulation(
        width: usize,
        height: usize,
        cells: Vec<Cell>,
        cell_painters: Vec<u32>,
        cell_encirclement: HashMap<usize, CellEncirclement>,
    ) -> Self {
        let total = width * height;
        Self::for_simulation_with_development(
            width,
            height,
            cells,
            cell_painters,
            vec![0u8; total],
            cell_encirclement,
        )
    }

    /// 開発度配列を引き継ぐ一時計算用盤面を構築する。
    pub(crate) fn for_simulation_with_development(
        width: usize,
        height: usize,
        cells: Vec<Cell>,
        cell_painters: Vec<u32>,
        cell_development: Vec<u8>,
        cell_encirclement: HashMap<usize, CellEncirclement>,
    ) -> Self {
        assert!(width >= CHUNK_SIZE && width.is_multiple_of(CHUNK_SIZE));
        assert!(height >= CHUNK_SIZE && height.is_multiple_of(CHUNK_SIZE));
        let total_cells = width * height;
        assert_eq!(cells.len(), total_cells);
        assert_eq!(cell_painters.len(), total_cells);
        assert_eq!(cell_development.len(), total_cells);
        let chunks_x = width / CHUNK_SIZE;
        let chunks_y = height / CHUNK_SIZE;
        let total_chunks = chunks_x * chunks_y;
        let dirty_chunks = (0..total_chunks).map(|_| AtomicBool::new(false)).collect();
        let painter_dirty_chunks = (0..total_chunks).map(|_| AtomicBool::new(false)).collect();
        let development_dirty_chunks = (0..total_chunks).map(|_| AtomicBool::new(false)).collect();
        // 既存セルからの構築時はインデックスを遅延構築対象としてマークする
        let index_dirty_chunks = (0..total_chunks).map(|_| AtomicBool::new(true)).collect();
        Self {
            width,
            height,
            chunks_x,
            chunks_y,
            total_chunks,
            cells,
            cell_painters,
            cell_development,
            cell_encirclement,
            encirclement_cleared_cells: RwLock::new(HashSet::new()),
            painted_user_ids: RwLock::new(HashSet::new()),
            dirty_chunks,
            painter_dirty_chunks,
            development_dirty_chunks,
            disable_alliance_support: false,
            support: HashMap::new(),
            faction_index: RwLock::new(FactionChunkIndex::new(total_chunks)),
            index_dirty_chunks,
            has_dirty_index: AtomicBool::new(true),
            terrain_topology: RwLock::new(None),
        }
    }

    /// アクション種別が塗りプレイヤー記録の更新対象（空白地取得・別勢力塗り替え）かどうかを判定する
    #[inline]
    pub fn should_update_painter(kind: ActionKind) -> bool {
        matches!(
            kind,
            ActionKind::ClaimNeutral
                | ActionKind::CaptureEnemyNormal
                | ActionKind::CaptureEnemyCore
        )
    }

    /// 指定座標の塗りプレイヤーIDを返す（範囲外または未記録は 0）
    #[inline]
    pub fn painter_at(&self, x: usize, y: usize) -> u32 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        self.cell_painters[self.idx(x, y)]
    }

    /// 塗りプレイヤー用 DB 保存ダーティフラグを立てる
    #[inline]
    fn mark_painter_chunk_dirty_internal(&self, x: usize, y: usize) {
        if x >= self.width || y >= self.height {
            return;
        }
        let cid = self.chunk_id(x, y);
        if cid < self.total_chunks {
            self.painter_dirty_chunks[cid].store(true, Ordering::Release);
        }
    }

    /// 指定座標の塗りプレイヤーIDを更新し、値が変わった場合のみダーティフラグを立てる
    #[inline]
    pub fn set_painter_in_place(&mut self, x: usize, y: usize, painter_uid: u32) {
        if x >= self.width || y >= self.height {
            return;
        }
        let idx = self.idx(x, y);
        if painter_uid != 0 {
            let mut guard = self.painted_user_ids.write();
            if !guard.contains(&painter_uid) {
                guard.insert(painter_uid);
            }
        }
        if self.cell_painters[idx] != painter_uid {
            self.cell_painters[idx] = painter_uid;
            self.mark_painter_chunk_dirty_internal(x, y);
        }
    }

    /// 現在の cell_painters 配列から塗抹履歴ユーザーID集合を同期する
    pub fn sync_painted_user_ids_from_painters(&self) {
        let mut guard = self.painted_user_ids.write();
        guard.clear();
        for &p in &self.cell_painters {
            if p != 0 {
                guard.insert(p);
            }
        }
    }

    /// ユーザーの塗り履歴全クリア後に塗抹履歴集合から除去する
    pub fn remove_painted_user_id(&self, user_id: u32) {
        if user_id != 0 {
            self.painted_user_ids.write().remove(&user_id);
        }
    }

    /// 盤面差し替え時等に塗り履歴ユーザーID群を追加登録する
    pub fn record_painted_user_ids(&self, user_ids: impl IntoIterator<Item = u32>) {
        let mut iter = user_ids.into_iter().filter(|&uid| uid != 0).peekable();
        if iter.peek().is_none() {
            return;
        }
        let mut guard = self.painted_user_ids.write();
        guard.extend(iter);
    }

    /// 盤面上に指定ユーザーの塗抹履歴が存在する可能性があるかを O(1) で判定する
    pub fn has_painted_user(&self, user_id: u32) -> bool {
        user_id != 0 && self.painted_user_ids.read().contains(&user_id)
    }

    /// 指定された塗りプレイヤーチャンクID群にダーティフラグを再設定する
    pub fn mark_painter_chunk_dirty_ids(&self, ids: &[usize]) {
        for &cid in ids {
            if cid < self.total_chunks {
                self.painter_dirty_chunks[cid].store(true, Ordering::Release);
            }
        }
    }

    /// ダーティフラグをクリアせずに現在ダーティな塗りプレイヤーチャンクID一覧を取得する
    pub fn painter_dirty_chunk_ids(&self) -> Vec<usize> {
        self.painter_dirty_chunks
            .iter()
            .enumerate()
            .filter_map(|(cid, flag)| flag.load(Ordering::Acquire).then_some(cid))
            .collect()
    }

    /// 永続化済み塗りプレイヤーチャンクID群のダーティフラグをクリアする
    pub fn clear_painter_chunk_dirty_ids(&self, ids: &[usize]) {
        for &cid in ids {
            if cid < self.total_chunks {
                self.painter_dirty_chunks[cid].store(false, Ordering::Release);
            }
        }
    }

    /// 指定された塗りプレイヤーチャンクがダーティかどうかを返す
    #[inline]
    pub fn painter_chunk_is_dirty(&self, cid: usize) -> bool {
        cid < self.total_chunks && self.painter_dirty_chunks[cid].load(Ordering::Acquire)
    }

    /// 塗りプレイヤーダーティフラグが立っているチャンクID一覧を取得し、フラグをクリアする
    pub fn take_painter_dirty_chunks(&self) -> Vec<usize> {
        let mut list = Vec::new();
        for (cid, flag) in self.painter_dirty_chunks.iter().enumerate() {
            if flag.swap(false, Ordering::AcqRel) {
                list.push(cid);
            }
        }
        list
    }

    /// 任意の塗りプレイヤー配列から指定チャンクの 50×50 バイト列 (10,000B) を抽出する
    pub fn extract_painter_chunk_bytes_from_slice(
        width: usize,
        chunks_x: usize,
        chunks_y: usize,
        painters: &[u32],
        chunk_id: usize,
    ) -> Vec<u8> {
        let total_chunks = chunks_x * chunks_y;
        if chunk_id >= total_chunks {
            return Vec::new();
        }
        let cx = (chunk_id % chunks_x) * CHUNK_SIZE;
        let cy = (chunk_id / chunks_x) * CHUNK_SIZE;
        let mut out = Vec::with_capacity(PAINTER_CHUNK_BYTE_LEN);
        for dy in 0..CHUNK_SIZE {
            let start = (cy + dy) * width + cx;
            for &uid in &painters[start..start + CHUNK_SIZE] {
                out.extend_from_slice(&uid.to_le_bytes());
            }
        }
        out
    }

    /// チャンクID の 50×50 塗りプレイヤー配列をバイト列 (10,000B) として抽出する
    pub fn extract_painter_chunk_bytes(&self, chunk_id: usize) -> Vec<u8> {
        Self::extract_painter_chunk_bytes_from_slice(
            self.width,
            self.chunks_x,
            self.chunks_y,
            &self.cell_painters,
            chunk_id,
        )
    }

    /// 指定チャンクの塗りプレイヤーバイト列を生成しつつ、1セルだけ上書きしたバイト列を返す
    pub fn extract_painter_chunk_bytes_with_override(
        &self,
        chunk_id: usize,
        override_x: usize,
        override_y: usize,
        override_painter: u32,
    ) -> Vec<u8> {
        let mut blob = self.extract_painter_chunk_bytes(chunk_id);
        if override_x < self.width
            && override_y < self.height
            && self.chunk_id(override_x, override_y) == chunk_id
            && blob.len() == PAINTER_CHUNK_BYTE_LEN
        {
            let local_x = override_x % CHUNK_SIZE;
            let local_y = override_y % CHUNK_SIZE;
            let off = (local_y * CHUNK_SIZE + local_x) * 4;
            blob[off..off + 4].copy_from_slice(&override_painter.to_le_bytes());
        }
        blob
    }

    /// 変更塗りプレイヤー差分一覧から影響チャンクのみを抽出し、変更後の値で上書きした (chunk_id, blob) 一覧を返す
    pub fn extract_painter_chunks_bytes_with_diffs(
        &self,
        diffs: &[(u16, u16, u32)],
    ) -> Vec<(usize, Vec<u8>)> {
        let mut grouped: std::collections::BTreeMap<usize, Vec<(usize, usize, u32)>> =
            std::collections::BTreeMap::new();
        for &(x, y, painter) in diffs {
            let ux = x as usize;
            let uy = y as usize;
            if ux < self.width && uy < self.height {
                let cid = self.chunk_id(ux, uy);
                grouped.entry(cid).or_default().push((ux, uy, painter));
            }
        }
        let mut out = Vec::with_capacity(grouped.len());
        for (cid, updates) in grouped {
            let mut blob = self.extract_painter_chunk_bytes(cid);
            if blob.len() == PAINTER_CHUNK_BYTE_LEN {
                for (ux, uy, painter) in updates {
                    let local_x = ux % CHUNK_SIZE;
                    let local_y = uy % CHUNK_SIZE;
                    let off = (local_y * CHUNK_SIZE + local_x) * 4;
                    blob[off..off + 4].copy_from_slice(&painter.to_le_bytes());
                }
            }
            out.push((cid, blob));
        }
        out
    }

    /// SQLite から読み込んだ塗りプレイヤーチャンクバイト列 (10,000B) を盤面へ復元する
    pub fn load_painter_chunk_bytes(&mut self, chunk_id: usize, data: &[u8]) -> Result<(), String> {
        if chunk_id >= self.total_chunks {
            return Err(format!("不正な塗りプレイヤーチャンクID: {}", chunk_id));
        }
        if data.len() != PAINTER_CHUNK_BYTE_LEN {
            return Err(format!(
                "塗りプレイヤーチャンク {} のサイズ不正: expected {}, got {}",
                chunk_id,
                PAINTER_CHUNK_BYTE_LEN,
                data.len()
            ));
        }
        let cx = (chunk_id % self.chunks_x) * CHUNK_SIZE;
        let cy = (chunk_id / self.chunks_x) * CHUNK_SIZE;
        let mut painted_guard = self.painted_user_ids.write();
        for dy in 0..CHUNK_SIZE {
            let dst_start = self.idx(cx, cy + dy);
            let src_start = dy * CHUNK_SIZE * 4;
            for dx in 0..CHUNK_SIZE {
                let off = src_start + dx * 4;
                let uid = u32::from_le_bytes([
                    data[off],
                    data[off + 1],
                    data[off + 2],
                    data[off + 3],
                ]);
                self.cell_painters[dst_start + dx] = uid;
                if uid != 0 && !painted_guard.contains(&uid) {
                    painted_guard.insert(uid);
                }
            }
        }
        Ok(())
    }

    /// 指定座標の開発度を返す（範囲外は 0）
    #[inline]
    pub fn development_at(&self, x: usize, y: usize) -> u8 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        self.cell_development[self.idx(x, y)]
    }

    /// 開発度用 DB 保存ダーティフラグを立てる
    #[inline]
    pub(crate) fn mark_development_chunk_dirty_internal(&self, x: usize, y: usize) {
        if x >= self.width || y >= self.height {
            return;
        }
        let cid = self.chunk_id(x, y);
        if cid < self.total_chunks {
            self.development_dirty_chunks[cid].store(true, Ordering::Release);
        }
    }

    /// 指定座標の開発度を更新し、値が変わった場合のみダーティフラグを立てる
    #[inline]
    pub fn set_development_in_place(&mut self, x: usize, y: usize, dev: u8) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let idx = self.idx(x, y);
        if self.cell_development[idx] != dev {
            self.cell_development[idx] = dev;
            self.mark_development_chunk_dirty_internal(x, y);
            true
        } else {
            false
        }
    }

    /// 開発度チャンクID群のダーティフラグをクリアせずに取得する
    pub fn development_dirty_chunk_ids(&self) -> Vec<usize> {
        self.development_dirty_chunks
            .iter()
            .enumerate()
            .filter_map(|(cid, flag)| flag.load(Ordering::Acquire).then_some(cid))
            .collect()
    }

    /// 永続化済み開発度チャンクID群のダーティフラグをクリアする
    pub fn clear_development_chunk_dirty_ids(&self, ids: &[usize]) {
        for &cid in ids {
            if cid < self.total_chunks {
                self.development_dirty_chunks[cid].store(false, Ordering::Release);
            }
        }
    }

    /// 開発度ダーティフラグが立っているチャンクID一覧を取得し、フラグをクリアする
    pub fn take_development_dirty_chunks(&self) -> Vec<usize> {
        let mut list = Vec::new();
        for (cid, flag) in self.development_dirty_chunks.iter().enumerate() {
            if flag.swap(false, Ordering::AcqRel) {
                list.push(cid);
            }
        }
        list
    }

    /// 任意の開発度配列から指定チャンクの 50×50 バイト列 (2,500B) を抽出する
    pub fn extract_development_chunk_bytes_from_slice(
        width: usize,
        chunks_x: usize,
        chunks_y: usize,
        development: &[u8],
        chunk_id: usize,
    ) -> Vec<u8> {
        let total_chunks = chunks_x * chunks_y;
        if chunk_id >= total_chunks {
            return Vec::new();
        }
        let cx = (chunk_id % chunks_x) * CHUNK_SIZE;
        let cy = (chunk_id / chunks_x) * CHUNK_SIZE;
        let mut out = Vec::with_capacity(DEV_CHUNK_BYTE_LEN);
        for dy in 0..CHUNK_SIZE {
            let start = (cy + dy) * width + cx;
            out.extend_from_slice(&development[start..start + CHUNK_SIZE]);
        }
        out
    }

    /// チャンクID の 50×50 開発度配列をバイト列 (2,500B) として抽出する
    pub fn extract_development_chunk_bytes(&self, chunk_id: usize) -> Vec<u8> {
        Self::extract_development_chunk_bytes_from_slice(
            self.width,
            self.chunks_x,
            self.chunks_y,
            &self.cell_development,
            chunk_id,
        )
    }

    /// 指定チャンクの開発度バイト列を生成しつつ、1セルだけ上書きしたバイト列を返す
    pub fn extract_development_chunk_bytes_with_override(
        &self,
        chunk_id: usize,
        override_x: usize,
        override_y: usize,
        override_dev: u8,
    ) -> Vec<u8> {
        let mut blob = self.extract_development_chunk_bytes(chunk_id);
        if override_x < self.width
            && override_y < self.height
            && self.chunk_id(override_x, override_y) == chunk_id
            && blob.len() == DEV_CHUNK_BYTE_LEN
        {
            let local_x = override_x % CHUNK_SIZE;
            let local_y = override_y % CHUNK_SIZE;
            blob[local_y * CHUNK_SIZE + local_x] = override_dev;
        }
        blob
    }

    /// 変更開発度差分一覧から影響チャンクのみを抽出し、変更後の値で上書きした (chunk_id, blob) 一覧を返す
    pub fn extract_development_chunks_bytes_with_diffs(
        &self,
        diffs: &[(u16, u16, u8)],
    ) -> Vec<(usize, Vec<u8>)> {
        let mut grouped: std::collections::BTreeMap<usize, Vec<(usize, usize, u8)>> =
            std::collections::BTreeMap::new();
        for &(x, y, dev) in diffs {
            let ux = x as usize;
            let uy = y as usize;
            if ux < self.width && uy < self.height {
                let cid = self.chunk_id(ux, uy);
                grouped.entry(cid).or_default().push((ux, uy, dev));
            }
        }
        let mut out = Vec::with_capacity(grouped.len());
        for (cid, updates) in grouped {
            let mut blob = self.extract_development_chunk_bytes(cid);
            if blob.len() == DEV_CHUNK_BYTE_LEN {
                for (ux, uy, dev) in updates {
                    let local_x = ux % CHUNK_SIZE;
                    let local_y = uy % CHUNK_SIZE;
                    blob[local_y * CHUNK_SIZE + local_x] = dev;
                }
            }
            out.push((cid, blob));
        }
        out
    }

    /// SQLite から読み込んだ開発度チャンクバイト列 (2,500B) を盤面へ復元する
    pub fn load_development_chunk_bytes(&mut self, chunk_id: usize, data: &[u8]) -> Result<(), String> {
        if chunk_id >= self.total_chunks {
            return Err(format!("不正な開発度チャンクID: {}", chunk_id));
        }
        if data.len() != DEV_CHUNK_BYTE_LEN {
            return Err(format!(
                "開発度チャンク {} のサイズ不正: expected {}, got {}",
                chunk_id,
                DEV_CHUNK_BYTE_LEN,
                data.len()
            ));
        }
        let cx = (chunk_id % self.chunks_x) * CHUNK_SIZE;
        let cy = (chunk_id / self.chunks_x) * CHUNK_SIZE;
        for dy in 0..CHUNK_SIZE {
            let dst_start = self.idx(cx, cy + dy);
            let src_start = dy * CHUNK_SIZE;
            self.cell_development[dst_start..dst_start + CHUNK_SIZE]
                .copy_from_slice(&data[src_start..src_start + CHUNK_SIZE]);
        }
        Ok(())
    }

    /// 開発度差分をインメモリ配列へ反映し、永続化済みチャンクのダーティフラグをクリアする
    pub fn apply_development_diffs_in_place(
        &mut self,
        diffs: &[(u16, u16, u8)],
        clear_dirty_cids: &[usize],
    ) {
        for &(x, y, dev) in diffs {
            let ux = x as usize;
            let uy = y as usize;
            if ux < self.width && uy < self.height {
                let idx = self.idx(ux, uy);
                self.cell_development[idx] = dev;
            }
        }
        self.clear_development_chunk_dirty_ids(clear_dirty_cids);
    }

    /// 全盤面の開発度を領有状態に応じて `[1, max_dev]`（空き地・海は0）へクランプし、変更差分 `(x, y, new_dev)` を返す
    pub fn collect_clamp_development_diffs(&self, max_dev: u8) -> Vec<(u16, u16, u8)> {
        let mut diffs = Vec::new();
        let clamped_max = max_dev.max(MIN_OWNED_DEVELOPMENT);
        for y in 0..self.height {
            let row = y * self.width;
            for x in 0..self.width {
                let idx = row + x;
                let cell = self.cells[idx];
                let d = self.cell_development[idx];
                let target = if cell.is_land() && cell.faction_id != 0 {
                    d.clamp(MIN_OWNED_DEVELOPMENT, clamped_max)
                } else {
                    0
                };
                if d != target {
                    diffs.push((x as u16, y as u16, target));
                }
            }
        }
        diffs
    }

    /// 全盤面の開発度を領有状態に応じて `[1, max_dev]`（空き地・海は0）へインプレイスクランプし、変更差分を返す
    pub fn clamp_all_development(&mut self, max_dev: u8) -> Vec<(u16, u16, u8)> {
        let mut diffs = Vec::new();
        let clamped_max = max_dev.max(MIN_OWNED_DEVELOPMENT);
        for y in 0..self.height {
            let row = y * self.width;
            for x in 0..self.width {
                let idx = row + x;
                let cell = self.cells[idx];
                let d = self.cell_development[idx];
                let target = if cell.is_land() && cell.faction_id != 0 {
                    d.clamp(MIN_OWNED_DEVELOPMENT, clamped_max)
                } else {
                    0
                };
                if d != target {
                    self.cell_development[idx] = target;
                    self.mark_development_chunk_dirty_internal(x, y);
                    diffs.push((x as u16, y as u16, target));
                }
            }
        }
        diffs
    }

    /// 盤面全体の開発度バイト列を返す
    #[inline]
    pub fn development_as_bytes(&self) -> &[u8] {
        &self.cell_development
    }

    /// 盤面全体から勢力別の Tick 勢力ポイント産出量を集計する
    pub fn collect_faction_incomes(&self) -> HashMap<u16, u64> {
        let mut incomes: HashMap<u16, u64> = HashMap::new();
        for (cell, &dev) in self.cells.iter().zip(self.cell_development.iter()) {
            if cell.is_land() && cell.faction_id != 0 {
                *incomes.entry(cell.faction_id).or_insert(0) +=
                    cell_settlement_income(cell.is_core(), dev, DEFAULT_DEV1_CORE_POINT_INCOME);
            }
        }
        incomes
    }

    /// ティック間に解除された包囲経過セルIDを記録する
    #[inline]
    pub fn record_encirclement_cleared(&self, idx: usize) {
        self.encirclement_cleared_cells.write().insert(idx);
    }

    /// 指定セルIDが包囲解除の保留キューに含まれているかを返す
    #[inline]
    pub fn is_encirclement_cleared_pending(&self, idx: usize) -> bool {
        self.encirclement_cleared_cells.read().contains(&idx)
    }

    /// DB保存済みの包囲解除セルIDを保留キューから取り除く
    pub fn remove_encirclement_cleared_cells(&self, ids: &[usize]) {
        if ids.is_empty() {
            return;
        }
        let mut guard = self.encirclement_cleared_cells.write();
        for &idx in ids {
            guard.remove(&idx);
        }
    }

    /// ティック間に解除された包囲経過セルID一覧を非破壊で取得する（ティックTX保存用）
    pub fn encirclement_cleared_cell_ids(&self) -> Vec<usize> {
        let mut ids: Vec<usize> = self
            .encirclement_cleared_cells
            .read()
            .iter()
            .copied()
            .collect();
        ids.sort_unstable();
        ids
    }

    /// ティック間に解除された包囲経過セルID一覧を取り出す（DB保存用）
    pub fn take_encirclement_cleared_cells(&self) -> Vec<usize> {
        let mut guard = self.encirclement_cleared_cells.write();
        guard.drain().collect()
    }

    /// DB保存失敗時に取り出した包囲解除セルIDを復元する
    pub fn restore_encirclement_cleared_cells(&self, ids: &[usize]) {
        if ids.is_empty() {
            return;
        }
        let mut guard = self.encirclement_cleared_cells.write();
        guard.extend(ids.iter().copied());
    }

    /// ティックによる一括置換後などに包囲解除セルIDの保留キューを空にする
    pub fn clear_encirclement_cleared_cells(&self) {
        self.encirclement_cleared_cells.write().clear();
    }

    /// セル差分をインメモリ盤面へ反映し、所有勢力変更・非陸地化・中核化セルの包囲経過状態を整合クリアする
    pub fn apply_cell_diffs_in_place(&mut self, diffs: &[(u16, u16, Cell)]) {
        let mut cleared = Vec::new();
        for &(x, y, cell) in diffs {
            let ux = x as usize;
            let uy = y as usize;
            if ux < self.width && uy < self.height {
                let idx = self.idx(ux, uy);
                let old = self.cells[idx];
                self.cells[idx] = cell;
                if (old.faction_id != cell.faction_id || !cell.is_land() || cell.is_core())
                    && self.cell_encirclement.remove(&idx).is_some()
                {
                    cleared.push(idx);
                }
            }
        }
        if !cleared.is_empty() {
            self.encirclement_cleared_cells.write().extend(cleared);
        }
    }

    /// 塗りプレイヤー差分をインメモリ配列へ反映し、永続化済みチャンクのダーティフラグをクリアする
    pub fn apply_painter_diffs_in_place(
        &mut self,
        diffs: &[(u16, u16, u32)],
        clear_dirty_cids: &[usize],
    ) {
        let mut cleared = Vec::new();
        {
            let mut painted_guard = self.painted_user_ids.write();
            for &(x, y, painter) in diffs {
                let ux = x as usize;
                let uy = y as usize;
                if ux < self.width && uy < self.height {
                    let idx = self.idx(ux, uy);
                    self.cell_painters[idx] = painter;
                    if painter != 0 && !painted_guard.contains(&painter) {
                        painted_guard.insert(painter);
                    }
                    if self.cell_encirclement.get(&idx).is_some_and(|e| {
                        let c = self.cells[idx];
                        !c.is_land() || c.faction_id != e.owner_faction_id || c.is_core()
                    }) && self.cell_encirclement.remove(&idx).is_some()
                    {
                        cleared.push(idx);
                    }
                }
            }
        }
        if !cleared.is_empty() {
            self.encirclement_cleared_cells.write().extend(cleared);
        }
        self.clear_painter_chunk_dirty_ids(clear_dirty_cids);
    }

    /// 盤面上で有効領土に記録されているプレイヤー別の保有マス数を集計する
    pub fn collect_painter_counts(&self) -> HashMap<u32, u32> {
        if !should_use_parallel_scan(self.cells.len()) {
            let mut counts: HashMap<u32, u32> = HashMap::new();
            for (cell, &painter) in self.cells.iter().zip(self.cell_painters.iter()) {
                if painter != 0 && cell.is_land() && cell.faction_id != 0 {
                    *counts.entry(painter).or_insert(0) += 1;
                }
            }
            return counts;
        }
        let chunk_len = self.width.max(1) * PARALLEL_SCAN_ROWS_PER_CHUNK;
        self.cells
            .par_chunks(chunk_len)
            .zip(self.cell_painters.par_chunks(chunk_len))
            .fold(
                HashMap::<u32, u32>::new,
                |mut acc, (cells_chunk, painters_chunk)| {
                    for (cell, &painter) in cells_chunk.iter().zip(painters_chunk.iter()) {
                        if painter != 0 && cell.is_land() && cell.faction_id != 0 {
                            *acc.entry(painter).or_insert(0) += 1;
                        }
                    }
                    acc
                },
            )
            .reduce(HashMap::new, |mut a, b| {
                for (uid, cnt) in b {
                    *a.entry(uid).or_insert(0) += cnt;
                }
                a
            })
    }


    /// 指定ユーザーIDの塗りプレイヤー記録を 0 クリアする差分を収集する（盤面自体は変更しない）
    pub fn collect_clear_user_painter_diffs(&self, user_id: u32) -> Vec<(u16, u16, u32)> {
        if user_id == 0 {
            return Vec::new();
        }
        let w = self.width;
        let h = self.height;
        if !should_use_parallel_scan(self.cell_painters.len()) {
            let mut diffs = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    let idx = self.idx(x, y);
                    if self.cell_painters[idx] == user_id {
                        diffs.push((x as u16, y as u16, 0));
                    }
                }
            }
            return diffs;
        }
        let rows_per_chunk = PARALLEL_SCAN_ROWS_PER_CHUNK;
        let chunk_len = w.max(1) * rows_per_chunk;
        let chunks: Vec<Vec<(u16, u16, u32)>> = self
            .cell_painters
            .par_chunks(chunk_len)
            .enumerate()
            .map(|(chunk_idx, painters_chunk)| {
                let start_y = chunk_idx * rows_per_chunk;
                let mut local = Vec::new();
                for (dy, painter_row) in painters_chunk.chunks(w).enumerate() {
                    let y = start_y + dy;
                    for (x, &painter) in painter_row.iter().enumerate() {
                        if painter == user_id {
                            local.push((x as u16, y as u16, 0));
                        }
                    }
                }
                local
            })
            .collect();
        let total_len: usize = chunks.iter().map(Vec::len).sum();
        let mut diffs = Vec::with_capacity(total_len);
        for chunk in chunks {
            diffs.extend(chunk);
        }
        diffs
    }

    #[inline]
    pub fn idx(&self, x: usize, y: usize) -> usize {
        y * self.width + x
    }

    #[inline]
    pub fn chunk_id(&self, x: usize, y: usize) -> usize {
        (y / CHUNK_SIZE) * self.chunks_x + (x / CHUNK_SIZE)
    }

    /// DB 保存用ダーティフラグのみを立てる（インデックスを直接更新済みの場合の内部用）
    #[inline]
    fn mark_chunk_dirty_internal(&self, x: usize, y: usize) {
        if x >= self.width || y >= self.height {
            return;
        }
        let cid = self.chunk_id(x, y);
        if cid < self.total_chunks {
            self.dirty_chunks[cid].store(true, Ordering::Release);
        }
    }

    #[inline]
    pub fn mark_chunk_dirty_data_only(&self, x: usize, y: usize) {
        self.mark_chunk_dirty_internal(x, y);
    }

    #[inline]
    pub fn mark_chunk_dirty(&self, x: usize, y: usize) {
        if x >= self.width || y >= self.height {
            return;
        }
        let cid = self.chunk_id(x, y);
        if cid < self.total_chunks {
            self.dirty_chunks[cid].store(true, Ordering::Release);
            // 外部から cells を直接書き換えられた場合でも次回の距離計算時にチャンク単位で再構築する
            self.index_dirty_chunks[cid].store(true, Ordering::Release);
            self.has_dirty_index.store(true, Ordering::Release);
        }
    }

    /// 指定されたチャンクID群にダーティフラグを再設定する
    pub fn mark_chunk_dirty_ids(&self, ids: &[usize]) {
        for &cid in ids {
            if cid < self.total_chunks {
                self.dirty_chunks[cid].store(true, Ordering::Release);
            }
        }
    }

    pub fn chunk_is_dirty(&self, id: usize) -> bool {
        self.dirty_chunks[id].load(Ordering::Acquire)
    }

    /// ダーティフラグをクリアせずに現在ダーティなチャンクID一覧を取得する
    pub fn dirty_chunk_ids(&self) -> Vec<usize> {
        self.dirty_chunks
            .iter()
            .enumerate()
            .filter_map(|(cid, flag)| flag.load(Ordering::Acquire).then_some(cid))
            .collect()
    }

    /// 永続化済みチャンクID群のダーティフラグをクリアする
    pub fn clear_chunk_dirty_ids(&self, ids: &[usize]) {
        for &cid in ids {
            if cid < self.total_chunks {
                self.dirty_chunks[cid].store(false, Ordering::Release);
            }
        }
    }

    /// 指定チャンク群の勢力領土インデックスのみを遅延再構築対象としてマークする（DB保存ダーティフラグは立てない）
    pub fn mark_index_dirty_ids(&self, ids: &[usize]) {
        if ids.is_empty() {
            return;
        }
        let mut marked = false;
        for &cid in ids {
            if cid < self.total_chunks {
                self.index_dirty_chunks[cid].store(true, Ordering::Release);
                marked = true;
            }
        }
        if marked {
            self.has_dirty_index.store(true, Ordering::Release);
        }
    }

    /// ダーティフラグが立っているチャンクID一覧を取得し、フラグをクリアする
    pub fn take_dirty_chunks(&self) -> Vec<usize> {
        let mut list = Vec::new();
        for (cid, flag) in self.dirty_chunks.iter().enumerate() {
            if flag.swap(false, Ordering::AcqRel) {
                list.push(cid);
            }
        }
        list
    }

    /// 任意のセル配列から指定チャンクの 50×50 バイト列 (20,000B) を抽出する
    pub fn extract_chunk_bytes_from_cells(
        width: usize,
        chunks_x: usize,
        chunks_y: usize,
        cells: &[Cell],
        chunk_id: usize,
    ) -> Vec<u8> {
        let total_chunks = chunks_x * chunks_y;
        if chunk_id >= total_chunks {
            return Vec::new();
        }
        let cx = (chunk_id % chunks_x) * CHUNK_SIZE;
        let cy = (chunk_id / chunks_x) * CHUNK_SIZE;
        let mut out = Vec::with_capacity(CHUNK_BYTE_LEN);
        for dy in 0..CHUNK_SIZE {
            let start = (cy + dy) * width + cx;
            let row_slice = &cells[start..start + CHUNK_SIZE];
            for cell in row_slice {
                out.extend_from_slice(&cell.to_le_bytes());
            }
        }
        out
    }

    /// チャンクID の 50×50 セルをバイト列 (20,000B) として抽出
    pub fn extract_chunk_bytes(&self, chunk_id: usize) -> Vec<u8> {
        Self::extract_chunk_bytes_from_cells(
            self.width,
            self.chunks_x,
            self.chunks_y,
            &self.cells,
            chunk_id,
        )
    }

    /// 指定チャンクのバイト列を生成しつつ、1セルだけ変更後の値で上書きしたバイト列を返す
    pub fn extract_chunk_bytes_with_override(
        &self,
        chunk_id: usize,
        override_x: usize,
        override_y: usize,
        override_cell: Cell,
    ) -> Vec<u8> {
        let mut blob = self.extract_chunk_bytes(chunk_id);
        if override_x < self.width
            && override_y < self.height
            && self.chunk_id(override_x, override_y) == chunk_id
            && blob.len() == CHUNK_BYTE_LEN
        {
            let local_x = override_x % CHUNK_SIZE;
            let local_y = override_y % CHUNK_SIZE;
            let off = (local_y * CHUNK_SIZE + local_x) * 8;
            blob[off..off + 8].copy_from_slice(&override_cell.to_le_bytes());
        }
        blob
    }

    /// 変更セル一覧から影響チャンクのみを抽出し、変更後のセル値で上書きした (chunk_id, blob) 一覧を返す
    pub fn extract_chunks_bytes_with_diffs(&self, diffs: &[(u16, u16, Cell)]) -> Vec<(usize, Vec<u8>)> {
        let mut grouped: std::collections::BTreeMap<usize, Vec<(usize, usize, Cell)>> =
            std::collections::BTreeMap::new();
        for &(x, y, cell) in diffs {
            let ux = x as usize;
            let uy = y as usize;
            if ux < self.width && uy < self.height {
                let cid = self.chunk_id(ux, uy);
                grouped.entry(cid).or_default().push((ux, uy, cell));
            }
        }
        let mut out = Vec::with_capacity(grouped.len());
        for (cid, cell_updates) in grouped {
            let mut blob = self.extract_chunk_bytes(cid);
            if blob.len() == CHUNK_BYTE_LEN {
                for (ux, uy, cell) in cell_updates {
                    let local_x = ux % CHUNK_SIZE;
                    let local_y = uy % CHUNK_SIZE;
                    let off = (local_y * CHUNK_SIZE + local_x) * 8;
                    blob[off..off + 8].copy_from_slice(&cell.to_le_bytes());
                }
            }
            out.push((cid, blob));
        }
        out
    }

    /// SQLite から読み込んだチャンクバイト列 (20,000B) を盤面へ復元
    pub fn load_chunk_bytes(&mut self, chunk_id: usize, data: &[u8]) -> Result<(), String> {
        if chunk_id >= self.total_chunks {
            return Err(format!("不正なチャンクID: {}", chunk_id));
        }
        if data.len() != CHUNK_BYTE_LEN {
            return Err(format!(
                "チャンク {} のサイズ不正: expected {}, got {}",
                chunk_id,
                CHUNK_BYTE_LEN,
                data.len()
            ));
        }
        let cx = (chunk_id % self.chunks_x) * CHUNK_SIZE;
        let cy = (chunk_id / self.chunks_x) * CHUNK_SIZE;
        // 盤面へ書き込む前に全セルの絶対上限（MAX_LAYERS_LIMIT=100）を検査し、不正チャンクの部分反映を防ぐ
        for dy in 0..CHUNK_SIZE {
            let row_byte_start = dy * CHUNK_SIZE * 8;
            for dx in 0..CHUNK_SIZE {
                let off = row_byte_start + dx * 8;
                let cell = Cell::from_le_bytes([
                    data[off],
                    data[off + 1],
                    data[off + 2],
                    data[off + 3],
                    data[off + 4],
                    data[off + 5],
                    data[off + 6],
                    data[off + 7],
                ]);
                if cell.is_land() && cell.layers > MAX_LAYERS_LIMIT {
                    return Err(format!(
                        "チャンク {} のセル ({}, {}) の層数が絶対上限 {} を超えています: {}",
                        chunk_id,
                        cx + dx,
                        cy + dy,
                        MAX_LAYERS_LIMIT,
                        cell.layers
                    ));
                }
            }
        }
        for dy in 0..CHUNK_SIZE {
            let dst_start = self.idx(cx, cy + dy);
            let row_byte_start = dy * CHUNK_SIZE * 8;
            for dx in 0..CHUNK_SIZE {
                let off = row_byte_start + dx * 8;
                let cell = Cell::from_le_bytes([
                    data[off],
                    data[off + 1],
                    data[off + 2],
                    data[off + 3],
                    data[off + 4],
                    data[off + 5],
                    data[off + 6],
                    data[off + 7],
                ]);
                self.cells[dst_start + dx] = cell;
            }
        }
        self.dirty_chunks[chunk_id].store(false, Ordering::Release);
        self.index_dirty_chunks[chunk_id].store(true, Ordering::Release);
        self.has_dirty_index.store(true, Ordering::Release);
        self.clear_terrain_topology();
        Ok(())
    }

    /// 任意の Cell スライスをリトルエンディアン固定のバイト列として取得
    pub fn cells_to_bytes_le(cells: &[Cell]) -> std::borrow::Cow<'_, [u8]> {
        #[cfg(target_endian = "little")]
        {
            std::borrow::Cow::Borrowed(bytemuck::cast_slice(cells))
        }
        #[cfg(not(target_endian = "little"))]
        {
            let mut out = Vec::with_capacity(cells.len() * std::mem::size_of::<Cell>());
            for c in cells {
                out.push(c.terrain);
                out.push(c.color_id);
                out.push(c.layers);
                out.push(c.flags);
                out.extend_from_slice(&c.faction_id.to_le_bytes());
                out.extend_from_slice(&c.old_core_faction.to_le_bytes());
            }
            std::borrow::Cow::Owned(out)
        }
    }

    /// 盤面全体をリトルエンディアン固定のバイト列として取得
    pub fn as_bytes_le(&self) -> std::borrow::Cow<'_, [u8]> {
        Self::cells_to_bytes_le(&self.cells)
    }

    /// ダーティマークされたチャンクの勢力領土インデックスを同期する
    fn sync_dirty_index_chunks(&self) {
        if !self.has_dirty_index.load(Ordering::Acquire) {
            return;
        }
        let mut idx = self.faction_index.write();
        for cid in 0..self.total_chunks {
            if self.index_dirty_chunks[cid].swap(false, Ordering::AcqRel) {
                idx.rebuild_chunk(cid, self.width, self.chunks_x, &self.cells);
            }
        }
        self.has_dirty_index.store(false, Ordering::Release);
    }

    /// キャッシュ済みの地形トポロジー（海域ラベリング）を取得する
    pub fn cached_terrain_topology(&self) -> Option<Arc<TerrainTopology>> {
        self.terrain_topology.read().clone()
    }

    /// 地形トポロジーキャッシュを更新する
    pub fn set_terrain_topology(&self, topology: Arc<TerrainTopology>) {
        *self.terrain_topology.write() = Some(topology);
    }

    /// 地形トポロジーキャッシュを破棄する
    pub fn clear_terrain_topology(&self) {
        *self.terrain_topology.write() = None;
    }

    /// 地形トポロジー（海域ラベリング）をキャッシュから取得、または再構築して保存する
    pub fn get_or_build_terrain_topology(&self) -> Arc<TerrainTopology> {
        let total = self.cells.len();
        if self.width == 0 || self.height == 0 || total != self.width * self.height {
            return Arc::new(TerrainTopology {
                fingerprint: TerrainFingerprint {
                    width: self.width,
                    height: self.height,
                    land_count: 0,
                    hash_lo: 0,
                    hash_hi: 0,
                },
                has_sea: false,
                coastal_regions: Vec::new(),
                sea_region_id: Vec::new(),
            });
        }
        if let Some(cached) = self.cached_terrain_topology() {
            if cached.fingerprint.width == self.width && cached.fingerprint.height == self.height {
                return cached;
            }
        }
        let mut guard = self.terrain_topology.write();
        if let Some(cached) = guard.as_ref() {
            if cached.fingerprint.width == self.width && cached.fingerprint.height == self.height {
                return Arc::clone(cached);
            }
        }
        let mut fp_builder = TerrainFingerprintBuilder::new(self.width, self.height, total);
        for cell in &self.cells {
            fp_builder.push(cell.is_land());
        }
        let (fingerprint, has_sea) = fp_builder.finish();
        let built = build_terrain_topology(&self.cells, self.width, self.height, fingerprint, has_sea);
        *guard = Some(Arc::clone(&built));
        built
    }
}
