use super::*;

// ============================================================
// 勢力・権限管理 API
// ============================================================

pub(super) const JOIN_POLICY_OPEN: i64 = 0;
pub(super) const JOIN_POLICY_APPROVAL: i64 = 1;
pub(super) const JOIN_POLICY_CLOSED: i64 = 2;


mod join_requests;
mod members;

pub use join_requests::*;
pub use members::*;

/// 操作者の現シーズン所属勢力およびリーダー/副主権限情報
pub(super) struct UserFactionRole {
    pub(super) username: String,
    pub(super) faction_id: i64,
    pub(super) leader_user_id: Option<i64>,
    pub(super) is_leader: bool,
    pub(super) is_vice_leader: bool,
}

fn parse_user_faction_role_row(row: sqlx::sqlite::SqliteRow, uid: i64) -> UserFactionRole {
    let leader_user_id: Option<i64> = row.try_get("leader_user_id").ok();
    UserFactionRole {
        username: row.get("username"),
        faction_id: row.get("user_faction_id"),
        leader_user_id,
        is_leader: leader_user_id == Some(uid),
        is_vice_leader: row.get::<i64, _>("is_vice_leader") != 0,
    }
}

/// 指定エグゼキュータで操作者の現シーズン所属勢力・リーダー/副主権限を取得する
#[allow(clippy::result_large_err)]
pub(super) async fn fetch_user_faction_role_ex<'e, E: sqlx::SqliteExecutor<'e>>(
    executor: E,
    season_id: i64,
    uid: i64,
) -> Result<UserFactionRole, Response> {
    let row = sqlx::query(
        r#"
        SELECT
            u.username,
            u.faction_id AS user_faction_id,
            f.leader_user_id,
            COALESCE(fm.is_vice_leader, 0) AS is_vice_leader
        FROM users u
        LEFT JOIN factions f ON f.id = u.faction_id AND f.season_id = ?
        LEFT JOIN faction_members fm ON fm.faction_id = f.id AND fm.user_id = u.id
        WHERE u.id = ?
        "#,
    )
    .bind(season_id)
    .bind(uid)
    .fetch_optional(executor)
    .await
    .map_err(|e| api_internal_err("権限確認失敗", e))?
    .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "認証エラー"))?;

    Ok(parse_user_faction_role_row(row, uid))
}

/// 指定エグゼキュータで操作者が対象勢力において持つリーダー/副主権限を取得する
#[allow(clippy::result_large_err)]
pub(super) async fn fetch_user_role_in_faction_ex<'e, E: sqlx::SqliteExecutor<'e>>(
    executor: E,
    faction_id: i64,
    season_id: i64,
    uid: i64,
) -> Result<UserFactionRole, Response> {
    let row = sqlx::query(
        r#"
        SELECT
            u.username,
            u.faction_id AS user_faction_id,
            f.leader_user_id,
            COALESCE(fm.is_vice_leader, 0) AS is_vice_leader
        FROM users u
        LEFT JOIN factions f ON f.id = ? AND f.season_id = ?
        LEFT JOIN faction_members fm ON fm.faction_id = f.id AND fm.user_id = u.id
        WHERE u.id = ?
        "#,
    )
    .bind(faction_id)
    .bind(season_id)
    .bind(uid)
    .fetch_optional(executor)
    .await
    .map_err(|e| api_internal_err("権限確認失敗", e))?
    .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "認証エラー"))?;

    Ok(parse_user_faction_role_row(row, uid))
}

/// 指定エグゼキュータで指定勢力の全メンバーUID一覧を取得する
#[allow(clippy::result_large_err)]
pub(super) async fn collect_faction_member_uids_ex<'e, E: sqlx::SqliteExecutor<'e>>(
    executor: E,
    faction_id: i64,
) -> Result<Vec<i64>, Response> {
    sqlx::query_scalar("SELECT user_id FROM faction_members WHERE faction_id = ?")
        .bind(faction_id)
        .fetch_all(executor)
        .await
        .map_err(|e| api_internal_err("勢力メンバーUID一覧取得失敗", e))
}

