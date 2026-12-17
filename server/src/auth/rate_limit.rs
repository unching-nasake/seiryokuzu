use parking_lot::RwLock;
use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::BuildHasher;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// レートリミッターおよびロックアウト管理で追跡する最大エントリ数（メモリ枯渇防止）
pub(super) const MAX_TRACKED_ENTRIES: usize = 50_000;
/// 固定シャード数
const SHARD_COUNT: usize = 64;
/// 全走査クリーンアップの最小実行間隔（ミリ秒）
const CLEANUP_COOLDOWN_MS: u64 = 5_000;
/// 上限到達時に最古エントリ置換で検査するサンプル件数
const EVICT_SAMPLE_SIZE: usize = 32;

/// キーから固定シャードインデックスを O(1) で算出する
fn shard_index(key: &str) -> usize {
    static HASHER: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    (HASHER.hash_one(key) as usize) % SHARD_COUNT
}

#[test]
fn cleanup_allows_first_attempt_then_throttles() {
    let epoch = Instant::now();
    let last = AtomicU64::new(u64::MAX);
    assert!(try_acquire_cleanup_slot(epoch, &last));
    assert!(!try_acquire_cleanup_slot(epoch, &last));
}

/// 固定 64 シャードの RwLock<HashMap> 配列を生成する
fn new_shards<T>() -> Box<[RwLock<HashMap<String, T>>]> {
    (0..SHARD_COUNT)
        .map(|_| RwLock::new(HashMap::new()))
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

/// 並行追い出し排他フラグを Drop 時に確実に解除する RAII ガード
pub(super) struct EvictGuard<'a>(&'a AtomicBool);

impl Drop for EvictGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// 同時追い出しを 1 スレッドに制限するための排他取得を試みる
pub(super) fn try_acquire_evict_guard(evicting: &AtomicBool) -> Option<EvictGuard<'_>> {
    evicting
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .ok()
        .map(|_| EvictGuard(evicting))
}

