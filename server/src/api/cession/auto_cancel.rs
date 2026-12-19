use super::super::*;
use super::{bbox_contains_any_cell, is_request_direction, parse_stored_bbox, parse_stored_spans};

/// 対象領土がすべて失われたことにより自動解消された割譲提案・要求の情報
#[derive(Debug, Clone)]
pub struct AutoCancelledCession {
    pub proposal_id: i64,
    pub from_faction_id: i64,
    pub to_faction_id: i64,
    pub from_faction_name: String,
    pub to_faction_name: String,
    pub direction: String,
    pub mode: String,
    pub party_uids: Vec<i64>,
    pub officer_uids: Vec<i64>,
}

impl AutoCancelledCession {
    pub(crate) fn notification_text(&self) -> (&'static str, String) {
        let is_request = is_request_direction(&self.direction);
        let is_annex = self.mode == "all";
        let kind_label = if is_annex {
            "全領土割譲（併合）"
        } else {
            "領土割譲"
        };
        if is_request {
            (
                if is_annex {
                    "併合要求自動解消"
                } else {
                    "割譲要求自動解消"
                },
                format!(
                    "「{}」から「{}」への{}要求は対象領土がすべて失われたため自動解消されました",
                    self.to_faction_name, self.from_faction_name, kind_label
                ),
            )
        } else {
            (
                if is_annex {
                    "併合提案自動解消"
                } else {
                    "割譲提案自動解消"
                },
                format!(
                    "「{}」から「{}」への{}提案は対象領土がすべて失われたため自動解消されました",
                    self.from_faction_name, self.to_faction_name, kind_label
                ),
            )
        }
    }
}

/// シーズン内（または特定の割譲元勢力）に進行中の割譲提案・要求が1件でも存在するか軽量確認する
pub async fn has_pending_cessions<'e>(
    executor: impl sqlx::SqliteExecutor<'e>,
    season_id: i64,
    from_faction_id: Option<i64>,
) -> Result<bool, sqlx::Error> {
    let exists: Option<i64> = match from_faction_id {
        Some(fid) => {
            sqlx::query_scalar(
                "SELECT 1 FROM cession_proposals WHERE season_id = ? AND from_faction_id = ? LIMIT 1",
            )
            .bind(season_id)
            .bind(fid)
            .fetch_optional(executor)
            .await?
        }
        None => {
            sqlx::query_scalar("SELECT 1 FROM cession_proposals WHERE season_id = ? LIMIT 1")
                .bind(season_id)
                .fetch_optional(executor)
                .await?
        }
    };
    Ok(exists.is_some())
}

/// セル所有勢力の変更 `(x, y, old_fid, new_fid)` に伴い、対象マスがすべて割譲元勢力以外になった割譲提案・要求を
/// 同一トランザクション内で削除し、紐づく要対応通知（`cession_offer`）を既読化して返す。
pub async fn invalidate_empty_cessions_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    changed_ownership: &[(u16, u16, u16, u16)],
    is_proposal_empty: impl Fn(u16, &str, &[[u16; 3]]) -> bool,
) -> Result<Vec<AutoCancelledCession>, sqlx::Error> {
    invalidate_cessions_with_cache(tx, season_id, changed_ownership, None, is_proposal_empty).await
}

/// 手動奪取時のみ、他の割譲操作を含まないトランザクションから空の検索結果を再利用する。
pub async fn invalidate_cessions_with_cache(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    changed_ownership: &[(u16, u16, u16, u16)],
    empty: Option<&dashmap::DashMap<u16, i64>>,
    is_proposal_empty: impl Fn(u16, &str, &[[u16; 3]]) -> bool,
) -> Result<Vec<AutoCancelledCession>, sqlx::Error> {
    let mut changed_by_old_fid: std::collections::HashMap<u16, Vec<(u16, u16)>> =
        std::collections::HashMap::new();
    for &(x, y, old_fid, new_fid) in changed_ownership {
        if old_fid != 0 && old_fid != new_fid {
            changed_by_old_fid.entry(old_fid).or_default().push((x, y));
        }
    }
    invalidate_grouped(tx, season_id, changed_by_old_fid, empty, is_proposal_empty).await
}

