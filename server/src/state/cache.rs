use super::*;

struct PainterCounts {
    revision: u64,
    counts: Arc<HashMap<u32, u32>>,
}

/// 公開盤面の書き込み入口で版を進める。通常塗りではランキングの DB 世代が変わらず、
/// 塗り手のみの変更では配信用の盤面版も変わらないため、どちらにも依存しない。
pub struct LiveBoard {
    inner: RwLock<Board>,
    revision: AtomicU64,
    painters: Mutex<Option<PainterCounts>>,
    #[cfg(test)]
    pub(crate) scans: AtomicU64,
}

impl LiveBoard {
    pub(super) fn new(board: Board) -> Self {
        Self {
            inner: RwLock::new(board),
            revision: AtomicU64::new(0),
            painters: Mutex::new(None),
            #[cfg(test)]
            scans: AtomicU64::new(0),
        }
    }

    pub fn read(&self) -> parking_lot::RwLockReadGuard<'_, Board> {
        self.inner.read()
    }

    #[cfg(test)]
    pub fn try_read(&self) -> Option<parking_lot::RwLockReadGuard<'_, Board>> {
        self.inner.try_read()
    }

    pub fn get_mut(&mut self) -> &mut Board {
        self.revision.fetch_add(1, Ordering::Release);
        self.inner.get_mut()
    }

    pub fn write(&self) -> parking_lot::RwLockWriteGuard<'_, Board> {
        let guard = self.inner.write();
        self.revision.fetch_add(1, Ordering::Release);
        guard
    }

    // 静止 Tick も配列を差し替えるが、集計対象のチャンクがなければ同じ版を維持する。
    pub(crate) fn write_tick(
        &self,
        index: &[usize],
        painters: &[usize],
    ) -> parking_lot::RwLockWriteGuard<'_, Board> {
        if index.is_empty() && painters.is_empty() {
            self.inner.write()
        } else {
            self.write()
        }
    }

    pub(crate) fn painter_counts(&self) -> (u64, Arc<HashMap<u32, u32>>) {
        let board = self.read();
        let revision = self.revision.load(Ordering::Acquire);
        let mut cache = self.painters.lock();
        if let Some(hit) = cache.as_ref().filter(|hit| hit.revision == revision) {
            return (revision, Arc::clone(&hit.counts));
        }
        #[cfg(test)]
        self.scans.fetch_add(1, Ordering::Relaxed);
        let counts = Arc::new(board.collect_painter_counts());
        *cache = Some(PainterCounts { revision, counts: Arc::clone(&counts) });
        (revision, counts)
    }
}

impl AppState {
    /// 起動エポックを上位32ビットに設定して再起動を跨いだ盤面バージョンの単調増加を保証する
    pub fn init_snapshot_version_for_boot(&self, boot_epoch: u64) {
        let safe_epoch = boot_epoch.clamp(1, u32::MAX as u64);
        self.snapshot_version
            .store(safe_epoch << SNAPSHOT_VERSION_EPOCH_SHIFT, Ordering::Release);
        self.clear_snapshot_cache();
        self.bump_encirclement_port_seas_version();
    }

    /// 発進港海域キャッシュ用のグローバルバージョン（全勢力影響時のみ加算）を進める
    #[inline]
    pub fn bump_encirclement_port_seas_version(&self) -> u64 {
        self.faction_port_seas_global_version
            .fetch_add(1, Ordering::AcqRel)
            + 1
    }

    /// 単セル塗り等で影響した勢力のみ発進港海域キャッシュを無効化する
    pub fn bump_encirclement_port_seas_for_factions(&self, faction_ids: &[u16]) {
        for &fid in faction_ids {
            if fid != 0 {
                self.faction_port_seas_versions
                    .entry(fid)
                    .and_modify(|v| *v = v.wrapping_add(1))
                    .or_insert(1);
            }
        }
    }

    /// 発進港海域キャッシュのグローバル世代と対象勢力別世代が現在値と一致するかを返す
    pub fn port_seas_versions_match(&self, global_ver: u64, faction_vers: &[(u16, u64)]) -> bool {
        if self.faction_port_seas_global_version.load(Ordering::Acquire) != global_ver {
            return false;
        }
        faction_vers.iter().all(|&(fid, expected)| {
            fid == 0
                || self
                    .faction_port_seas_versions
                    .get(&fid)
                    .map(|v| *v)
                    .unwrap_or(0)
                    == expected
        })
    }

