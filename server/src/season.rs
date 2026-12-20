use chrono::{DateTime, Datelike, Duration, FixedOffset, Timelike, Utc};
use serde::{Deserialize, Serialize};

pub const PREP_DURATION_MINUTES: i64 = 12 * 60;
/// 開催中の定期ティックの取りこぼし補完を許可する最大遅延時間（分）
pub const SCHEDULE_CATCHUP_GRACE_MINUTES: i64 = 10;

/// シーズンフェーズ
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeasonPhase {
    /// 準備フェーズ（開幕12時間前 〜 開幕時刻 JST）
    Preparation = 0,
    /// 開催フェーズ（開幕時刻 〜 終了境界 JST）
    Active = 1,
    /// 凍結・結果発表フェーズ（終了境界 〜 次回準備開始 JST）
    Frozen = 2,
}

impl SeasonPhase {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn as_str_name(self) -> &'static str {
        match self {
            Self::Preparation => "preparation",
            Self::Active => "active",
            Self::Frozen => "frozen",
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "preparation" => Some(Self::Preparation),
            "active" => Some(Self::Active),
            "frozen" => Some(Self::Frozen),
            _ => None,
        }
    }
}

/// `game_settings.last_synced_phase` 保存用の `"season_id:phase"` 文字列を生成する
pub fn format_synced_phase_setting(season_id: i64, phase: SeasonPhase) -> String {
    format!("{}:{}", season_id, phase.as_str_name())
}

/// `game_settings.last_synced_phase` 文字列を `(season_id, SeasonPhase)` へパースする
pub fn parse_synced_phase_setting(raw: &str) -> Option<(i64, SeasonPhase)> {
    let (sid_raw, phase_raw) = raw.trim().split_once(':')?;
    let season_id = sid_raw.trim().parse::<i64>().ok().filter(|&v| v > 0)?;
    let phase = SeasonPhase::from_str_name(phase_raw.trim())?;
    Some((season_id, phase))
}

/// 起点月を含む開幕月を通算月で扱い、月末補正を翌周期に持ち越さない。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeasonSchedule {
    pub origin: i64,
    pub months: i64,
    pub start_day: u8,
    pub start_hour: u8,
    pub start_minute: u8,
    pub tick_interval_minutes: u32,
}

impl Default for SeasonSchedule {
    fn default() -> Self {
        Self::from_rules(crate::board::GameRulesConfig::default())
    }
}

impl SeasonSchedule {
    pub fn from_rules(rules: crate::board::GameRulesConfig) -> Self {
        let ym = i64::from(rules.season_origin_month);
        Self {
            origin: ym / 100 * 12 + ym % 100 - 1,
            months: i64::from(rules.season_months),
            start_day: rules.season_start_day,
            start_hour: rules.season_start_hour,
            start_minute: rules.season_start_minute,
            tick_interval_minutes: rules.tick_interval_minutes,
        }
    }

    pub fn max_ticks(self, cycle: i64) -> u32 {
        let minutes = (cycle_end_utc(cycle, self) - cycle_start_utc(cycle, self)).num_minutes();
        (minutes as u64).div_ceil(u64::from(self.tick_interval_minutes)) as u32
    }

    pub fn check_frame_limit(self) -> Result<(), String> {
        // 初期フレーム分を確保する。境界付近のみグレゴリオ暦の400年周期を確認する。
        let budget =
            i64::from(crate::board::MAX_TICKS_LIMIT - 1) * i64::from(self.tick_interval_minutes);
        if (self.months * 31 - 1) * 1440 <= budget {
            return Ok(());
        }
        if (self.months * 28 - 1) * 1440 > budget
            || (1..=4800).any(|id| {
                let origin = self.origin + (id - 1) * self.months % 4800;
                Self { origin, ..self }.max_ticks(1) >= crate::board::MAX_TICKS_LIMIT
            })
        {
            return Err("初期フレームを含めて10万枚を超えるシーズンがあります。月数を減らすかTick間隔を長くしてください".into());
        }
        Ok(())
    }
}

pub fn jst_offset() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("JST offset")
}

pub fn cycle_start_utc(cycle: i64, schedule: SeasonSchedule) -> DateTime<Utc> {
    let month = schedule.origin + (cycle - 1) * schedule.months;
    let year = (month / 12) as i32;
    let m = (month % 12 + 1) as u32;
    let day = (1..=u32::from(schedule.start_day))
        .rev()
        .find_map(|day| chrono::NaiveDate::from_ymd_opt(year, m, day))
        .expect("validated season month");
    day.and_hms_opt(schedule.start_hour.into(), schedule.start_minute.into(), 0)
        .unwrap()
        .and_local_timezone(jst_offset())
        .unwrap()
        .to_utc()
}