/// 指定エグゼキュータで指定勢力のメンバーUID一覧（exclude_user_id を除く）を取得する
#[allow(clippy::result_large_err)]
pub(super) async fn collect_faction_member_uids_except_ex<'e, E: sqlx::SqliteExecutor<'e>>(
    executor: E,
    faction_id: i64,
    exclude_user_id: i64,
) -> Result<Vec<i64>, Response> {
    sqlx::query_scalar("SELECT user_id FROM faction_members WHERE faction_id = ? AND user_id != ?")
        .bind(faction_id)
        .bind(exclude_user_id)
        .fetch_all(executor)
        .await
        .map_err(|e| api_internal_err("勢力メンバーUID一覧取得失敗", e))
}

/// トランザクション内で指定勢力のメンバー管理権限保持者（勢力主・副主）UID一覧を取得する
#[allow(clippy::result_large_err)]
pub(crate) async fn collect_faction_manager_uids_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    faction_id: i64,
    season_id: i64,
) -> Result<Vec<i64>, Response> {
    sqlx::query_scalar(
        r#"
        SELECT fm.user_id
        FROM faction_members fm
        JOIN factions f ON f.id = fm.faction_id
        WHERE fm.faction_id = ? AND f.season_id = ?
          AND (f.leader_user_id = fm.user_id OR fm.is_vice_leader != 0)
        "#,
    )
    .bind(faction_id)
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| api_internal_err("通知先管理者取得失敗", e))
}

pub(super) const MEMBER_ROLES_SQL: &str =
    "SELECT fm.faction_id, fm.user_id,
            (f.leader_user_id = fm.user_id OR fm.is_vice_leader != 0) AS is_officer
     FROM faction_members fm JOIN factions f ON f.id = fm.faction_id ";

pub(super) async fn faction_member_roles(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    faction_id: i64,
) -> Result<Vec<(i64, bool)>, sqlx::Error> {
    let mut query = sqlx::QueryBuilder::<sqlx::Sqlite>::new(MEMBER_ROLES_SQL);
    query.push("WHERE fm.faction_id = ").push_bind(faction_id);
    let rows = query.build().fetch_all(&mut **tx).await?;
    Ok(rows.into_iter().map(|r| (r.get("user_id"), r.get("is_officer"))).collect())
}

/// 指定エグゼキュータで2つの勢力に所属するメンバーUID一覧（重複なし）を取得する
#[allow(clippy::result_large_err)]
pub(super) async fn collect_two_factions_member_uids_ex<'e, E: sqlx::SqliteExecutor<'e>>(
    executor: E,
    fid_a: i64,
    fid_b: i64,
) -> Result<Vec<i64>, Response> {
    sqlx::query_scalar("SELECT DISTINCT user_id FROM faction_members WHERE faction_id IN (?, ?)")
        .bind(fid_a)
        .bind(fid_b)
        .fetch_all(executor)
        .await
        .map_err(|e| api_internal_err("両勢力メンバーUID一覧取得失敗", e))
}

/// 指定エグゼキュータで2つの勢力名ペアを取得する（見つからない場合はフォールバック名）
#[allow(clippy::result_large_err)]
pub(super) async fn collect_faction_names_pair_ex<'e, E: sqlx::SqliteExecutor<'e>>(
    executor: E,
    season_id: i64,
    fid_a: i64,
    fid_b: i64,
) -> Result<(String, String), Response> {
    let rows = sqlx::query("SELECT id, name FROM factions WHERE season_id = ? AND id IN (?, ?)")
        .bind(season_id)
        .bind(fid_a)
        .bind(fid_b)
        .fetch_all(executor)
        .await
        .map_err(|e| api_internal_err("勢力名ペア取得失敗", e))?;
    let name_a = rows
        .iter()
        .find(|r| r.get::<i64, _>("id") == fid_a)
        .map(|r| r.get::<String, _>("name"))
        .unwrap_or_else(|| format!("勢力#{}", fid_a));
    let name_b = rows
        .iter()
        .find(|r| r.get::<i64, _>("id") == fid_b)
        .map(|r| r.get::<String, _>("name"))
        .unwrap_or_else(|| format!("勢力#{}", fid_b));
    Ok((name_a, name_b))
}

