//! デバッグ Bot の戦略層（盤面 1 パス要約・自動塗り方針切替・動的ランダム外交）。

use super::profile::{BotPersonality, BotRng, DebugBotConfig};
use crate::board::Board;
use crate::state::AppState;
use serde::Serialize;
use sqlx::{Row, SqliteConnection};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// デバッグ Bot が部分割譲候補として返す隣接辺境（非中核）スパン
#[derive(Clone, Debug, Serialize)]
pub struct CessionBorderHint {
    pub from_fid: u16,
    pub to_fid: u16,
    pub spans: Vec<[u16; 3]>,
}

/// 1 パスの盤面走査で構築する勢力別軽量サマリ
#[derive(Default, Debug)]
pub(crate) struct BoardSummary {
    pub width: usize,
    pub height: usize,
    pub territory: HashMap<u16, usize>,
    pub cores: HashMap<u16, Vec<(u16, u16)>>,
    /// 盤面上で隣接している勢力ペア（双方向で登録）
    pub adjacent_factions: HashMap<u16, BTreeSet<u16>>,
    /// 未占領の陸地に隣接している勢力集合
    pub has_unclaimed_neighbor: HashSet<u16>,
    /// 自国中核の近傍（4近傍）に敵領土がある勢力集合
    pub core_threatened_by: HashMap<u16, BTreeSet<u16>>,
    /// 非中核の隣接辺境セル（最大12マス）
    pub border_non_core_cells: BTreeMap<(u16, u16), Vec<(u16, u16)>>,
    /// 建国候補として利用する未占領かつ旧中核履歴のない陸地サンプル（最大8マス）
    pub unclaimed_land_samples: Vec<(u16, u16)>,
}

impl BoardSummary {
    /// 盤面全体を 1 パス O(W*H) で走査し、勢力ごとの領土・中核・隣接勢力・中核脅威を抽出する。
    pub(crate) fn from_board(board: &Board) -> Self {
        let width = board.width;
        let height = board.height;
        let mut summary = Self {
            width,
            height,
            ..Default::default()
        };
        let mut fallback_unclaimed: Vec<(u16, u16)> = Vec::new();
        let cells = &board.cells;
        for y in 0..height {
            let row_off = y * width;
            for x in 0..width {
                let cell = cells[row_off + x];
                if !cell.is_land() {
                    continue;
                }
                let fid = cell.faction_id;
                if fid == 0 {
                    if !cell.has_old_core_history() {
                        let pt = (x as u16, y as u16);
                        if summary.unclaimed_land_samples.len() < 8 && (x + y * 31) % 7 == 0 {
                            summary.unclaimed_land_samples.push(pt);
                        } else if fallback_unclaimed.len() < 8 {
                            fallback_unclaimed.push(pt);
                        }
                    }
                    continue;
                }
                *summary.territory.entry(fid).or_default() += 1;
                let is_core = cell.is_core();
                if is_core {
                    summary
                        .cores
                        .entry(fid)
                        .or_default()
                        .push((x as u16, y as u16));
                }
                // 4近傍の他勢力を隣接として記録（右・下だけでも双方向登録で十分だが、中核脅威は全4方向見る）
                let neighbors = [
                    (x.wrapping_sub(1), y, x > 0),
                    (x + 1, y, x + 1 < width),
                    (x, y.wrapping_sub(1), y > 0),
                    (x, y + 1, y + 1 < height),
                ];
                for (nx, ny, ok) in neighbors {
                    if !ok {
                        continue;
                    }
                    let ncell = cells[ny * width + nx];
                    if !ncell.is_land() {
                        continue;
                    }
                    let nfid = ncell.faction_id;
                    if nfid == 0 {
                        summary.has_unclaimed_neighbor.insert(fid);
                        continue;
                    }
                    if nfid == fid {
                        continue;
                    }
                    summary.adjacent_factions.entry(fid).or_default().insert(nfid);
                    if is_core {
                        summary.core_threatened_by.entry(fid).or_default().insert(nfid);
                    } else {
                        let entry = summary.border_non_core_cells.entry((fid, nfid)).or_default();
                        if entry.len() < 12 {
                            let pt = (x as u16, y as u16);
                            if entry.last() != Some(&pt) {
                                entry.push(pt);
                            }
                        }
                    }
                }
            }
        }
        if summary.unclaimed_land_samples.len() < 8 {
            for pt in fallback_unclaimed {
                if summary.unclaimed_land_samples.len() >= 8 {
                    break;
                }
                summary.unclaimed_land_samples.push(pt);
            }
        }
        summary
    }

    /// 建国候補として利用する未占領陸地座標 `[x, y]` の一覧を返す。
    pub(crate) fn build_unclaimed_land_hints(&self) -> Vec<[u16; 2]> {
        self.unclaimed_land_samples
            .iter()
            .map(|&(x, y)| [x, y])
            .collect()
    }

    /// 中核セルの有無にかかわらず隣接している有向勢力ペア `[from_fid, to_fid]` を返す。
    pub(crate) fn build_adjacent_pairs(&self) -> Vec<[u16; 2]> {
        let mut pairs: Vec<[u16; 2]> = Vec::new();
        for (&from_fid, neighbors) in &self.adjacent_factions {
            for &to_fid in neighbors {
                pairs.push([from_fid, to_fid]);
            }
        }
        pairs.sort_unstable();
        pairs
    }

    /// 非中核の隣接辺境セルを `[y, x1, x2]` スパンへ圧縮して部分割譲ヒントを生成する。
    pub(crate) fn build_cession_hints(&self) -> Vec<CessionBorderHint> {
        let mut hints = Vec::with_capacity(self.border_non_core_cells.len());
        for (&(from_fid, to_fid), cells) in &self.border_non_core_cells {
            if cells.is_empty() {
                continue;
            }
            let mut sorted: Vec<(u16, u16)> = cells.iter().map(|&(x, y)| (y, x)).collect();
            sorted.sort_unstable();
            sorted.dedup();
            let mut spans: Vec<[u16; 3]> = Vec::new();
            for (y, x) in sorted {
                if let Some(last) = spans.last_mut() {
                    if last[0] == y && last[2].saturating_add(1) == x {
                        last[2] = x;
                        continue;
                    }
                }
                spans.push([y, x, x]);
            }
            if !spans.is_empty() {
                hints.push(CessionBorderHint {
                    from_fid,
                    to_fid,
                    spans,
                });
            }
        }
        hints
    }
}

#[derive(Default, Debug, Serialize)]
pub struct StrategyStepReport {
    pub strategy_updates: usize,
    pub wars_declared: usize,
    pub ally_joins: usize,
    pub ceasefires_scheduled: usize,
    pub ceasefires_proposed: usize,
    pub ceasefires_rejected: usize,
    pub campaign_ceasefires_scheduled: usize,
    pub alliances_formed: usize,
    pub alliances_joined: usize,
    pub alliances_left: usize,
    pub alliances_transferred: usize,
    pub alliances_kicked: usize,
    pub protectorates_formed: usize,
    pub protectorates_released: usize,
    pub protectorate_revolts: usize,
    pub ap_refills_triggered: usize,
}

const BOT_ALLIANCE_NAMES: &[&str] = &[
    "北方防衛同盟",
    "中央協調機構",
    "黎明盟約",
    "黄金商業同盟",
    "星辰連合",
    "蒼海条約機構",
    "鉄壁防衛条約",
    "翡翠協調同盟",
    "暁光同盟",
    "極東安全保障条約",
];

fn war_pair(a: i64, b: i64) -> (i64, i64) {
    (a.min(b), a.max(b))
}

