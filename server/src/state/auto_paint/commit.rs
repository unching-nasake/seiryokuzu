use super::*;

/// 自動塗り結果の敵領土奪取数を diplomacy_wars へ反映する（滅亡処理前に最終戦績も反映）
pub(in crate::state) async fn apply_auto_paint_war_captures_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    user_updates: &[AutoPaintUserUpdate],
) -> Result<(), String> {
    let mut pair_totals: BTreeMap<(u16, u16), i64> = BTreeMap::new();
    for u in user_updates {
        let Ok(capturer) = u16::try_from(u.faction_id) else {
            continue;
        };
        if capturer == 0 {
            continue;
        }
        for (&target_fid, &cnt) in &u.enemy_captures {
            if cnt == 0 {
                continue;
            }
            let Ok(victim) = u16::try_from(target_fid) else {
                continue;
            };
            if victim == 0 || victim == capturer {
                continue;
            }
            *pair_totals.entry((capturer, victim)).or_insert(0) += cnt as i64;
        }
    }
    for ((capturer, victim), count) in pair_totals {
        increment_war_captures_in_tx(tx, season_id, capturer, victim, count)
            .await
            .map_err(|e| format!("自動塗り戦争奪取数更新失敗: {}", e))?;
    }
    Ok(())
}

/// 自動塗り結果からプレイヤー行動ログをトランザクション内へ記録する（敵領土奪取時は target_faction_id を設定）
pub(in crate::state) async fn record_auto_paint_logs_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    user_updates: &[AutoPaintUserUpdate],
    faction_names: &HashMap<u16, String>,
) -> Result<(), String> {
    let resolve_name = |fid: i64| -> String {
        u16::try_from(fid)
            .ok()
            .and_then(|id| faction_names.get(&id).cloned())
            .unwrap_or_else(|| format!("勢力#{}", fid))
    };

    struct AutoPaintLogEntry<'a> {
        uid: i64,
        username: &'a str,
        faction_id: i64,
        target_faction_id: i64,
        summary: String,
        visibility: i64,
        highlight_cells: Option<String>,
    }

    let mut log_entries: Vec<AutoPaintLogEntry<'_>> = Vec::new();
    for u in user_updates {
        if u.painted == 0 && u.recolored == 0 {
            continue;
        }
        if u.painted > 0 {
            let painted_hl = serialize_highlight_cells(&u.painted_cells);
            if u.enemy_captures.is_empty() {
                let summary = if u.reinforced == 0 {
                    format!("自動塗りで {} マス塗った (-{} AP)", u.painted, u.used_ap)
                } else if u.reinforced == u.painted {
                    format!("自動塗りで {} 回重ね塗り (-{} AP)", u.reinforced, u.used_ap)
                } else {
                    format!(
                        "自動塗りで {} マス塗った（うち重ね塗り {} 回 / -{} AP）",
                        u.painted, u.reinforced, u.used_ap
                    )
                };
                log_entries.push(AutoPaintLogEntry {
                    uid: u.uid,
                    username: &u.username,
                    faction_id: u.faction_id,
                    target_faction_id: 0,
                    summary,
                    visibility: LOG_VISIBILITY_PUBLIC,
                    highlight_cells: painted_hl,
                });
            } else if u.enemy_captures.len() == 1 {
                let (&target_fid, &cap_cnt) = u.enemy_captures.iter().next().unwrap();
                let target_name = resolve_name(target_fid);
                let summary = if cap_cnt == u.painted {
                    format!(
                        "自動塗りで「{}」領土を {} マス奪取 (-{} AP)",
                        target_name, cap_cnt, u.used_ap
                    )
                } else if u.reinforced > 0 {
                    format!(
                        "自動塗りで {} マス塗った（うち「{}」領土 {} マス奪取・重ね塗り {} 回 / -{} AP）",
                        u.painted, target_name, cap_cnt, u.reinforced, u.used_ap
                    )
                } else {
                    format!(
                        "自動塗りで {} マス塗った（うち「{}」領土 {} マス奪取 / -{} AP）",
                        u.painted, target_name, cap_cnt, u.used_ap
                    )
                };
                log_entries.push(AutoPaintLogEntry {
                    uid: u.uid,
                    username: &u.username,
                    faction_id: u.faction_id,
                    target_faction_id: target_fid,
                    summary,
                    visibility: LOG_VISIBILITY_PUBLIC,
                    highlight_cells: painted_hl,
                });
            } else {
                let summary = if u.reinforced > 0 {
                    format!(
                        "自動塗りで {} マス塗った（うち重ね塗り {} 回 / -{} AP）",
                        u.painted, u.reinforced, u.used_ap
                    )
                } else {
                    format!("自動塗りで {} マス塗った (-{} AP)", u.painted, u.used_ap)
                };
                log_entries.push(AutoPaintLogEntry {
                    uid: u.uid,
                    username: &u.username,
                    faction_id: u.faction_id,
                    target_faction_id: 0,
                    summary,
                    visibility: LOG_VISIBILITY_PUBLIC,
                    highlight_cells: painted_hl,
                });
                for (&target_fid, &cap_cnt) in &u.enemy_captures {
                    let target_name = resolve_name(target_fid);
                    let cap_hl = u
                        .enemy_captured_cells
                        .get(&target_fid)
                        .and_then(|cells| serialize_highlight_cells(cells));
                    log_entries.push(AutoPaintLogEntry {
                        uid: u.uid,
                        username: &u.username,
                        faction_id: u.faction_id,
                        target_faction_id: target_fid,
                        summary: format!("自動塗りで「{}」領土を {} マス奪取", target_name, cap_cnt),
                        visibility: LOG_VISIBILITY_PUBLIC,
                        highlight_cells: cap_hl,
                    });
                }
            }
        }
        if u.recolored > 0 {
            let recolored_hl = serialize_highlight_cells(&u.recolored_cells);
            log_entries.push(AutoPaintLogEntry {
                uid: u.uid,
                username: &u.username,
                faction_id: u.faction_id,
                target_faction_id: 0,
                summary: format!("自動塗りで {} マスの色を変更した", u.recolored),
                visibility: LOG_VISIBILITY_FACTION,
                highlight_cells: recolored_hl,
            });
        }
    }

    let now = crate::db::now_rfc3339();
    for chunk in log_entries.chunks(100) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "INSERT INTO player_logs (season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, highlight_cells, created_at) ",
        );
        qb.push_values(chunk, |mut b, entry| {
            let category = if entry.target_faction_id != 0 {
                "war"
            } else {
                "territory"
            };
            b.push_bind(season_id)
                .push_bind(entry.uid)
                .push_bind(0i64)
                .push_bind(entry.username)
                .push_bind(entry.faction_id)
                .push_bind(entry.target_faction_id)
                .push_bind(category)
                .push_bind(&entry.summary)
                .push_bind(entry.visibility)
                .push_bind(entry.highlight_cells.as_deref())
                .push_bind(&now);
        });
        qb.build()
            .execute(&mut **tx)
            .await
            .map_err(|e| format!("自動塗り行動ログ記録失敗: {}", e))?;
    }
    Ok(())
}