pub fn cycle_end_utc(cycle: i64, schedule: SeasonSchedule) -> DateTime<Utc> {
    cycle_start_utc(cycle + 1, schedule) - Duration::days(1)
}

pub fn compute_cycle_id(now: DateTime<Utc>, schedule: SeasonSchedule) -> i64 {
    let opening = now + Duration::minutes(PREP_DURATION_MINUTES);
    let jst = opening.with_timezone(&jst_offset());
    let month = i64::from(jst.year()) * 12 + i64::from(jst.month0());
    let candidate = 1 + (month - schedule.origin).max(0) / schedule.months;
    if candidate > 1 && opening < cycle_start_utc(candidate, schedule) {
        candidate - 1
    } else {
        candidate
    }
}

pub fn next_season_start_utc(now: DateTime<Utc>, schedule: SeasonSchedule) -> DateTime<Utc> {
    let cycle = compute_cycle_id(now, schedule);
    let start = cycle_start_utc(cycle, schedule);
    if now < start {
        start
    } else {
        cycle_start_utc(cycle + 1, schedule)
    }
}

pub fn compute_phase_jst_for_cycle(
    now: DateTime<Utc>,
    cycle: i64,
    schedule: SeasonSchedule,
) -> SeasonPhase {
    if now < cycle_start_utc(cycle, schedule) {
        SeasonPhase::Preparation
    } else if now < cycle_end_utc(cycle, schedule) {
        SeasonPhase::Active
    } else {
        SeasonPhase::Frozen
    }
}

pub fn is_cycle_start_minute(now: DateTime<Utc>, cycle: i64, schedule: SeasonSchedule) -> bool {
    now.timestamp().div_euclid(60) == cycle_start_utc(cycle, schedule).timestamp().div_euclid(60)
}

pub fn is_season_end_boundary_minute_for_cycle(
    now: DateTime<Utc>,
    cycle: i64,
    schedule: SeasonSchedule,
) -> bool {
    now.timestamp().div_euclid(60) == cycle_end_utc(cycle, schedule).timestamp().div_euclid(60)
}

pub fn current_season_end_boundary_for_cycle(
    now: DateTime<Utc>,
    cycle: i64,
    schedule: SeasonSchedule,
) -> Option<DateTime<Utc>> {
    let end = cycle_end_utc(cycle, schedule);
    (now >= end && now < end + Duration::hours(12)).then_some(end)
}

pub fn compute_tick_number_for_cycle(
    now: DateTime<Utc>,
    phase: SeasonPhase,
    cycle: i64,
    schedule: SeasonSchedule,
) -> u32 {
    match phase {
        SeasonPhase::Preparation => 0,
        SeasonPhase::Frozen => schedule.max_ticks(cycle),
        SeasonPhase::Active => {
            let minutes = (now - cycle_start_utc(cycle, schedule))
                .num_minutes()
                .max(0);
            (minutes / i64::from(schedule.tick_interval_minutes)) as u32
        }
    }
}

pub fn latest_scheduled_slot_within_anchor(
    now: DateTime<Utc>,
    interval: u32,
    anchor: DateTime<Utc>,
    max_lag: i64,
) -> Option<DateTime<Utc>> {
    let now = now.with_second(0)?.with_nanosecond(0)?;
    let lag = (now - anchor).num_minutes().rem_euclid(i64::from(interval));
    (lag <= max_lag).then(|| now - Duration::minutes(lag))
}

