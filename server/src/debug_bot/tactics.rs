//! デバッグ Bot の戦術層（1 パス国境スキャン・局所スコアリング・予算上限付き手動塗り相当アクション）。

use super::profile::{BotPersonality, BotRng, DebugBotConfig, FactionApPlan};
use super::strategy::{is_economy_snapshot_comfortable, BoardSummary};
use crate::board::{ActionKind, ActionMode, Board, Cell, FactionEconomySnapshot};
use crate::state::AppState;
use serde::Serialize;
use sqlx::{Row, Sqlite, Transaction};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

#[derive(Default, Debug, Clone, Serialize)]
pub struct TacticalStepReport {
    pub actions_applied: usize,
    pub core_defenses: usize,
    pub protectorate_defenses: usize,
    pub core_snipes: usize,
    pub port_captures: usize,
    pub frontline_reinforces: usize,
    pub encirclement_cuts: usize,
    pub coastal_landings: usize,
    pub developments: usize,
    pub budget_exhausted: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum TacticalReason {
    CoreDefense,
    ProtectorateDefense,
    CoreSnipe,
    PortCapture,
    FrontlineReinforce,
    EncirclementCut,
    CoastalLanding,
    CoreDevelop,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TacticalCandidate {
    pub(crate) fid: u16,
    pub(crate) x: usize,
    pub(crate) y: usize,
    pub(crate) target_fid: u16,
    pub(crate) score: i32,
    pub(crate) reason: TacticalReason,
}

fn war_pair(a: i64, b: i64) -> (i64, i64) {
    (a.min(b), a.max(b))
}

/// マンハッタン距離 1..=2 の固定近傍オフセット（敵中核との近接判定を O(1) で行う）
const NEAR_CORE_OFFSETS: &[(isize, isize)] = &[
    (-1, 0),
    (1, 0),
    (0, -1),
    (0, 1),
    (-2, 0),
    (2, 0),
    (0, -2),
    (0, 2),
    (-1, -1),
    (-1, 1),
    (1, -1),
    (1, 1),
];

#[derive(Default, Debug, Clone, Serialize)]
pub(crate) struct TacticalCollectionStats {
    pub visited_cells: usize,
    pub collected_candidates: usize,
    pub truncated: bool,
}

/// 戦術候補収集に渡す経済情報（`None` の場合は中核開発候補を生成しない）
pub(crate) struct TacticalEconomyContext<'a> {
    pub(crate) max_development: u8,
    pub(crate) cost_cfg: &'a crate::board::CostConfig,
    pub(crate) economy_by_fid: &'a HashMap<u16, FactionEconomySnapshot>,
    pub(crate) faction_points: &'a HashMap<u16, i64>,
    /// 勢力ごとのメンバー最大保有 AP（`None` の場合は開発費の事前足切りを行わないテスト互換用）
    pub(crate) max_actor_ap_by_fid: Option<&'a HashMap<u16, i64>>,
    /// 勢力ごとの AP 温存ライン（非赤字時の通常中核開発で下回らないようにする）
    pub(crate) reserve_ap_by_fid: Option<&'a HashMap<u16, i64>>,
}

/// 1 パス O(W*H) 以内で戦術候補セルを抽出し、期限・件数上限を守って局所スコア順に返す。
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_tactical_candidates_with_budget(
    board: &Board,
    summary: &BoardSummary,
    active_wars: &HashSet<(i64, i64)>,
    subjects_of: &HashMap<u16, Vec<u16>>,
    max_layers: u8,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    deadline: Instant,
    max_candidates: usize,
) -> (Vec<TacticalCandidate>, TacticalCollectionStats) {
    collect_tactical_candidates_with_economy(
        board,
        summary,
        active_wars,
        subjects_of,
        max_layers,
        personalities,
        None,
        rng,
        deadline,
        max_candidates,
    )
}

/// 経済状態を加味して 1 パス O(W*H) 以内で戦術候補セル（中核開発を含む）を抽出する。
#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_tactical_candidates_with_economy(
    board: &Board,
    summary: &BoardSummary,
    active_wars: &HashSet<(i64, i64)>,
    subjects_of: &HashMap<u16, Vec<u16>>,
    max_layers: u8,
    personalities: &HashMap<i64, BotPersonality>,
    economy_ctx: Option<&TacticalEconomyContext<'_>>,
    rng: &mut BotRng,
    deadline: Instant,
    max_candidates: usize,
) -> (Vec<TacticalCandidate>, TacticalCollectionStats) {
    let w = board.width;
    let h = board.height;
    let cells = &board.cells;
    let mut stats = TacticalCollectionStats::default();
    if h == 0 || w == 0 || max_candidates == 0 {
        return (Vec::new(), stats);
    }

    // 勢力ごとの中核座標を高速参照できるようマップ化（自分の周辺・保護国援護チェック用）
    let mut core_set_by_fid: HashMap<u16, HashSet<(usize, usize)>> = HashMap::new();
    for (&fid, coords) in &summary.cores {
        let set: HashSet<(usize, usize)> = coords
            .iter()
            .map(|&(x, y)| (usize::from(x), usize::from(y)))
            .collect();
        core_set_by_fid.insert(fid, set);
    }
    let mut subject_core_set_by_suzerain: HashMap<u16, HashSet<(usize, usize)>> = HashMap::new();
    for (&suz, subs) in subjects_of {
        let mut set: HashSet<(usize, usize)> = HashSet::new();
        for &sub in subs {
            if let Some(sub_cores) = core_set_by_fid.get(&sub) {
                set.extend(sub_cores.iter().copied());
            }
        }
        if !set.is_empty() {
            subject_core_set_by_suzerain.insert(suz, set);
        }
    }

    // 交戦中の勢力集合を事前構築し、中核マスごとの戦争一覧線形走査を避ける
    let mut war_fids: HashSet<u16> = HashSet::with_capacity(active_wars.len().saturating_mul(2));
    for &(a, b) in active_wars {
        if let Ok(au) = u16::try_from(a) {
            war_fids.insert(au);
        }
        if let Ok(bu) = u16::try_from(b) {
            war_fids.insert(bu);
        }
    }

    // 行動主体側にオフラインかつ AP > 0 の実行可能メンバーがいる勢力のみ候補枠を消費させる
    let can_act = |fid: u16| -> bool {
        economy_ctx.is_none_or(|e| {
            e.max_actor_ap_by_fid
                .is_none_or(|m| m.get(&fid).copied().unwrap_or(0) > 0)
        })
    };

    let max_dev_candidates = max_candidates.div_ceil(4).max(1);
    let mut combat_candidates: Vec<TacticalCandidate> = Vec::with_capacity(max_candidates.min(256));
    let mut dev_candidates: Vec<TacticalCandidate> = Vec::with_capacity(max_dev_candidates.min(64));
    let row_start = rng.gen_range(h);

    'scan: for row_step in 0..h {
        if Instant::now() >= deadline || combat_candidates.len() >= max_candidates {
            stats.truncated = true;
            break 'scan;
        }
        let y = (row_start + row_step) % h;
        let row_off = y * w;
        for x in 0..w {
            if (x & 255) == 0 && (Instant::now() >= deadline || combat_candidates.len() >= max_candidates) {
                stats.truncated = true;
                break 'scan;
            }
            stats.visited_cells += 1;
            let cell = cells[row_off + x];
            if !cell.is_land() {
                continue;
            }
            let target_fid = cell.faction_id;

            // 4近傍の勢力構成を集計
            let mut adj_factions: [u16; 4] = [0; 4];
            let mut adj_len = 0usize;
            let mut same_as_target = 0usize;
            let mut touches_sea = false;

            let neighbors = [
                (x.wrapping_sub(1), y, x > 0),
                (x + 1, y, x + 1 < w),
                (x, y.wrapping_sub(1), y > 0),
                (x, y + 1, y + 1 < h),
            ];
            for (nx, ny, ok) in neighbors {
                if !ok {
                    continue;
                }
                let nc = cells[ny * w + nx];
                if !nc.is_land() {
                    touches_sea = true;
                    continue;
                }
                let nfid = nc.faction_id;
                if nfid == 0 {
                    continue;
                }
                if target_fid != 0 && nfid == target_fid {
                    same_as_target += 1;
                } else {
                    adj_factions[adj_len] = nfid;
                    adj_len += 1;
                }
            }

            if target_fid == 0 {
                // 空き沿岸マス（上陸・海岸線確保候補）: 経済に余裕がある勢力は積極的に拡張し、赤字勢力は控える
                if touches_sea && adj_len > 0 && rng.next_f64() < 0.15 {
                    let mut eligible_adj: [u16; 4] = [0; 4];
                    let mut eligible_len = 0usize;
                    for &afid in &adj_factions[..adj_len] {
                        if !can_act(afid) {
                            continue;
                        }
                        if let Some(econ_ctx) = economy_ctx {
                            let pts = econ_ctx.faction_points.get(&afid).copied().unwrap_or(0);
                            let net = econ_ctx
                                .economy_by_fid
                                .get(&afid)
                                .map_or(0, |s| s.net);
                            if pts < 0 || net < 0 {
                                continue;
                            }
                        }
                        eligible_adj[eligible_len] = afid;
                        eligible_len += 1;
                    }
                    if eligible_len > 0 {
                        let fid = eligible_adj[rng.gen_range(eligible_len)];
                        let p = personalities
                            .get(&i64::from(fid))
                            .copied()
                            .unwrap_or(BotPersonality::Expansionist);
                        let bonus = if p == BotPersonality::Expansionist { 40 } else { 0 };
                        let econ_bonus = economy_ctx.map_or(0, |econ_ctx| {
                            let pts = econ_ctx.faction_points.get(&fid).copied().unwrap_or(0);
                            econ_ctx
                                .economy_by_fid
                                .get(&fid)
                                .is_some_and(|snap| is_economy_snapshot_comfortable(snap, pts))
                                .then_some(60)
                                .unwrap_or(0)
                        });
                        combat_candidates.push(TacticalCandidate {
                            fid,
                            x,
                            y,
                            target_fid: 0,
                            score: 220 + bonus + econ_bonus,
                            reason: TacticalReason::CoastalLanding,
                        });
                    }
                }
                continue;
            }

            // 自国前線の中核・沿岸マスが交戦中の敵に隣接している場合は重ね塗り補強候補を追加
            let adj_active_enemy = adj_factions[..adj_len].iter().any(|&nfid| {
                active_wars.contains(&war_pair(i64::from(target_fid), i64::from(nfid)))
            });
            if can_act(target_fid)
                && cell.layers < 3
                && cell.layers < max_layers
                && (cell.is_core() || touches_sea)
                && adj_active_enemy
            {
                let p = personalities
                    .get(&i64::from(target_fid))
                    .copied()
                    .unwrap_or(BotPersonality::Expansionist);
                let bonus = if p == BotPersonality::Defensive { 80 } else { 0 };
                combat_candidates.push(TacticalCandidate {
                    fid: target_fid,
                    x,
                    y,
                    target_fid,
                    score: (if cell.is_core() { 740 } else { 520 }) + bonus,
                    reason: TacticalReason::FrontlineReinforce,
                });
            }

            // 自国中核マスの開発度引き上げ候補（産出増加による赤字脱却・平時投資）
            if cell.is_core() {
                if let Some(econ_ctx) = economy_ctx {
                    let cur_dev = board.development_at(x, y);
                    if cur_dev > 0 && cur_dev < econ_ctx.max_development {
                        let dev_cost = i64::from(econ_ctx.cost_cfg.develop_ap_cost(cur_dev));
                        let pts = econ_ctx.faction_points.get(&target_fid).copied().unwrap_or(0);
                        let net = econ_ctx
                            .economy_by_fid
                            .get(&target_fid)
                            .map_or(0, |s| s.net);
                        let is_deficit = pts < 0 || net < 0;
                        let reserve_floor = econ_ctx
                            .reserve_ap_by_fid
                            .and_then(|m| m.get(&target_fid).copied())
                            .unwrap_or(0);
                        let required_ap = if is_deficit {
                            dev_cost
                        } else {
                            dev_cost.saturating_add(reserve_floor)
                        };
                        let can_afford = dev_cost > 0
                            && econ_ctx
                                .max_actor_ap_by_fid
                                .is_none_or(|m| m.get(&target_fid).copied().unwrap_or(0) >= required_ap);
                        if can_afford {
                            let is_at_war = war_fids.contains(&target_fid);
                            let p = personalities
                                .get(&i64::from(target_fid))
                                .copied()
                                .unwrap_or(BotPersonality::Expansionist);
                            let base_score = if is_deficit {
                                760
                            } else if !is_at_war {
                                480 + if p == BotPersonality::Expansionist { 60 } else { 0 }
                            } else {
                                360
                            };
                            let dev_efficiency_bonus = match cur_dev {
                                1 => 80,
                                2 => 40,
                                3 => 10,
                                _ => -20,
                            };
                            let threat_penalty = if adj_active_enemy { -250 } else { 0 };
                            let cand = TacticalCandidate {
                                fid: target_fid,
                                x,
                                y,
                                target_fid,
                                score: base_score + dev_efficiency_bonus + threat_penalty,
                                reason: TacticalReason::CoreDevelop,
                            };
                            if dev_candidates.len() < max_dev_candidates {
                                dev_candidates.push(cand);
                            } else if let Some((min_idx, min_cand)) = dev_candidates
                                .iter()
                                .enumerate()
                                .min_by_key(|(_, c)| c.score)
                            {
                                if cand.score > min_cand.score {
                                    dev_candidates[min_idx] = cand;
                                }
                            }
                        }
                    }
                }
            }

            // 敵セルに対して隣接している各交戦勢力の候補を生成
            let mut seen_attacker: [u16; 4] = [0; 4];
            let mut seen_len = 0usize;
            for &att_fid in &adj_factions[..adj_len] {
                if att_fid == 0 || att_fid == target_fid || !can_act(att_fid) {
                    continue;
                }
                if seen_attacker[..seen_len].contains(&att_fid) {
                    continue;
                }
                seen_attacker[seen_len] = att_fid;
                seen_len += 1;

                if !active_wars.contains(&war_pair(i64::from(att_fid), i64::from(target_fid))) {
                    continue;
                }

                // 自国マスがこの敵セルに何方向隣接しているか
                let att_adj_count = adj_factions[..adj_len]
                    .iter()
                    .filter(|&&f| f == att_fid)
                    .count();

                // 1. 中核防衛: 自国中核の 4 近傍に接している敵セル
                let threatens_own_core = core_set_by_fid.get(&att_fid).is_some_and(|cores| {
                    neighbors
                        .iter()
                        .any(|&(nx, ny, ok)| ok && cores.contains(&(nx, ny)))
                });
                if threatens_own_core {
                    let p = personalities
                        .get(&i64::from(att_fid))
                        .copied()
                        .unwrap_or(BotPersonality::Expansionist);
                    let bonus = if p == BotPersonality::Defensive { 120 } else { 0 };
                    combat_candidates.push(TacticalCandidate {
                        fid: att_fid,
                        x,
                        y,
                        target_fid,
                        score: 1000 + bonus + (att_adj_count as i32) * 20,
                        reason: TacticalReason::CoreDefense,
                    });
                    continue;
                }

                // 2. 保護国援護: 宗主国が保護国の中核 4 近傍に接する敵セルを優先排除
                let threatens_subject_core = subject_core_set_by_suzerain
                    .get(&att_fid)
                    .is_some_and(|cores| {
                        neighbors
                            .iter()
                            .any(|&(nx, ny, ok)| ok && cores.contains(&(nx, ny)))
                    });
                if threatens_subject_core {
                    combat_candidates.push(TacticalCandidate {
                        fid: att_fid,
                        x,
                        y,
                        target_fid,
                        score: 940 + (att_adj_count as i32) * 20,
                        reason: TacticalReason::ProtectorateDefense,
                    });
                    continue;
                }

                // 3. 中核スナイプ: 敵中核セルそのもの、または固定近傍（マンハッタン距離 <= 2）
                if cell.is_core() {
                    combat_candidates.push(TacticalCandidate {
                        fid: att_fid,
                        x,
                        y,
                        target_fid,
                        score: 900 + (att_adj_count as i32) * 25,
                        reason: TacticalReason::CoreSnipe,
                    });
                    continue;
                }
                let near_enemy_core = NEAR_CORE_OFFSETS.iter().any(|&(dx, dy)| {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                        return false;
                    }
                    let nc = cells[ny as usize * w + nx as usize];
                    nc.is_land() && nc.faction_id == target_fid && nc.is_core()
                });
                if near_enemy_core {
                    combat_candidates.push(TacticalCandidate {
                        fid: att_fid,
                        x,
                        y,
                        target_fid,
                        score: 620 + (att_adj_count as i32) * 20,
                        reason: TacticalReason::CoreSnipe,
                    });
                    continue;
                }

                // 4. 敵沿岸・港湾奪取: 海に接する敵マス（渡海・海岸線の抑え）
                if touches_sea {
                    combat_candidates.push(TacticalCandidate {
                        fid: att_fid,
                        x,
                        y,
                        target_fid,
                        score: 540 + (att_adj_count as i32) * 30,
                        reason: TacticalReason::PortCapture,
                    });
                    continue;
                }

                // 5. 包囲切り: 自国に 2 方向以上囲まれているか、敵の連結が細い (same_as_target <= 2)
                if att_adj_count >= 2 || same_as_target <= 2 {
                    let squeeze_score =
                        420 + (att_adj_count as i32) * 45 + (3 - same_as_target.min(3) as i32) * 35;
                    combat_candidates.push(TacticalCandidate {
                        fid: att_fid,
                        x,
                        y,
                        target_fid,
                        score: squeeze_score,
                        reason: TacticalReason::EncirclementCut,
                    });
                }
            }
        }
    }

    let mut candidates = combat_candidates;
    candidates.extend(dev_candidates);
    stats.collected_candidates = candidates.len();
    // 期限が残っている場合だけシャッフル＋整列する
    if Instant::now() < deadline && candidates.len() > 1 {
        rng.shuffle(&mut candidates);
        candidates.sort_by(|a, b| b.score.cmp(&a.score));
    }
    (candidates, stats)
}

