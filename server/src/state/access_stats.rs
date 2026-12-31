use super::AppState;
use chrono::Utc;
use std::collections::VecDeque;

const MINUTES: usize = 7 * 24 * 60;

pub(super) struct AccessStats {
    minute: i64,
    online: usize,
    generation: u64,
    // None はサーバー停止などによる未計測の分。
    peaks: VecDeque<Option<usize>>,
    saved: (i64, Option<usize>),
}

impl AccessStats {
    pub(super) fn new(minute: i64) -> Self {
        Self {
            minute,
            online: 0,
            generation: 0,
            peaks: VecDeque::from([Some(0)]),
            saved: (minute, None),
        }
    }

    // 変化のない分は次の接続・切断・参照時に直前の人数で補完する。
    fn advance(&mut self, minute: i64) {
        if minute <= self.minute {
            return;
        }
        let elapsed = (minute - self.minute).min(MINUTES as i64) as usize;
        self.minute = minute;
        let excess = (self.peaks.len() + elapsed).saturating_sub(MINUTES);
        self.peaks.drain(..excess);
        self.peaks.resize(self.peaks.len() + elapsed, Some(self.online));
    }

    fn record(&mut self, minute: i64, connected: bool) {
        self.advance(minute);
        if connected {
            self.online += 1;
            let peak = self.peaks.back_mut().unwrap();
            *peak = (*peak).max(Some(self.online));
        } else {
            self.online = self.online.saturating_sub(1);
        }
    }
}

impl AppState {
    fn access_minute(&self) -> i64 {
        #[cfg(test)]
        {
            let minute = self.access_minute_override.load(std::sync::atomic::Ordering::Relaxed);
            if minute != 0 {
                return minute;
            }
        }
        Utc::now().timestamp() / 60
    }

    // セッション失効から盤面公開までの間も旧接続の増減を受け付けない。
    pub(super) fn reset_account_presence(&self, next_generation: u64) {
        let mut stats = self.access_stats.lock();
        stats.advance(self.access_minute());
        stats.online = 0;
        stats.generation = next_generation;
    }

    // 同一アカウントの再接続と順序が逆転しないよう、ユーザー別エントリの保護中に呼ぶ。
    pub(crate) fn record_account_presence(&self, generation: u64, connected: bool) {
        let mut stats = self.access_stats.lock();
        if stats.generation == generation {
            stats.record(self.access_minute(), connected);
        }
    }

    pub(crate) fn account_access_stats(&self) -> (i64, Vec<Option<usize>>) {
        let mut stats = self.access_stats.lock();
        stats.advance(self.access_minute());
        let start = (stats.minute + 1 - stats.peaks.len() as i64) * 60;
        (start, stats.peaks.iter().copied().collect())
    }

    // 接続受付前に一度だけ復元。現在の接続人数は引き継がない。
    pub(crate) async fn restore_access_stats(&self) -> Result<(), sqlx::Error> {
        let now = self.access_minute();
        let rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT unix_minute, peak FROM account_access_stats
             WHERE unix_minute BETWEEN ? AND ? ORDER BY unix_minute",
        )
        .bind(now - MINUTES as i64 + 1)
        .bind(now)
        .fetch_all(&self.pool)
        .await?;
        let mut stats = AccessStats::new(now);
        if let Some(&(first, _)) = rows.first() {
            stats.peaks.resize((now - first + 1) as usize, None);
            stats.peaks[(now - first) as usize] = Some(0);
            for (minute, peak) in rows {
                stats.peaks[(minute - first) as usize] = Some(peak as usize);
            }
        }
        // 起動時にシーズン切替済みの場合も、接続を受け付ける世代は維持する。
        let mut current = self.access_stats.lock();
        stats.generation = current.generation;
        *current = stats;
        Ok(())
    }

    pub(crate) async fn flush_access_stats(&self) -> Result<(), sqlx::Error> {
        let (latest, pending) = {
            let mut stats = self.access_stats.lock();
            stats.advance(self.access_minute());
            let latest = (stats.minute, stats.peaks.back().copied().flatten());
            if stats.saved == latest {
                return Ok(());
            }
            // 保存中にもピークが更新されるため、前回保存した分を含めて再確認する。
            let first = stats.minute + 1 - stats.peaks.len() as i64;
            let from = stats.saved.0.max(first);
            let pending: Vec<_> = (from..=stats.minute)
                .filter_map(|minute| {
                    let peak = stats.peaks[(minute - first) as usize]?;
                    (stats.saved != (minute, Some(peak))).then_some((minute, peak as i64))
                })
                .collect();
            (latest, pending)
        };
        let mut tx = crate::db::begin_immediate(&self.pool).await?;
        for (minute, peak) in pending {
            sqlx::query(
                "INSERT INTO account_access_stats (unix_minute, peak) VALUES (?, ?)
                 ON CONFLICT(unix_minute) DO UPDATE SET peak = excluded.peak
                 WHERE excluded.peak > account_access_stats.peak",
            )
            .bind(minute)
            .bind(peak)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("DELETE FROM account_access_stats WHERE unix_minute <= ?")
            .bind(latest.0 - MINUTES as i64)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.access_stats.lock().saved = latest;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_concurrent_peak_and_carries_online_count_across_minutes() {
        let mut stats = AccessStats::new(10);
        stats.record(10, true);
        stats.record(10, false);
        stats.record(10, true);
        stats.record(11, true);
        stats.record(11, false);
        stats.record(14, false);
        stats.advance(15);
        assert_eq!(stats.peaks, [1, 2, 1, 1, 1, 0].map(Some));
        stats.advance(15 + MINUTES as i64 + 1);
        assert_eq!(stats.peaks, vec![Some(0); MINUTES]);
    }
}