    /// 指定 1 勢力のみの発進港海域セットを取得（キャッシュミス時のみ中核チャンク起点 BFS で構築）
    pub fn get_or_build_faction_port_seas(
        &self,
        board: &Board,
        season_id: i64,
        map_gen: u64,
        topology: &crate::board::TerrainTopology,
        faction_id: u16,
    ) -> Arc<HashSet<(u16, u32)>> {
        let (global_ver, fid_ver, cached) =
            self.try_get_cached_faction_port_seas(season_id, map_gen, faction_id);
        if let Some(seas) = cached {
            return seas;
        }
        let built = Arc::new(crate::board::collect_faction_port_seas_for_faction(
            board,
            &topology.sea_region_id,
            faction_id,
        ));
        self.store_cached_faction_port_seas(
            season_id,
            map_gen,
            faction_id,
            global_ver,
            fid_ver,
            Arc::clone(&built),
        );
        built
    }

    /// 指定勢力群の発進港海域セットを勢力別キャッシュを活用しつつ取得・合算する
    pub fn get_or_build_factions_port_seas(
        &self,
        board: &Board,
        season_id: i64,
        map_gen: u64,
        topology: &crate::board::TerrainTopology,
        faction_ids: &[u16],
    ) -> Arc<HashSet<(u16, u32)>> {
        if faction_ids.len() == 1 {
            return self.get_or_build_faction_port_seas(
                board,
                season_id,
                map_gen,
                topology,
                faction_ids[0],
            );
        }
        let mut merged = HashSet::new();
        for &fid in faction_ids {
            if fid == 0 {
                continue;
            }
            let seas =
                self.get_or_build_faction_port_seas(board, season_id, map_gen, topology, fid);
            merged.extend(seas.iter().copied());
        }
        Arc::new(merged)
    }

    /// 指定 1 勢力のみの発進港海域セットを取得（勢力別バージョン管理・中核チャンク起点 BFS）
    /// キャッシュ済み発進港海域集合とバージョン証跡を取得する（ミス時は `(global_ver, fid_ver, None)`）
    pub fn try_get_cached_faction_port_seas(
        &self,
        season_id: i64,
        map_gen: u64,
        faction_id: u16,
    ) -> (u64, u64, Option<Arc<HashSet<(u16, u32)>>>) {
        if faction_id == 0 {
            return (0, 0, Some(Arc::new(HashSet::new())));
        }
        let global_ver = self
            .faction_port_seas_global_version
            .load(Ordering::Acquire);
        let fid_ver = self
            .faction_port_seas_versions
            .get(&faction_id)
            .map(|v| *v)
            .unwrap_or(0);
        if let Some(entry) = self.faction_port_seas_cache.get(&faction_id) {
            let (cs, cm, cg, cf, ref seas) = *entry;
            if cs == season_id && cm == map_gen && cg == global_ver && cf == fid_ver {
                return (global_ver, fid_ver, Some(Arc::clone(seas)));
            }
        }
        (global_ver, fid_ver, None)
    }

    /// 計算済みの発進港海域集合をバージョン一致時のみキャッシュへ保存する
    pub fn store_cached_faction_port_seas(
        &self,
        season_id: i64,
        map_gen: u64,
        faction_id: u16,
        global_ver: u64,
        fid_ver: u64,
        built: Arc<HashSet<(u16, u32)>>,
    ) {
        if faction_id == 0 {
            return;
        }
        let cur_fid_ver = self
            .faction_port_seas_versions
            .get(&faction_id)
            .map(|v| *v)
            .unwrap_or(0);
        if self.current_season_id() == season_id
            && self.map_generation.load(Ordering::Acquire) == map_gen
            && self
                .faction_port_seas_global_version
                .load(Ordering::Acquire)
                == global_ver
            && cur_fid_ver == fid_ver
        {
            self.faction_port_seas_cache.insert(
                faction_id,
                (season_id, map_gen, global_ver, fid_ver, built),
            );
        }
    }

    /// 盤面更新チャンク数分のバージョンを進行し (start_ver, end_ver) を返す（必ず board.write() 保持中に呼ぶ）
    pub fn bump_board_version_n(&self, n: u64) -> (u64, u64) {
        self.preview_bulk_epoch.fetch_add(1, Ordering::AcqRel);
        self.advance_snapshot(n)
    }

