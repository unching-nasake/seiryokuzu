use super::board_summary::BoardSummary;
use sqlx::{Row, SqliteConnection};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) fn war_pair(a: i64, b: i64) -> (i64, i64) {
    (a.min(b), a.max(b))
}

pub(super) async fn reload_active_wars(
    tx: &mut SqliteConnection,
    season_id: i64,
) -> Result<(HashSet<(i64, i64)>, HashMap<i64, HashSet<i64>>), sqlx::Error> {
    let war_rows = sqlx::query(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut active_wars: HashSet<(i64, i64)> = HashSet::with_capacity(war_rows.len());
    let mut enemies_by_fid: HashMap<i64, HashSet<i64>> = HashMap::new();
    for r in war_rows {
        let pair = war_pair(r.get("faction_a"), r.get("faction_b"));
        active_wars.insert(pair);
        enemies_by_fid.entry(pair.0).or_default().insert(pair.1);
        enemies_by_fid.entry(pair.1).or_default().insert(pair.0);
    }
    Ok((active_wars, enemies_by_fid))
}


pub(super) fn is_in_cooldown<K: Eq + std::hash::Hash>(
    map: &dashmap::DashMap<K, std::time::Instant>,
    key: &K,
    secs: u64,
) -> bool {
    map.get(key)
        .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(secs))
}

pub(super) async fn collect_faction_member_uids(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    fid: i64,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar::<_, i64>("SELECT user_id FROM faction_members WHERE faction_id = ?")
        .bind(fid)
        .fetch_all(&mut **tx)
        .await
}

pub(super) async fn mark_ceasefire_offer_read(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    from_fid: i64,
    to_fid: i64,
    clear_reverse: bool,
) -> Result<(), sqlx::Error> {
    let to_uids = collect_faction_member_uids(tx, to_fid).await?;
    if !to_uids.is_empty() {
        crate::db::mark_action_notifications_read_in_tx(
            tx,
            season_id,
            "ceasefire_offer",
            from_fid,
            Some(&to_uids),
        )
        .await?;
    }
    if clear_reverse {
        let from_uids = collect_faction_member_uids(tx, from_fid).await?;
        if !from_uids.is_empty() {
            crate::db::mark_action_notifications_read_in_tx(
                tx,
                season_id,
                "ceasefire_offer",
                to_fid,
                Some(&from_uids),
            )
            .await?;
        }
    }
    Ok(())
}


/// `run_dynamic_diplomacy_step` 内の各外交判断ステップで共有するスナップショットと作業状態。
pub(super) struct DynamicDiplomacyContext {
    pub(super) now: String,
    pub(super) cur_tick: i64,
    pub(super) ev_tick: i64,
    pub(super) alive_fids: Vec<i64>,
    pub(super) human_fids: HashSet<i64>,
    pub(super) faction_names: HashMap<i64, String>,
    pub(super) protected_fids: HashSet<i64>,
    pub(super) alliance_of: HashMap<i64, i64>,
    pub(super) alliance_members_map: BTreeMap<i64, Vec<i64>>,
    pub(super) alliance_names: HashMap<i64, String>,
    pub(super) alliance_colors: HashMap<i64, i64>,
    pub(super) used_alliance_names: HashSet<String>,
    pub(super) used_alliance_colors: HashSet<i64>,
    pub(super) alliance_cooldown_fids: HashSet<i64>,
    pub(super) active_wars: HashSet<(i64, i64)>,
    pub(super) enemies_by_fid: HashMap<i64, HashSet<i64>>,
    pub(super) active_truces: HashSet<(i64, i64)>,
    pub(super) suzerain_of: HashMap<i64, i64>,
    pub(super) subjects_of: HashMap<i64, Vec<i64>>,
    pub(super) protectorate_rels: Vec<(i64, i64, i64)>,
    pub(super) protectorate_cooldown_fids: HashSet<i64>,
    pub(super) avg_territory: f64,
    pub(super) left_this_step: HashSet<i64>,
    pub(super) prot_released_this_step: HashSet<i64>,
}

