use super::super::*;
use super::tx::EncircledVictimInfo;

pub(super) fn extinct_message(fname: &str, reason: &str) -> String {
    let loss = if reason == "no_territory" { "全領土を失い" } else { "中核マスを全て失い" };
    format!("自勢力「{}」が{}滅亡（解散）しました", fname, loss)
}

pub(super) fn truce_message(name_a: &str, name_b: &str, resumed: bool, remaining: i64) -> (&'static str, &'static str, String) {
    if remaining > 0 {
        (
            "ceasefire",
            "停戦期間更新",
            format!("「{}」と「{}」の停戦期間が終了し、不可侵期間が再設定されました（残り{}Tick）", name_a, name_b, remaining),
        )
    } else if resumed {
        (
            "war",
            "同盟防衛",
            format!("「{}」と「{}」の停戦期間が終了し、同盟防衛のため交戦を開始しました", name_a, name_b),
        )
    } else {
        (
            "ceasefire",
            "停戦期間終了",
            format!("「{}」と「{}」の停戦期間が終了しました", name_a, name_b),
        )
    }
}

impl AppState {
    /// 新たに滅亡（解散）した勢力のクールダウン削除・`faction_extinct` ブロードキャスト・Push 投入を行う
    /// （`cell_diff` / `hourly_tick` より先行して呼び出すこと）
    pub(super) fn broadcast_extinct_factions(
        &self,
        tick_num: u32,
        newly_extinct_logs: Vec<(i64, String, u16, &'static str)>,
        faction_names: &HashMap<u16, String>,
        extinct_member_uids: &HashMap<i64, Vec<i64>>,
    ) {
        for (fid, fname, attacker_fid, reason) in newly_extinct_logs {
            self.clear_faction_cooldowns(fid);
            let mut extinct_event = serde_json::json!({
                "type": "faction_extinct",
                "tick_number": tick_num,
                "faction_id": fid,
                "faction_name": fname,
                "reason": reason,
            });
            if attacker_fid > 0 {
                let attacker_name = faction_names
                    .get(&attacker_fid)
                    .cloned()
                    .unwrap_or_else(|| format!("勢力#{}", attacker_fid));
                if let Some(obj) = extinct_event.as_object_mut() {
                    obj.insert(
                        "destroyed_by_faction_id".to_string(),
                        serde_json::json!(attacker_fid),
                    );
                    obj.insert(
                        "destroyed_by_faction_name".to_string(),
                        serde_json::json!(attacker_name),
                    );
                }
            }
            self.broadcast_event_frame(encode_event_json(&extinct_event.to_string()));
            if let Some(uids) = extinct_member_uids.get(&fid) {
                let body = extinct_message(&fname, reason);
                self.enqueue_push_to_users(
                    uids,
                    "自勢力滅亡",
                    body.clone(),
                    "faction",
                    format!("extinct-{}", fid),
                );
            }
        }
    }

    /// ティック完了・停戦満了・保護期間満了の WS/Push 配信を行う
    #[allow(clippy::too_many_arguments)]
    pub(super) fn broadcast_tick_and_diplomacy_events(
        &self,
        season_id: i64,
        map_generation: u64,
        clock_ticks: i64,
        tick_num: u32,
        is_manual: bool,
        promoted_cores: usize,
        expired_old_cores: usize,
        encircled_captures: usize,
        supply_cut_abandons: usize,
        settled: bool,
        settlement_deltas: &std::collections::HashMap<u16, i64>,
        point_settlement_interval_ticks: u16,
        point_settlement_elapsed_ticks: u16,
        newly_extinct_factions: &[i64],
        expired_truce_infos: Vec<super::tx::ExpiredTruce>,
        expired_protection_infos: Vec<(i64, String, Vec<i64>)>,
        has_ceasefire_notices: bool,
        should_refill_ap: bool,
        tick_interval_minutes: u32,
        endgame_boost: bool,
        ap_version: u64,
        charge_only: bool,
    ) {
        let expired_truce_count = expired_truce_infos.len();
        let expired_protection_count = expired_protection_infos.len();
        let next_settlement_in =
            point_settlement_interval_ticks.saturating_sub(point_settlement_elapsed_ticks);
        let event = serde_json::json!({
            "type": "hourly_tick",
            "auto_ap_charge_only": charge_only,
            "tick_number": tick_num,
            "season_id": season_id,
            "map_generation": map_generation,
            "clock_ticks": clock_ticks,
            "is_manual": is_manual,
            "promoted_cores": promoted_cores,
            "expired_old_cores": expired_old_cores,
            "encircled_captures": encircled_captures,
            "supply_cut_abandons": supply_cut_abandons,
            "settled": settled,
            "settlement_deltas": settlement_deltas,
            "point_settlement_interval_ticks": point_settlement_interval_ticks,
            "point_settlement_elapsed_ticks": point_settlement_elapsed_ticks,
            "next_point_settlement_in_ticks": next_settlement_in,
            "newly_extinct_factions": newly_extinct_factions,
            "expired_truces": expired_truce_count,
            "expired_protections": expired_protection_count,
            "ap_refilled": should_refill_ap,
            "tick_interval_minutes": tick_interval_minutes,
            "endgame_boost": endgame_boost,
            "ap_version": ap_version,
        });
        self.broadcast_event_frame(encode_event_json(&event.to_string()));

        // 自動参戦と別の停戦処理が重なっても、全体への再取得通知はこのTickで1回だけ送る。
        if has_ceasefire_notices || expired_truce_infos.iter().any(|entry| entry.5) {
            self.broadcast_event_frame(encode_event_json(r#"{"type":"campaign_changed"}"#));
        }
        for (fa, fb, name_a, name_b, member_uids, resumed, remaining) in expired_truce_infos {
            if member_uids.is_empty() {
                continue;
            }
            let truce_event = serde_json::json!({
                "type": "truce_expired",
                "season_id": season_id,
                "map_generation": map_generation,
                "clock_ticks": clock_ticks,
                "resumed": resumed,
                "remaining_ticks": remaining,
                "faction_a": fa,
                "faction_b": fb,
                "faction_a_name": name_a,
                "faction_b_name": name_b,
            });
            self.send_event_to_users(&member_uids, encode_event_json(&truce_event.to_string()));
            let (kind, title, body) = truce_message(&name_a, &name_b, resumed, remaining);
            self.enqueue_push_to_users(
                &member_uids,
                title,
                body.clone(),
                kind,
                format!("truce-exp-{}-{}", fa, fb),
            );
        }

        for (fid, fname, member_uids) in expired_protection_infos {
            if member_uids.is_empty() {
                continue;
            }
            let prot_event = serde_json::json!({
                "type": "protection_expired",
                "faction_id": fid,
                "faction_name": fname,
            });
            self.send_event_to_users(&member_uids, encode_event_json(&prot_event.to_string()));
            let body = format!("自勢力「{}」の設立後保護期間が終了しました", fname);
            self.enqueue_push_to_users(
                &member_uids,
                "保護期間終了",
                body.clone(),
                "faction",
                format!("prot-exp-{}", fid),
            );
        }
    }

    /// 包囲陥落の被害勢力メンバーへリアルタイム WS 通知と Web Push を配信する
    pub(super) fn dispatch_encirclement_captured_events(
        &self,
        tick_num: u32,
        encircled_victim_infos: &[EncircledVictimInfo],
    ) {
        for (victim_fid, capturer_fid, capturer_name, count, coords, uids) in encircled_victim_infos
        {
            let highlight_slice: Vec<[u16; 2]> = coords
                .iter()
                .copied()
                .take(MAX_LOG_HIGHLIGHT_CELLS)
                .collect();
            let enc_event = serde_json::json!({
                "type": "encirclement_captured",
                "victim_faction_id": *victim_fid,
                "capturing_faction_id": *capturer_fid,
                "capturing_faction_name": capturer_name,
                "captured_count": *count,
                "cells": highlight_slice,
            });
            self.send_event_to_users(uids, encode_event_json(&enc_event.to_string()));
            let body = format!(
                "勢力「{}」の包囲により孤立領土 {} マスが陥落しました",
                capturer_name, count
            );
            self.enqueue_push_to_users(
                uids,
                "包囲による領土陥落",
                body,
                "war",
                format!("encirclement-{}-{}-{}", tick_num, victim_fid, capturer_fid),
            );
        }
    }

    /// 包囲陥落の盤面エフェクト用イベントを全接続クライアントへブロードキャストする
    pub(super) fn broadcast_encirclement_collapsed_events(
        &self,
        tick_num: u32,
        details: &[crate::tick::EncirclementCaptureBatch],
        faction_colors: &HashMap<u16, u8>,
    ) {
        const MAX_TOTAL_FX_CELLS: usize = 1000;
        if details.is_empty() {
            return;
        }
        let mut remaining_budget = MAX_TOTAL_FX_CELLS;
        let mut batches = Vec::with_capacity(details.len());
        for batch in details {
            if batch.coords.is_empty() {
                continue;
            }
            // 全体上限に達した後も、各バッチの先頭1マスだけは残して中心演出を描画できるようにする
            let take_len = if remaining_budget > 0 {
                batch.coords.len().min(MAX_LOG_HIGHLIGHT_CELLS).min(remaining_budget)
            } else {
                1
            };
            remaining_budget = remaining_budget.saturating_sub(take_len);
            let cells: Vec<[u16; 2]> = batch.coords.iter().copied().take(take_len).collect();
            let mut item = serde_json::json!({
                "victim_faction_id": batch.victim_faction_id,
                "capturing_faction_id": batch.capturing_faction_id,
                "captured_count": batch.coords.len(),
                "cells": cells,
            });
            if let Some(&color_id) = faction_colors.get(&batch.capturing_faction_id) {
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("capturing_color_id".to_string(), serde_json::json!(color_id));
                }
            }
            batches.push(item);
        }
        if batches.is_empty() {
            return;
        }
        let event = serde_json::json!({
            "type": "encirclement_collapsed",
            "tick_number": tick_num,
            "batches": batches,
        });
        self.broadcast_event_frame(encode_event_json(&event.to_string()));
    }

    /// 自動塗りで1回以上塗抹（拡張・重ね塗り・自動色合わせ）したプレイヤー本人へ実行結果を通知する（同一Tickで滅亡した勢力メンバーは除外）
    pub(super) fn dispatch_auto_paint_executed_events(
        &self,
        user_updates: Vec<AutoPaintUserUpdate>,
        extinct_fid_set: &HashSet<i64>,
    ) {
        for u in user_updates {
            if extinct_fid_set.contains(&u.faction_id) {
                continue;
            }
            if u.painted > 0 || u.recolored > 0 {
                let auto_event = serde_json::json!({
                    "type": "auto_paint_executed",
                    "spent_ap": u.used_ap,
                    "painted_cells": u.painted,
                    "reinforced_cells": u.reinforced,
                    "recolored_cells": u.recolored,
                });
                self.send_event_to_user(u.uid, encode_event_json(&auto_event.to_string()));
            }
        }
    }
}