pub fn next_scheduled_tick(
    now: DateTime<Utc>,
    interval: u32,
    anchor: DateTime<Utc>,
) -> DateTime<Utc> {
    // 開幕時刻は分境界。開幕前の負の差を秒に切り捨てると、枠の直前に1回飛ばしてしまう。
    let elapsed = now.timestamp().div_euclid(60) - anchor.timestamp().div_euclid(60);
    let period = i64::from(interval);
    anchor + Duration::minutes((elapsed.div_euclid(period) + 1) * period)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use chrono::TimeZone;

    pub(crate) fn rollover_cycles(schedule: SeasonSchedule) -> (i64, i64) {
        let target = compute_cycle_id(Utc::now(), schedule);
        // 7月と8月など、前月と同じ日数でも保存漏れを検出できるようにする。
        let previous = (1..target)
            .rev()
            .find(|&cycle| schedule.max_ticks(cycle) != schedule.max_ticks(target))
            .expect("終了Tick数が異なる過去のサイクルが必要");
        (previous, target)
    }

    fn jst(y: i32, m: u32, day: u32, hour: u32) -> DateTime<Utc> {
        jst_offset()
            .with_ymd_and_hms(y, m, day, hour, 0, 0)
            .unwrap()
            .to_utc()
    }

    #[test]
    fn calendar_cycles_clamp_and_restore_month_end() {
        let s = SeasonSchedule {
            origin: 2027 * 12 + 11,
            start_day: 31,
            start_hour: 9,
            ..Default::default()
        };
        assert_eq!(cycle_start_utc(1, s), jst(2027, 12, 31, 9));
        assert_eq!(cycle_start_utc(3, s), jst(2028, 2, 29, 9));
        assert_eq!(cycle_start_utc(4, s), jst(2028, 3, 31, 9));
        assert_eq!(cycle_start_utc(15, s), jst(2029, 2, 28, 9));
        assert_eq!(compute_cycle_id(jst(2027, 1, 1, 0), s), 1);
        assert_eq!(
            compute_phase_jst_for_cycle(jst(2027, 1, 1, 0), 1, s),
            SeasonPhase::Preparation
        );
        let quarterly = SeasonSchedule {
            origin: 2027 * 12,
            months: 3,
            ..Default::default()
        };
        assert_eq!(quarterly.max_ticks(1), 25632);
        assert_eq!(compute_cycle_id(jst(2028, 1, 1, 0), quarterly), 5);
        assert_eq!(compute_cycle_id(jst(2027, 3, 31, 11), quarterly), 1);
        assert_eq!(compute_cycle_id(jst(2027, 3, 31, 12), quarterly), 2);
    }

    #[test]
    fn boundaries_and_partial_ticks() {
        let s = SeasonSchedule {
            origin: 2027 * 12,
            tick_interval_minutes: 61,
            ..Default::default()
        };
        let start = jst(2027, 1, 1, 0);
        let end = jst(2027, 1, 31, 0);
        assert_eq!(
            compute_phase_jst_for_cycle(start, 1, s),
            SeasonPhase::Active
        );
        assert_eq!(compute_phase_jst_for_cycle(end, 1, s), SeasonPhase::Frozen);
        assert_eq!(
            compute_phase_jst_for_cycle(end + Duration::hours(12), 2, s),
            SeasonPhase::Preparation
        );
        assert_eq!(
            compute_tick_number_for_cycle(end - Duration::seconds(1), SeasonPhase::Active, 1, s),
            708
        );
        assert_eq!(s.max_ticks(1), 709);
        assert_eq!(next_season_start_utc(start, s), jst(2027, 2, 1, 0));
        assert_eq!(
            current_season_end_boundary_for_cycle(end + Duration::minutes(3), 1, s),
            Some(end)
        );
        assert_eq!(
            current_season_end_boundary_for_cycle(end + Duration::hours(12), 1, s),
            None
        );
        assert_eq!(
            latest_scheduled_slot_within_anchor(start + Duration::minutes(68), 61, start, 10),
            Some(start + Duration::minutes(61))
        );
        assert_eq!(
            latest_scheduled_slot_within_anchor(start + Duration::minutes(72), 61, start, 10),
            None
        );
        assert_eq!(
            next_scheduled_tick(start + Duration::days(7), 61, start),
            start + Duration::minutes(166 * 61)
        );
    }

    #[test]
    fn synced_phase_setting_roundtrip_and_invalid_inputs() {
        for (phase, expected_str) in [
            (SeasonPhase::Preparation, "12:preparation"),
            (SeasonPhase::Active, "12:active"),
            (SeasonPhase::Frozen, "12:frozen"),
        ] {
            let formatted = format_synced_phase_setting(12, phase);
            assert_eq!(formatted, expected_str);
            assert_eq!(parse_synced_phase_setting(&formatted), Some((12, phase)));
        }

        assert_eq!(
            parse_synced_phase_setting("  7 : ACTIVE  "),
            None,
            "大文字フェーズ名は拒否する"
        );
        assert_eq!(
            parse_synced_phase_setting(" 7 : active "),
            Some((7, SeasonPhase::Active))
        );
        assert_eq!(parse_synced_phase_setting("0:active"), None);
        assert_eq!(parse_synced_phase_setting("-3:frozen"), None);
        assert_eq!(parse_synced_phase_setting("5:unknown"), None);
        assert_eq!(parse_synced_phase_setting("5_active"), None);
    }
}

#[test]
fn frame_limit_checks_later_cycles_and_not_just_upper_bound() {
    let schedule = SeasonSchedule {
        origin: 2023 * 12 + 1,
        months: 16,
        start_day: 1,
        tick_interval_minutes: 7,
        ..SeasonSchedule::default()
    };
    assert!(schedule.max_ticks(1) < crate::board::MAX_TICKS_LIMIT);
    assert!(schedule.check_frame_limit().is_err());
    let valid = SeasonSchedule { months: 9, tick_interval_minutes: 4, ..schedule };
    assert!(valid.check_frame_limit().is_ok());
}