/// 残りクールダウン秒数を人間が読みやすい日本語表記へ整形する
pub(super) fn format_cooldown_remaining(remain_secs: i64) -> String {
    if remain_secs < 60 {
        format!("{}秒", remain_secs.max(1))
    } else {
        format!("{}分", (remain_secs + 59) / 60)
    }
}

/// DashMap ベースのクールダウンを検証し、未経過なら残り秒数を返す
pub(super) fn remaining_cooldown_secs<K: Eq + std::hash::Hash>(
    map: &dashmap::DashMap<K, std::time::Instant>,
    key: &K,
    cooldown_secs: u64,
) -> Option<i64> {
    let last_at = map.get(key)?;
    let elapsed = last_at.elapsed();
    let limit = std::time::Duration::from_secs(cooldown_secs);
    if elapsed < limit {
        Some((limit.saturating_sub(elapsed).as_secs() as i64).max(1))
    } else {
        None
    }
}

/// 2勢力IDを昇順正規化したクールダウンキーを返す
pub(super) fn normalized_faction_pair(a: i64, b: i64) -> (i64, i64) {
    if a <= b { (a, b) } else { (b, a) }
}

/// ユーザーの勢力設立・分離独立インターバル残り Tick 数を取得する（Pool / Transaction 共通）
#[allow(clippy::result_large_err)]
pub(super) async fn get_faction_create_cooldown_ticks_ex<'e, E>(
    executor: E,
    season_id: i64,
    user_id: i64,
) -> Result<i64, Response>
where
    E: sqlx::SqliteExecutor<'e>,
{
    let ticks: Option<i64> = sqlx::query_scalar(
        "SELECT remaining_ticks FROM faction_create_cooldowns WHERE season_id = ? AND user_id = ?",
    )
    .bind(season_id)
    .bind(user_id)
    .fetch_optional(executor)
    .await
    .map_err(|e| api_internal_err("勢力設立インターバル確認失敗", e))?;
    Ok(ticks.unwrap_or(0).max(0))
}

/// トランザクション内でユーザーの勢力設立・分離独立インターバル残り Tick 数を登録する
#[allow(clippy::result_large_err)]
pub(super) async fn set_faction_create_cooldown_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    user_id: i64,
    ticks: u16,
) -> Result<(), Response> {
    if ticks == 0 {
        sqlx::query("DELETE FROM faction_create_cooldowns WHERE season_id = ? AND user_id = ?")
            .bind(season_id)
            .bind(user_id)
            .execute(&mut **tx)
            .await
            .map_err(|e| api_internal_err("勢力設立インターバル削除失敗", e))?;
        return Ok(());
    }
    sqlx::query(
        r#"
        INSERT OR REPLACE INTO faction_create_cooldowns (season_id, user_id, remaining_ticks)
        VALUES (?, ?, ?)
        "#,
    )
    .bind(season_id)
    .bind(user_id)
    .bind(ticks as i64)
    .execute(&mut **tx)
    .await
    .map_err(|e| api_internal_err("勢力設立インターバル登録失敗", e))?;
    Ok(())
}