    // 単セル変更では旧・新所有者だけを記録。敵境界と同盟港の依存は照合側で判定する。
    pub fn bump_paint_version(&self, n: u64, old: u16, new: u16) -> u64 {
        let (start, end) = self.advance_snapshot(n);
        if old != 0 && old != new {
            self.preview_last_paint.insert(old, end);
        }
        if new != 0 {
            self.preview_last_paint.insert(new, end);
        }
        start
    }

    pub fn preview_unchanged(&self, since: u64, factions: impl IntoIterator<Item = u16>) -> bool {
        factions.into_iter().all(|fid| self.preview_last_paint.get(&fid).is_none_or(|v| *v <= since))
    }

    pub fn bump_recolor_version(&self) -> u64 {
        self.advance_snapshot(1).0
    }

    fn advance_snapshot(&self, n: u64) -> (u64, u64) {
        let count = n.max(1);
        let prev = self.snapshot_version.fetch_add(count, Ordering::AcqRel);
        (prev + 1, prev + count)
    }

    /// インメモリのスナップショットキャッシュを破棄し、世代番号を進める（board.write() 解放直後に呼ぶ）
    pub fn clear_snapshot_cache(&self) {
        let mut guard = self.snapshot_cache.write();
        self.snapshot_cache_epoch.fetch_add(1, Ordering::AcqRel);
        *guard = None;
    }