impl DynamicDiplomacyContext {
    pub(super) fn is_protectorate_blocked(&self, a: i64, b: i64) -> bool {
        if self.suzerain_of.get(&a) == Some(&b) || self.suzerain_of.get(&b) == Some(&a) {
            return true;
        }
        if let Some(&suz) = self.suzerain_of.get(&a) {
            if self.alliance_of.get(&suz).is_some()
                && self.alliance_of.get(&suz) == self.alliance_of.get(&b)
            {
                return true;
            }
        }
        if let Some(&suz) = self.suzerain_of.get(&b) {
            if self.alliance_of.get(&suz).is_some()
                && self.alliance_of.get(&suz) == self.alliance_of.get(&a)
            {
                return true;
            }
        }
        false
    }

    pub(super) fn territory_of(&self, summary: &BoardSummary, fid: i64) -> usize {
        u16::try_from(fid)
            .ok()
            .and_then(|u| summary.territory.get(&u).copied())
            .unwrap_or(0)
    }

    pub(super) fn is_adjacent(&self, summary: &BoardSummary, a: i64, b: i64) -> bool {
        match (u16::try_from(a), u16::try_from(b)) {
            (Ok(au), Ok(bu)) => summary
                .adjacent_factions
                .get(&au)
                .is_some_and(|s| s.contains(&bu)),
            _ => false,
        }
    }

    pub(super) fn bloc_territory(&self, summary: &BoardSummary, fid: i64) -> usize {
        if let Some(&aid) = self.alliance_of.get(&fid) {
            if let Some(members) = self.alliance_members_map.get(&aid) {
                return members.iter().map(|&m| self.territory_of(summary, m)).sum();
            }
        }
        self.territory_of(summary, fid)
    }
}

