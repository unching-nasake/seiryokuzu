//! デバッグ Bot の戦術層（1 パス国境スキャン・局所スコアリング・予算上限付き手動塗り相当アクション）。

use super::profile::{BotPersonality, BotRng, DebugBotConfig};
use super::strategy::BoardSummary;
use crate::board::{ActionKind, ActionMode, Board, Cell};
use crate::state::AppState;
use serde::Serialize;
use sqlx::{Row, Sqlite, Transaction};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

#[derive(Default, Debug, Clone, Serialize)]
pub struct TacticalStepReport {
    pub actions_applied: usize,
    pub core_defenses: usize,
    pub core_snipes: usize,
    pub encirclement_cuts: usize,
    pub coastal_landings: usize,
    pub budget_exhausted: bool,
}

#[derive(Clone, Copy, Debug)]
enum TacticalReason {
    CoreDefense,
    CoreSnipe,
    EncirclementCut,
    CoastalLanding,
}

#[derive(Clone, Copy, Debug)]
struct TacticalCandidate {
    fid: u16,
    x: usize,
    y: usize,
    target_fid: u16,
    score: i32,
    reason: TacticalReason,
}

fn war_pair(a: i64, b: i64) -> (i64, i64) {
    (a.min(b), a.max(b))
}

/// 1 パス O(W*H) で戦術候補セルを抽出し、局所スコア順に上位候補を返す。
fn collect_tactical_candidates(
    board: &Board,
    summary: &BoardSummary,
    active_wars: &HashSet<(i64, i64)>,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
) -> Vec<TacticalCandidate> {
    let w = board.width;
    let h = board.height;
    let cells = &board.cells;

    // 勢力ごとの中核座標を高速参照できるようマップ化
    let mut core_set_by_fid: HashMap<u16, HashSet<(usize, usize)>> = HashMap::new();
    for (&fid, coords) in &summary.cores {
        let set: HashSet<(usize, usize)> = coords
            .iter()
            .map(|&(x, y)| (usize::from(x), usize::from(y)))
            .collect();
        core_set_by_fid.insert(fid, set);
    }

    let mut candidates: Vec<TacticalCandidate> = Vec::new();

    for y in 0..h {
        let row_off = y * w;
        for x in 0..w {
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
                // 空き沿岸マス（上陸・海岸線確保候補）
                if touches_sea && adj_len > 0 {
                    // 隣接する勢力のいずれかが拡張候補にする（確率で間引いて候補肥大を防ぐ）
                    if rng.next_f64() < 0.08 {
                        let fid = adj_factions[rng.gen_range(adj_len)];
                        let p = personalities
                            .get(&i64::from(fid))
                            .copied()
                            .unwrap_or(BotPersonality::Expansionist);
                        let bonus = if p == BotPersonality::Expansionist { 40 } else { 0 };
                        candidates.push(TacticalCandidate {
                            fid,
                            x,
                            y,
                            target_fid: 0,
                            score: 220 + bonus,
                            reason: TacticalReason::CoastalLanding,
                        });
                    }
                }
                continue;
            }

            // 敵セルに対して隣接している各交戦勢力の候補を生成
            let mut seen_attacker: [u16; 4] = [0; 4];
            let mut seen_len = 0usize;
            for &att_fid in &adj_factions[..adj_len] {
                if att_fid == 0 || att_fid == target_fid {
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
                    candidates.push(TacticalCandidate {
                        fid: att_fid,
                        x,
                        y,
                        target_fid,
                        score: 1000 + bonus + (att_adj_count as i32) * 20,
                        reason: TacticalReason::CoreDefense,
                    });
                    continue;
                }

                // 2. 中核スナイプ: 敵中核セルそのもの、または敵中核の近傍
                if cell.is_core() {
                    candidates.push(TacticalCandidate {
                        fid: att_fid,
                        x,
                        y,
                        target_fid,
                        score: 900 + (att_adj_count as i32) * 25,
                        reason: TacticalReason::CoreSnipe,
                    });
                    continue;
                }
                let near_enemy_core = summary.cores.get(&target_fid).is_some_and(|cores| {
                    cores.iter().any(|&(cx, cy)| {
                        let dx = (usize::from(cx)).abs_diff(x);
                        let dy = (usize::from(cy)).abs_diff(y);
                        dx + dy <= 2
                    })
                });
                if near_enemy_core {
                    candidates.push(TacticalCandidate {
                        fid: att_fid,
                        x,
                        y,
                        target_fid,
                        score: 620 + (att_adj_count as i32) * 20,
                        reason: TacticalReason::CoreSnipe,
                    });
                    continue;
                }

                // 3. 包囲切り: 自国に 2 方向以上囲まれているか、敵の連結が細い (same_as_target <= 2)
                if att_adj_count >= 2 || same_as_target <= 2 {
                    let squeeze_score =
                        420 + (att_adj_count as i32) * 45 + (3 - same_as_target.min(3) as i32) * 35;
                    candidates.push(TacticalCandidate {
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

    // 同スコアの偏りを避けるため軽くシャッフルしてからスコア降順にソート
    rng.shuffle(&mut candidates);
    candidates.sort_by(|a, b| b.score.cmp(&a.score));
    candidates
}

/// 戦術層の 1 ステップを実行する（`action_mutex` 保持下・DB TX 内で呼び出す）。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_tactical_step(
    state: &AppState,
    tx: &mut Transaction<'_, Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    active_wars: &HashSet<(i64, i64)>,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
) -> Result<(TacticalStepReport, Vec<(u16, u16, Cell)>), sqlx::Error> {
    let mut report = TacticalStepReport::default();
    if config.max_tactical_actions_per_step == 0 {
        return Ok((report, Vec::new()));
    }

    let deadline = Instant::now() + Duration::from_millis(config.step_budget_ms);
    let cost_cfg = state.current_cost_config();
    let rules_cfg = state.current_game_rules();

    // 各勢力の色 ID と保護期間を取得
    let faction_rows = sqlx::query(
        "SELECT id, color_id, protection_remaining_ticks FROM factions
         WHERE season_id = ? AND is_extinct = 0",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut faction_colors: HashMap<u16, u8> = HashMap::with_capacity(faction_rows.len());
    let mut protected_fids: HashSet<u16> = HashSet::new();
    for r in faction_rows {
        let fid_i: i64 = r.get("id");
        let cid_i: i64 = r.get("color_id");
        let prot: i64 = r.get("protection_remaining_ticks");
        if let (Ok(fid), Ok(cid)) = (u16::try_from(fid_i), u8::try_from(cid_i)) {
            faction_colors.insert(fid, cid);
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
        let fid_i: i64 = r.get("faction_id");
        let ap: i64 = r.get("ap");
        if let Ok(fid) = u16::try_from(fid_i) {
            actors_by_fid.entry(fid).or_default().push((uid, ap));
        }
    }
    if actors_by_fid.is_empty() {
        return Ok((report, Vec::new()));
    }

    // 候補を read ロック下で抽出（ロック時間を最小化）
    let candidates = {
        let board = state.board.read();
        collect_tactical_candidates(&board, summary, active_wars, personalities, rng)
    };
    if candidates.is_empty() {
        return Ok((report, Vec::new()));
    }

    // 滅亡直前の最後 1 領土 / 最後 1 中核を避けるための残数カウンタ
    let mut remaining_terr = summary.territory.clone();
    let mut remaining_cores: HashMap<u16, usize> = summary
        .cores
        .iter()
        .map(|(&fid, v)| (fid, v.len()))
        .collect();

    let mut ap_spent_by_uid: BTreeMap<i64, i64> = BTreeMap::new();
    let mut war_captures: BTreeMap<(u16, u16), i64> = BTreeMap::new();
    let mut dirty_chunks: BTreeSet<usize> = BTreeSet::new();
    let mut applied_cells: Vec<(usize, usize, Cell, u32)> = Vec::new();
    let mut used_coords: HashSet<(usize, usize)> = HashSet::new();

    {
        let mut board = state.board.write();
        for cand in candidates {
            if report.actions_applied >= config.max_tactical_actions_per_step {
                break;
            }
            if Instant::now() >= deadline {
                report.budget_exhausted = true;
                break;
            }
            if !used_coords.insert((cand.x, cand.y)) {
                continue;
            }
            let Some(&color_id) = faction_colors.get(&cand.fid) else {
                continue;
            };
            if cand.target_fid != 0 {
                if protected_fids.contains(&cand.target_fid) || protected_fids.contains(&cand.fid) {
                    continue;
                }
                // 滅亡直前の 1 領土・1 中核は戦術層ではスキップし、正規 tick / 自動塗りの滅亡処理に委ねる
                if remaining_terr.get(&cand.target_fid).copied().unwrap_or(0) <= 1 {
                    continue;
                }
                let cur_cell = board.cells[board.idx(cand.x, cand.y)];
                if cur_cell.faction_id != cand.target_fid {
                    continue;
                }
                if cur_cell.is_core()
                    && remaining_cores.get(&cand.target_fid).copied().unwrap_or(0) <= 1
                {
                    continue;
                }
            }

            let eval = match board.evaluate_action_with_all(
                cand.x,
                cand.y,
                cand.fid,
                ActionMode::Paint,
                color_id,
                &cost_cfg,
                &rules_cfg,
            ) {
                Ok(e) => e,
                Err(_) => continue,
            };

            let cost = i64::from(eval.cost);
            if cost <= 0 {
                continue;
            }

            // 行動可能なメンバー（AP 十分）を選ぶ
            let Some(actors) = actors_by_fid.get_mut(&cand.fid) else {
                continue;
            };
            let Some((actor_uid, actor_ap)) = actors.iter_mut().find(|(_, ap)| *ap >= cost) else {
                continue;
            };
            let uid = *actor_uid;
            let Ok(uid_u32) = u32::try_from(uid) else {
                continue;
            };

            let prev_cell = board.cells[board.idx(cand.x, cand.y)];
            let (next_cell, _) = board.apply_evaluated_action_with_rules(
                cand.x,
                cand.y,
                cand.fid,
                color_id,
                color_id,
                eval,
                false,
                &rules_cfg,
            );
            board.set_painter_in_place(cand.x, cand.y, uid_u32);
            board.mark_chunk_dirty(cand.x, cand.y);
            dirty_chunks.insert(board.chunk_id(cand.x, cand.y));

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

            applied_cells.push((cand.x, cand.y, next_cell, uid_u32));
            report.actions_applied += 1;
            match cand.reason {
                TacticalReason::CoreDefense => report.core_defenses += 1,
                TacticalReason::CoreSnipe => report.core_snipes += 1,
                TacticalReason::EncirclementCut => report.encirclement_cuts += 1,
                TacticalReason::CoastalLanding => report.coastal_landings += 1,
            }
        }
    }

    if report.actions_applied == 0 {
        return Ok((report, Vec::new()));
    }

    // AP 消費を DB へ反映
    for (uid, spent) in ap_spent_by_uid {
        sqlx::query("UPDATE users SET ap = MAX(0, ap - ?) WHERE id = ?")
            .bind(spent)
            .bind(uid)
            .execute(&mut **tx)
            .await?;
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

    // 変更チャンクと塗りプレイヤーチャンクを同一 TX で保存
    let (chunk_payloads, painter_payloads) = {
        let board = state.board.read();
        let mut chunks = Vec::with_capacity(dirty_chunks.len());
        let mut painters = Vec::with_capacity(dirty_chunks.len());
        for &cid in &dirty_chunks {
            chunks.push((cid, board.extract_chunk_bytes(cid)));
            painters.push((cid, board.extract_painter_chunk_bytes(cid)));
        }
        (chunks, painters)
    };
    crate::db::save_chunks_in_tx(tx, season_id, &chunk_payloads).await?;
    crate::db::save_painter_chunks_in_tx(tx, season_id, &painter_payloads).await?;

    let diffs: Vec<(u16, u16, Cell)> = applied_cells
        .iter()
        .map(|&(x, y, cell, _)| (x as u16, y as u16, cell))
        .collect();

    Ok((report, diffs))
}