    /// 開発度盤面バージョンを 1 進める（board.write() 保持中に呼ぶ）
    pub fn bump_dev_version(&self) -> u64 {
        self.dev_snapshot_version.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 盤面書込中に単一セルの完全な版だけ記録する。複数チャンクの版は再生対象外。
    pub fn record_dev_cell(&self, x: u16, y: u16, value: u8) -> u64 {
        let version = self.bump_dev_version();
        let mut recent = self.dev_recent.lock();
        if recent.len() >= 128 { recent.pop_front(); }
        recent.push_back((version,x,y,value));
        version
    }

    /// インメモリの開発度スナップショットキャッシュを破棄し、世代番号を進める
    pub fn clear_dev_snapshot_cache(&self) {
        let mut guard = self.dev_snapshot_cache.write();
        self.dev_recent.lock().clear();
        self.dev_snapshot_cache_epoch.fetch_add(1, Ordering::AcqRel);
        *guard = None;
    }

    /// 単セル塗り等での領土数変動時に勢力一覧キャッシュのみを破棄し、世代番号を進める
    pub fn invalidate_factions_only_cache(&self) {
        let mut guard = self.factions_cache.write();
        self.factions_cache_epoch.fetch_add(1, Ordering::AcqRel);
        *guard = None;
    }

    /// インメモリの包囲経過 Tick 疎マップキャッシュを破棄し、世代番号を進める
    pub fn invalidate_encirclement_cache(&self) {
        let mut guard = self.encirclement_cache.write();
        self.encirclement_cache_epoch
            .fetch_add(1, Ordering::AcqRel);
        *guard = None;
    }

    /// インメモリの勢力一覧キャッシュおよび関連公開キャッシュを一括破棄し、世代番号を進める（勢力・メンバー・戦争等の構造更新後に呼ぶ）
    pub fn invalidate_factions_cache(&self) {
        self.invalidate_factions_only_cache();
        {
            let mut guard = self.player_rankings_cache.write();
            self.player_rankings_cache_epoch
                .fetch_add(1, Ordering::AcqRel);
            *guard = None;
        }
        self.invalidate_encirclement_cache();
        self.invalidate_online_users_cache();
        self.invalidate_diplomacy_cache();
        self.invalidate_timelapse_frames(Some(self.current_season_id()));
    }

    pub fn recording_version(&self, season: i64) -> (u64, u64) {
        let epochs = self.timelapse_season_epochs.lock();
        (self.timelapse_frames_epoch.load(Ordering::Acquire),
            epochs.get(&season).copied().unwrap_or(0))
    }

    pub fn invalidate_timelapse_frames(&self, season: Option<i64>) {
        let mut cache = self.timelapse_frames_cache.write();
        let mut epochs = self.timelapse_season_epochs.lock();
        if let Some(id) = season {
            let epoch = epochs.entry(id).or_default();
            *epoch = epoch.wrapping_add(1);
            cache.remove(&id);
        } else {
            self.timelapse_frames_epoch.fetch_add(1, Ordering::AcqRel);
            epochs.clear();
            cache.clear();
        }
    }

    /// インメモリの外交公開情報キャッシュを破棄し、世代番号を進める
    pub fn invalidate_diplomacy_cache(&self) {
        let mut guard = self.diplomacy_cache.write();
        self.diplomacy_cache_epoch.fetch_add(1, Ordering::AcqRel);
        *guard = None;
        drop(guard);
        // 停戦・開戦・同盟支援変更で陥落OFF時の成立包囲表示も変わるため包囲キャッシュを失効させる
        self.invalidate_encirclement_cache();
    }

    /// 外交公開情報キャッシュを参照し、ヒット時は共有データを、ミス時は読み取り開始前の世代番号を返す
    pub fn read_diplomacy_cache(
        &self,
        season_id: i64,
        ttl: std::time::Duration,
    ) -> Result<Arc<CachedDiplomacyPublic>, u64> {
        let map_gen = self.map_generation.load(Ordering::Acquire);
        let guard = self.diplomacy_cache.read();
        if let Some(ref cached) = *guard {
            if cached.season_id == season_id
                && cached.map_generation == map_gen
                && cached.cached_at.elapsed() < ttl
            {
                return Ok(Arc::clone(cached));
            }
        }
        Err(self.diplomacy_cache_epoch.load(Ordering::Acquire))
    }

    /// 読み取り開始前からキャッシュ無効化やシーズン・盤面切替が起きていない場合のみ外交公開情報キャッシュへ格納する
    pub fn store_diplomacy_cache_if_fresh(
        &self,
        season_id: i64,
        epoch_before: u64,
        data: Arc<CachedDiplomacyPublic>,
    ) -> bool {
        let mut guard = self.diplomacy_cache.write();
        if self.diplomacy_cache_epoch.load(Ordering::Acquire) != epoch_before
            || self.current_season_id() != season_id
            || self.map_generation.load(Ordering::Acquire) != data.map_generation
        {
            return false;
        }
        *guard = Some(data);
        true
    }

    /// インメモリのオンラインユーザー一覧キャッシュを破棄し、世代番号を進める
    pub fn invalidate_online_users_cache(&self) {
        let mut guard = self.online_users_cache.write();
        self.online_users_cache_epoch
            .fetch_add(1, Ordering::AcqRel);
        *guard = None;
    }

    /// オンラインユーザー一覧キャッシュを参照し、ヒット時はバイト列を、ミス時は読み取り開始前の世代番号を返す
    pub fn read_online_users_cache(
        &self,
        season_id: i64,
        ttl: std::time::Duration,
    ) -> Result<Bytes, u64> {
        let guard = self.online_users_cache.read();
        if let Some((cached_season, cached_at, ref json_bytes)) = *guard {
            if cached_season == season_id && cached_at.elapsed() < ttl {
                return Ok(json_bytes.clone());
            }
        }
        Err(self.online_users_cache_epoch.load(Ordering::Acquire))
    }

    /// 読み取り開始前からキャッシュ無効化やシーズン切替が起きていない場合のみオンラインユーザー一覧キャッシュへ格納する
    pub fn store_online_users_cache_if_fresh(
        &self,
        season_id: i64,
        epoch_before: u64,
        json_bytes: Bytes,
    ) -> bool {
        let mut guard = self.online_users_cache.write();
        if self.online_users_cache_epoch.load(Ordering::Acquire) != epoch_before
            || self.current_season_id() != season_id
        {
            return false;
        }
        *guard = Some((season_id, Instant::now(), json_bytes));
        true
    }

    /// プレイヤーランキングキャッシュを参照し、ヒット時はバイト列を、ミス時は読み取り開始前の世代番号を返す
    pub fn read_player_rankings_cache(
        &self,
        season_id: i64,
        ttl: std::time::Duration,
    ) -> Result<Bytes, u64> {
        let guard = self.player_rankings_cache.read();
        if self.player_rankings_inflight_mutations.load(Ordering::Acquire) == 0 {
            if let Some((cached_season, cached_at, ref json_bytes)) = *guard {
                if cached_season == season_id && cached_at.elapsed() < ttl {
                    return Ok(json_bytes.clone());
                }
            }
        }
        Err(self.player_rankings_cache_epoch.load(Ordering::Acquire))
    }

    /// 読み取り開始前からキャッシュ無効化やシーズン切替、進行中更新が起きていない場合のみプレイヤーランキングキャッシュへ格納する
    pub fn store_player_rankings_cache_if_fresh(
        &self,
        board_revision: u64,
        season_id: i64,
        epoch_before: u64,
        json_bytes: Bytes,
    ) -> bool {
        let mut guard = self.player_rankings_cache.write();
        if self.board.revision.load(Ordering::Acquire) != board_revision
            || self.player_rankings_inflight_mutations.load(Ordering::Acquire) > 0
            || self.player_rankings_cache_epoch.load(Ordering::Acquire) != epoch_before
            || self.current_season_id() != season_id
        {
            return false;
        }
        *guard = Some((season_id, Instant::now(), json_bytes));
        true
    }

    /// ランキングに関わる DB 確定〜メモリ盤面反映区間を更新中としてマークする RAII ガードを返す
    pub fn begin_player_rankings_mutation(&self) -> PlayerRankingsMutationGuard<'_> {
        self.player_rankings_inflight_mutations
            .fetch_add(1, Ordering::AcqRel);
        self.invalidate_factions_cache();
        PlayerRankingsMutationGuard { state: self }
    }