pub(super) async fn load_dynamic_diplomacy_context(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
) -> Result<DynamicDiplomacyContext, sqlx::Error> {
    let now = crate::db::now_rfc3339();
    let cur_tick: i64 = sqlx::query_scalar("SELECT ticks FROM membership_clock")
        .fetch_optional(&mut **tx)
        .await?
        .unwrap_or(0);

    // 生存勢力・名前・保護期間を取得
    let faction_rows = sqlx::query(
        "SELECT id, name, protection_remaining_ticks FROM factions
         WHERE season_id = ? AND is_extinct = 0 ORDER BY id ASC",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;

    let mut alive_fids: Vec<i64> = Vec::with_capacity(faction_rows.len());
    let mut faction_names: HashMap<i64, String> = HashMap::with_capacity(faction_rows.len());
    let mut protected_fids: HashSet<i64> = HashSet::new();
    for r in faction_rows {
        let fid: i64 = r.get("id");
        let name: String = r.get("name");
        let prot: i64 = r.get("protection_remaining_ticks");
        let fid_u16 = u16::try_from(fid).unwrap_or(0);
        if summary.territory.get(&fid_u16).copied().unwrap_or(0) == 0 {
            continue;
        }
        alive_fids.push(fid);
        faction_names.insert(fid, name);
        if prot > 0 {
            protected_fids.insert(fid);
        }
    }

    // 既存同盟・所属マップ（決定論のため BTreeMap を使用）
    let ally_rows = sqlx::query(
        "SELECT a.id, a.name, a.color_id, m.faction_id
         FROM alliances a
         JOIN alliance_members m ON m.alliance_id = a.id
         WHERE a.season_id = ?
         ORDER BY a.id ASC, m.designated DESC, m.id ASC",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut alliance_of: HashMap<i64, i64> = HashMap::new();
    let mut alliance_members_map: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    let mut alliance_names: HashMap<i64, String> = HashMap::new();
    let mut alliance_colors: HashMap<i64, i64> = HashMap::new();
    let mut used_alliance_names: HashSet<String> = HashSet::new();
    let mut used_alliance_colors: HashSet<i64> = HashSet::new();
    for r in ally_rows {
        let aid: i64 = r.get("id");
        let aname: String = r.get("name");
        let acolor: i64 = r.get("color_id");
        let fid: i64 = r.get("faction_id");
        alliance_members_map.entry(aid).or_default().push(fid);
        alliance_names.entry(aid).or_insert_with(|| aname.clone());
        alliance_colors.entry(aid).or_insert(acolor);
        used_alliance_names.insert(aname);
        used_alliance_colors.insert(acolor);
        alliance_of.insert(fid, aid);
    }

    // 同盟再加盟クールダウン中の勢力
    let cooldown_rows = sqlx::query(
        "SELECT faction_id FROM alliance_cooldowns WHERE season_id = ? AND max(remaining_ticks,ban_ticks) > 0",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut alliance_cooldown_fids: HashSet<i64> = HashSet::with_capacity(cooldown_rows.len());
    for r in cooldown_rows {
        alliance_cooldown_fids.insert(r.get("faction_id"));
    }

    // 既存戦争・停戦期間
    let (active_wars, enemies_by_fid) = reload_active_wars(&mut **tx, season_id).await?;

    let truce_rows = sqlx::query(
        "SELECT faction_a, faction_b FROM diplomacy_truces WHERE season_id = ? AND remaining_ticks > 0",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut active_truces: HashSet<(i64, i64)> = HashSet::new();
    for r in truce_rows {
        active_truces.insert(war_pair(r.get("faction_a"), r.get("faction_b")));
    }

    let prot_rows: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT id, suzerain_faction_id, protectorate_faction_id
         FROM protectorates WHERE season_id = ? ORDER BY id ASC",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut suzerain_of: HashMap<i64, i64> = HashMap::new();
    let mut subjects_of: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut protectorate_rels: Vec<(i64, i64, i64)> = Vec::with_capacity(prot_rows.len());
    for (rel_id, suz, sub) in prot_rows {
        suzerain_of.insert(sub, suz);
        subjects_of.entry(suz).or_default().push(sub);
        protectorate_rels.push((rel_id, suz, sub));
    }
    let prot_cd_rows = sqlx::query(
        "SELECT faction_id FROM protectorate_cooldowns WHERE season_id = ? AND remaining_ticks > 0",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut protectorate_cooldown_fids: HashSet<i64> = HashSet::with_capacity(prot_cd_rows.len());
    for r in prot_cd_rows {
        protectorate_cooldown_fids.insert(r.get("faction_id"));
    }

    let total_territory: usize = alive_fids
        .iter()
        .map(|&fid| {
            u16::try_from(fid)
                .ok()
                .and_then(|u| summary.territory.get(&u).copied())
                .unwrap_or(0)
        })
        .sum();
    let avg_territory = if alive_fids.is_empty() {
        0.0
    } else {
        (total_territory as f64) / (alive_fids.len() as f64)
    };

    Ok(DynamicDiplomacyContext {
        now,
        cur_tick,
        // 同盟脱退ステップ直前に表示用 Tick を一度だけ採番し、membership_clock の cur_tick と混同しない。
        ev_tick: 0,
        alive_fids,
        human_fids: HashSet::new(),
        faction_names,
        protected_fids,
        alliance_of,
        alliance_members_map,
        alliance_names,
        alliance_colors,
        used_alliance_names,
        used_alliance_colors,
        alliance_cooldown_fids,
        active_wars,
        enemies_by_fid,
        active_truces,
        suzerain_of,
        subjects_of,
        protectorate_rels,
        protectorate_cooldown_fids,
        avg_territory,
        left_this_step: HashSet::new(),
        prot_released_this_step: HashSet::new(),
    })
}


pub(super) fn is_core_threatened(
    summary: &BoardSummary,
    fid: i64,
    active_wars: &HashSet<(i64, i64)>,
) -> bool {
    u16::try_from(fid).ok().is_some_and(|fu| {
        summary.core_threatened_by.get(&fu).is_some_and(|set| {
            set.iter()
                .any(|&tfid| active_wars.contains(&war_pair(fid, i64::from(tfid))))
        })
    })
}