async fn reload_active_wars(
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

/// 勢力別の自動塗り設定（方針・対象勢力・範囲・AP温存）を戦況と性格に応じて更新する。
pub(crate) async fn apply_auto_paint_strategy_updates(
    tx: &mut SqliteConnection,
    summary: &BoardSummary,
    personalities: &HashMap<i64, BotPersonality>,
    active_wars: &HashSet<(i64, i64)>,
    subjects_of: &HashMap<i64, Vec<i64>>,
    max_ap: i64,
    rng: &mut BotRng,
) -> Result<usize, sqlx::Error> {
    // 勢力ごとの敵一覧をまとめる
    let mut enemies_by_fid: HashMap<i64, Vec<i64>> = HashMap::new();
    for &(a, b) in active_wars {
        enemies_by_fid.entry(a).or_default().push(b);
        enemies_by_fid.entry(b).or_default().push(a);
    }

    // 所属かつ自動塗り有効なユーザーを取得
    let user_rows = sqlx::query(
        "SELECT id, faction_id, ap FROM users
         WHERE faction_id > 0 AND auto_paint_enabled = 1
         ORDER BY faction_id ASC, id ASC",
    )
    .fetch_all(&mut *tx)
    .await?;

    let mut members_by_fid: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
    for row in user_rows {
        let uid: i64 = row.get("id");
        let fid: i64 = row.get("faction_id");
        let ap: i64 = row.get("ap");
        members_by_fid.entry(fid).or_default().push((uid, ap));
    }

    let mut updated = 0usize;
    let reserve_level = (max_ap / 3).clamp(10, 150);

    for (fid, members) in members_by_fid {
        let Ok(fid_u16) = u16::try_from(fid) else {
            continue;
        };
        let personality = personalities
            .get(&fid)
            .copied()
            .unwrap_or(BotPersonality::Expansionist);

        let enemies = enemies_by_fid.get(&fid);
        let has_war = enemies.is_some_and(|e| !e.is_empty());

        if !has_war {
            // 平時: default + all に戻しつつ、好戦系は一定確率で AP を少し温存する
            let want_reserve = matches!(
                personality,
                BotPersonality::Aggressive | BotPersonality::Opportunist
            ) && rng.next_f64() < 0.35;
            for (uid, _ap) in members {
                let (ap_mode, reserve_ap) = if want_reserve {
                    ("reserve", reserve_level)
                } else {
                    ("ratio", 0)
                };
                let res = sqlx::query(
                    "UPDATE users
                     SET auto_paint_mode = 'all',
                         auto_paint_targets = '{}',
                         auto_paint_strategy = 'default',
                         auto_paint_strategy_faction_id = 0,
                         auto_paint_ap_mode = ?,
                         auto_paint_reserve_ap = ?
                     WHERE id = ?
                       AND (auto_paint_mode != 'all'
                            OR auto_paint_strategy != 'default'
                            OR auto_paint_strategy_faction_id != 0
                            OR auto_paint_ap_mode != ?)",
                )
                .bind(ap_mode)
                .bind(reserve_ap)
                .bind(uid)
                .bind(ap_mode)
                .execute(&mut *tx)
                .await?;
                if res.rows_affected() > 0 {
                    updated += 1;
                }
            }
            continue;
        }

        let enemy_list = enemies.unwrap();
        // 保護国の中核を脅かしている交戦敵を最優先し、次に最も領土が少ない隣接敵を優先標的とする
        let adj_set = summary.adjacent_factions.get(&fid_u16);
        let subj_list = subjects_of.get(&fid);
        let focus_enemy = enemy_list
            .iter()
            .copied()
            .min_by_key(|&efid| {
                let eu16 = u16::try_from(efid).unwrap_or(0);
                let threatens_subject = subj_list.is_some_and(|subs| {
                    subs.iter().any(|&sub| {
                        u16::try_from(sub).ok().is_some_and(|sub_u16| {
                            summary
                                .core_threatened_by
                                .get(&sub_u16)
                                .is_some_and(|s| s.contains(&eu16))
                        })
                    })
                });
                let is_adj = adj_set.is_some_and(|s| s.contains(&eu16));
                let terr = summary.territory.get(&eu16).copied().unwrap_or(usize::MAX);
                (
                    if threatens_subject { 0u8 } else { 1u8 },
                    if is_adj { 0u8 } else { 1u8 },
                    terr,
                    efid,
                )
            })
            .unwrap_or(enemy_list[0]);

        // 自国中核が交戦中の敵に隣接されているか
        let under_core_threat = summary.core_threatened_by.get(&fid_u16).is_some_and(|set| {
            set.iter()
                .any(|&tfid| active_wars.contains(&war_pair(fid, i64::from(tfid))))
        });

        let defend_count = if under_core_threat {
            ((members.len() as f64) * personality.defense_member_ratio()).ceil() as usize
        } else if personality == BotPersonality::Defensive && members.len() >= 2 {
            1
        } else {
            0
        };

        // 重点標的の敵中核があれば、攻撃役のうち 1 人だけ targeted で中核周辺 7x7 を集中攻略
        let target_core_rect_json = u16::try_from(focus_enemy)
            .ok()
            .and_then(|eu16| summary.cores.get(&eu16))
            .and_then(|cores| cores.first().copied())
            .map(|(cx, cy)| {
                let x1 = cx.saturating_sub(3);
                let y1 = cy.saturating_sub(3);
                let x2 = (usize::from(cx) + 3).min(summary.width.saturating_sub(1)) as u16;
                let y2 = (usize::from(cy) + 3).min(summary.height.saturating_sub(1)) as u16;
                format!(
                    "{{\"rects\":[{{\"x1\":{},\"y1\":{},\"x2\":{},\"y2\":{}}}],\"cells\":[]}}",
                    x1, y1, x2, y2
                )
            });

        let mut assigned_targeted = false;
        for (idx, (uid, _ap)) in members.into_iter().enumerate() {
            let (mode, targets, strategy, strategy_fid) = if idx < defend_count {
                ("all", "{}".to_string(), "defend", 0i64)
            } else if !assigned_targeted
                && personality == BotPersonality::Aggressive
                && target_core_rect_json.is_some()
            {
                assigned_targeted = true;
                (
                    "targeted",
                    target_core_rect_json.clone().unwrap(),
                    "default",
                    0i64,
                )
            } else {
                ("all", "{}".to_string(), "invade", focus_enemy)
            };

            let res = sqlx::query(
                "UPDATE users
                 SET auto_paint_mode = ?,
                     auto_paint_targets = ?,
                     auto_paint_strategy = ?,
                     auto_paint_strategy_faction_id = ?,
                     auto_paint_ap_mode = 'ratio',
                     auto_paint_reserve_ap = 0
                 WHERE id = ?
                   AND (auto_paint_mode != ?
                        OR auto_paint_targets != ?
                        OR auto_paint_strategy != ?
                        OR auto_paint_strategy_faction_id != ?
                        OR auto_paint_ap_mode != 'ratio')",
            )
            .bind(mode)
            .bind(&targets)
            .bind(strategy)
            .bind(strategy_fid)
            .bind(uid)
            .bind(mode)
            .bind(&targets)
            .bind(strategy)
            .bind(strategy_fid)
            .execute(&mut *tx)
            .await?;
            if res.rows_affected() > 0 {
                updated += 1;
            }
        }
    }

    Ok(updated)
}

/// `tx.commit()` 成功後にのみメモリ上・WS へ反映する外交・経済副作用（ロールバック時の漏洩防止）
#[derive(Default, Debug)]
pub(crate) struct DiplomacyPostCommitEffects {
    pub rejected_individual_cooldowns: Vec<(i64, i64)>,
    pub accepted_individual_cooldowns: Vec<(i64, i64)>,
    pub rejected_campaign_cooldowns: Vec<(i64, i64)>,
    /// `(recipient_uids, title, body)`
    pub alliance_notices: Vec<(Vec<i64>, &'static str, String)>,
    /// AP均等配布で AP が変化した `(user_id, next_ap)`
    pub ap_synced_users: Vec<(i64, i64)>,
    /// AP均等配布を実行した勢力 ID
    pub refilled_factions: Vec<i64>,
}

fn is_in_cooldown<K: Eq + std::hash::Hash>(
    map: &dashmap::DashMap<K, std::time::Instant>,
    key: &K,
    secs: u64,
) -> bool {
    map.get(key)
        .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(secs))
}

async fn collect_faction_member_uids(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    fid: i64,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar::<_, i64>("SELECT user_id FROM faction_members WHERE faction_id = ?")
        .bind(fid)
        .fetch_all(&mut **tx)
        .await
}

async fn mark_ceasefire_offer_read(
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

/// 動的ランダム外交（途中宣戦・侵略側途中参戦・停戦スケジュール・新規同盟結成）を実行する。
#[allow(clippy::too_many_arguments)]
/// `run_dynamic_diplomacy_step` 内の各外交判断ステップで共有するスナップショットと作業状態。
struct DynamicDiplomacyContext {
    now: String,
    cur_tick: i64,
    ev_tick: i64,
    alive_fids: Vec<i64>,
    faction_names: HashMap<i64, String>,
    protected_fids: HashSet<i64>,
    alliance_of: HashMap<i64, i64>,
    alliance_members_map: BTreeMap<i64, Vec<i64>>,
    alliance_names: HashMap<i64, String>,
    alliance_colors: HashMap<i64, i64>,
    used_alliance_names: HashSet<String>,
    used_alliance_colors: HashSet<i64>,
    alliance_cooldown_fids: HashSet<i64>,
    active_wars: HashSet<(i64, i64)>,
    enemies_by_fid: HashMap<i64, HashSet<i64>>,
    active_truces: HashSet<(i64, i64)>,
    suzerain_of: HashMap<i64, i64>,
    subjects_of: HashMap<i64, Vec<i64>>,
    protectorate_rels: Vec<(i64, i64, i64)>,
    protectorate_cooldown_fids: HashSet<i64>,
    avg_territory: f64,
    left_this_step: HashSet<i64>,
    prot_released_this_step: HashSet<i64>,
}

impl DynamicDiplomacyContext {
    fn is_protectorate_blocked(&self, a: i64, b: i64) -> bool {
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

    fn territory_of(&self, summary: &BoardSummary, fid: i64) -> usize {
        u16::try_from(fid)
            .ok()
            .and_then(|u| summary.territory.get(&u).copied())
            .unwrap_or(0)
    }

    fn is_adjacent(&self, summary: &BoardSummary, a: i64, b: i64) -> bool {
        match (u16::try_from(a), u16::try_from(b)) {
            (Ok(au), Ok(bu)) => summary
                .adjacent_factions
                .get(&au)
                .is_some_and(|s| s.contains(&bu)),
            _ => false,
        }
    }

    fn bloc_territory(&self, summary: &BoardSummary, fid: i64) -> usize {
        if let Some(&aid) = self.alliance_of.get(&fid) {
            if let Some(members) = self.alliance_members_map.get(&aid) {
                return members.iter().map(|&m| self.territory_of(summary, m)).sum();
            }
        }
        self.territory_of(summary, fid)
    }
}

async fn load_dynamic_diplomacy_context(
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
        "SELECT faction_id FROM alliance_cooldowns WHERE season_id = ? AND remaining_ticks > 0",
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

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_dynamic_diplomacy_step(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    economy_by_fid: &HashMap<u16, crate::board::FactionEconomySnapshot>,
    faction_points: &HashMap<i64, i64>,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    war_grudges: &[(i64, i64)],
    report: &mut StrategyStepReport,
) -> Result<DiplomacyPostCommitEffects, sqlx::Error> {
    run_dynamic_diplomacy_step_with_ev_tick(
        state,
        tx,
        season_id,
        summary,
        economy_by_fid,
        faction_points,
        config,
        personalities,
        rng,
        war_grudges,
        report,
        || state.current_tick_number(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_dynamic_diplomacy_step_with_ev_tick<F>(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    economy_by_fid: &HashMap<u16, crate::board::FactionEconomySnapshot>,
    faction_points: &HashMap<i64, i64>,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    war_grudges: &[(i64, i64)],
    report: &mut StrategyStepReport,
    read_ev_tick: F,
) -> Result<DiplomacyPostCommitEffects, sqlx::Error>
where
    F: FnOnce() -> u32,
{
    let mut effects = DiplomacyPostCommitEffects::default();
    let mut ctx = load_dynamic_diplomacy_context(tx, season_id, summary).await?;
    let rules = state.current_game_rules();

    step_war_declarations(tx, season_id, summary, economy_by_fid, faction_points, config, personalities, rng, war_grudges, &mut ctx, report).await?;
    step_ally_joins(tx, season_id, summary, config, personalities, rng, &mut ctx, report).await?;
    step_ceasefires(state, tx, season_id, summary, config, personalities, rng, &rules, &mut ctx, &mut effects, report).await?;
    // 旧実装と同様、宣戦・途中参戦・停戦完了後かつ同盟脱退直前に記録用 Tick を一度だけ採番する。
    ctx.ev_tick = i64::from(read_ev_tick());
    step_alliance_leaves(tx, season_id, summary, config, personalities, rng, &rules, &mut ctx, report).await?;
    step_alliance_leadership(tx, season_id, summary, config, personalities, rng, &mut ctx, &mut effects, report).await?;
    step_alliance_formations(tx, season_id, summary, config, personalities, rng, &rules, &mut ctx, report).await?;
    step_alliance_joins(tx, season_id, summary, config, personalities, rng, &rules, &mut ctx, report).await?;
    step_protectorate_releases(tx, season_id, summary, config, personalities, rng, &rules, &mut ctx, report).await?;
    step_protectorate_formations(state, tx, season_id, summary, config, personalities, rng, &rules, &mut ctx, report).await?;

    Ok(effects)
}

#[allow(clippy::too_many_arguments)]
async fn step_war_declarations(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    economy_by_fid: &HashMap<u16, crate::board::FactionEconomySnapshot>,
    faction_points: &HashMap<i64, i64>,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    war_grudges: &[(i64, i64)],
    ctx: &mut DynamicDiplomacyContext,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    // 1. 途中宣戦布告（戦力比・相手の疲弊・自国の余力・性格・割譲要求却下の因縁による状況判断）
    let grudge_set: HashSet<(i64, i64)> = war_grudges.iter().copied().collect();
    let war_roll = config.war_declare_prob > 0.0 && rng.next_f64() < config.war_declare_prob;
    let grudge_roll = !grudge_set.is_empty() && rng.next_f64() < 0.75;
    if war_roll || grudge_roll {
        let mut candidates: Vec<(i64, i64, f64)> = Vec::new();
        for &att in &ctx.alive_fids {
            if ctx.protected_fids.contains(&att) {
                continue;
            }
            let Ok(att_u16) = u16::try_from(att) else {
                continue;
            };
            let Some(adjs) = summary.adjacent_factions.get(&att_u16) else {
                continue;
            };
            let p = personalities
                .get(&att)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            let att_enemies_cnt = ctx.enemies_by_fid.get(&att).map_or(0, HashSet::len);
            let att_threatened = summary.core_threatened_by.get(&att_u16).is_some_and(|set| {
                set.iter()
                    .any(|&tfid| ctx.active_wars.contains(&war_pair(att, i64::from(tfid))))
            });
            let att_bloc = ctx.bloc_territory(summary, att).max(1) as f64;
            let att_terr = ctx.territory_of(summary, att) as f64;

            for &def_u16 in adjs {
                let def = i64::from(def_u16);
                if def == att || !ctx.faction_names.contains_key(&def) || ctx.protected_fids.contains(&def)
                {
                    continue;
                }
                if ctx.alliance_of.get(&att).is_some() && ctx.alliance_of.get(&att) == ctx.alliance_of.get(&def)
                {
                    continue;
                }
                if ctx.is_protectorate_blocked(att, def) {
                    continue;
                }
                let pair = war_pair(att, def);
                if ctx.active_wars.contains(&pair) || ctx.active_truces.contains(&pair) {
                    continue;
                }
                let is_grudge = grudge_set.contains(&(att, def));
                if !war_roll && !is_grudge {
                    continue;
                }

                let mut score = p.aggression_weight();
                if is_grudge {
                    score += 5.0;
                }

                // 自陣営と相手陣営の戦力比
                let def_bloc =
                    ctx.bloc_territory(summary, def).max(1) as f64;
                let ratio = att_bloc / def_bloc;
                if ratio >= 1.5 {
                    score += 2.0;
                } else if ratio >= 1.0 {
                    score += 0.8;
                } else if ratio < 0.65 {
                    score -= 2.0;
                }

                // 相手がすでに他国と交戦中・中核危機なら漁夫の利を狙いやすい
                let def_enemies_cnt = ctx.enemies_by_fid.get(&def).map_or(0, HashSet::len);
                if def_enemies_cnt > 0 {
                    score += match p {
                        BotPersonality::Opportunist => 2.8,
                        BotPersonality::Aggressive => 1.6,
                        BotPersonality::Expansionist | BotPersonality::Defensive => 0.8,
                    };
                }
                let def_threatened = summary.core_threatened_by.get(&def_u16).is_some_and(|set| {
                    set.iter()
                        .any(|&tfid| ctx.active_wars.contains(&war_pair(def, i64::from(tfid))))
                });
                if def_threatened {
                    score += 1.5;
                }

                // 自国が中核危機・多正面戦中なら新規開戦を自制する
                if att_threatened {
                    score -= 4.0;
                }
                if att_enemies_cnt >= 2 {
                    score -= 3.5;
                } else if att_enemies_cnt == 1 {
                    score -= 1.8;
                } else if att_terr >= ctx.avg_territory {
                    score += 0.6;
                }

                // 経済状態: 自国赤字・収支悪化なら新規開戦を控え、相手赤字なら好機とみなす
                let att_pts = faction_points.get(&att).copied().unwrap_or(0);
                let att_net = economy_by_fid.get(&att_u16).map_or(0, |s| s.net);
                if att_pts < 0 || att_net < 0 {
                    score -= 2.5;
                }
                let def_pts = faction_points.get(&def).copied().unwrap_or(0);
                if def_pts < 0 {
                    score += match p {
                        BotPersonality::Opportunist => 1.2,
                        BotPersonality::Aggressive => 0.8,
                        BotPersonality::Expansionist | BotPersonality::Defensive => 0.3,
                    };
                }

                if score > 0.0 {
                    let jitter = rng.next_f64() * 0.6;
                    candidates.push((att, def, score + jitter));
                }
            }
        }
        if !candidates.is_empty() {
            candidates.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            let pick_pool = candidates.len().min(4);
            let (att, def, _) = candidates[rng.gen_range(pick_pool)];
            let (immediate, _) =
                crate::db::wars::preview_declare_opponents(&mut **tx, season_id, att, def).await?;
            if !immediate.is_empty() {
                let _war_id = crate::db::wars::declare(&mut **tx, season_id, att, def, &ctx.now).await?;
                let att_name = ctx.faction_names.get(&att).cloned().unwrap_or_default();
                let def_name = ctx.faction_names.get(&def).cloned().unwrap_or_default();
                let _ = sqlx::query(
                    "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                     VALUES (?, 0, 0, 'システム', ?, ?, 'war', ?, 0, ?)",
                )
                .bind(season_id)
                .bind(att)
                .bind(def)
                .bind(format!("{} が {} に宣戦布告した", att_name, def_name))
                .bind(&ctx.now)
                .execute(&mut **tx)
                .await;
                let (refreshed_wars, refreshed_enemies) = reload_active_wars(&mut **tx, season_id).await?;
                ctx.active_wars = refreshed_wars;
                ctx.enemies_by_fid = refreshed_enemies;
                report.wars_declared += 1;
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn step_ally_joins(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    ctx: &mut DynamicDiplomacyContext,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    // 2. 侵略側途中参戦（隣接・余力・防衛側の疲弊・性格による状況判断）
    if config.ally_join_prob > 0.0 && rng.next_f64() < config.ally_join_prob {
        let join_rows = sqlx::query(
            "SELECT m.war_id, m.fid
             FROM war_members m
             JOIN campaigns c ON c.id = m.war_id
             WHERE c.season_id = ? AND m.attacking = 1 AND m.joined = 0
             ORDER BY m.war_id ASC, m.fid ASC",
        )
        .bind(season_id)
        .fetch_all(&mut **tx)
        .await?;

        if !join_rows.is_empty() {
            let defender_rows = sqlx::query(
                "SELECT m.war_id, m.fid
                 FROM war_members m
                 JOIN campaigns c ON c.id = m.war_id
                 WHERE c.season_id = ? AND m.attacking = 0",
            )
            .bind(season_id)
            .fetch_all(&mut **tx)
            .await?;
            let mut defenders_by_war: HashMap<i64, Vec<i64>> = HashMap::new();
            for r in defender_rows {
                defenders_by_war
                    .entry(r.get("war_id"))
                    .or_default()
                    .push(r.get("fid"));
            }

            let mut join_candidates: Vec<(i64, i64, f64)> = Vec::new();
            for r in join_rows {
                let war_id: i64 = r.get("war_id");
                let fid: i64 = r.get("fid");
                if !ctx.faction_names.contains_key(&fid) {
                    continue;
                }
                // 現在の参戦資格と実際に追加できる相手を確認してから上位候補へ入れる
                if !crate::db::wars::has_invitation(&mut **tx, season_id, fid, Some(war_id), None)
                    .await?
                {
                    continue;
                }
                let (immediate_opps, _waiting_opps) =
                    crate::db::wars::preview_join_opponents(&mut **tx, season_id, war_id, fid)
                        .await?;
                if immediate_opps.is_empty() {
                    continue;
                }
                let p = personalities
                    .get(&fid)
                    .copied()
                    .unwrap_or(BotPersonality::Expansionist);
                let mut score = p.aggression_weight();

                let defenders = if !immediate_opps.is_empty() {
                    immediate_opps.as_slice()
                } else {
                    defenders_by_war
                        .get(&war_id)
                        .map(Vec::as_slice)
                        .unwrap_or(&[])
                };
                let adj_to_defender = defenders.iter().any(|&dfid| ctx.is_adjacent(summary, fid, dfid));
                if adj_to_defender {
                    score += 2.5;
                } else {
                    score -= 0.5;
                }

                // 防衛側が疲弊しているなら参戦メリットが高い
                let defender_strained = defenders.iter().any(|&dfid| {
                    ctx.enemies_by_fid.get(&dfid).map_or(0, HashSet::len) >= 2
                        || u16::try_from(dfid).ok().is_some_and(|du| {
                            summary.core_threatened_by.get(&du).is_some_and(|set| {
                                set.iter().any(|&tfid| {
                                    ctx.active_wars.contains(&war_pair(dfid, i64::from(tfid)))
                                })
                            })
                        })
                });
                if defender_strained {
                    score += if p == BotPersonality::Opportunist {
                        2.5
                    } else {
                        1.5
                    };
                }

                // 自国が中核危機・多正面戦中なら参戦を控える
                let self_threatened = u16::try_from(fid).ok().is_some_and(|fu| {
                    summary.core_threatened_by.get(&fu).is_some_and(|set| {
                        set.iter()
                            .any(|&tfid| ctx.active_wars.contains(&war_pair(fid, i64::from(tfid))))
                    })
                });
                if self_threatened {
                    score -= 3.5;
                }
                if ctx.enemies_by_fid.get(&fid).map_or(0, HashSet::len) >= 2 {
                    score -= 2.0;
                }

                if score > 0.0 {
                    let jitter = rng.next_f64() * 0.6;
                    join_candidates.push((war_id, fid, score + jitter));
                }
            }

            join_candidates
                .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            for (war_id, fid, _) in join_candidates.into_iter().take(5) {
                if crate::db::wars::join_invited(&mut **tx, season_id, war_id, fid, &ctx.now).await? {
                    let fname = ctx.faction_names.get(&fid).cloned().unwrap_or_default();
                    let _ = sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, 0, 'war', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(fid)
                    .bind(format!("{} が侵略側で途中参戦した", fname))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await;
                    // 不可侵待ちの相手を交戦中と誤認しないよう、同じTXで確定DBから再構築する
                    let (refreshed_wars, refreshed_enemies) =
                        reload_active_wars(&mut **tx, season_id).await?;
                    ctx.active_wars = refreshed_wars;
                    ctx.enemies_by_fid = refreshed_enemies;
                    report.ally_joins += 1;
                    break;
                }
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn step_ceasefires(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    rules: &crate::board::GameRulesConfig,
    ctx: &mut DynamicDiplomacyContext,
    effects: &mut DiplomacyPostCommitEffects,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    if config.ceasefire_prob > 0.0
        && !ctx.active_wars.is_empty()
        && rng.next_f64() < config.ceasefire_prob
    {
        let desire_for_peace = |fid: i64, opp: i64| -> f64 {
            let p = personalities
                .get(&fid)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            let mut s = match p {
                BotPersonality::Defensive => 1.5,
                BotPersonality::Expansionist => 0.6,
                BotPersonality::Opportunist => 0.4,
                BotPersonality::Aggressive => -1.0,
            };
            let enemy_cnt = ctx.enemies_by_fid.get(&fid).map_or(0, HashSet::len);
            if enemy_cnt >= 3 {
                s += 3.2;
            } else if enemy_cnt >= 2 {
                s += 2.2;
            }
            let threatened = u16::try_from(fid).ok().is_some_and(|fu| {
                summary.core_threatened_by.get(&fu).is_some_and(|set| {
                    set.iter()
                        .any(|&tfid| ctx.active_wars.contains(&war_pair(fid, i64::from(tfid))))
                })
            });
            if threatened {
                s += 2.5;
            }
            let my_terr = ctx.territory_of(summary, fid);
            let opp_terr = ctx.territory_of(summary, opp).max(1);
            if !threatened
                && my_terr >= opp_terr.saturating_mul(2)
                && matches!(p, BotPersonality::Aggressive | BotPersonality::Opportunist)
            {
                // 圧倒的優勢で押し切れるときは停戦しにくい
                s -= 2.5;
            }
            s
        };

        let scheduled_rows = sqlx::query(
            "SELECT war_id, sender, recipient FROM ceasefire_schedules WHERE season_id = ?",
        )
        .bind(season_id)
        .fetch_all(&mut **tx)
        .await?;
        let mut scheduled_ceasefires: HashSet<(i64, i64)> = HashSet::new();
        let mut scheduled_war_ids: HashSet<i64> = HashSet::new();
        for r in scheduled_rows {
            let wid: i64 = r.get("war_id");
            if wid > 0 {
                scheduled_war_ids.insert(wid);
            } else {
                scheduled_ceasefires.insert(war_pair(r.get("sender"), r.get("recipient")));
            }
        }

        // 同盟戦（war_joint）を抽出し、個別停戦の対象から外しつつ陣営代表・メンバーを把握する
        let joint_rows: Vec<(i64, i64, i64, i64, i64)> = sqlx::query_as(
            "SELECT j.war_id, j.faction_a, j.faction_b, j.rep_a, j.rep_b
             FROM war_joint j
             JOIN campaigns c ON c.id = j.war_id AND c.season_id = ?
             ORDER BY j.war_id ASC, j.faction_a ASC, j.faction_b ASC",
        )
        .bind(season_id)
        .fetch_all(&mut **tx)
        .await?;
        let mut joint_pairs: HashSet<(i64, i64)> = HashSet::new();
        let mut joint_wars: BTreeMap<i64, (i64, i64, BTreeSet<i64>, BTreeSet<i64>)> =
            BTreeMap::new();
        for (wid, fa, fb, rep_a, rep_b) in joint_rows {
            joint_pairs.insert(war_pair(fa, fb));
            let base_a = rep_a.min(rep_b);
            let base_b = rep_a.max(rep_b);
            let entry = joint_wars
                .entry(wid)
                .or_insert_with(|| (base_a, base_b, BTreeSet::new(), BTreeSet::new()));
            if rep_a == entry.0 {
                entry.2.insert(fa);
                entry.3.insert(fb);
            } else {
                entry.2.insert(fb);
                entry.3.insert(fa);
            }
        }

        // 3A. 個別停戦（既存の有効提案を応答処理した上で、新規提案→即時応答評価を行う）
        let mut pending_individual: HashSet<(i64, i64)> = HashSet::new();
        let mut handled_individual: HashSet<(i64, i64)> = HashSet::new();
        let prop_rows: Vec<(i64, i64, i64, i64)> = sqlx::query_as(
            "SELECT id, from_faction_id, to_faction_id, effective_tick
             FROM ceasefire_proposals
             WHERE season_id = ? AND expires_tick > ?
             ORDER BY id ASC",
        )
        .bind(season_id)
        .bind(ctx.cur_tick)
        .fetch_all(&mut **tx)
        .await?;
        for (prop_id, from_fid, to_fid, effective_tick) in prop_rows {
            let pair = war_pair(from_fid, to_fid);
            if !ctx.active_wars.contains(&pair)
                || joint_pairs.contains(&pair)
                || scheduled_ceasefires.contains(&pair)
            {
                continue;
            }
            let recv_desire = desire_for_peace(to_fid, from_fid);
            let from_name = ctx.faction_names.get(&from_fid).cloned().unwrap_or_default();
            let to_name = ctx.faction_names.get(&to_fid).cloned().unwrap_or_default();
            if recv_desire >= 0.5 {
                let del = sqlx::query("DELETE FROM ceasefire_proposals WHERE id = ?")
                    .bind(prop_id)
                    .execute(&mut **tx)
                    .await?;
                if del.rows_affected() > 0 {
                    let res = sqlx::query(
                        "INSERT OR IGNORE INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick)
                         VALUES (?, 0, ?, ?, ?)",
                    )
                    .bind(season_id)
                    .bind(from_fid)
                    .bind(to_fid)
                    .bind(effective_tick)
                    .execute(&mut **tx)
                    .await?;
                    if res.rows_affected() > 0 {
                        let rev_del = sqlx::query(
                            "DELETE FROM ceasefire_proposals WHERE season_id = ? AND from_faction_id = ? AND to_faction_id = ?",
                        )
                        .bind(season_id)
                        .bind(to_fid)
                        .bind(from_fid)
                        .execute(&mut **tx)
                        .await?;
                        mark_ceasefire_offer_read(
                            tx,
                            season_id,
                            from_fid,
                            to_fid,
                            rev_del.rows_affected() > 0,
                        )
                        .await?;
                        sqlx::query(
                            "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                             VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                        )
                        .bind(season_id)
                        .bind(to_fid)
                        .bind(from_fid)
                        .bind(format!("{} が {} からの停戦提案を受諾した", to_name, from_name))
                        .bind(&ctx.now)
                        .execute(&mut **tx)
                        .await?;
                        scheduled_ceasefires.insert(pair);
                        handled_individual.insert(pair);
                        effects.accepted_individual_cooldowns.push((from_fid, to_fid));
                        report.ceasefires_scheduled += 1;
                    }
                }
            } else if recv_desire <= -0.5 {
                let del = sqlx::query("DELETE FROM ceasefire_proposals WHERE id = ?")
                    .bind(prop_id)
                    .execute(&mut **tx)
                    .await?;
                if del.rows_affected() > 0 {
                    mark_ceasefire_offer_read(tx, season_id, from_fid, to_fid, false).await?;
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(to_fid)
                    .bind(from_fid)
                    .bind(format!("{} が {} からの停戦提案を拒否した", to_name, from_name))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;
                    handled_individual.insert(pair);
                    effects.rejected_individual_cooldowns.push((from_fid, to_fid));
                    report.ceasefires_rejected += 1;
                }
            } else {
                pending_individual.insert(pair);
            }
        }

        let mut war_list: Vec<(i64, i64)> = ctx.active_wars.iter().copied().collect();
        war_list.sort_unstable();
        let mut cf_candidates: Vec<(i64, i64, f64)> = Vec::new();
        for (fa, fb) in war_list {
            let pair = war_pair(fa, fb);
            if joint_pairs.contains(&pair)
                || scheduled_ceasefires.contains(&pair)
                || pending_individual.contains(&pair)
                || handled_individual.contains(&pair)
            {
                continue;
            }
            let da = desire_for_peace(fa, fb);
            let db = desire_for_peace(fb, fa);
            let (sender, opp, sender_desire) = if da >= db {
                (fa, fb, da)
            } else {
                (fb, fa, db)
            };
            if sender_desire > 0.5 {
                let jitter = rng.next_f64() * 0.6;
                cf_candidates.push((sender, opp, sender_desire + jitter));
            }
        }
        cf_candidates
            .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));

        for (sender, opp, _) in cf_candidates.into_iter().take(3) {
            if is_in_cooldown(
                &state.ceasefire_reject_cooldown,
                &(sender, opp),
                crate::state::CEASEFIRE_REJECT_COOLDOWN_SECS,
            ) || is_in_cooldown(
                &state.ceasefire_cancel_cooldown,
                &(sender, opp),
                crate::state::CEASEFIRE_CANCEL_COOLDOWN_SECS,
            ) || is_in_cooldown(
                &state.ceasefire_accept_cooldown,
                &war_pair(sender, opp),
                crate::state::CEASEFIRE_ACCEPT_COOLDOWN_SECS,
            ) {
                continue;
            }
            let crate::db::ceasefires::ProposalWindow::Open { expiry, effective } =
                crate::db::ceasefires::deadlines(&mut **tx, season_id, 0, sender, opp, *rules)
                    .await?
            else {
                continue;
            };
            let ins = sqlx::query(
                "INSERT OR IGNORE INTO ceasefire_proposals
                 (season_id, from_faction_id, to_faction_id, proposed_by, created_at, expires_tick, effective_tick)
                 VALUES (?, ?, ?, 0, ?, ?, ?)",
            )
            .bind(season_id)
            .bind(sender)
            .bind(opp)
            .bind(&ctx.now)
            .bind(expiry)
            .bind(effective)
            .execute(&mut **tx)
            .await?;
            if ins.rows_affected() > 0 {
                let prop_id = ins.last_insert_rowid();
                report.ceasefires_proposed += 1;
                let sender_name = ctx.faction_names.get(&sender).cloned().unwrap_or_default();
                let opp_name = ctx.faction_names.get(&opp).cloned().unwrap_or_default();
                let recv_desire = desire_for_peace(opp, sender);
                if recv_desire >= 0.5 {
                    sqlx::query("DELETE FROM ceasefire_proposals WHERE id = ?")
                        .bind(prop_id)
                        .execute(&mut **tx)
                        .await?;
                    let res = sqlx::query(
                        "INSERT OR IGNORE INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick)
                         VALUES (?, 0, ?, ?, ?)",
                    )
                    .bind(season_id)
                    .bind(sender)
                    .bind(opp)
                    .bind(effective)
                    .execute(&mut **tx)
                    .await?;
                    if res.rows_affected() > 0 {
                        let rev_del = sqlx::query(
                            "DELETE FROM ceasefire_proposals WHERE season_id = ? AND from_faction_id = ? AND to_faction_id = ?",
                        )
                        .bind(season_id)
                        .bind(opp)
                        .bind(sender)
                        .execute(&mut **tx)
                        .await?;
                        mark_ceasefire_offer_read(
                            tx,
                            season_id,
                            sender,
                            opp,
                            rev_del.rows_affected() > 0,
                        )
                        .await?;
                        sqlx::query(
                            "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                             VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                        )
                        .bind(season_id)
                        .bind(opp)
                        .bind(sender)
                        .bind(format!("{} が {} との停戦を受諾した", opp_name, sender_name))
                        .bind(&ctx.now)
                        .execute(&mut **tx)
                        .await?;
                        scheduled_ceasefires.insert(war_pair(sender, opp));
                        effects.accepted_individual_cooldowns.push((sender, opp));
                        report.ceasefires_scheduled += 1;
                    }
                } else if recv_desire <= -0.5 {
                    sqlx::query("DELETE FROM ceasefire_proposals WHERE id = ?")
                        .bind(prop_id)
                        .execute(&mut **tx)
                        .await?;
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(opp)
                    .bind(sender)
                    .bind(format!("{} が {} からの停戦提案を拒否した", opp_name, sender_name))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;
                    effects.rejected_individual_cooldowns.push((sender, opp));
                    report.ceasefires_rejected += 1;
                }
                break;
            }
        }

        // 3B. 一括停戦（war_joint / war_offers）
        let camp_avg_desire = |camp: &BTreeSet<i64>, opp_rep: i64| -> f64 {
            if camp.is_empty() {
                return 0.0;
            }
            let sum: f64 = camp.iter().map(|&f| desire_for_peace(f, opp_rep)).sum();
            sum / (camp.len() as f64)
        };

        let mut pending_war_ids: HashSet<i64> = HashSet::new();
        let mut handled_war_ids: HashSet<i64> = HashSet::new();
        let offer_rows: Vec<(i64, i64, i64, i64, i64)> = sqlx::query_as(
            "SELECT o.id, o.war_id, o.sender, o.recipient, o.effective_tick
             FROM war_offers o
             JOIN campaigns c ON c.id = o.war_id AND c.season_id = ?
             WHERE o.expires_tick > ?
             ORDER BY o.id ASC",
        )
        .bind(season_id)
        .bind(ctx.cur_tick)
        .fetch_all(&mut **tx)
        .await?;
        for (offer_id, wid, sender_rep, recv_rep, effective_tick) in offer_rows {
            if scheduled_war_ids.contains(&wid) {
                continue;
            }
            let Some((rep_a, rep_b, camp_a, camp_b)) = joint_wars.get(&wid) else {
                continue;
            };
            let (recv_avg, s_rep) = if recv_rep == *rep_a {
                (camp_avg_desire(camp_a, *rep_b), *rep_b)
            } else {
                (camp_avg_desire(camp_b, *rep_a), *rep_a)
            };
            let sender_name = ctx.faction_names.get(&sender_rep).cloned().unwrap_or_default();
            let recv_name = ctx.faction_names.get(&recv_rep).cloned().unwrap_or_default();
            if recv_avg >= 0.5 {
                sqlx::query("DELETE FROM war_offers WHERE war_id = ?")
                    .bind(wid)
                    .execute(&mut **tx)
                    .await?;
                let res = sqlx::query(
                    "INSERT OR IGNORE INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick)
                     VALUES (?, ?, ?, ?, ?)",
                )
                .bind(season_id)
                .bind(wid)
                .bind(s_rep)
                .bind(recv_rep)
                .bind(effective_tick)
                .execute(&mut **tx)
                .await?;
                if res.rows_affected() > 0 {
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(recv_rep)
                    .bind(s_rep)
                    .bind(format!("{} 陣営が {} 陣営の一括停戦提案を受諾した", recv_name, sender_name))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;
                    scheduled_war_ids.insert(wid);
                    handled_war_ids.insert(wid);
                    report.campaign_ceasefires_scheduled += 1;
                }
            } else if recv_avg <= -0.5 {
                let del = sqlx::query("DELETE FROM war_offers WHERE id = ?")
                    .bind(offer_id)
                    .execute(&mut **tx)
                    .await?;
                if del.rows_affected() > 0 {
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(recv_rep)
                    .bind(s_rep)
                    .bind(format!("{} 陣営が {} 陣営の一括停戦提案を拒否した", recv_name, sender_name))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;
                    handled_war_ids.insert(wid);
                    effects.rejected_campaign_cooldowns.push((wid, s_rep));
                    report.ceasefires_rejected += 1;
                }
            } else {
                pending_war_ids.insert(wid);
            }
        }

        let mut joint_candidates: Vec<(i64, i64, i64, f64, f64)> = Vec::new();
        for (&wid, (rep_a, rep_b, camp_a, camp_b)) in &joint_wars {
            if scheduled_war_ids.contains(&wid)
                || pending_war_ids.contains(&wid)
                || handled_war_ids.contains(&wid)
            {
                continue;
            }
            let avg_a = camp_avg_desire(camp_a, *rep_b);
            let avg_b = camp_avg_desire(camp_b, *rep_a);
            let (s_rep, r_rep, s_avg, r_avg) = if avg_a >= avg_b {
                (*rep_a, *rep_b, avg_a, avg_b)
            } else {
                (*rep_b, *rep_a, avg_b, avg_a)
            };
            if s_avg > 0.5 {
                let jitter = rng.next_f64() * 0.6;
                joint_candidates.push((wid, s_rep, r_rep, s_avg + jitter, r_avg));
            }
        }
        joint_candidates
            .sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap_or(std::cmp::Ordering::Equal));

        for (wid, s_rep, r_rep, _, r_avg) in joint_candidates.into_iter().take(3) {
            if is_in_cooldown(
                &state.campaign_ceasefire_reject_cooldown,
                &(wid, s_rep),
                crate::state::CEASEFIRE_REJECT_COOLDOWN_SECS,
            ) || is_in_cooldown(
                &state.campaign_ceasefire_cancel_cooldown,
                &(wid, s_rep),
                crate::state::CEASEFIRE_CANCEL_COOLDOWN_SECS,
            ) {
                continue;
            }
            let crate::db::ceasefires::ProposalWindow::Open { expiry, effective } =
                crate::db::ceasefires::deadlines(&mut **tx, season_id, wid, s_rep, r_rep, *rules)
                    .await?
            else {
                continue;
            };
            let ins = sqlx::query(
                "INSERT OR IGNORE INTO war_offers(war_id, sender, recipient, expires_tick, effective_tick)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(wid)
            .bind(s_rep)
            .bind(r_rep)
            .bind(expiry)
            .bind(effective)
            .execute(&mut **tx)
            .await?;
            if ins.rows_affected() > 0 {
                let offer_id = ins.last_insert_rowid();
                report.ceasefires_proposed += 1;
                let s_name = ctx.faction_names.get(&s_rep).cloned().unwrap_or_default();
                let r_name = ctx.faction_names.get(&r_rep).cloned().unwrap_or_default();
                if r_avg >= 0.5 {
                    sqlx::query("DELETE FROM war_offers WHERE war_id = ?")
                        .bind(wid)
                        .execute(&mut **tx)
                        .await?;
                    let res = sqlx::query(
                        "INSERT OR IGNORE INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick)
                         VALUES (?, ?, ?, ?, ?)",
                    )
                    .bind(season_id)
                    .bind(wid)
                    .bind(s_rep)
                    .bind(r_rep)
                    .bind(effective)
                    .execute(&mut **tx)
                    .await?;
                    if res.rows_affected() > 0 {
                        sqlx::query(
                            "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                             VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                        )
                        .bind(season_id)
                        .bind(r_rep)
                        .bind(s_rep)
                        .bind(format!("{} 陣営が {} 陣営との一括停戦を受諾した", r_name, s_name))
                        .bind(&ctx.now)
                        .execute(&mut **tx)
                        .await?;
                        scheduled_war_ids.insert(wid);
                        report.campaign_ceasefires_scheduled += 1;
                    }
                } else if r_avg <= -0.5 {
                    sqlx::query("DELETE FROM war_offers WHERE id = ?")
                        .bind(offer_id)
                        .execute(&mut **tx)
                        .await?;
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(r_rep)
                    .bind(s_rep)
                    .bind(format!("{} 陣営が {} 陣営の一括停戦提案を拒否した", r_name, s_name))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;
                    effects.rejected_campaign_cooldowns.push((wid, s_rep));
                    report.ceasefires_rejected += 1;
                }
                break;
            }
        }
    }

    Ok(())
}

fn is_core_threatened(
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

#[allow(clippy::too_many_arguments)]
async fn step_alliance_leaves(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    rules: &crate::board::GameRulesConfig,
    ctx: &mut DynamicDiplomacyContext,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    // 4. 同盟離反・脱退（状況判断ベース）
    if config.alliance_leave_prob > 0.0
        && !ctx.alliance_of.is_empty()
        && rng.next_f64() < config.alliance_leave_prob
    {
        let mut leave_candidates: Vec<(i64, i64, f64)> = Vec::new();
        for &fid in &ctx.alive_fids {
            let Some(&aid) = ctx.alliance_of.get(&fid) else {
                continue;
            };
            let Some(members) = ctx.alliance_members_map.get(&aid) else {
                continue;
            };
            let personality = personalities
                .get(&fid)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            let my_terr = ctx.territory_of(summary, fid);
            let alliance_terr: usize = members.iter().map(|&m| ctx.territory_of(summary, m)).sum();
            let other_members: Vec<i64> = members.iter().copied().filter(|&m| m != fid).collect();

            let mut score = 0.0f64;

            if other_members.is_empty() {
                // 1 勢力だけ残った空洞化同盟は解散・再編を促す
                score += 4.0;
            } else {
                // 周囲の隣接勢力がすべて同盟国で拡張先がない場合（拡張詰まり）
                let adj_non_allies = u16::try_from(fid)
                    .ok()
                    .and_then(|fu| summary.adjacent_factions.get(&fu))
                    .map(|adjs| {
                        adjs.iter()
                            .filter(|&&nf| {
                                let nfid = i64::from(nf);
                                ctx.faction_names.contains_key(&nfid)
                                    && ctx.alliance_of.get(&nfid) != Some(&aid)
                            })
                            .count()
                    })
                    .unwrap_or(0);
                let adj_allies = other_members.iter().filter(|&&m| ctx.is_adjacent(summary, fid, m)).count();
                let has_unclaimed_expansion = u16::try_from(fid)
                    .ok()
                    .is_some_and(|fu| summary.has_unclaimed_neighbor.contains(&fu));

                if adj_allies > 0 && adj_non_allies == 0 && !has_unclaimed_expansion {
                    score += match personality {
                        BotPersonality::Aggressive => 3.8,
                        BotPersonality::Opportunist => 3.0,
                        BotPersonality::Expansionist => 1.5,
                        BotPersonality::Defensive => 0.0,
                    };
                }

                // 自国が同盟内で圧倒的な覇権を握った場合（単独行動への転向）
                if alliance_terr > 0
                    && (my_terr as f64) / (alliance_terr as f64) >= 0.65
                    && (my_terr as f64) >= ctx.avg_territory
                {
                    score += match personality {
                        BotPersonality::Aggressive => 2.5,
                        BotPersonality::Opportunist => 2.0,
                        BotPersonality::Expansionist => 0.8,
                        BotPersonality::Defensive => 0.0,
                    };
                }

                // 共通の敵と共闘中か確認
                let my_enemies = ctx.enemies_by_fid.get(&fid);
                let shared_enemy_allies = my_enemies
                    .map(|es| {
                        other_members
                            .iter()
                            .filter(|&&m| {
                                ctx.enemies_by_fid
                                    .get(&m)
                                    .is_some_and(|mes| !mes.is_disjoint(es))
                            })
                            .count()
                    })
                    .unwrap_or(0);

                // 交戦中・中核危機で同盟国の助けが得られていない場合（沈む船・孤立からの見切り）
                let in_war = my_enemies.is_some_and(|es| !es.is_empty());
                let threatened = is_core_threatened(summary, fid, &ctx.active_wars);
                if (in_war || threatened) && shared_enemy_allies == 0 {
                    score += match personality {
                        BotPersonality::Opportunist => 3.2,
                        BotPersonality::Aggressive => 1.6,
                        BotPersonality::Expansionist => 0.8,
                        BotPersonality::Defensive => -1.5,
                    };
                } else if shared_enemy_allies > 0 {
                    // 共闘中は結束が強く離反しにくい
                    score -= 3.0;
                }

                // 地理的に孤立しており共通の敵もいない（同盟メリットが薄い）
                if adj_allies == 0 && shared_enemy_allies == 0 {
                    score += match personality {
                        BotPersonality::Opportunist | BotPersonality::Aggressive => 2.0,
                        BotPersonality::Expansionist => 1.2,
                        BotPersonality::Defensive => 0.4,
                    };
                }

                // 防衛型で弱小・脅威下なら同盟に留まりやすい
                if personality == BotPersonality::Defensive
                    && (threatened || (my_terr as f64) < ctx.avg_territory)
                {
                    score -= 2.5;
                }
            }

            if score > 0.5 {
                let jitter = rng.next_f64() * 0.75;
                leave_candidates.push((fid, aid, score + jitter));
            }
        }

        if !leave_candidates.is_empty() {
            leave_candidates
                .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            let pick_pool = leave_candidates.len().min(4);
            let (fid, aid, _) = leave_candidates[rng.gen_range(pick_pool)];
            let aname = ctx.alliance_names.get(&aid).cloned().unwrap_or_default();
            let fname = ctx.faction_names.get(&fid).cloned().unwrap_or_default();

            if rules.alliance_rejoin_cooldown_ticks > 0 {
                sqlx::query(
                    "INSERT OR REPLACE INTO alliance_cooldowns(season_id, faction_id, remaining_ticks)
                     VALUES (?, ?, ?)",
                )
                .bind(season_id)
                .bind(fid)
                .bind(rules.alliance_rejoin_cooldown_ticks)
                .execute(&mut **tx)
                .await?;
                ctx.alliance_cooldown_fids.insert(fid);
            }

            let del = sqlx::query(
                "DELETE FROM alliance_members WHERE alliance_id = ? AND faction_id = ?",
            )
            .bind(aid)
            .bind(fid)
            .execute(&mut **tx)
            .await?;

            if del.rows_affected() > 0 {
                let left_payload = serde_json::json!({
                    "alliance_id": aid,
                    "name": aname,
                    "faction_id": fid,
                    "reason": "leave",
                });
                crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                    &mut **tx,
                    season_id,
                    ctx.ev_tick,
                    "alliance_left",
                    Some(fid),
                    None,
                    &left_payload,
                    &ctx.now,
                )
                .await?;

                let successor: Option<i64> = sqlx::query_scalar(
                    "SELECT faction_id FROM alliance_members WHERE alliance_id = ? ORDER BY designated DESC, id LIMIT 1",
                )
                .bind(aid)
                .fetch_optional(&mut **tx)
                .await?;

                if successor.is_none() {
                    let disband_payload = serde_json::json!({
                        "alliance_id": aid,
                        "name": aname,
                    });
                    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                        &mut **tx,
                        season_id,
                        ctx.ev_tick,
                        "alliance_dissolved",
                        Some(fid),
                        None,
                        &disband_payload,
                        &ctx.now,
                    )
                    .await?;
                    ctx.alliance_members_map.remove(&aid);
                    if let Some(old_name) = ctx.alliance_names.remove(&aid) {
                        ctx.used_alliance_names.remove(&old_name);
                    }
                    if let Some(old_color) = ctx.alliance_colors.remove(&aid) {
                        ctx.used_alliance_colors.remove(&old_color);
                    }
                } else if let Some(members) = ctx.alliance_members_map.get_mut(&aid) {
                    members.retain(|&m| m != fid);
                }

                sqlx::query(
                    "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                     VALUES (?, 0, 0, 'システム', ?, 0, 'diplomacy', ?, 0, ?)",
                )
                .bind(season_id)
                .bind(fid)
                .bind(format!("{} が同盟「{}」から脱退した", fname, aname))
                .bind(&ctx.now)
                .execute(&mut **tx)
                .await?;

                ctx.alliance_of.remove(&fid);
                ctx.left_this_step.insert(fid);
                report.alliances_left += 1;
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn step_alliance_leadership(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    ctx: &mut DynamicDiplomacyContext,
    effects: &mut DiplomacyPostCommitEffects,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    // 4.5. 同盟の盟主委譲・メンバー除名（状況判断ベース）
    if config.alliance_manage_prob > 0.0
        && !ctx.alliance_members_map.is_empty()
        && rng.next_f64() < config.alliance_manage_prob
    {
        // (a) 盟主が最大メンバーの 40% 未満の領土なら最大メンバーへ委譲
        let mut transfer_candidates: Vec<(i64, i64, i64)> = Vec::new();
        for (&aid, members) in &ctx.alliance_members_map {
            if members.len() < 2 {
                continue;
            }
            let cur_leader = members[0];
            let Some(&strongest) = members
                .iter()
                .max_by_key(|&&m| (ctx.territory_of(summary, m), std::cmp::Reverse(m)))
            else {
                continue;
            };
            if strongest != cur_leader && ctx.territory_of(summary, cur_leader) * 100 < ctx.territory_of(summary, strongest) * 40
            {
                transfer_candidates.push((aid, cur_leader, strongest));
            }
        }

        let mut transferred = false;
        if !transfer_candidates.is_empty() {
            let (aid, cur_leader, strongest) =
                transfer_candidates[rng.gen_range(transfer_candidates.len())];
            let changed = sqlx::query(
                "UPDATE alliance_members SET designated = 1 WHERE alliance_id = ? AND faction_id = ?",
            )
            .bind(aid)
            .bind(strongest)
            .execute(&mut **tx)
            .await?;
            if changed.rows_affected() > 0 {
                sqlx::query(
                    "UPDATE alliance_members SET designated = 0 WHERE alliance_id = ? AND faction_id != ?",
                )
                .bind(aid)
                .bind(strongest)
                .execute(&mut **tx)
                .await?;
                sqlx::query(
                    "DELETE FROM war_offers WHERE (sender = ?1 OR recipient = ?1) AND war_id IN
                     (SELECT war_id FROM war_roster WHERE alliance_id = ?2)",
                )
                .bind(cur_leader)
                .bind(aid)
                .execute(&mut **tx)
                .await?;

                let aname = ctx.alliance_names.get(&aid).cloned().unwrap_or_default();
                let leader_name = ctx.faction_names.get(&cur_leader).cloned().unwrap_or_default();
                let next_name = ctx.faction_names.get(&strongest).cloned().unwrap_or_default();
                sqlx::query(
                    "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                     VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                )
                .bind(season_id)
                .bind(cur_leader)
                .bind(strongest)
                .bind(format!("{} が同盟「{}」の盟主を {} へ委譲した", leader_name, aname, next_name))
                .bind(&ctx.now)
                .execute(&mut **tx)
                .await?;

                let next_uids = collect_faction_member_uids(tx, strongest).await?;
                if !next_uids.is_empty() {
                    let body = "盟主の委譲により、自勢力が盟主になりました。".to_string();
                    let rows = AppState::build_bulk_user_notifications(
                        &next_uids, "faction", "盟主交代", &body, None, None, None,
                    );
                    crate::db::insert_user_notifications_in_tx(tx, season_id, &rows).await?;
                    effects.alliance_notices.push((next_uids, "盟主交代", body));
                }

                if let Some(members) = ctx.alliance_members_map.get_mut(&aid) {
                    members.retain(|&m| m != strongest);
                    members.insert(0, strongest);
                }
                report.alliances_transferred += 1;
                transferred = true;
            }
        }

        // (b) 委譲がなければ、防衛型以外の盟主が孤立または疲弊した弱小メンバーを除名（クールダウンなし）
        if !transferred {
            let mut kick_candidates: Vec<(i64, i64, i64)> = Vec::new();
            for (&aid, members) in &ctx.alliance_members_map {
                if members.len() < 3 {
                    continue;
                }
                let cur_leader = members[0];
                let leader_p = personalities
                    .get(&cur_leader)
                    .copied()
                    .unwrap_or(BotPersonality::Expansionist);
                if leader_p == BotPersonality::Defensive {
                    continue;
                }
                let total_terr: usize = members.iter().map(|&m| ctx.territory_of(summary, m)).sum();
                let avg_ally_terr = (total_terr as f64) / (members.len() as f64);
                for &m in &members[1..] {
                    if !ctx.faction_names.contains_key(&m) {
                        continue;
                    }
                    let has_adj_ally = members.iter().any(|&o| o != m && ctx.is_adjacent(summary, m, o));
                    let has_shared_enemy = ctx.enemies_by_fid.get(&m).is_some_and(|es| {
                        members.iter().any(|&o| {
                            o != m
                                && ctx.enemies_by_fid
                                    .get(&o)
                                    .is_some_and(|oes| !oes.is_disjoint(es))
                        })
                    });
                    let isolated = !has_adj_ally && !has_shared_enemy;
                    let weak_and_threatened =
                        (ctx.territory_of(summary, m) as f64) < avg_ally_terr * 0.25
                            && is_core_threatened(summary, m, &ctx.active_wars);
                    if isolated || weak_and_threatened {
                        kick_candidates.push((aid, cur_leader, m));
                    }
                }
            }

            if !kick_candidates.is_empty() {
                let (aid, _cur_leader, target) =
                    kick_candidates[rng.gen_range(kick_candidates.len())];
                let del = sqlx::query(
                    "DELETE FROM alliance_members WHERE alliance_id = ? AND faction_id = ?",
                )
                .bind(aid)
                .bind(target)
                .execute(&mut **tx)
                .await?;
                if del.rows_affected() > 0 {
                    let aname = ctx.alliance_names.get(&aid).cloned().unwrap_or_default();
                    let target_name = ctx.faction_names.get(&target).cloned().unwrap_or_default();
                    let kick_payload = serde_json::json!({
                        "alliance_id": aid,
                        "name": aname,
                        "faction_id": target,
                        "reason": "kick",
                    });
                    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                        &mut **tx,
                        season_id,
                        ctx.ev_tick,
                        "alliance_left",
                        Some(target),
                        None,
                        &kick_payload,
                        &ctx.now,
                    )
                    .await?;
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, 0, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(target)
                    .bind(format!("{} が同盟「{}」から除名された", target_name, aname))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;

                    let kicked_uids = collect_faction_member_uids(tx, target).await?;
                    if !kicked_uids.is_empty() {
                        let body = format!("同盟「{}」から除名されました。", aname);
                        let rows = AppState::build_bulk_user_notifications(
                            &kicked_uids, "faction", "同盟除名", &body, None, None, None,
                        );
                        crate::db::insert_user_notifications_in_tx(tx, season_id, &rows).await?;
                        effects.alliance_notices.push((kicked_uids, "同盟除名", body));
                    }

                    ctx.alliance_of.remove(&target);
                    if let Some(members) = ctx.alliance_members_map.get_mut(&aid) {
                        members.retain(|&m| m != target);
                    }
                    ctx.left_this_step.insert(target);
                    report.alliances_kicked += 1;
                }
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn step_alliance_formations(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    rules: &crate::board::GameRulesConfig,
    ctx: &mut DynamicDiplomacyContext,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    // 5. 新規同盟結成（状況判断ベース: 未加盟・非クールダウン・非交戦の 2 勢力）
    let max_alliances_ok = config
        .max_alliances
        .is_none_or(|limit| ctx.alliance_members_map.len() < limit);
    let alliance_max_members = rules.alliance_max_members;
    if config.alliance_prob > 0.0
        && max_alliances_ok
        && (alliance_max_members == 0 || alliance_max_members >= 2)
        && rng.next_f64() < config.alliance_prob
    {
        let free: Vec<i64> = ctx.alive_fids
            .iter()
            .copied()
            .filter(|fid| {
                !ctx.alliance_of.contains_key(fid)
                    && !ctx.suzerain_of.contains_key(fid)
                    && !ctx.alliance_cooldown_fids.contains(fid)
                    && !ctx.left_this_step.contains(fid)
            })
            .collect();

        let mut pair_candidates: Vec<(i64, i64, f64)> = Vec::new();
        for i in 0..free.len() {
            for j in (i + 1)..free.len() {
                let fa = free[i];
                let fb = free[j];
                if ctx.active_wars.contains(&war_pair(fa, fb)) {
                    continue;
                }
                let mut score = 0.5f64;

                // 共通の敵と交戦中（反覇権・共同戦線）
                if let (Some(ea), Some(eb)) = (ctx.enemies_by_fid.get(&fa), ctx.enemies_by_fid.get(&fb)) {
                    let shared = ea.intersection(eb).count();
                    score += (shared as f64) * 5.0;
                }

                // 共通の隣接大国（平均以上の領土を持つ隣国）に挟まれている
                if let (Ok(au), Ok(bu)) = (u16::try_from(fa), u16::try_from(fb)) {
                    if let (Some(adja), Some(adjb)) = (
                        summary.adjacent_factions.get(&au),
                        summary.adjacent_factions.get(&bu),
                    ) {
                        let shared_big_neighbor = adja.intersection(adjb).any(|&nu| {
                            let nfid = i64::from(nu);
                            nfid != fa
                                && nfid != fb
                                && (ctx.territory_of(summary, nfid) as f64) >= ctx.avg_territory * 1.2
                        });
                        if shared_big_neighbor {
                            score += 3.0;
                        }
                    }
                }

                // 互いに隣接していれば防衛連携しやすい
                if ctx.is_adjacent(summary, fa, fb) {
                    score += 1.5;
                }

                // 中核危機または弱小勢力は同盟を求めやすい
                if is_core_threatened(summary, fa, &ctx.active_wars) || is_core_threatened(summary, fb, &ctx.active_wars) {
                    score += 1.5;
                }
                if (ctx.territory_of(summary, fa) as f64) < ctx.avg_territory
                    && (ctx.territory_of(summary, fb) as f64) < ctx.avg_territory
                {
                    score += 1.2;
                }

                for fid in [fa, fb] {
                    let p = personalities
                        .get(&fid)
                        .copied()
                        .unwrap_or(BotPersonality::Expansionist);
                    score += match p {
                        BotPersonality::Defensive => 1.2,
                        BotPersonality::Expansionist => 0.6,
                        BotPersonality::Opportunist => 0.4,
                        BotPersonality::Aggressive => -0.5,
                    };
                }

                let jitter = rng.next_f64() * 0.75;
                pair_candidates.push((fa, fb, score + jitter));
            }
        }

        if !pair_candidates.is_empty() {
            pair_candidates
                .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            let pick_pool = pair_candidates.len().min(4);
            let (fa, fb, _) = pair_candidates[rng.gen_range(pick_pool)];
            // 勢力IDの大小に依存せずシード付き抽選で盟主を決める
            let (founder, partner) = if rng.gen_range(2) == 0 {
                (fa, fb)
            } else {
                (fb, fa)
            };

            let aname = BOT_ALLIANCE_NAMES
                .iter()
                .find(|&&n| !ctx.used_alliance_names.contains(n))
                .map(|&s| s.to_string())
                .unwrap_or_else(|| {
                    let mut seq = ctx.alliance_members_map.len() + 1;
                    loop {
                        let cand = format!("新同盟{seq}");
                        if !ctx.used_alliance_names.contains(&cand) {
                            break cand;
                        }
                        seq += 1;
                    }
                });
            let acolor = (100i64..256)
                .chain(0i64..100)
                .find(|c| !ctx.used_alliance_colors.contains(c));

            if let Some(acolor) = acolor {
                let res = sqlx::query(
                    "INSERT OR IGNORE INTO alliances(season_id, name, color_id) VALUES (?, ?, ?)",
                )
                .bind(season_id)
                .bind(&aname)
                .bind(acolor)
                .execute(&mut **tx)
                .await?;
                if res.rows_affected() > 0 {
                    let aid = res.last_insert_rowid();
                    sqlx::query(
                        "INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated)
                         VALUES (?, ?, ?, 1), (?, ?, ?, 0)",
                    )
                    .bind(season_id)
                    .bind(aid)
                    .bind(founder)
                    .bind(season_id)
                    .bind(aid)
                    .bind(partner)
                    .execute(&mut **tx)
                    .await?;
                    crate::db::wars::merge_related(&mut **tx, season_id, Some(&ctx.now), Some(aid))
                        .await?;
                    for fid in [founder, partner] {
                        sqlx::query(
                            "DELETE FROM alliance_invites WHERE season_id = ? AND faction_id = ?",
                        )
                        .bind(season_id)
                        .bind(fid)
                        .execute(&mut **tx)
                        .await?;
                        sqlx::query(
                            "DELETE FROM alliance_requests WHERE season_id = ? AND faction_id = ?",
                        )
                        .bind(season_id)
                        .bind(fid)
                        .execute(&mut **tx)
                        .await?;
                    }

                    let formed_payload = serde_json::json!({
                        "alliance_id": aid,
                        "name": aname,
                        "color_id": acolor,
                        "founder_id": founder,
                    });
                    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                        &mut **tx,
                        season_id,
                        ctx.ev_tick,
                        "alliance_formed",
                        Some(founder),
                        None,
                        &formed_payload,
                        &ctx.now,
                    )
                    .await?;
                    let joined_payload = serde_json::json!({
                        "alliance_id": aid,
                        "name": aname,
                        "faction_id": partner,
                    });
                    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                        &mut **tx,
                        season_id,
                        ctx.ev_tick,
                        "alliance_joined",
                        Some(partner),
                        None,
                        &joined_payload,
                        &ctx.now,
                    )
                    .await?;

                    let founder_name = ctx.faction_names.get(&founder).cloned().unwrap_or_default();
                    let partner_name = ctx.faction_names.get(&partner).cloned().unwrap_or_default();
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(founder)
                    .bind(partner)
                    .bind(format!("{} と {} が同盟「{}」を結成した", founder_name, partner_name, aname))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;

                    ctx.alliance_of.insert(founder, aid);
                    ctx.alliance_of.insert(partner, aid);
                    ctx.alliance_members_map.insert(aid, vec![founder, partner]);
                    ctx.alliance_names.insert(aid, aname.clone());
                    ctx.alliance_colors.insert(aid, acolor);
                    ctx.used_alliance_names.insert(aname);
                    ctx.used_alliance_colors.insert(acolor);
                    report.alliances_formed += 1;
                }
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn step_alliance_joins(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    rules: &crate::board::GameRulesConfig,
    ctx: &mut DynamicDiplomacyContext,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    let alliance_max_members = rules.alliance_max_members;
    // 6. 既存同盟への途中参加（状況判断ベース）
    if config.alliance_join_prob > 0.0
        && !ctx.alliance_members_map.is_empty()
        && rng.next_f64() < config.alliance_join_prob
    {
        let free: Vec<i64> = ctx.alive_fids
            .iter()
            .copied()
            .filter(|fid| {
                !ctx.alliance_of.contains_key(fid)
                    && !ctx.suzerain_of.contains_key(fid)
                    && !ctx.alliance_cooldown_fids.contains(fid)
                    && !ctx.left_this_step.contains(fid)
            })
            .collect();

        let mut join_candidates: Vec<(i64, i64, f64)> = Vec::new();
        for &fid in &free {
            let my_terr = ctx.territory_of(summary, fid);
            let my_enemies = ctx.enemies_by_fid.get(&fid);
            let threatened = is_core_threatened(summary, fid, &ctx.active_wars);
            let personality = personalities
                .get(&fid)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);

            for (&aid, members) in &ctx.alliance_members_map {
                if alliance_max_members > 0 && members.len() >= usize::from(alliance_max_members) {
                    continue;
                }
                // 交戦相手が加盟している同盟には参加不可（正規ルール準拠）
                if members
                    .iter()
                    .any(|&m| ctx.active_wars.contains(&war_pair(fid, m)))
                {
                    continue;
                }

                let mut score = 0.0f64;

                // 共通の敵と戦っている同盟メンバー数
                if let Some(es) = my_enemies {
                    let shared_enemy_members = members
                        .iter()
                        .filter(|&&m| {
                            ctx.enemies_by_fid
                                .get(&m)
                                .is_some_and(|mes| !mes.is_disjoint(es))
                        })
                        .count();
                    score += (shared_enemy_members as f64) * 5.0;
                }

                // 盤面上で隣接している同盟メンバー
                let adj_members = members.iter().filter(|&&m| ctx.is_adjacent(summary, fid, m)).count();
                if adj_members > 0 {
                    score += 2.0 + ((adj_members - 1).min(2) as f64) * 0.6;
                }

                // 同盟の後ろ盾効果（特に弱小・中核危機時）
                let alliance_terr: usize = members.iter().map(|&m| ctx.territory_of(summary, m)).sum();
                let strong_backing =
                    alliance_terr > my_terr && (alliance_terr as f64) >= ctx.avg_territory * 1.5;
                if strong_backing && (threatened || (my_terr as f64) < ctx.avg_territory) {
                    score += 2.5;
                } else if strong_backing {
                    score += 0.8;
                }

                score += match personality {
                    BotPersonality::Defensive => 1.5,
                    BotPersonality::Expansionist => 0.8,
                    BotPersonality::Opportunist => {
                        if strong_backing {
                            1.2
                        } else {
                            -0.5
                        }
                    }
                    BotPersonality::Aggressive => -0.8,
                };

                if score > 0.5 {
                    let jitter = rng.next_f64() * 0.75;
                    join_candidates.push((fid, aid, score + jitter));
                }
            }
        }

        if !join_candidates.is_empty() {
            join_candidates
                .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            let pick_pool = join_candidates.len().min(4);
            let (fid, aid, _) = join_candidates[rng.gen_range(pick_pool)];

            sqlx::query(
                "INSERT INTO alliance_members(season_id, alliance_id, faction_id) VALUES (?, ?, ?)",
            )
            .bind(season_id)
            .bind(aid)
            .bind(fid)
            .execute(&mut **tx)
            .await?;
            crate::db::wars::merge_related(&mut **tx, season_id, Some(&ctx.now), Some(aid)).await?;
            sqlx::query("DELETE FROM alliance_invites WHERE season_id = ? AND faction_id = ?")
                .bind(season_id)
                .bind(fid)
                .execute(&mut **tx)
                .await?;
            sqlx::query("DELETE FROM alliance_requests WHERE season_id = ? AND faction_id = ?")
                .bind(season_id)
                .bind(fid)
                .execute(&mut **tx)
                .await?;

            let aname = ctx.alliance_names.get(&aid).cloned().unwrap_or_default();
            let fname = ctx.faction_names.get(&fid).cloned().unwrap_or_default();
            let join_payload = serde_json::json!({
                "alliance_id": aid,
                "name": aname,
                "faction_id": fid,
            });
            crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut **tx,
                season_id,
                ctx.ev_tick,
                "alliance_joined",
                Some(fid),
                None,
                &join_payload,
                &ctx.now,
            )
            .await?;

            sqlx::query(
                "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                 VALUES (?, 0, 0, 'システム', ?, 0, 'diplomacy', ?, 0, ?)",
            )
            .bind(season_id)
            .bind(fid)
            .bind(format!("{} が同盟「{}」に加盟した", fname, aname))
            .bind(&ctx.now)
            .execute(&mut **tx)
            .await?;

            ctx.alliance_of.insert(fid, aid);
            ctx.alliance_members_map.entry(aid).or_default().push(fid);
            report.alliances_joined += 1;
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn step_protectorate_releases(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    rules: &crate::board::GameRulesConfig,
    ctx: &mut DynamicDiplomacyContext,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    if config.protectorate_release_prob > 0.0
        && !ctx.protectorate_rels.is_empty()
        && rng.next_f64() < config.protectorate_release_prob
    {
        // (rel_id, suzerain, protectorate, is_revolt, score)
        let mut rel_candidates: Vec<(i64, i64, i64, bool, f64)> = Vec::new();
        for &(rel_id, suz, sub) in &ctx.protectorate_rels {
            if !ctx.faction_names.contains_key(&suz) || !ctx.faction_names.contains_key(&sub) {
                continue;
            }
            let suz_terr = ctx.territory_of(summary, suz).max(1) as f64;
            let sub_terr = ctx.territory_of(summary, sub) as f64;
            let sub_p = personalities
                .get(&sub)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            let suz_p = personalities
                .get(&suz)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            let suz_enemies_cnt = ctx.enemies_by_fid.get(&suz).map_or(0, HashSet::len);
            let sub_enemies_cnt = ctx.enemies_by_fid.get(&sub).map_or(0, HashSet::len);
            let suz_threatened = is_core_threatened(summary, suz, &ctx.active_wars);
            let sub_threatened = is_core_threatened(summary, sub, &ctx.active_wars);

            // (a) 保護国からの独立戦争スコア
            let mut revolt_score = 0.0f64;
            let growth_ratio = sub_terr / suz_terr;
            if growth_ratio >= 0.75 {
                revolt_score += 3.5;
            } else if growth_ratio >= 0.50 {
                revolt_score += 1.5;
            } else if growth_ratio < 0.30 {
                revolt_score -= 2.5;
            }
            if suz_threatened || suz_enemies_cnt >= 2 {
                revolt_score += 2.5;
            }
            if sub_threatened || sub_enemies_cnt >= 2 {
                revolt_score -= 3.0;
            }
            revolt_score += match sub_p {
                BotPersonality::Aggressive => 1.8,
                BotPersonality::Opportunist => 1.5,
                BotPersonality::Expansionist => 0.4,
                BotPersonality::Defensive => -2.0,
            };
            if revolt_score > 1.0 {
                rel_candidates.push((rel_id, suz, sub, true, revolt_score + rng.next_f64() * 0.6));
            }

            // (b) 宗主国からの平和的解除スコア
            let mut release_score = 0.0f64;
            if (suz_threatened || suz_enemies_cnt >= 2) && sub_enemies_cnt > 0 {
                // 宗主国自身が危機で防衛負担を抱えきれない
                release_score += 2.5;
            }
            if !ctx.is_adjacent(summary, suz, sub) && sub_enemies_cnt == 0 {
                release_score += 1.2;
            }
            release_score += match suz_p {
                BotPersonality::Defensive => 1.0,
                BotPersonality::Opportunist => 0.8,
                BotPersonality::Expansionist => 0.0,
                BotPersonality::Aggressive => -0.8,
            };
            if release_score > 1.0 {
                rel_candidates.push((
                    rel_id,
                    suz,
                    sub,
                    false,
                    release_score + rng.next_f64() * 0.6,
                ));
            }
        }

        if !rel_candidates.is_empty() {
            rel_candidates
                .sort_by(|a, b| b.4.partial_cmp(&a.4).unwrap_or(std::cmp::Ordering::Equal));
            let pick_pool = rel_candidates.len().min(4);
            let (rel_id, suz, sub, is_revolt, _) = rel_candidates[rng.gen_range(pick_pool)];
            let suz_name = ctx.faction_names.get(&suz).cloned().unwrap_or_default();
            let sub_name = ctx.faction_names.get(&sub).cloned().unwrap_or_default();

            let del = sqlx::query("DELETE FROM protectorates WHERE id = ? AND season_id = ?")
                .bind(rel_id)
                .bind(season_id)
                .execute(&mut **tx)
                .await?;
            if del.rows_affected() > 0 {
                let actor_fid = if is_revolt { sub } else { suz };
                if rules.protectorate_rejoin_cooldown_ticks > 0 {
                    sqlx::query(
                        "INSERT OR REPLACE INTO protectorate_cooldowns (season_id, faction_id, remaining_ticks)
                         VALUES (?, ?, ?)",
                    )
                    .bind(season_id)
                    .bind(actor_fid)
                    .bind(rules.protectorate_rejoin_cooldown_ticks)
                    .execute(&mut **tx)
                    .await?;
                    ctx.protectorate_cooldown_fids.insert(actor_fid);
                }

                if is_revolt {
                    let (fa, fb) = war_pair(sub, suz);
                    sqlx::query(
                        "DELETE FROM diplomacy_truces WHERE season_id = ? AND faction_a = ? AND faction_b = ?",
                    )
                    .bind(season_id)
                    .bind(fa)
                    .bind(fb)
                    .execute(&mut **tx)
                    .await?;
                    sqlx::query(
                        "DELETE FROM ceasefire_proposals
                         WHERE season_id = ? AND ((from_faction_id = ? AND to_faction_id = ?)
                                               OR (from_faction_id = ? AND to_faction_id = ?))",
                    )
                    .bind(season_id)
                    .bind(sub)
                    .bind(suz)
                    .bind(suz)
                    .bind(sub)
                    .execute(&mut **tx)
                    .await?;
                    sqlx::query(
                        "UPDATE factions SET protection_remaining_ticks = 0
                         WHERE season_id = ? AND id IN (?, ?) AND protection_remaining_ticks > 0",
                    )
                    .bind(season_id)
                    .bind(sub)
                    .bind(suz)
                    .execute(&mut **tx)
                    .await?;

                    let ended_payload = serde_json::json!({
                        "suzerain_faction_id": suz,
                        "protectorate_faction_id": sub,
                        "suzerain_name": suz_name,
                        "protectorate_name": sub_name,
                        "reason": "independence",
                    });
                    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                        &mut **tx,
                        season_id,
                        ctx.ev_tick,
                        "protectorate_ended",
                        Some(suz),
                        Some(sub),
                        &ended_payload,
                        &ctx.now,
                    )
                    .await?;

                    let _war_id =
                        crate::db::wars::declare_at_tick(&mut **tx, season_id, sub, suz, &ctx.now, ctx.ev_tick)
                            .await?;
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'war', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(sub)
                    .bind(suz)
                    .bind(format!(
                        "{} が宗主国「{}」に対して独立戦争を宣言した",
                        sub_name, suz_name
                    ))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;

                    let (refreshed_wars, refreshed_enemies) =
                        reload_active_wars(&mut **tx, season_id).await?;
                    ctx.active_wars = refreshed_wars;
                    ctx.enemies_by_fid = refreshed_enemies;
                    report.protectorate_revolts += 1;
                } else {
                    let ended_payload = serde_json::json!({
                        "suzerain_faction_id": suz,
                        "protectorate_faction_id": sub,
                        "suzerain_name": suz_name,
                        "protectorate_name": sub_name,
                        "reason": "released",
                    });
                    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                        &mut **tx,
                        season_id,
                        ctx.ev_tick,
                        "protectorate_ended",
                        Some(suz),
                        Some(sub),
                        &ended_payload,
                        &ctx.now,
                    )
                    .await?;
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(suz)
                    .bind(sub)
                    .bind(format!("{} が保護国「{}」の保護を解除した", suz_name, sub_name))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;
                    report.protectorates_released += 1;
                }

                ctx.suzerain_of.remove(&sub);
                if let Some(list) = ctx.subjects_of.get_mut(&suz) {
                    list.retain(|&s| s != sub);
                    if list.is_empty() {
                        ctx.subjects_of.remove(&suz);
                    }
                }
                ctx.protectorate_rels.retain(|&(id, _, _)| id != rel_id);
                ctx.prot_released_this_step.insert(suz);
                ctx.prot_released_this_step.insert(sub);
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn step_protectorate_formations(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    rules: &crate::board::GameRulesConfig,
    ctx: &mut DynamicDiplomacyContext,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    // 8. 保護国関係の成立（状況判断ベース: 大国が隣接・危機の弱小非同盟勢力を保護）
    let max_subjects = rules.protectorate_max_subjects;
    if config.protectorate_prob > 0.0 && rng.next_f64() < config.protectorate_prob {
        let mut form_candidates: Vec<(i64, i64, f64)> = Vec::new();
        // ステップ内で勢力単位の発進港海域をキャッシュし、候補ペアごとの再探索を避ける
        let mut port_seas_cache: HashMap<u16, HashSet<u32>> = HashMap::new();
        for &suz in &ctx.alive_fids {
            // 宗主国は他国の保護国でなく、クールダウン中でなく、保有上限未満であること
            if ctx.suzerain_of.contains_key(&suz)
                || ctx.protectorate_cooldown_fids.contains(&suz)
                || ctx.prot_released_this_step.contains(&suz)
            {
                continue;
            }
            let cur_subjects = ctx.subjects_of.get(&suz).map_or(0, Vec::len);
            if max_subjects > 0 && cur_subjects >= usize::from(max_subjects) {
                continue;
            }
            let suz_bloc = ctx.bloc_territory(summary, suz).max(1) as f64;
            let suz_p = personalities
                .get(&suz)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            let suz_ally_members: Option<&Vec<i64>> = ctx.alliance_of
                .get(&suz)
                .and_then(|aid| ctx.alliance_members_map.get(aid));

            for &sub in &ctx.alive_fids {
                if sub == suz {
                    continue;
                }
                // 保護国候補は同盟未加盟・既存保護関係なし（多段保護禁止）・クールダウンなし
                if ctx.alliance_of.contains_key(&sub)
                    || ctx.suzerain_of.contains_key(&sub)
                    || ctx.subjects_of.contains_key(&sub)
                    || ctx.protectorate_cooldown_fids.contains(&sub)
                    || ctx.prot_released_this_step.contains(&sub)
                {
                    continue;
                }
                // 宗主国または宗主国の同盟国と交戦中でないこと
                if ctx.active_wars.contains(&war_pair(suz, sub)) {
                    continue;
                }
                if let Some(members) = suz_ally_members {
                    if members
                        .iter()
                        .any(|&m| ctx.active_wars.contains(&war_pair(m, sub)))
                    {
                        continue;
                    }
                }

                let sub_terr = ctx.territory_of(summary, sub).max(1) as f64;
                let power_ratio = suz_bloc / sub_terr;
                if power_ratio < 1.3 {
                    // 保護する側が十分に大きくない場合は成立しない
                    continue;
                }

                // 領土が隣接しているか、同じ海域で港を通して繋がっている場合のみ保護国化可能
                let connected = ctx.is_adjacent(summary, suz, sub)
                    || match (u16::try_from(suz), u16::try_from(sub)) {
                        (Ok(s_u16), Ok(p_u16)) => state
                            .board
                            .read()
                            .are_factions_connected_by_land_or_port_with_port_cache(
                                s_u16,
                                p_u16,
                                &mut port_seas_cache,
                            ),
                        _ => false,
                    };
                if !connected {
                    continue;
                }

                let mut score = if power_ratio >= 1.8 { 3.0 } else { 1.5 };

                if ctx.is_adjacent(summary, suz, sub) {
                    score += 2.0;
                }
                if is_core_threatened(summary, sub, &ctx.active_wars)
                    || ctx.enemies_by_fid.get(&sub).is_some_and(|e| !e.is_empty())
                {
                    score += 2.5;
                }
                if sub_terr < ctx.avg_territory {
                    score += 1.5;
                }
                // 共通の敵がいれば保護要請・受諾の動機が強い
                if let (Some(esuz), Some(esub)) =
                    (ctx.enemies_by_fid.get(&suz), ctx.enemies_by_fid.get(&sub))
                {
                    if !esuz.is_disjoint(esub) {
                        score += 3.0;
                    }
                }
                let sub_p = personalities
                    .get(&sub)
                    .copied()
                    .unwrap_or(BotPersonality::Expansionist);
                score += match sub_p {
                    BotPersonality::Defensive => 1.5,
                    BotPersonality::Expansionist => 0.8,
                    BotPersonality::Opportunist => 0.5,
                    BotPersonality::Aggressive => -1.5,
                };
                score += match suz_p {
                    BotPersonality::Aggressive | BotPersonality::Expansionist => 1.0,
                    BotPersonality::Opportunist => 0.6,
                    BotPersonality::Defensive => 0.2,
                };

                if score > 2.0 {
                    form_candidates.push((suz, sub, score + rng.next_f64() * 0.6));
                }
            }
        }

        if !form_candidates.is_empty() {
            form_candidates
                .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            let pick_pool = form_candidates.len().min(4);
            let (suz, sub, _) = form_candidates[rng.gen_range(pick_pool)];
            let suz_name = ctx.faction_names.get(&suz).cloned().unwrap_or_default();
            let sub_name = ctx.faction_names.get(&sub).cloned().unwrap_or_default();

            let res = sqlx::query(
                "INSERT OR IGNORE INTO protectorates
                 (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(season_id)
            .bind(suz)
            .bind(sub)
            .bind(&ctx.now)
            .execute(&mut **tx)
            .await?;

            if res.rows_affected() > 0 {
                sqlx::query(
                    "DELETE FROM protectorate_proposals
                     WHERE season_id = ?1
                       AND (suzerain_faction_id = ?2 OR protectorate_faction_id = ?2
                            OR protectorate_faction_id = ?3)",
                )
                .bind(season_id)
                .bind(sub)
                .bind(suz)
                .execute(&mut **tx)
                .await?;
                sqlx::query("DELETE FROM alliance_invites WHERE season_id = ? AND faction_id = ?")
                    .bind(season_id)
                    .bind(sub)
                    .execute(&mut **tx)
                    .await?;
                sqlx::query(
                    "DELETE FROM alliance_requests WHERE season_id = ? AND faction_id = ?",
                )
                .bind(season_id)
                .bind(sub)
                .execute(&mut **tx)
                .await?;

                let formed_payload = serde_json::json!({
                    "suzerain_faction_id": suz,
                    "protectorate_faction_id": sub,
                    "suzerain_name": suz_name,
                    "protectorate_name": sub_name,
                });
                crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                    &mut **tx,
                    season_id,
                    ctx.ev_tick,
                    "protectorate_formed",
                    Some(suz),
                    Some(sub),
                    &formed_payload,
                    &ctx.now,
                )
                .await?;
                sqlx::query(
                    "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                     VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                )
                .bind(season_id)
                .bind(suz)
                .bind(sub)
                .bind(format!("{} が宗主国「{}」の保護国となった", sub_name, suz_name))
                .bind(&ctx.now)
                .execute(&mut **tx)
                .await?;

                report.protectorates_formed += 1;
            }
        }
    }

    Ok(())
}

/// AP均等配布の発動閾値（平均 AP < 有効上限 / 2）を整数丸めなしで判定する。
/// 各メンバーの AP は有効上限で丸め、合計 AP × 2 < 人数 × 有効上限 を `i128` で比較する。
pub(crate) fn should_trigger_ap_refill(member_aps: &[i64], eff_max_ap: i64) -> bool {
    if member_aps.is_empty() || eff_max_ap <= 0 {
        return false;
    }
    let capped_sum: i128 = member_aps
        .iter()
        .map(|&ap| i128::from(ap.clamp(0, eff_max_ap)))
        .sum();
    let count = member_aps.len() as i128;
    capped_sum.saturating_mul(2) < count.saturating_mul(i128::from(eff_max_ap))
}

/// 交戦中・中核危機中の勢力が余剰ポイントを用いてAP均等配布を発動する。
/// DB のみ更新し、WS 配信・キャッシュ失効用の副作用を返す。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_economy_actions_step(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    active_wars: &HashSet<(i64, i64)>,
    economy_by_fid: &HashMap<u16, crate::board::FactionEconomySnapshot>,
    rng: &mut crate::debug_bot::profile::BotRng,
    report: &mut StrategyStepReport,
) -> Result<DiplomacyPostCommitEffects, sqlx::Error> {
    let mut effects = DiplomacyPostCommitEffects::default();
    let rules = state.current_game_rules();
    let cost = rules.point_ap_distribution_cost;
    let dist_ticks = rules.point_ap_distribution_ticks;
    if cost <= 0 || dist_ticks == 0 {
        return Ok(effects);
    }
    let eff_max_ap = state.effective_ap_bounds_at(chrono::Utc::now()).0;
    if eff_max_ap <= 0 {
        return Ok(effects);
    }
    let ap_cfg = state.current_ap_config();
    // 終盤倍率や赤字半減は購入量に適用しない
    let refill_min = ap_cfg.refill_min;
    let refill_max = ap_cfg.refill_max;
    let cooldown_ticks = i64::from(rules.point_ap_grant_cooldown_ticks);
    let point_unit = state.current_point_unit();

    // 交戦相手集合（勢力別）
    let mut war_fids: HashSet<i64> = HashSet::new();
    for &(a, b) in active_wars {
        war_fids.insert(a);
        war_fids.insert(b);
    }
    if war_fids.is_empty() {
        return Ok(effects);
    }

    let faction_rows = sqlx::query(
        "SELECT id, name, points, ap_grant_cooldown_ticks
         FROM factions
         WHERE season_id = ? AND is_extinct = 0 AND points >= ? AND ap_grant_cooldown_ticks = 0
         ORDER BY id ASC",
    )
    .bind(season_id)
    .bind(cost)
    .fetch_all(&mut **tx)
    .await?;

    let now = crate::db::now_rfc3339();
    for row in faction_rows {
        let fid: i64 = row.get("id");
        if !war_fids.contains(&fid) {
            continue;
        }
        let Ok(fid_u16) = u16::try_from(fid) else {
            continue;
        };
        let points: i64 = row.get("points");
        let name: String = row.get("name");
        let net = economy_by_fid.get(&fid_u16).map_or(0, |s| s.net);
        let under_core_threat = summary.core_threatened_by.get(&fid_u16).is_some_and(|set| {
            set.iter()
                .any(|&tfid| active_wars.contains(&war_pair(fid, i64::from(tfid))))
        });
        // 危機時以外で収支悪化中かつ余裕が薄い場合はポイント消費を控える
        if !under_core_threat && net < 0 && points < cost.saturating_mul(2) {
            continue;
        }

        let members: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT fm.user_id, u.ap
             FROM faction_members fm
             JOIN users u ON u.id = fm.user_id
             WHERE fm.faction_id = ?
             ORDER BY fm.user_id ASC",
        )
        .bind(fid)
        .fetch_all(&mut **tx)
        .await?;
        if members.is_empty() {
            continue;
        }
        let member_aps: Vec<i64> = members.iter().map(|&(_, ap)| ap).collect();
        if !should_trigger_ap_refill(&member_aps, eff_max_ap) {
            continue;
        }

        let drawn_total_ap = {
            use rand::SeedableRng;
            let mut dist_rng = rand::rngs::StdRng::seed_from_u64(rng.next_u64());
            crate::board::sample_ap_distribution_total_with_rng(
                refill_min,
                refill_max,
                dist_ticks,
                &mut dist_rng,
            )
        };
        let plan = crate::board::plan_ap_distribution(&members, drawn_total_ap, eff_max_ap);
        // 実配布総量が0の場合は消費・待機開始・ログ・通知・AP配信を行わない
        if plan.actual_total_ap <= 0 {
            continue;
        }

        let upd = sqlx::query(
            "UPDATE factions
             SET points = points - ?, ap_grant_cooldown_ticks = ?
             WHERE id = ? AND season_id = ? AND is_extinct = 0
               AND points >= ? AND ap_grant_cooldown_ticks = 0",
        )
        .bind(cost)
        .bind(cooldown_ticks)
        .bind(fid)
        .bind(season_id)
        .bind(cost)
        .execute(&mut **tx)
        .await?;
        if upd.rows_affected() != 1 {
            continue;
        }

        for &(member_uid, next_ap) in &plan.updates {
            sqlx::query("UPDATE users SET ap = ? WHERE id = ?")
                .bind(next_ap)
                .bind(member_uid)
                .execute(&mut **tx)
                .await?;
            effects.ap_synced_users.push((member_uid, next_ap));
        }

        let member_uids: Vec<i64> = members.iter().map(|&(m_uid, _)| m_uid).collect();
        effects.refilled_factions.push(fid);
        report.ap_refills_triggered += 1;

        let log_msg = format!(
            "勢力「{name}」が {cost}{point_unit} を消費してAP均等配布を実行（抽選総AP: {} / 対象: {}人 / 1人あたり: {}AP / 実配布: {}AP）",
            plan.drawn_total_ap, plan.member_count, plan.per_member_ap, plan.actual_total_ap
        );
        sqlx::query(
            "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
             VALUES (?, 0, 0, 'システム', ?, 0, 'faction', ?, 0, ?)",
        )
        .bind(season_id)
        .bind(fid)
        .bind(&log_msg)
        .bind(&now)
        .execute(&mut **tx)
        .await?;

        let notif_msg = format!(
            "勢力「{name}」が {cost}{point_unit} を消費してAP均等配布を実施しました（抽選総AP: {} / 対象: {}人 / 1人あたり: {}AP / 実配布: {}AP）",
            plan.drawn_total_ap, plan.member_count, plan.per_member_ap, plan.actual_total_ap
        );
        let notifs = AppState::build_bulk_user_notifications(
            &member_uids,
            "faction",
            "AP均等配布",
            &notif_msg,
            None,
            None,
            None, // Bot実行として扱い、実在プレイヤーを発行者として偽装しない
        );
        crate::db::insert_user_notifications_in_tx(tx, season_id, &notifs).await?;
    }

    Ok(effects)
}

#[cfg(test)]
mod tests {
    use super::should_trigger_ap_refill;

    #[test]
    fn ap_refill_threshold_uses_exact_integer_comparison() {
        // 上限 1・0 AP -> 0 * 2 < 1 * 1 (発動)
        assert!(should_trigger_ap_refill(&[0], 1));
        assert!(!should_trigger_ap_refill(&[1], 1));

        // 上限 101・50 AP -> 50 * 2 = 100 < 101 (発動)
        assert!(should_trigger_ap_refill(&[50], 101));
        assert!(!should_trigger_ap_refill(&[51], 101));

        // 上限 100・50 AP -> 50 * 2 = 100 < 100 は false (ちょうど半分は発動しない)
        assert!(!should_trigger_ap_refill(&[50], 100));
        assert!(should_trigger_ap_refill(&[49], 100));

        // 複数メンバーでも上限超過 AP は丸めて判定する
        assert!(!should_trigger_ap_refill(&[200, 0], 100));
        assert!(should_trigger_ap_refill(&[200, 0, 0], 100));
        assert!(!should_trigger_ap_refill(&[], 100));
        assert!(!should_trigger_ap_refill(&[0], 0));
    }
}
