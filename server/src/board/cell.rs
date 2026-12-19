use super::CHUNK_SIZE;
use bytemuck::{Pod, Zeroable};
use std::collections::HashMap;

/// 勢力 ID の上限（0xFFFF はクライアント GPU 盤面テクスチャの海センチネルとして予約）
pub const MAX_FACTION_ID: u16 = u16::MAX - 1;

/// サーバー側インメモリ盤面セル（1マス = 8バイト固定長構造体）
/// ビット配置:
/// - terrain bit 0: 地形 (0: 海, 1: 陸地)
/// - terrain bit 1..=4: assimilation_ticks bit 3..=6 (上位4ビット)
/// - terrain bit 5..=7: old_core_ttl bit 4..=6 (上位3ビット)
/// - flags bit 0: is_core (0..1)
/// - flags bit 1..=3: assimilation_ticks bit 0..=2 (自然中核化連続維持カウント 0..=127)
/// - flags bit 4..=7: old_core_ttl bit 0..=3 (旧中核履歴の残りティック数 0..=127)
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct Cell {
    pub terrain: u8,           // bit0: 0=海/1=陸地, bit1..4: assimilation上位, bit5..7: old_core_ttl上位
    pub color_id: u8,          // 0..=255 (現在の表示色)
    pub layers: u8,            // 0..=MAX_LAYERS_LIMIT (重ね塗り層数)
    pub flags: u8,             // bit0: is_core, bit1..3: assimilation(下位3bit), bit4..7: old_core_ttl(下位4bit)
    pub faction_id: u16,       // 0: 無所属, 1..=MAX_FACTION_ID: 勢力ID (0xFFFF は GPU 海センチネル用に予約)
    pub old_core_faction: u16, // 0: なし, 1..65535: 旧中核の勢力ID
}

impl Cell {
    #[inline]
    pub fn is_land(&self) -> bool {
        (self.terrain & 0x01) == 1
    }

    #[inline]
    pub fn is_core(&self) -> bool {
        (self.flags & 0x01) != 0
    }

    #[inline]
    pub fn set_core(&mut self, core: bool) {
        if core {
            self.flags |= 0x01;
        } else {
            self.flags &= !0x01;
        }
    }

    #[inline]
    pub fn assimilation_ticks(&self) -> u8 {
        ((self.flags >> 1) & 0x07) | (((self.terrain >> 1) & 0x0F) << 3)
    }

    #[inline]
    pub fn set_assimilation_ticks(&mut self, ticks: u8) {
        let clamped = ticks.min(127);
        self.flags = (self.flags & !(0x07 << 1)) | ((clamped & 0x07) << 1);
        self.terrain = (self.terrain & !(0x0F << 1)) | (((clamped >> 3) & 0x0F) << 1);
    }

    #[inline]
    pub fn old_core_ttl(&self) -> u8 {
        ((self.flags >> 4) & 0x0F) | (((self.terrain >> 5) & 0x07) << 4)
    }

    #[inline]
    pub fn set_old_core_ttl(&mut self, ttl: u8) {
        let clamped = ttl.min(127);
        self.flags = (self.flags & 0x0F) | ((clamped & 0x0F) << 4);
        self.terrain = (self.terrain & !(0x07 << 5)) | (((clamped >> 4) & 0x07) << 5);
    }

    pub fn has_old_core_history(&self) -> bool {
        self.old_core_faction != 0 && self.old_core_ttl() > 0
    }

    /// 滅亡・併合・保持期間の無効化では、旧仕様の待機中の進捗も破棄する。
    pub(super) fn clear_old_core_history(&mut self) {
        if self.has_old_core_history() && !self.is_core() {
            self.set_assimilation_ticks(0);
        }
        self.old_core_faction = 0;
        self.set_old_core_ttl(0);
    }

    /// セルを明示的なリトルエンディアン 8 バイト配列へシリアライズする
    #[inline]
    pub fn to_le_bytes(self) -> [u8; 8] {
        let fid = self.faction_id.to_le_bytes();
        let ocf = self.old_core_faction.to_le_bytes();
        [
            self.terrain,
            self.color_id,
            self.layers,
            self.flags,
            fid[0],
            fid[1],
            ocf[0],
            ocf[1],
        ]
    }