/// 割譲と分離独立の座標はどちらも盤面インデックス順。既存の配列をそのまま参照する。
pub(crate) async fn invalidate_transferred_cessions(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    state: &AppState,
    from: u16,
    coords: &[(u16, u16)],
    all_lost: bool,
) -> Result<Vec<AutoCancelledCession>, sqlx::Error> {
    invalidate_grouped(tx, season_id, std::collections::HashMap::from([(from, coords)]), None,
        |fid, mode, spans| {
            if mode == "all" { return all_lost; }
            !state.board.read().has_remaining_after_transfer(fid, spans, coords)
        }).await
}

async fn invalidate_grouped(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    changed_by_old_fid: std::collections::HashMap<u16, impl AsRef<[(u16, u16)]>>,
    empty: Option<&dashmap::DashMap<u16, i64>>,
    is_proposal_empty: impl Fn(u16, &str, &[[u16; 3]]) -> bool,
) -> Result<Vec<AutoCancelledCession>, sqlx::Error> {
    if changed_by_old_fid.is_empty() {
        return Ok(Vec::new());
    }

    let mut old_fids: Vec<i64> = changed_by_old_fid.keys().map(|&f| i64::from(f)).collect();
    old_fids.sort_unstable();

    let mut candidate_rows = Vec::new();
    for chunk in old_fids.chunks(500) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT id, from_faction_id, to_faction_id, direction, mode, bbox_json \
             FROM cession_proposals WHERE season_id = ",
        );
        qb.push_bind(season_id);
        qb.push(" AND from_faction_id IN (");
        let mut sep = qb.separated(", ");
        for &fid in chunk {
            sep.push_bind(fid);
        }
        sep.push_unseparated(")");
        let rows = qb.build().fetch_all(&mut **tx).await?;
        candidate_rows.extend(rows);
    }
    if candidate_rows.is_empty() {
        if let Some(empty) = empty {
            for &fid in changed_by_old_fid.keys() {
                empty.insert(fid, season_id);
            }
        }
        return Ok(Vec::new());
    }

    let mut to_cancel: Vec<(i64, i64, i64, String, String)> = Vec::new();
    let mut partial_candidates: Vec<(i64, i64, i64, String, String, u16)> = Vec::new();
    for r in candidate_rows {
        let id: i64 = r.get("id");
        let from_fid: i64 = r.get("from_faction_id");
        let to_fid: i64 = r.get("to_faction_id");
        let direction: String = r.get("direction");
        let mode: String = r.get("mode");
        let bbox_raw: String = r.get("bbox_json");
        let Ok(from_u16) = u16::try_from(from_fid) else {
            continue;
        };
        if mode == "all" {
            if is_proposal_empty(from_u16, "all", &[]) {
                to_cancel.push((id, from_fid, to_fid, direction, mode));
            }
        } else {
            let bbox_hit = match parse_stored_bbox(&bbox_raw) {
                Some(bbox) => changed_by_old_fid
                    .get(&from_u16)
                    .is_some_and(|cells| bbox_contains_any_cell(bbox, cells.as_ref())),
                // bbox が null または不正な場合は保守的に target_spans を検査する
                None => true,
            };
            if bbox_hit {
                partial_candidates.push((id, from_fid, to_fid, direction, mode, from_u16));
            }
        }
    }

    if !partial_candidates.is_empty() {
        let partial_ids: Vec<i64> = partial_candidates.iter().map(|&(id, _, _, _, _, _)| id).collect();
        let mut spans_by_id: std::collections::HashMap<i64, String> =
            std::collections::HashMap::with_capacity(partial_ids.len());
        for chunk in partial_ids.chunks(500) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "SELECT id, target_spans FROM cession_proposals WHERE id IN (",
            );
            let mut sep = qb.separated(", ");
            for &id in chunk {
                sep.push_bind(id);
            }
            sep.push_unseparated(")");
            let rows = qb.build().fetch_all(&mut **tx).await?;
            for r in rows {
                spans_by_id.insert(r.get::<i64, _>("id"), r.get::<String, _>("target_spans"));
            }
        }
        for (id, from_fid, to_fid, direction, mode, from_u16) in partial_candidates {
            let Some(target_spans_raw) = spans_by_id.get(&id) else {
                continue;
            };
            let parsed_spans = parse_stored_spans(target_spans_raw);
            let touches_target = changed_by_old_fid.get(&from_u16).is_some_and(|cells| {
                cells.as_ref()
                    .iter()
                    .any(|&(x, y)| crate::board::spans_contain_cell(&parsed_spans, x, y))
            });
            if touches_target && is_proposal_empty(from_u16, &mode, &parsed_spans) {
                to_cancel.push((id, from_fid, to_fid, direction, mode));
            }
        }
    }
    if to_cancel.is_empty() {
        return Ok(Vec::new());
    }

    let cancel_ids: Vec<i64> = to_cancel.iter().map(|&(id, _, _, _, _)| id).collect();
    for chunk in cancel_ids.chunks(500) {
        let mut qb =
            sqlx::QueryBuilder::<sqlx::Sqlite>::new("DELETE FROM cession_proposals WHERE id IN (");
        let mut sep = qb.separated(", ");
        for &id in chunk {
            sep.push_bind(id);
        }
        sep.push_unseparated(")");
        qb.build().execute(&mut **tx).await?;
    }
    for chunk in cancel_ids.chunks(500) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "UPDATE user_notifications SET is_read = 1 WHERE season_id = ",
        );
        qb.push_bind(season_id);
        qb.push(" AND is_read = 0 AND action_kind = 'cession_offer' AND action_target_id IN (");
        let mut sep = qb.separated(", ");
        for &id in chunk {
            sep.push_bind(id);
        }
        sep.push_unseparated(")");
        qb.build().execute(&mut **tx).await?;
    }

    let mut involved_fids: Vec<i64> = Vec::with_capacity(to_cancel.len() * 2);
    for &(_, from_fid, to_fid, _, _) in &to_cancel {
        involved_fids.push(from_fid);
        involved_fids.push(to_fid);
    }
    involved_fids.sort_unstable();
    involved_fids.dedup();

    let mut faction_names: std::collections::HashMap<i64, String> =
        std::collections::HashMap::with_capacity(involved_fids.len());
    for chunk in involved_fids.chunks(500) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT id, name FROM factions WHERE season_id = ",
        );
        qb.push_bind(season_id);
        qb.push(" AND id IN (");
        let mut sep = qb.separated(", ");
        for &fid in chunk {
            sep.push_bind(fid);
        }
        sep.push_unseparated(")");
        let rows = qb.build().fetch_all(&mut **tx).await?;
        for r in rows {
            faction_names.insert(r.get::<i64, _>("id"), r.get::<String, _>("name"));
        }
    }

    let mut faction_members: std::collections::HashMap<i64, Vec<i64>> =
        std::collections::HashMap::with_capacity(involved_fids.len());
    let mut faction_officers: std::collections::HashMap<i64, Vec<i64>> =
        std::collections::HashMap::with_capacity(involved_fids.len());
    for chunk in involved_fids.chunks(500) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(factions::MEMBER_ROLES_SQL);
        qb.push("WHERE f.season_id = ").push_bind(season_id);
        qb.push(" AND fm.faction_id IN (");
        let mut sep = qb.separated(", ");
        for &fid in chunk {
            sep.push_bind(fid);
        }
        sep.push_unseparated(")");
        let rows = qb.build().fetch_all(&mut **tx).await?;
        for r in rows {
            let fid: i64 = r.get("faction_id");
            let uid: i64 = r.get("user_id");
            let is_officer = r.get::<i64, _>("is_officer") != 0;
            faction_members.entry(fid).or_default().push(uid);
            if is_officer {
                faction_officers.entry(fid).or_default().push(uid);
            }
        }
    }

    let mut result = Vec::with_capacity(to_cancel.len());
    for (proposal_id, from_faction_id, to_faction_id, direction, mode) in to_cancel {
        let from_faction_name = faction_names
            .get(&from_faction_id)
            .cloned()
            .unwrap_or_else(|| format!("勢力#{}", from_faction_id));
        let to_faction_name = faction_names
            .get(&to_faction_id)
            .cloned()
            .unwrap_or_else(|| format!("勢力#{}", to_faction_id));
        let mut party_uids: Vec<i64> = Vec::new();
        if let Some(m) = faction_members.get(&from_faction_id) {
            party_uids.extend_from_slice(m);
        }
        if let Some(m) = faction_members.get(&to_faction_id) {
            party_uids.extend_from_slice(m);
        }
        party_uids.sort_unstable();
        party_uids.dedup();

        let mut officer_uids: Vec<i64> = Vec::new();
        if let Some(o) = faction_officers.get(&from_faction_id) {
            officer_uids.extend_from_slice(o);
        }
        if let Some(o) = faction_officers.get(&to_faction_id) {
            officer_uids.extend_from_slice(o);
        }
        officer_uids.sort_unstable();
        officer_uids.dedup();

        result.push(AutoCancelledCession {
            proposal_id,
            from_faction_id,
            to_faction_id,
            from_faction_name,
            to_faction_name,
            direction,
            mode,
            party_uids,
            officer_uids,
        });
    }
    Ok(result)
}

