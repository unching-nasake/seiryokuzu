use super::super::*;
use super::tx::EncircledVictimInfo;

impl AppState {
    /// 新たに滅亡（解散）した勢力のクールダウン削除・`faction_extinct` ブロードキャスト・Push 投入・永続化通知生成を行う
    /// （`cell_diff` / `hourly_tick` より先行して呼び出すこと）
    pub(super) fn broadcast_extinct_factions(
        &self,
        newly_extinct_logs: Vec<(i64, String, u16, &'static str)>,
        faction_names: &HashMap<u16, String>,
        extinct_member_uids: &HashMap<i64, Vec<i64>>,
    ) -> Vec<crate::db::NewUserNotification> {
        let mut pending_extinct_notifications: Vec<crate::db::NewUserNotification> = Vec::new();
        for (fid, fname, attacker_fid, reason) in newly_extinct_logs {
            self.clear_faction_cooldowns(fid);
            let mut extinct_event = serde_json::json!({
                "type": "faction_extinct",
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
                let reason_text = if reason == "no_territory" {
                    "全領土を失い"
                } else {
                    "中核マスを全て失い"
                };
                let body = format!("自勢力「{}」が{}滅亡（解散）しました", fname, reason_text);
                self.enqueue_push_to_users(
                    uids,
                    "自勢力滅亡",
                    body.clone(),
                    "faction",
                    format!("extinct-{}", fid),
                );
                pending_extinct_notifications.extend(Self::build_bulk_user_notifications(
                    uids,
                    "faction",
                    "自勢力滅亡",
                    &body,
                    None,
                    None,
                    None,
                ));
            }
        }
        pending_extinct_notifications
    }

    /// ティック完了・停戦満了・保護期間満了の WS/Push 配信と永続化用通知を組み立てる
    #[allow(clippy::too_many_arguments)]
    pub(super) fn broadcast_tick_and_diplomacy_events(
        &self,
        tick_num: u32,
        is_manual: bool,
        promoted_cores: usize,
        expired_old_cores: usize,
        encircled_captures: usize,
        newly_extinct_factions: &[i64],
        expired_truce_infos: Vec<(i64, i64, String, String, Vec<i64>, bool)>,
        expired_protection_infos: Vec<(i64, String, Vec<i64>)>,
        should_refill_ap: bool,
        tick_interval_minutes: u32,
        endgame_boost: bool,
        ap_version: u64,
    ) -> (
        Vec<crate::db::NewUserNotification>,
        Vec<crate::db::NewUserNotification>,
    ) {
        let expired_truce_count = expired_truce_infos.len();
        let expired_protection_count = expired_protection_infos.len();
        let event = serde_json::json!({
            "type": "hourly_tick",
            "tick_number": tick_num,
            "is_manual": is_manual,
            "promoted_cores": promoted_cores,
            "expired_old_cores": expired_old_cores,
            "encircled_captures": encircled_captures,
            "newly_extinct_factions": newly_extinct_factions,
            "expired_truces": expired_truce_count,
            "expired_protections": expired_protection_count,
            "ap_refilled": should_refill_ap,
            "tick_interval_minutes": tick_interval_minutes,
            "endgame_boost": endgame_boost,
            "ap_version": ap_version,
        });
        self.broadcast_event_frame(encode_event_json(&event.to_string()));

        let mut pending_truce_expired_notifications: Vec<crate::db::NewUserNotification> =
            Vec::new();
        if expired_truce_infos.iter().any(|entry| entry.5) {
            self.broadcast_event_frame(encode_event_json(r#"{"type":"campaign_changed"}"#));
        }
        for (fa, fb, name_a, name_b, member_uids, resumed) in expired_truce_infos {
            if member_uids.is_empty() {
                continue;
            }
            let truce_event = serde_json::json!({
                "type": "truce_expired",
                "resumed": resumed,
                "faction_a": fa,
                "faction_b": fb,
                "faction_a_name": name_a,
                "faction_b_name": name_b,
            });
            self.send_event_to_users(&member_uids, encode_event_json(&truce_event.to_string()));
            let (kind, title, body) = if resumed {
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
            };
            self.enqueue_push_to_users(
                &member_uids,
                title,
                body.clone(),
                kind,
                format!("truce-exp-{}-{}", fa, fb),
            );
            pending_truce_expired_notifications.extend(Self::build_bulk_user_notifications(
                &member_uids,
                kind,
                title,
                &body,
                None,
                None,
                None,
            ));
        }

        let mut pending_protection_expired_notifications: Vec<crate::db::NewUserNotification> =
            Vec::new();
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
            pending_protection_expired_notifications.extend(Self::build_bulk_user_notifications(
                &member_uids,
                "faction",
                "保護期間終了",
                &body,
                None,
                None,
                None,
            ));
        }

        (
            pending_truce_expired_notifications,
            pending_protection_expired_notifications,
        )
    }

    /// 包囲陥落の被害勢力メンバーへリアルタイム WS 通知と Web Push を配信する（DB永続化は解放後と文言一致）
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

    /// 中核侵攻通知の配信・ユーザー通知永続化・未確定タイムラプスフレーム確定を独立して行う
    pub(in crate::state) async fn finalize_tick_notifications_and_timelapse(
        &self,
        season_id: i64,
        expected_map_gen: u64,
        faction_names: &HashMap<u16, String>,
        mut all_tick_notifications: Vec<crate::db::NewUserNotification>,
        pending_core_alert_targets: Vec<(u16, u16, Vec<[u16; 2]>, usize, Vec<i64>)>,
    ) {
        if !pending_core_alert_targets.is_empty() {
            let mut core_db_reservations = Vec::new();
            for (defender_fid, attacker_fid, cells, total_count, uids) in pending_core_alert_targets {
                if uids.is_empty() {
                    continue;
                }
                let attacker_name = faction_names
                    .get(&attacker_fid)
                    .cloned()
                    .unwrap_or_else(|| format!("勢力#{}", attacker_fid));
                let (notifs, reservation) = {
                    let _lc = self.season_lifecycle_lock.read().await;
                    if self.current_season_id() == season_id
                        && self.map_generation.load(Ordering::Acquire) == expected_map_gen
                    {
                        self.dispatch_core_attacked_alert(
                            &uids,
                            defender_fid,
                            attacker_fid,
                            &attacker_name,
                            &cells,
                            total_count,
                        )
                    } else {
                        (Vec::new(), None)
                    }
                };
                all_tick_notifications.extend(notifs);
                if let Some(res) = reservation {
                    core_db_reservations.push(res);
                }
            }
            if !all_tick_notifications.is_empty() {
                if let Err(e) = self
                    .persist_user_notifications_for_season_with_gen_result(
                        season_id,
                        Some(expected_map_gen),
                        &all_tick_notifications,
                    )
                    .await
                {
                    tracing::warn!("ユーザー通知の永続化に失敗しました: {}", e);
                    for res in core_db_reservations {
                        self.rollback_core_attack_db_notify_cooldown(res);
                    }
                }
                all_tick_notifications.clear();
            }
        }
        if !all_tick_notifications.is_empty() {
            let _ = self
                .persist_user_notifications_for_season_with_gen(
                    season_id,
                    Some(expected_map_gen),
                    &all_tick_notifications,
                )
                .await;
        }

        // 通知永続化の成否にかかわらず、Tick確定と同TXに記録した未確定タイムラプスを撮影順で確定する
        if let Err(e) = self.drain_pending_timelapse_captures().await {
            tracing::error!("ティック後の未確定タイムラプス確定に失敗しました: {}", e);
        }
    }
}