    /// リトルエンディアン 8 バイト配列からセルをデシリアライズする
    #[inline]
    pub fn from_le_bytes(b: [u8; 8]) -> Self {
        Self {
            terrain: b[0],
            color_id: b[1],
            layers: b[2],
            flags: b[3],
            faction_id: u16::from_le_bytes([b[4], b[5]]),
            old_core_faction: u16::from_le_bytes([b[6], b[7]]),
        }
    }
}

/// チャンク単位の勢力領土・中核インデックス（中核距離計算・残存領土/中核判定の O(1) 化）
#[derive(Default)]
pub(super) struct FactionChunkIndex {
    /// チャンクID -> (勢力ID -> チャンク内の当該勢力陸地セル数)
    chunk_factions: Vec<HashMap<u16, u32>>,
    /// チャンクID -> (勢力ID -> チャンク内の当該勢力中核セル数)
    chunk_cores: Vec<HashMap<u16, u32>>,
    /// 勢力ID -> (チャンクID -> チャンク内の当該勢力陸地セル数)
    pub(super) faction_chunks: HashMap<u16, HashMap<usize, u32>>,
    /// 勢力ID -> (チャンクID -> チャンク内の当該勢力中核セル数)
    pub(super) faction_core_chunks: HashMap<u16, HashMap<usize, u32>>,
    /// 勢力ID -> 盤面全体の当該勢力陸地セル総数
    faction_territory_totals: HashMap<u16, u32>,
    /// 勢力ID -> 盤面全体の当該勢力中核セル総数
    faction_core_totals: HashMap<u16, u32>,
}

impl FactionChunkIndex {
    pub(super) fn new(total_chunks: usize) -> Self {
        Self {
            chunk_factions: vec![HashMap::new(); total_chunks],
            chunk_cores: vec![HashMap::new(); total_chunks],
            faction_chunks: HashMap::new(),
            faction_core_chunks: HashMap::new(),
            faction_territory_totals: HashMap::new(),
            faction_core_totals: HashMap::new(),
        }
    }

    /// チャンク内カウントマップと全体合計マップを差分更新する
    fn adjust_chunk_and_total(
        chunk_map: &mut HashMap<u16, u32>,
        total_map: &mut HashMap<u16, u32>,
        faction_id: u16,
        delta: i32,
    ) {
        if delta > 0 {
            let add = delta as u32;
            *chunk_map.entry(faction_id).or_insert(0) += add;
            *total_map.entry(faction_id).or_insert(0) += add;
        } else if delta < 0 {
            let sub = (-delta) as u32;
            if let Some(cnt) = chunk_map.get_mut(&faction_id) {
                if *cnt <= sub {
                    chunk_map.remove(&faction_id);
                } else {
                    *cnt -= sub;
                }
            }
            if let Some(total) = total_map.get_mut(&faction_id) {
                if *total <= sub {
                    total_map.remove(&faction_id);
                } else {
                    *total -= sub;
                }
            }
        }
    }

    /// 1セル分の勢力領土カウントを差分更新する（O(1)）
    pub(super) fn adjust_cell(&mut self, chunk_id: usize, faction_id: u16, delta: i32) {
        if faction_id == 0 || chunk_id >= self.chunk_factions.len() {
            return;
        }
        Self::adjust_chunk_and_total(
            &mut self.chunk_factions[chunk_id],
            &mut self.faction_territory_totals,
            faction_id,
            delta,
        );
        if delta > 0 {
            *self
                .faction_chunks
                .entry(faction_id)
                .or_default()
                .entry(chunk_id)
                .or_insert(0) += delta as u32;
        } else if delta < 0 {
            let sub = (-delta) as u32;
            if let Some(chunks) = self.faction_chunks.get_mut(&faction_id) {
                if let Some(cnt) = chunks.get_mut(&chunk_id) {
                    if *cnt <= sub {
                        chunks.remove(&chunk_id);
                    } else {
                        *cnt -= sub;
                    }
                }
                if chunks.is_empty() {
                    self.faction_chunks.remove(&faction_id);
                }
            }
        }
    }