/// トランザクション内で同一勢力への参加申請再送禁止の残り秒数を取得する
#[allow(clippy::result_large_err)]
pub(super) async fn get_join_request_cooldown_remaining_secs_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_id: i64,
    user_id: i64,
    now_unix: i64,
) -> Result<i64, Response> {
    let expires_at_unix: Option<i64> = sqlx::query_scalar(
        "SELECT expires_at_unix FROM faction_join_request_cooldowns WHERE season_id = ? AND faction_id = ? AND user_id = ?",
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(user_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| api_internal_err("参加申請インターバル確認失敗", e))?;
    Ok(expires_at_unix.map(|exp| (exp - now_unix).max(0)).unwrap_or(0))
}

/// トランザクション内で同一勢力への参加申請再送禁止期限（Unix秒）を登録する
#[allow(clippy::result_large_err)]
pub(super) async fn set_join_request_cooldown_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_id: i64,
    user_id: i64,
    expires_at_unix: i64,
) -> Result<(), Response> {
    sqlx::query(
        r#"
        INSERT OR REPLACE INTO faction_join_request_cooldowns (season_id, faction_id, user_id, expires_at_unix)
        VALUES (?, ?, ?, ?)
        "#,
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(user_id)
    .bind(expires_at_unix)
    .execute(&mut **tx)
    .await
    .map_err(|e| api_internal_err("参加申請インターバル登録失敗", e))?;
    Ok(())
}

/// 承認前に別勢力へ参加したことで失効した参加申請の通知先情報
pub(super) struct InvalidatedJoinRequestNotice {
    pub faction_id: i64,
    pub faction_name: String,
    pub leader_vice_uids: Vec<i64>,
}

/// 別勢力への参加・設立時に他勢力宛の未処理参加申請を論理失効させ、通知先情報を返す
#[allow(clippy::result_large_err)]
pub(super) async fn invalidate_pending_join_requests_on_join_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    uid: i64,
    username: &str,
    joined_faction_id: i64,
    joined_faction_name: &str,
    season_id: i64,
) -> Result<Vec<InvalidatedJoinRequestNotice>, Response> {
    let rows = sqlx::query(
        r#"
        SELECT jr.id, jr.faction_id, f.name
        FROM faction_join_requests jr
        JOIN factions f ON f.id = jr.faction_id
        WHERE jr.user_id = ?
          AND f.season_id = ?
          AND jr.invalidated_reason IS NULL
          AND jr.faction_id != ?
        ORDER BY jr.id ASC
        "#,
    )
    .bind(uid)
    .bind(season_id)
    .bind(joined_faction_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| api_internal_err("他勢力参加申請確認失敗", e))?;

    let mut notices = Vec::with_capacity(rows.len());
    for row in rows {
        let req_id: i64 = row.get("id");
        let target_fid: i64 = row.get("faction_id");
        let target_fname: String = row.get("name");
        if let Err(e) = sqlx::query(
            "UPDATE faction_join_requests SET invalidated_reason = 'joined_other', invalidated_faction_name = ? WHERE id = ?",
        )
        .bind(joined_faction_name)
        .bind(req_id)
        .execute(&mut **tx)
        .await
        {
            return Err(api_internal_err("参加申請失効更新失敗", e));
        }

        let leader_vice_uids =
            collect_faction_manager_uids_tx(tx, target_fid, season_id).await?;

        if let Err(e) = insert_player_log(
            &mut **tx,
            PlayerLogInput::new(season_id, uid, username, target_fid, "faction", &format!(
                "別勢力「{}」へ参加したため参加申請が無効になった",
                joined_faction_name
            )).with_visibility(LOG_VISIBILITY_FACTION_MANAGER),
        )
        .await
        {
            return Err(api_internal_err("行動ログ記録失敗", e));
        }

        notices.push(InvalidatedJoinRequestNotice {
            faction_id: target_fid,
            faction_name: target_fname,
            leader_vice_uids,
        });
    }

    if let Err(e) = sqlx::query(
        "DELETE FROM faction_join_requests WHERE user_id = ? AND faction_id = ?",
    )
    .bind(uid)
    .bind(joined_faction_id)
    .execute(&mut **tx)
    .await
    {
        return Err(api_internal_err("自勢力参加申請削除失敗", e));
    }

    crate::db::mark_action_notifications_read_in_tx(tx, season_id, "join_request", uid, None)
        .await.map_err(|e| api_internal_err("参加申請通知の既読化失敗", e))?;
    Ok(notices)
}