#[derive(Default, Debug)]
pub(crate) struct TacticalPlan {
    pub report: TacticalStepReport,
    pub supply: crate::board::SupplyTickSyncPlan,
    pub cell_diffs: Vec<(u16, u16, Cell)>,
    pub painter_diffs: Vec<(u16, u16, u32)>,
    pub dev_diffs: Vec<(u16, u16, u8)>,
    /// 開発度が更新された勢力 ID 一覧（コミット後の通知用）
    pub updated_dev_factions: HashSet<u16>,
    /// 確定後に AP 同期通知を送る `(user_id, next_ap)` 一覧
    pub updated_user_aps: Vec<(i64, i64)>,
}

/// 戦術層の 1 ステップを計算し、DB のみ更新して `TacticalPlan` を返す。
/// 共有盤面への反映・版更新・WS 配信は `tx.commit()` 成功後に呼び出し元が行う。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_tactical_step(
    state: &AppState,
    tx: &mut Transaction<'_, Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    active_wars: &HashSet<(i64, i64)>,
    subjects_of: &HashMap<u16, Vec<u16>>,
    economy_by_fid: &HashMap<u16, FactionEconomySnapshot>,
    faction_points: &HashMap<u16, i64>,
    ap_plans: &HashMap<i64, FactionApPlan>,
    online_user_ids: &HashSet<i64>,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
) -> Result<TacticalPlan, sqlx::Error> {
    let mut plan = TacticalPlan::default();
    if config.max_tactical_actions_per_step == 0 {
        return Ok(plan);
    }

    let deadline = Instant::now() + Duration::from_millis(config.step_budget_ms);
    let cost_cfg = state.current_cost_config();
    let rules_cfg = state.current_game_rules();

    // 各勢力の色 ID と保護期間を取得
    let faction_rows = sqlx::query(
        "SELECT id, color_id, protection_remaining_ticks, initial_core_used FROM factions
         WHERE season_id = ? AND is_extinct = 0",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut faction_colors: HashMap<u16, u8> = HashMap::with_capacity(faction_rows.len());
    let mut protected_fids: HashSet<u16> = HashSet::new();
    let mut quota_left = HashMap::new();
    let mut quota_spent = BTreeMap::<u16, u32>::new();
    let mut changed_owners = HashSet::new();
    for r in faction_rows {
        let fid_i: i64 = r.get("id");
        let cid_i: i64 = r.get("color_id");
        let prot: i64 = r.get("protection_remaining_ticks");
        if let (Ok(fid), Ok(cid)) = (u16::try_from(fid_i), u8::try_from(cid_i)) {
            faction_colors.insert(fid, cid);
            let used = r.get::<i64, _>("initial_core_used");
            quota_left.insert(fid, rules_cfg.initial_core_quota.saturating_sub(
                u32::try_from(used).unwrap_or(u32::MAX),
            ));
            if prot > 0 {
                protected_fids.insert(fid);
            }
        }
    }

    // 勢力ごとのメンバー (uid, ap) を AP 降順で取得
    let user_rows = sqlx::query(
        "SELECT id, faction_id, ap FROM users
         WHERE faction_id > 0 AND ap > 0
         ORDER BY faction_id ASC, ap DESC, id ASC",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut actors_by_fid: HashMap<u16, Vec<(i64, i64)>> = HashMap::new();
    for r in user_rows {
        let uid: i64 = r.get("id");
        if online_user_ids.contains(&uid) {
            continue;
        }
        let fid_i: i64 = r.get("faction_id");
        let ap: i64 = r.get("ap");
        if let Ok(fid) = u16::try_from(fid_i) {
            actors_by_fid.entry(fid).or_default().push((uid, ap));
        }
    }
    if actors_by_fid.is_empty() {
        return Ok(plan);
    }

    // 勢力ごとのメンバー最大 AP を事前集計し、支払い不能な開発候補で候補枠を埋めないようにする
    let max_actor_ap_by_fid: HashMap<u16, i64> = actors_by_fid
        .iter()
        .filter_map(|(&fid, actors)| actors.first().map(|&(_, ap)| (fid, ap)))
        .collect();
    let reserve_ap_by_fid: HashMap<u16, i64> = ap_plans
        .iter()
        .filter_map(|(&fid, plan)| {
            let reserve = plan.reserve_ap();
            if reserve > 0 {
                u16::try_from(fid).ok().map(|fu| (fu, reserve))
            } else {
                None
            }
        })
        .collect();

    // 候補を read ロック下で上限・期限付き抽出（ロック時間を最小化）
    let max_candidates = config.max_tactical_actions_per_step.saturating_mul(8).clamp(32, 2000);
    let econ_ctx = TacticalEconomyContext {
        max_development: rules_cfg.max_development,
        cost_cfg: &cost_cfg,
        economy_by_fid,
        faction_points,
        max_actor_ap_by_fid: Some(&max_actor_ap_by_fid),
        reserve_ap_by_fid: Some(&reserve_ap_by_fid),
    };
    let (candidates, collect_stats) = {
        let board = state.board.read();
        collect_tactical_candidates_with_economy(
            &board,
            summary,
            active_wars,
            subjects_of,
            rules_cfg.max_layers,
            personalities,
            Some(&econ_ctx),
            rng,
            deadline,
            max_candidates,
        )
    };
    if collect_stats.truncated {
        plan.report.budget_exhausted = true;
    }
    if candidates.is_empty() {
        return Ok(plan);
    }

    // 非中核の前線補強だけが共同参戦港を必要とする。候補ごとの再照会を避け、
    // 盤面ロックを解放した状態で、同じ戦術TXの有効な参戦席を照合する。
    let mut owners: Vec<_> = {
        let board = state.board.read();
        candidates.iter().filter(|c| {
            matches!(c.reason, TacticalReason::FrontlineReinforce)
                && !board.cells[board.idx(c.x, c.y)].is_core()
        }).map(|c| c.fid).collect()
    };
    owners.sort_unstable();
    owners.dedup();
    let support = if owners.is_empty() || Instant::now() >= deadline {
        None
    } else {
        Some(crate::db::support::load_scoped_in_tx(
            tx, season_id, &HashSet::new(), Some(&owners),
        ).await?)
    };

    // 滅亡直前の最後 1 領土 / 最後 1 中核を避けるための残数カウンタ
    let mut remaining_terr = summary.territory.clone();
    let mut remaining_cores: HashMap<u16, usize> = summary
        .cores
        .iter()
        .map(|(&fid, v)| (fid, v.len()))
        .collect();

    let mut ap_spent_by_uid: BTreeMap<i64, i64> = BTreeMap::new();
    let mut paint_logs = Vec::new();
    let mut war_captures: BTreeMap<(u16, u16), i64> = BTreeMap::new();
    let mut used_coords: HashSet<(usize, usize)> = HashSet::new();

    // 共有盤面には一切書き込まず、read ロック下で差分とチャンクペイロードのみ作成する
    let (chunk_payloads, painter_payloads, dev_payloads) = {
        let board = state.board.read();
        let mut simulation = None;
        let mut applied = 0;
        for cand in candidates {
            if plan.report.actions_applied >= config.max_tactical_actions_per_step {
                break;
            }
            if Instant::now() >= deadline {
                plan.report.budget_exhausted = true;
                break;
            }
            if used_coords.contains(&(cand.x, cand.y)) {
                continue;
            }
            let Some(&color_id) = faction_colors.get(&cand.fid) else {
                continue;
            };
            // 所有者が変わるまでは同一座標の再操作がないため、他の候補の補給・費用も変わらない。
            // 以後はステップ中に一度だけ仮盤面を作り、前回判定後の差分だけを追加する。
            let board = if changed_owners.is_empty() {
                &*board
            } else {
                let sim = simulation.get_or_insert_with(|| {
                    let sim = Board::for_simulation_with_development(
                        board.width, board.height, board.cells.clone(), vec![0; board.cells.len()],
                        board.cell_development.clone(), HashMap::new(),
                    );
                    sim.set_terrain_topology(board.get_or_build_terrain_topology());
                    sim
                });
                let pending = &plan.cell_diffs[applied..];
                sim.apply_cell_diffs_in_place(pending);
                for &(x, y, _) in pending {
                    sim.mark_chunk_dirty(x as usize, y as usize);
                }
                applied = plan.cell_diffs.len();
                &*sim
            };
            let cur_cell = board.cells[board.idx(cand.x, cand.y)];
            if !cur_cell.is_land() || cur_cell.faction_id != cand.target_fid {
                continue;
            }
            let is_develop = matches!(cand.reason, TacticalReason::CoreDevelop);
            if is_develop {
                if cur_cell.faction_id != cand.fid || !cur_cell.is_core() {
                    continue;
                }
                let eval = match board.evaluate_action_with_all(
                    cand.x,
                    cand.y,
                    cand.fid,
                    ActionMode::Develop,
                    color_id,
                    &cost_cfg,
                    &rules_cfg,
                ) {
                    Ok(e) => e,
                    Err(_) => continue,
                };
                if eval.kind != ActionKind::Develop {
                    continue;
                }
                let cost = i64::from(eval.cost);
                if cost <= 0 {
                    continue;
                }
                let pts = faction_points.get(&cand.fid).copied().unwrap_or(0);
                let net = economy_by_fid.get(&cand.fid).map_or(0, |s| s.net);
                let is_deficit = pts < 0 || net < 0;
                let reserve_floor = if is_deficit {
                    0
                } else {
                    reserve_ap_by_fid.get(&cand.fid).copied().unwrap_or(0)
                };
                let required_ap = cost.saturating_add(reserve_floor);
                let Some(actors) = actors_by_fid.get_mut(&cand.fid) else {
                    continue;
                };
                let Some((actor_uid, actor_ap)) = actors.iter_mut().find(|(_, ap)| *ap >= required_ap) else {
                    continue;
                };
                let uid = *actor_uid;
                let cur_dev = board.development_at(cand.x, cand.y);
                let Some(next_dev) = Board::next_development_for_action(
                    ActionKind::Develop,
                    cur_dev,
                    rules_cfg.max_development,
                ) else {
                    continue;
                };
                if next_dev == cur_dev {
                    continue;
                }
                used_coords.insert((cand.x, cand.y));
                *actor_ap -= cost;
                *ap_spent_by_uid.entry(uid).or_default() += cost;
                plan.dev_diffs.push((cand.x as u16, cand.y as u16, next_dev));
                plan.updated_dev_factions.insert(cand.fid);
                plan.report.actions_applied += 1;
                plan.report.developments += 1;
                continue;
            }
            let is_reinforce = cand.target_fid != 0 && cand.target_fid == cand.fid;
            if !is_reinforce && cand.target_fid != 0 {
                if protected_fids.contains(&cand.target_fid) || protected_fids.contains(&cand.fid) {
                    continue;
                }
                // 滅亡直前の 1 領土・1 中核は戦術層ではスキップし、正規 tick / 自動塗りの滅亡処理に委ねる
                if remaining_terr.get(&cand.target_fid).copied().unwrap_or(0) <= 1 {
                    continue;
                }
                if cur_cell.is_core()
                    && remaining_cores.get(&cand.target_fid).copied().unwrap_or(0) <= 1
                {
                    continue;
                }
            }

            let evaluation = if matches!(cand.reason, TacticalReason::FrontlineReinforce) {
                board.evaluate_supported_with_condition_and_ports_and_support(
                    cand.x, cand.y, cand.fid, ActionMode::Paint, color_id, &cost_cfg,
                    &rules_cfg, &[cand.fid], None, None, support.as_ref(),
                )
            } else {
                board.evaluate_action_with_all(
                    cand.x, cand.y, cand.fid, ActionMode::Paint, color_id, &cost_cfg, &rules_cfg,
                )
            };
            let eval = match evaluation {
                Ok(e) => e,
                Err(_) => continue,
            };
            if is_reinforce && eval.kind != ActionKind::Reinforce {
                continue;
            }

            let cost = i64::from(eval.cost);
            if cost <= 0 {
                continue;
            }
            let reserve_floor = if matches!(cand.reason, TacticalReason::CoastalLanding) {
                reserve_ap_by_fid.get(&cand.fid).copied().unwrap_or(0)
            } else {
                0
            };
            let required_ap = cost.saturating_add(reserve_floor);

            // 行動可能なメンバー（AP 十分、非緊急の沿岸拡張は温存ライン維持）を選ぶ
            let Some(actors) = actors_by_fid.get_mut(&cand.fid) else {
                continue;
            };
            let Some((actor_uid, actor_ap)) = actors.iter_mut().find(|(_, ap)| *ap >= required_ap) else {
                continue;
            };
            let uid = *actor_uid;
            let Ok(uid_u32) = u32::try_from(uid) else {
                continue;
            };

            let prev_cell = cur_cell;
            let left = quota_left.get_mut(&cand.fid).unwrap();
            let consume = board.should_consume_initial_core_for_action(
                cand.x, cand.y, cand.fid, eval, *left,
            );
            let (next_cell, consumed) = board.compute_evaluated_action_with_rules(
                cand.x,
                cand.y,
                cand.fid,
                color_id,
                color_id,
                eval,
                consume,
                &rules_cfg,
            );
            if prev_cell.faction_id != next_cell.faction_id {
                changed_owners.insert(cand.fid);
                if prev_cell.faction_id != 0 {
                    changed_owners.insert(prev_cell.faction_id);
                }
                if next_cell.is_core() {
                    let linked = board.collect_connected_initial_core_promotions(
                        cand.x, cand.y, cand.fid, *left - u32::from(consumed),
                    );
                    let spent = u32::from(consumed) + linked.len() as u32;
                    *left -= spent;
                    *quota_spent.entry(cand.fid).or_default() += spent;
                    *remaining_cores.entry(cand.fid).or_default() += 1 + linked.len();
                    used_coords.extend(linked.iter().map(|&(x, y, _)| (x as usize, y as usize)));
                    plan.cell_diffs.extend(linked);
                }
            }

            used_coords.insert((cand.x, cand.y));
            *actor_ap -= cost;
            *ap_spent_by_uid.entry(uid).or_default() += cost;

            if matches!(
                eval.kind,
                ActionKind::CaptureEnemyNormal | ActionKind::CaptureEnemyCore
            ) && prev_cell.faction_id != 0
                && prev_cell.faction_id != cand.fid
            {
                let def = prev_cell.faction_id;
                *war_captures.entry((cand.fid, def)).or_default() += 1;
                if let Some(t) = remaining_terr.get_mut(&def) {
                    *t = t.saturating_sub(1);
                }
                if prev_cell.is_core() {
                    if let Some(c) = remaining_cores.get_mut(&def) {
                        *c = c.saturating_sub(1);
                    }
                }
                *remaining_terr.entry(cand.fid).or_default() += 1;
            } else if prev_cell.faction_id == 0 && next_cell.faction_id == cand.fid {
                *remaining_terr.entry(cand.fid).or_default() += 1;
            }

            // 通常塗りと同じく、実行できた塗りだけを AP・チャンクと同じ TX で記録する。
            let (action, target) = match eval.kind {
                ActionKind::Reinforce => ("重ね塗り", 0),
                ActionKind::CaptureEnemyCore => ("中核奪取", prev_cell.faction_id),
                ActionKind::CaptureEnemyNormal => ("領土奪取", prev_cell.faction_id),
                _ => ("空き地", 0),
            };
            let summary = format!("戦術Bot ({},{}) {} (-{} AP)", cand.x, cand.y, action, cost);
            paint_logs.push((uid, i64::from(target), summary));
            plan.cell_diffs.push((cand.x as u16, cand.y as u16, next_cell));
            if let Some(next_dev) = Board::next_development_for_action(
                eval.kind,
                board.development_at(cand.x, cand.y),
                rules_cfg.max_development,
            ) {
                if next_dev != board.development_at(cand.x, cand.y) {
                    plan.dev_diffs.push((cand.x as u16, cand.y as u16, next_dev));
                }
            }
            if Board::should_update_painter(eval.kind) {
                plan.painter_diffs.push((cand.x as u16, cand.y as u16, uid_u32));
            }
            plan.report.actions_applied += 1;
            match cand.reason {
                TacticalReason::CoreDefense => plan.report.core_defenses += 1,
                TacticalReason::ProtectorateDefense => plan.report.protectorate_defenses += 1,
                TacticalReason::CoreSnipe => plan.report.core_snipes += 1,
                TacticalReason::PortCapture => plan.report.port_captures += 1,
                TacticalReason::FrontlineReinforce => plan.report.frontline_reinforces += 1,
                TacticalReason::EncirclementCut => plan.report.encirclement_cuts += 1,
                TacticalReason::CoastalLanding => plan.report.coastal_landings += 1,
                TacticalReason::CoreDevelop => plan.report.developments += 1,
            }
        }

        if plan.report.actions_applied == 0 {
            (Vec::new(), Vec::new(), Vec::new())
        } else {
            (
                if plan.cell_diffs.is_empty() {
                    Vec::new()
                } else {
                    board.extract_chunks_bytes_with_diffs(&plan.cell_diffs)
                },
                if plan.painter_diffs.is_empty() {
                    Vec::new()
                } else {
                    board.extract_painter_chunks_bytes_with_diffs(&plan.painter_diffs)
                },
                if plan.dev_diffs.is_empty() {
                    Vec::new()
                } else {
                    board.extract_development_chunks_bytes_with_diffs(&plan.dev_diffs)
                },
            )
        }
    };

    if plan.report.actions_applied == 0 {
        return Ok(plan);
    }

    // 戦術開始時の盤面集計に各手の増減を反映した値と、初期中核の消費を同時に保存する。
    for fid in changed_owners {
        let spent = quota_spent.get(&fid).copied().unwrap_or(0);
        sqlx::query_scalar::<_, i64>(
            "UPDATE factions SET territory_count=?, core_count=?, ever_had_territory=1,
             initial_core_used=initial_core_used+?
             WHERE season_id=? AND id=? AND (?=0 OR initial_core_used+?<=?) RETURNING id",
        )
        .bind(remaining_terr[&fid] as i64)
        .bind(remaining_cores.get(&fid).copied().unwrap_or(0) as i64)
        .bind(spent)
        .bind(season_id)
        .bind(i64::from(fid))
        .bind(spent)
        .bind(spent)
        .bind(rules_cfg.initial_core_quota)
        .fetch_one(&mut **tx)
        .await?;
    }

    // AP 消費を DB へ反映し、確定後通知用に更新後残高を回収する
    for (uid, spent) in ap_spent_by_uid {
        let next_ap: i64 = sqlx::query_scalar(
            "UPDATE users SET ap = MAX(0, ap - ?) WHERE id = ? RETURNING ap",
        )
        .bind(spent)
        .bind(uid)
        .fetch_one(&mut **tx)
        .await?;
        plan.updated_user_aps.push((uid, next_ap));
    }

    let now = crate::db::now_rfc3339();
    for logs in paint_logs.chunks(100) {
        let mut query = sqlx::QueryBuilder::<Sqlite>::new("WITH actions(uid, target, summary) AS (");
        query.push_values(logs, |mut row, (uid, target, summary)| {
            row.push_bind(*uid).push_bind(*target).push_bind(summary);
        });
        query.push(") INSERT INTO player_logs
            (season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
            SELECT ").push_bind(season_id).push(", u.id, 0, u.username, u.faction_id, a.target,
            CASE WHEN a.target=0 THEN 'territory' ELSE 'war' END, a.summary, ")
            .push_bind(crate::db::LOG_VISIBILITY_PUBLIC).push(", ").push_bind(&now)
            .push(" FROM actions a JOIN users u ON u.id=a.uid");
        query.build().execute(&mut **tx).await?;
    }

    // 戦争戦績 (captures) を DB へ反映
    for ((att, def), count) in war_captures {
        let a = i64::from(att.min(def));
        let b = i64::from(att.max(def));
        if i64::from(att) == a {
            sqlx::query(
                "UPDATE diplomacy_wars SET faction_a_captures = faction_a_captures + ?
                 WHERE season_id = ? AND faction_a = ? AND faction_b = ?",
            )
            .bind(count)
            .bind(season_id)
            .bind(a)
            .bind(b)
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query(
                "UPDATE diplomacy_wars SET faction_b_captures = faction_b_captures + ?
                 WHERE season_id = ? AND faction_a = ? AND faction_b = ?",
            )
            .bind(count)
            .bind(season_id)
            .bind(a)
            .bind(b)
            .execute(&mut **tx)
            .await?;
        }
    }

    plan.supply = persist_tactical_supply(state, tx, season_id, &plan.cell_diffs,
        rules_cfg.supply_cut_abandon_ticks > 0).await?;

    // 変更チャンクと塗りプレイヤーチャンクを同一 TX で保存
    if !chunk_payloads.is_empty() {
        crate::db::save_chunks_in_tx(tx, season_id, &chunk_payloads).await?;
    }
    if !painter_payloads.is_empty() {
        crate::db::save_painter_chunks_in_tx(tx, season_id, &painter_payloads).await?;
    }
    if !dev_payloads.is_empty() {
        crate::db::save_development_chunks_in_tx(tx, season_id, &dev_payloads).await?;
    }

    Ok(plan)
}

// 戦術塗りの一括差分を通常塗りと同じ補給判定に渡す。重ね塗りだけなら外交の再読込は不要。
pub(super) async fn persist_tactical_supply(
    state: &AppState,
    tx: &mut Transaction<'_, Sqlite>,
    season: i64,
    diffs: &[(u16, u16, Cell)],
    track_cut: bool,
) -> Result<crate::board::SupplyTickSyncPlan, sqlx::Error> {
    let owners = {
        let board = state.board.read();
        if board.cell_encirclement.is_empty() || !diffs.iter().any(|&(x, y, next)| {
            let old = board.cells[board.idx(x as usize, y as usize)];
            old.faction_id != next.faction_id || old.is_core() != next.is_core()
        }) {
            return Ok(Default::default());
        }
        board.cell_encirclement.by_owner().keys().copied().collect::<Vec<_>>()
    };
    let enemies = crate::db::wars::load_active_enemies_by_owners(&mut **tx, season, &owners).await?;
    let mut wars = HashSet::new();
    for (owner, opponents) in enemies {
        wars.extend(opponents.into_iter().map(|enemy| crate::board::war_pair_u16(owner, enemy)));
    }
    let support = if wars.is_empty() { None } else {
        Some(crate::db::support::load_scoped_in_tx(tx, season, &HashSet::new(), Some(&owners)).await?)
    };
    let plan = crate::board::plan_supply_tick_sync_after_cell_changes(
        &state.board.read(), diffs, &wars, support.as_ref(), track_cut,
    );
    crate::db::delete_encirclement_cells_in_tx(tx, season, &plan.removed).await?;
    crate::db::upsert_encirclement_cells_in_tx(tx, season, &plan.upserts).await?;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_next_development_for_action_resets_on_claim_and_capture() {
        assert_eq!(Board::next_development_for_action(ActionKind::CaptureEnemyNormal, 7, 5), Some(1));
        assert_eq!(Board::next_development_for_action(ActionKind::CaptureEnemyCore, 7, 5), Some(1));
        assert_eq!(Board::next_development_for_action(ActionKind::ClaimNeutral, 7, 5), Some(1));
        assert_eq!(Board::next_development_for_action(ActionKind::Reinforce, 7, 5), None);
        assert_eq!(Board::next_development_for_action(ActionKind::Recolor, 7, 5), None);
        assert_eq!(Board::next_development_for_action(ActionKind::Develop, 1, 5), Some(2));
        assert_eq!(Board::next_development_for_action(ActionKind::Develop, 5, 5), Some(5));
    }
}