    /// 1セル分の勢力中核カウントを差分更新する（O(1)）
    pub(super) fn adjust_core(&mut self, chunk_id: usize, faction_id: u16, delta: i32) {
        if faction_id == 0 || chunk_id >= self.chunk_cores.len() {
            return;
        }
        Self::adjust_chunk_and_total(
            &mut self.chunk_cores[chunk_id],
            &mut self.faction_core_totals,
            faction_id,
            delta,
        );
        if delta > 0 {
            *self
                .faction_core_chunks
                .entry(faction_id)
                .or_default()
                .entry(chunk_id)
                .or_insert(0) += delta as u32;
        } else if delta < 0 {
            let sub = (-delta) as u32;
            if let Some(chunks) = self.faction_core_chunks.get_mut(&faction_id) {
                if let Some(cnt) = chunks.get_mut(&chunk_id) {
                    if *cnt <= sub {
                        chunks.remove(&chunk_id);
                    } else {
                        *cnt -= sub;
                    }
                }
                if chunks.is_empty() {
                    self.faction_core_chunks.remove(&faction_id);
                }
            }
        }
    }

    pub(super) fn territory_count(&self, faction_id: u16) -> u32 {
        self.faction_territory_totals
            .get(&faction_id)
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn core_count(&self, faction_id: u16) -> u32 {
        self.faction_core_totals
            .get(&faction_id)
            .copied()
            .unwrap_or(0)
    }

    /// 指定チャンクの勢力領土・中核カウントを盤面セルから再構築する
    pub(super) fn rebuild_chunk(&mut self, chunk_id: usize, width: usize, chunks_x: usize, cells: &[Cell]) {
        if chunk_id >= self.chunk_factions.len() {
            return;
        }
        // 既存の登録および全体集計を除去
        let old_map = std::mem::take(&mut self.chunk_factions[chunk_id]);
        for (fid, old_cnt) in old_map {
            if let Some(chunks) = self.faction_chunks.get_mut(&fid) {
                chunks.remove(&chunk_id);
                if chunks.is_empty() {
                    self.faction_chunks.remove(&fid);
                }
            }
            if let Some(total) = self.faction_territory_totals.get_mut(&fid) {
                if *total <= old_cnt {
                    self.faction_territory_totals.remove(&fid);
                } else {
                    *total -= old_cnt;
                }
            }
        }
        let old_core_map = std::mem::take(&mut self.chunk_cores[chunk_id]);
        for (fid, old_cnt) in old_core_map {
            if let Some(chunks) = self.faction_core_chunks.get_mut(&fid) {
                chunks.remove(&chunk_id);
                if chunks.is_empty() {
                    self.faction_core_chunks.remove(&fid);
                }
            }
            if let Some(total) = self.faction_core_totals.get_mut(&fid) {
                if *total <= old_cnt {
                    self.faction_core_totals.remove(&fid);
                } else {
                    *total -= old_cnt;
                }
            }
        }

        // チャンク内の陸地・中核セルを集計
        let cx = (chunk_id % chunks_x) * CHUNK_SIZE;
        let cy = (chunk_id / chunks_x) * CHUNK_SIZE;
        let mut new_map: HashMap<u16, u32> = HashMap::new();
        let mut new_core_map: HashMap<u16, u32> = HashMap::new();
        for dy in 0..CHUNK_SIZE {
            let row_start = (cy + dy) * width + cx;
            for c in &cells[row_start..row_start + CHUNK_SIZE] {
                if c.is_land() && c.faction_id != 0 {
                    *new_map.entry(c.faction_id).or_insert(0) += 1;
                    if c.is_core() {
                        *new_core_map.entry(c.faction_id).or_insert(0) += 1;
                    }
                }
            }
        }
        for (&fid, &count) in &new_map {
            self.faction_chunks
                .entry(fid)
                .or_default()
                .insert(chunk_id, count);
            *self.faction_territory_totals.entry(fid).or_insert(0) += count;
        }
        for (&fid, &count) in &new_core_map {
            self.faction_core_chunks
                .entry(fid)
                .or_default()
                .insert(chunk_id, count);
            *self.faction_core_totals.entry(fid).or_insert(0) += count;
        }
        self.chunk_factions[chunk_id] = new_map;
        self.chunk_cores[chunk_id] = new_core_map;
    }
}