/// 失効した参加申請の WebSocket 通知・Push 通知を送信する（action_guard 解放前に呼ぶ）
pub(super) fn dispatch_invalidated_join_requests_ws(
    state: &Arc<AppState>,
    applicant_uid: i64,
    applicant_username: &str,
    joined_faction_name: &str,
    notices: &[InvalidatedJoinRequestNotice],
) {
    for notice in notices {
        if !notice.leader_vice_uids.is_empty() {
            let ev = serde_json::json!({
                "type": "faction_join_request_invalidated",
                "reason": "joined_other",
                "faction_id": notice.faction_id,
                "faction_name": notice.faction_name,
                "user_id": applicant_uid,
                "username": applicant_username,
                "joined_faction_name": joined_faction_name,
            });
            state.send_event_to_users(
                &notice.leader_vice_uids,
                encode_event_json(&ev.to_string()),
            );
            state.enqueue_push_to_users(
                &notice.leader_vice_uids,
                "参加申請無効",
                format!(
                    "{} は別勢力「{}」へ参加したため、勢力「{}」への参加申請は無効になりました",
                    applicant_username, joined_faction_name, notice.faction_name
                ),
                "join_request",
                format!("join-req-inv-{}-{}", notice.faction_id, applicant_uid),
            );
        }
    }
}

/// 失効した参加申請の既読化と主・副主向け永続通知を DB へ保存する（action_guard 解放後に呼ぶ）
pub(super) async fn dispatch_invalidated_join_requests_db(
    state: &Arc<AppState>,
    season_id: i64,
    expected_map_gen: Option<u64>,
    applicant_username: &str,
    joined_faction_name: &str,
    notices: &[InvalidatedJoinRequestNotice],
) {
    let mut pending = Vec::new();
    for notice in notices {
        if !notice.leader_vice_uids.is_empty() {
            let msg = format!(
                "{} は別勢力「{}」へ参加したため、勢力「{}」への参加申請は無効になりました",
                applicant_username, joined_faction_name, notice.faction_name
            );
            pending.extend(AppState::build_bulk_user_notifications(
                &notice.leader_vice_uids,
                "join_request",
                "参加申請無効",
                &msg,
                None,
                None,
                None,
            ));
        }
    }
    if !pending.is_empty() {
        state
            .persist_user_notifications_for_season_with_gen(season_id, expected_map_gen, &pending)
            .await;
    }
}

/// 指定エグゼキュータで対象ユーザーの未処理参加申請を受け取っている現シーズン勢力（exclude_faction_id を除く）の管理者 UID 一覧を収集する
#[allow(clippy::result_large_err)]
pub(super) async fn collect_join_request_managers_ex<'e, E: sqlx::SqliteExecutor<'e>>(
    executor: E,
    user_id: i64,
    season_id: i64,
    exclude_faction_id: Option<i64>,
) -> Result<Vec<i64>, Response> {
    let uids: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT fm.user_id
        FROM faction_join_requests jr
        JOIN factions f ON f.id = jr.faction_id
        JOIN faction_members fm ON fm.faction_id = f.id
        WHERE jr.user_id = ?
          AND f.season_id = ?
          AND jr.invalidated_reason IS NULL
          AND (? IS NULL OR f.id != ?)
          AND (f.leader_user_id = fm.user_id OR fm.is_vice_leader != 0)
        "#,
    )
    .bind(user_id)
    .bind(season_id)
    .bind(exclude_faction_id)
    .bind(exclude_faction_id)
    .fetch_all(executor)
    .await
    .map_err(|e| api_internal_err("参加申請削除通知先取得失敗", e))?;
    Ok(uids)
}