    /// ランキングに関わる DB 確定〜メモリ盤面反映区間が進行中かどうか
    pub fn has_inflight_player_rankings_mutation(&self) -> bool {
        self.player_rankings_inflight_mutations.load(Ordering::Acquire) > 0
    }

    /// 包囲経過 Tick 疎マップキャッシュを参照し、ヒット時はバイト列を、ミス時は読み取り開始前の世代番号を返す
    pub fn read_encirclement_cache(
        &self,
        season_id: i64,
        map_generation: u64,
        ttl: std::time::Duration,
    ) -> Result<Bytes, u64> {
        let guard = self.encirclement_cache.read();
        if let Some((cached_season, cached_map_gen, cached_at, ref json_bytes)) = *guard {
            if cached_season == season_id
                && cached_map_gen == map_generation
                && cached_at.elapsed() < ttl
            {
                return Ok(json_bytes.clone());
            }
        }
        Err(self.encirclement_cache_epoch.load(Ordering::Acquire))
    }

    /// 読み取り開始前からキャッシュ無効化・シーズン切替・マップ再生成が起きていない場合のみ包囲経過キャッシュへ格納する
    pub fn store_encirclement_cache_if_fresh(
        &self,
        season_id: i64,
        map_generation: u64,
        epoch_before: u64,
        json_bytes: Bytes,
    ) -> bool {
        let mut guard = self.encirclement_cache.write();
        if self.encirclement_cache_epoch.load(Ordering::Acquire) != epoch_before
            || self.current_season_id() != season_id
            || self.map_generation.load(Ordering::Acquire) != map_generation
        {
            return false;
        }
        *guard = Some((season_id, map_generation, Instant::now(), json_bytes));
        true
    }

    /// 勢力一覧キャッシュを参照し、ヒット時はバイト列を、ミス時は読み取り開始前の世代番号を返す
    pub fn read_factions_cache(
        &self,
        season_id: i64,
        ttl: std::time::Duration,
    ) -> Result<(Bytes, u64), u64> {
        let guard = self.factions_cache.read();
        if let Some((cached_season, map, cached_at, ref json_bytes)) = *guard {
            if cached_season == season_id && cached_at.elapsed() < ttl
                && map == self.map_generation.load(Ordering::Acquire)
            {
                return Ok((json_bytes.clone(), map));
            }
        }
        Err(self.factions_cache_epoch.load(Ordering::Acquire))
    }

    /// 読み取り開始前からキャッシュ無効化やシーズン切替が起きていない場合のみ勢力一覧キャッシュへ格納する
    pub fn store_factions_cache_if_fresh(
        &self,
        season_id: i64,
        map: u64,
        epoch_before: u64,
        json_bytes: Bytes,
    ) -> bool {
        let mut guard = self.factions_cache.write();
        if self.factions_cache_epoch.load(Ordering::Acquire) != epoch_before
            || self.map_generation.load(Ordering::Acquire) != map
            || self.current_season_id() != season_id
        {
            return false;
        }
        *guard = Some((season_id, map, Instant::now(), json_bytes));
        true
    }
}

/// 分離独立など DB 確定〜メモリ盤面反映の区間をランキング集計に対して更新中として保護するガード
pub struct PlayerRankingsMutationGuard<'a> {
    state: &'a AppState,
}

impl Drop for PlayerRankingsMutationGuard<'_> {
    fn drop(&mut self) {
        self.state.invalidate_factions_cache();
        self.state
            .player_rankings_inflight_mutations
            .fetch_sub(1, Ordering::AcqRel);
    }
}