/// 前回実行からクールダウンが経過していれば true を返し、タイムスタンプを原子的に更新する
fn try_acquire_cleanup_slot(epoch: Instant, last_cleanup_ms: &AtomicU64) -> bool {
    let elapsed_ms = epoch.elapsed().as_millis().min(u64::MAX as u128) as u64;
    let last = last_cleanup_ms.load(Ordering::Relaxed);
    if last != u64::MAX && elapsed_ms.saturating_sub(last) < CLEANUP_COOLDOWN_MS {
        return false;
    }
    last_cleanup_ms
        .compare_exchange(last, elapsed_ms, Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
}

/// 固定 64 シャード＋エントリ数・遅延掃除・サンプル追い出しを共有するインメモリテーブル
pub(super) struct ShardedTable<V> {
    #[cfg(test)]
    pub(super) shards: Box<[RwLock<HashMap<String, V>>]>,
    #[cfg(not(test))]
    shards: Box<[RwLock<HashMap<String, V>>]>,
    #[cfg(test)]
    pub(super) entry_count: AtomicUsize,
    #[cfg(not(test))]
    entry_count: AtomicUsize,
    epoch: Instant,
    last_cleanup_ms: AtomicU64,
    evict_cursor: AtomicUsize,
    #[cfg(test)]
    pub(super) evicting: AtomicBool,
    #[cfg(not(test))]
    evicting: AtomicBool,
}

impl<V> ShardedTable<V> {
    fn new() -> Self {
        Self {
            shards: new_shards(),
            entry_count: AtomicUsize::new(0),
            epoch: Instant::now(),
            last_cleanup_ms: AtomicU64::new(u64::MAX),
            evict_cursor: AtomicUsize::new(0),
            evicting: AtomicBool::new(false),
        }
    }

    fn evict_oldest_with<P, T>(&self, priority_pred: Option<P>, ts_of: T)
    where
        P: Fn(&V, Instant) -> bool,
        T: Fn(&V) -> Instant,
    {
        let Some(_guard) = try_acquire_evict_guard(&self.evicting) else {
            return;
        };
        let current = self.entry_count.load(Ordering::Relaxed);
        if current < MAX_TRACKED_ENTRIES {
            return;
        }
        let need = (current - MAX_TRACKED_ENTRIES + 64).min(1024);
        let mut removed = 0usize;
        let start = self.evict_cursor.fetch_add(1, Ordering::Relaxed) % SHARD_COUNT;

        let evict_pass = |filter: Option<&P>, removed: &mut usize| {
            let now = Instant::now();
            for offset in 0..SHARD_COUNT {
                if *removed >= need {
                    break;
                }
                let shard_idx = (start + offset) % SHARD_COUNT;
                let mut map = self.shards[shard_idx].write();
                if map.is_empty() {
                    continue;
                }
                let remain = need - *removed;
                let sample_limit = (remain * 4).max(EVICT_SAMPLE_SIZE);
                let mut candidates: Vec<(String, Instant)> = map
                    .iter()
                    .filter(|(_, v)| filter.is_none_or(|pred| pred(v, now)))
                    .take(sample_limit)
                    .map(|(k, v)| (k.clone(), ts_of(v)))
                    .collect();
                candidates.sort_by_key(|(_, ts)| *ts);

                let mut shard_removed = 0usize;
                for (key, _) in candidates.into_iter().take(remain) {
                    if map.remove(&key).is_some() {
                        shard_removed += 1;
                    }
                }
                if shard_removed > 0 {
                    self.entry_count.fetch_sub(shard_removed, Ordering::Relaxed);
                    *removed += shard_removed;
                }
            }
        };

        if let Some(ref pred) = priority_pred {
            evict_pass(Some(pred), &mut removed);
        }
        if removed < need {
            evict_pass(None, &mut removed);
        }
    }

    /// 新規キー挿入前に上限到達時のみ遅延掃除とサンプル追い出しを実行し、対象シャードのライトロックを取得する
    fn write_for_insert<C, P, T>(
        &self,
        key: &str,
        cleanup: C,
        priority_pred: Option<P>,
        ts_of: T,
    ) -> parking_lot::RwLockWriteGuard<'_, HashMap<String, V>>
    where
        C: FnOnce(&Self),
        P: Fn(&V, Instant) -> bool,
        T: Fn(&V) -> Instant,
    {
        let idx = shard_index(key);
        if self.entry_count.load(Ordering::Relaxed) >= MAX_TRACKED_ENTRIES
            && !self.shards[idx].read().contains_key(key)
        {
            if try_acquire_cleanup_slot(self.epoch, &self.last_cleanup_ms) {
                cleanup(self);
            }
            if self.entry_count.load(Ordering::Relaxed) >= MAX_TRACKED_ENTRIES {
                self.evict_oldest_with(priority_pred, ts_of);
            }
        }
        self.shards[idx].write()
    }

    fn retain_all(&self, keep: impl Fn(&V, Instant) -> bool) {
        let now = Instant::now();
        for shard in self.shards.iter() {
            let mut map = shard.write();
            if map.is_empty() {
                continue;
            }
            let before = map.len();
            map.retain(|_, v| keep(v, now));
            let removed = before.saturating_sub(map.len());
            if removed > 0 {
                self.entry_count.fetch_sub(removed, Ordering::Relaxed);
            }
        }
    }

    fn remove(&self, key: &str) -> bool {
        let idx = shard_index(key);
        let mut map = self.shards[idx].write();
        if map.remove(key).is_some() {
            self.entry_count.fetch_sub(1, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    fn retain_keys(&self, keep: impl Fn(&str) -> bool) {
        for shard in self.shards.iter() {
            let mut map = shard.write();
            if map.is_empty() {
                continue;
            }
            let before = map.len();
            map.retain(|k, _| keep(k));
            let removed = before.saturating_sub(map.len());
            if removed > 0 {
                self.entry_count.fetch_sub(removed, Ordering::Relaxed);
            }
        }
    }

    fn clear(&self) {
        for shard in self.shards.iter() {
            let mut map = shard.write();
            let removed = map.len();
            if removed > 0 {
                map.clear();
                self.entry_count.fetch_sub(removed, Ordering::Relaxed);
            }
        }
    }
}

/// トークンバケット方式のレートリミッター
pub struct RateLimiter {
    burst: f64,
    refill_per_sec: f64,
    #[cfg(test)]
    pub(super) table: ShardedTable<Bucket>,
    #[cfg(not(test))]
    table: ShardedTable<Bucket>,
}

pub(super) struct Bucket {
    tokens: f64,
    last_refill: Instant,
}

impl RateLimiter {
    pub fn new(max_per_sec: u32) -> Self {
        Self::with_burst(max_per_sec as f64, max_per_sec as f64)
    }

    #[cfg(test)]
    pub fn disable_refill_for_test(&mut self) {
        self.refill_per_sec = 0.0;
    }

    #[cfg(test)]
    pub fn entry_count_for_test(&self) -> usize {
        self.table.entry_count.load(Ordering::Relaxed)
    }

    pub(super) fn cleanup_idle_duration(burst: f64, refill_per_sec: f64) -> Duration {
        Duration::from_secs(
            ((burst / refill_per_sec.max(1e-9)).ceil() as u64).clamp(120, 86_400 * 7),
        )
    }

    /// バースト上限と秒間補充レートを個別に指定して生成する
    pub fn with_burst(burst: f64, refill_per_sec: f64) -> Self {
        Self {
            burst,
            refill_per_sec,
            table: ShardedTable::new(),
        }
    }

    /// リクエストを許可できるかチェックし、可能ならトークンを1消費する
    pub fn check_and_consume(&self, key: &str) -> bool {
        self.check_and_consume_with_rate(key, self.burst, self.refill_per_sec)
    }

    /// 動的レート（バースト・秒間補充）を指定してリクエストを許可できるかチェックし、可能ならトークンを1消費する
    pub fn check_and_consume_with_rate(&self, key: &str, burst: f64, refill_per_sec: f64) -> bool {
        let idle = Self::cleanup_idle_duration(burst, refill_per_sec);
        let mut map = self.table.write_for_insert(
            key,
            |table| table.retain_all(|b, now| now.saturating_duration_since(b.last_refill) < idle),
            Option::<fn(&Bucket, Instant) -> bool>::None,
            |b| b.last_refill,
        );
        // 時刻巻き戻り競合を防ぐため、シャードロック取得後に現在時刻を取得する
        let now = Instant::now();
        let entry = map.entry(key.to_string()).or_insert_with(|| {
            self.table.entry_count.fetch_add(1, Ordering::Relaxed);
            Bucket {
                tokens: burst,
                // シャードロック取得後の時刻で初期化する
                last_refill: now,
            }
        });
        let elapsed = now
            .saturating_duration_since(entry.last_refill)
            .as_secs_f64();
        entry.tokens = (entry.tokens + elapsed * refill_per_sec).min(burst);
        entry.last_refill = now;

        if entry.tokens >= 1.0 {
            entry.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// トークンを消費せずに現在リクエスト可能か判定する
    pub fn has_token(&self, key: &str) -> bool {
        let idx = shard_index(key);
        let map = self.table.shards[idx].read();
        let Some(entry) = map.get(key) else {
            return true;
        };
        let elapsed = Instant::now()
            .saturating_duration_since(entry.last_refill)
            .as_secs_f64();
        let available = (entry.tokens + elapsed * self.refill_per_sec).min(self.burst);
        available >= 1.0
    }

    /// 先取り確保したトークンを1つ返却する（上限は burst まで）
    pub fn refund(&self, key: &str) {
        let idx = shard_index(key);
        let mut map = self.table.shards[idx].write();
        if let Some(entry) = map.get_mut(key) {
            let now = Instant::now();
            let elapsed = now
                .saturating_duration_since(entry.last_refill)
                .as_secs_f64();
            entry.tokens = (entry.tokens + elapsed * self.refill_per_sec + 1.0).min(self.burst);
            entry.last_refill = now;
        }
    }

    /// 一定時間アクセスのないバケットを掃除してメモリ肥大を防止
    pub fn cleanup_stale(&self, max_idle: Duration) {
        self.table
            .retain_all(|b, now| now.saturating_duration_since(b.last_refill) < max_idle);
    }

    /// 指定キーのレート制限状態を削除する
    pub fn remove_key(&self, key: &str) -> bool {
        self.table.remove(key)
    }

    /// 区切り文字以降の値が完全一致する全キーのレート制限状態を削除する（例: `"ip|username"`）
    pub fn remove_keys_with_delimited_value(&self, delim: char, expected_value: &str) {
        if expected_value.is_empty() {
            return;
        }
        self.table.retain_keys(|k| {
            !k.split_once(delim)
                .is_some_and(|(_, value)| value == expected_value)
        });
    }

    /// すべてのキーのレート制限状態をクリアする
    pub fn clear(&self) {
        self.table.clear();
    }
}

/// 2段階レート制限の判定結果
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdaptiveRateLimitResult {
    Allowed,
    RejectedNormal,
    RejectedStrict,
}

/// ユーザー別カウント窓の上限到達時に一定期間厳格レートへ切り替えるトークンバケット
pub struct AdaptiveRateLimiter {
    #[cfg(test)]
    normal_burst: f64,
    #[cfg(test)]
    normal_refill_per_sec: f64,
    strict_burst: f64,
    strict_refill_per_sec: f64,
    penalty_duration: Duration,
    #[cfg(test)]
    pub(super) table: ShardedTable<AdaptiveBucket>,
    #[cfg(not(test))]
    table: ShardedTable<AdaptiveBucket>,
}

pub(super) struct AdaptiveBucket {
    tokens: f64,
    last_refill: Instant,
    window_count: u32,
    window_start: Instant,
    penalty_until: Option<Instant>,
}

impl AdaptiveRateLimiter {
    /// 厳格化時のレート・ペナルティ期間を指定して生成する（通常レートは呼び出し時に動的に渡す）
    pub fn new(
        strict_burst: f64,
        strict_refill_per_sec: f64,
        penalty_duration: Duration,
    ) -> Self {
        Self {
            #[cfg(test)]
            normal_burst: strict_burst,
            #[cfg(test)]
            normal_refill_per_sec: strict_refill_per_sec,
            strict_burst,
            strict_refill_per_sec,
            penalty_duration,
            table: ShardedTable::new(),
        }
    }

    #[cfg(test)]
    pub fn new_for_test(
        normal_burst: f64,
        normal_refill_per_sec: f64,
        strict_burst: f64,
        strict_refill_per_sec: f64,
        penalty_duration: Duration,
    ) -> Self {
        Self {
            normal_burst,
            normal_refill_per_sec,
            strict_burst,
            strict_refill_per_sec,
            penalty_duration,
            table: ShardedTable::new(),
        }
    }

    fn is_priority_evictable(e: &AdaptiveBucket, now: Instant, count_window: Duration) -> bool {
        let in_penalty = e.penalty_until.is_some_and(|u| now < u);
        let in_window =
            e.window_count > 0 && now.saturating_duration_since(e.window_start) < count_window;
        !in_penalty && !in_window
    }

    /// 動的なしきい値・カウント窓を指定してリクエスト可否を判定し、許可時はトークンを1消費する
    #[cfg(test)]
    pub fn check_and_consume(
        &self,
        key: &str,
        penalty_threshold: u32,
        count_window: Duration,
    ) -> AdaptiveRateLimitResult {
        self.check_and_consume_impl(
            key,
            self.normal_burst,
            self.normal_refill_per_sec,
            penalty_threshold,
            count_window,
            None,
        )
    }

    /// 動的な通常レート・バースト・しきい値・カウント窓を指定してリクエスト可否を判定する
    pub fn check_and_consume_with_rate(
        &self,
        key: &str,
        normal_burst: f64,
        normal_refill_per_sec: f64,
        penalty_threshold: u32,
        count_window: Duration,
    ) -> AdaptiveRateLimitResult {
        self.check_and_consume_impl(
            key,
            normal_burst,
            normal_refill_per_sec,
            penalty_threshold,
            count_window,
            None,
        )
    }

    #[cfg(test)]
    pub fn check_and_consume_at(
        &self,
        key: &str,
        penalty_threshold: u32,
        count_window: Duration,
        now: Instant,
    ) -> AdaptiveRateLimitResult {
        self.check_and_consume_impl(
            key,
            self.normal_burst,
            self.normal_refill_per_sec,
            penalty_threshold,
            count_window,
            Some(now),
        )
    }

    fn check_and_consume_impl(
        &self,
        key: &str,
        normal_burst: f64,
        normal_refill_per_sec: f64,
        penalty_threshold: u32,
        count_window: Duration,
        fixed_now: Option<Instant>,
    ) -> AdaptiveRateLimitResult {
        let idle = RateLimiter::cleanup_idle_duration(normal_burst, normal_refill_per_sec);
        let mut map = self.table.write_for_insert(
            key,
            |table| {
                table.retain_all(|e, now| {
                    !Self::is_priority_evictable(e, now, count_window)
                        || now.saturating_duration_since(e.last_refill) < idle
                });
            },
            Some(|e: &AdaptiveBucket, now: Instant| Self::is_priority_evictable(e, now, count_window)),
            |e| e.last_refill,
        );
        // シャードロック取得後に時刻を確定させ、並行アクセス間の時刻逆転を防ぐ
        let now = fixed_now.unwrap_or_else(Instant::now);
        let entry = map.entry(key.to_string()).or_insert_with(|| {
            self.table.entry_count.fetch_add(1, Ordering::Relaxed);
            AdaptiveBucket {
                tokens: normal_burst,
                last_refill: now,
                window_count: 0,
                window_start: now,
                penalty_until: None,
            }
        });

        // ペナルティ期間終了またはしきい値無効化(0)時は通常モード・カウントをリセットする
        if let Some(until) = entry.penalty_until {
            if now >= until || penalty_threshold == 0 {
                entry.penalty_until = None;
                entry.window_count = 0;
                entry.window_start = now;
            }
        }

        let in_penalty = entry.penalty_until.is_some();
        let (burst, refill) = if in_penalty {
            (
                self.strict_burst.min(normal_burst),
                self.strict_refill_per_sec.min(normal_refill_per_sec),
            )
        } else {
            (normal_burst, normal_refill_per_sec)
        };

        let elapsed = now
            .saturating_duration_since(entry.last_refill)
            .as_secs_f64();
        entry.tokens = (entry.tokens + elapsed * refill).min(burst);
        entry.last_refill = now;

        if entry.tokens < 1.0 {
            return if in_penalty {
                AdaptiveRateLimitResult::RejectedStrict
            } else {
                AdaptiveRateLimitResult::RejectedNormal
            };
        }

        entry.tokens -= 1.0;

        if !in_penalty && penalty_threshold > 0 {
            if now.saturating_duration_since(entry.window_start) >= count_window {
                entry.window_count = 0;
                entry.window_start = now;
            }
            entry.window_count = entry.window_count.saturating_add(1);
            if entry.window_count >= penalty_threshold {
                entry.penalty_until = Some(now + self.penalty_duration);
                // しきい値到達直後の次リクエストから即座に厳格レートが効くよう残トークンを空にする
                entry.tokens = 0.0;
            }
        }

        AdaptiveRateLimitResult::Allowed
    }

    /// 休眠エントリを掃除する（ペナルティ期間中および有効なカウント窓内のエントリは保持）
    pub fn cleanup_stale(&self, max_idle: Duration, count_window: Duration) {
        self.table.retain_all(|e, now| {
            !Self::is_priority_evictable(e, now, count_window)
                || now.saturating_duration_since(e.last_refill) < max_idle
        });
    }

    /// すべてのキーのレート制限状態をクリアする
    pub fn clear(&self) {
        self.table.clear();
    }
}

/// 連続ログイン失敗によるアカウント・IP ロックアウト管理
pub struct LoginLockout {
    max_failures: u32,
    lockout_duration: Duration,
    #[cfg(test)]
    pub(super) table: ShardedTable<LockoutEntry>,
    #[cfg(not(test))]
    table: ShardedTable<LockoutEntry>,
}

pub(super) struct LockoutEntry {
    failures: u32,
    locked_until: Option<Instant>,
    last_attempt: Instant,
}

impl LoginLockout {
    pub fn new(max_failures: u32, lockout_duration: Duration) -> Self {
        Self {
            max_failures,
            lockout_duration,
            table: ShardedTable::new(),
        }
    }

    /// 指定キーが現在ロックアウト中か判定する
    pub fn is_locked(&self, key: &str) -> bool {
        let idx = shard_index(key);
        let map = self.table.shards[idx].read();
        let Some(entry) = map.get(key) else {
            return false;
        };
        entry
            .locked_until
            .map(|until| Instant::now() < until)
            .unwrap_or(false)
    }

    /// ログイン失敗を記録し、閾値到達時はロックアウトを設定する
    pub fn record_failure(&self, key: &str) {
        let mut map = self.table.write_for_insert(
            key,
            |table| {
                let max_idle = Duration::from_secs(300);
                table.retain_all(|e, now| {
                    let still_locked = e.locked_until.is_some_and(|u| now < u);
                    still_locked || now.saturating_duration_since(e.last_attempt) < max_idle
                });
            },
            Some(|e: &LockoutEntry, now: Instant| e.locked_until.map(|u| now >= u).unwrap_or(true)),
            |e| e.last_attempt,
        );
        // 時刻巻き戻り競合を防ぐため、シャードロック取得後に現在時刻を取得する
        let now = Instant::now();
        let entry = map.entry(key.to_string()).or_insert_with(|| {
            self.table.entry_count.fetch_add(1, Ordering::Relaxed);
            LockoutEntry {
                failures: 0,
                locked_until: None,
                // シャードロック取得後の時刻で初期化する
                last_attempt: now,
            }
        });
        // 過去のロックアウト期間が既に終了していればカウントをリセットする
        if let Some(until) = entry.locked_until {
            if now >= until {
                entry.failures = 0;
                entry.locked_until = None;
            }
        }
        entry.failures = entry.failures.saturating_add(1);
        entry.last_attempt = now;
        if entry.failures >= self.max_failures {
            entry.locked_until = Some(now + self.lockout_duration);
        }
    }

    /// ログイン成功時に失敗履歴をクリアする
    pub fn record_success(&self, key: &str) {
        self.table.remove(key);
    }

    /// 一定時間アクセスのないエントリを掃除する（ロック中は保持）
    pub fn cleanup_stale(&self, max_idle: Duration) {
        self.table.retain_all(|e, now| {
            let still_locked = e.locked_until.is_some_and(|u| now < u);
            still_locked || now.saturating_duration_since(e.last_attempt) < max_idle
        });
    }
}