pub(super) async fn check_faction_capacity<'e, E: sqlx::SqliteExecutor<'e>>(
    db: E,
    faction_id: i64,
    incoming: i64,
    limit: u16,
) -> Result<(), Response> {
    if limit == 0 {
        return Ok(());
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM faction_members WHERE faction_id = ?")
        .bind(faction_id)
        .fetch_one(db)
        .await
        .map_err(|e| api_internal_err("勢力人数の確認失敗", e))?;
    if count + incoming > i64::from(limit) {
        return Err(api_err(StatusCode::CONFLICT, format!("勢力の人数上限（{limit}人）を超えます")));
    }
    Ok(())
}

/// トランザクション内でユーザーを指定勢力へ移動し、(他勢力の失効申請通知先一覧, リーダー自動昇格有無) を返す
#[allow(clippy::result_large_err)]
pub(super) async fn move_user_to_faction_tx(
    member_limit: u16,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    uid: i64,
    username: &str,
    faction_id: i64,
    faction_name: &str,
    target_leader_id: i64,
    season_id: i64,
    now: &str,
) -> Result<(Vec<InvalidatedJoinRequestNotice>, bool), Response> {
    let prev_fid_raw: i64 = match sqlx::query("SELECT faction_id FROM users WHERE id = ?")
        .bind(uid)
        .fetch_optional(&mut **tx)
        .await
    {
        Ok(Some(r)) => r.get("faction_id"),
        Ok(None) => return Err(api_err(StatusCode::UNAUTHORIZED, "ユーザーが見つかりません")),
        Err(e) => return Err(api_internal_err("ユーザー所属確認失敗", e)),
    };

    if prev_fid_raw == faction_id {
        return Err(api_err(StatusCode::BAD_REQUEST, "既にこの勢力に所属しています"));
    }

    if prev_fid_raw > 0 {
        let in_active_faction = match sqlx::query(
            "SELECT 1 FROM factions WHERE id = ? AND season_id = ?",
        )
        .bind(prev_fid_raw)
        .bind(season_id)
        .fetch_optional(&mut **tx)
        .await
        {
            Ok(opt) => opt.is_some(),
            Err(e) => return Err(api_internal_err("既存所属勢力確認失敗", e)),
        };
        if in_active_faction {
            return Err(api_err(
                StatusCode::CONFLICT,
                "既に別の勢力に所属しています。先に脱退してください",
            ));
        }
    }

    check_faction_capacity(&mut **tx, faction_id, 1, member_limit).await?;

    if let Err(e) = sqlx::query(
        "DELETE FROM faction_members WHERE user_id = ? AND faction_id IN (SELECT id FROM factions WHERE season_id = ?)",
    )
    .bind(uid)
    .bind(season_id)
    .execute(&mut **tx)
    .await
    {
        return Err(api_internal_err("旧所属削除失敗", e));
    }

    let promoted_to_leader = if target_leader_id == 0 {
        match sqlx::query(
            "UPDATE factions SET leader_user_id = ? WHERE id = ? AND leader_user_id = 0",
        )
        .bind(uid)
        .bind(faction_id)
        .execute(&mut **tx)
        .await
        {
            Ok(r) => r.rows_affected() == 1,
            Err(e) => return Err(api_internal_err("勢力リーダー昇格失敗", e)),
        }
    } else {
        false
    };

    if let Err(e) = sqlx::query(
        r#"
        INSERT OR REPLACE INTO faction_members
        (faction_id, user_id, is_vice_leader, joined_at)
        VALUES (?, ?, 0, ?)
        "#,
    )
    .bind(faction_id)
    .bind(uid)
    .bind(now)
    .execute(&mut **tx)
    .await
    {
        return Err(api_internal_err("勢力メンバー登録失敗", e));
    }

    if let Err(e) = sqlx::query(concat!(
        "UPDATE users SET faction_id = ?, auto_paint_strategy_faction_id = CASE WHEN auto_paint_strategy_faction_id = ? THEN 0 ELSE auto_paint_strategy_faction_id END, auto_paint_versions = ",
        crate::db::bump_auto_paint_versions_on_join_sql!(),
        " WHERE id = ?"
    ))
        .bind(faction_id)
        .bind(faction_id)
        .bind(uid)
        .execute(&mut **tx)
        .await
    {
        return Err(api_internal_err("ユーザー勢力更新失敗", e));
    }

    let invalidated_notices = invalidate_pending_join_requests_on_join_tx(
        tx,
        uid,
        username,
        faction_id,
        faction_name,
        season_id,
    )
    .await?;

    // 加入先勢力への参加申請インターバルは加入成立時に解除し、誤脱退・誤追放後の再申請を妨げないようにする
    if let Err(e) = sqlx::query(
        "DELETE FROM faction_join_request_cooldowns WHERE season_id = ? AND faction_id = ? AND user_id = ?",
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(uid)
    .execute(&mut **tx)
    .await
    {
        return Err(api_internal_err("加入勢力参加申請インターバル削除失敗", e));
    }

    Ok((invalidated_notices, promoted_to_leader))
}