/// 自動解消された割譲提案・要求について、両勢力メンバーへ WS `cession_cancelled` を送信し、
/// 両勢力の権限持ち（勢力主・副主）への Web Push 送出および永続化通知構築を行う。
pub fn dispatch_auto_cancelled_cessions(
    state: &AppState,
    cancelled: &[AutoCancelledCession],
    pending_notifications: &mut Vec<crate::db::NewUserNotification>,
) {
    dispatch_auto_cancelled_cessions_live(state, cancelled);
    for item in cancelled {
        item.append_notifications(pending_notifications);
    }
}

impl AutoCancelledCession {
    pub(crate) fn append_notifications(&self, pending: &mut Vec<crate::db::NewUserNotification>) {
        if !self.officer_uids.is_empty() {
            let (title, msg) = self.notification_text();
            pending.extend(AppState::build_bulk_user_notifications(
                &self.officer_uids, "cession", title, &msg, None, None, None,
            ));
        }
    }
}

pub(crate) fn dispatch_auto_cancelled_cessions_live(state: &AppState, cancelled: &[AutoCancelledCession]) {
    for item in cancelled {
        if !item.party_uids.is_empty() {
            let cancel_ev = serde_json::json!({
                "type": "cession_cancelled",
                "proposal_id": item.proposal_id,
                "from_faction_id": item.from_faction_id,
                "to_faction_id": item.to_faction_id,
                "from_faction_name": item.from_faction_name,
                "to_faction_name": item.to_faction_name,
                "direction": item.direction,
                "mode": item.mode,
                "expired": true,
                "auto_cancelled": true,
                "reason": "all_territory_lost",
            });
            state.send_event_to_users(&item.party_uids, encode_event_json(&cancel_ev.to_string()));
        }
        if !item.officer_uids.is_empty() {
            let (title, msg) = item.notification_text();
            state.enqueue_push_to_users(
                &item.officer_uids,
                title,
                msg.clone(),
                "cession",
                format!("ces-auto-cancel-{}", item.proposal_id),
            );
        }
    }
}
