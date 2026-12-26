use serde::{Deserialize, Serialize};
use sqlx::{Row, SqliteConnection};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TimelapseWarSnapshotEntry {
    pub a: i64,
    pub b: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attacker: Option<i64>,
    pub a_captures: i64,
    pub b_captures: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub war_id: Option<i64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TimelapseCampaignMemberEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub fid: i64,
    pub attacking: bool,
    pub joined: bool,
    pub alive: bool,
    pub captured: i64,
    pub lost: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TimelapseCampaignSnapshotEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_attack_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_defense_name: Option<String>,
    #[serde(default)]
    pub archived: bool,
    pub id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attack_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub defense_name: Option<String>,
    pub members: Vec<TimelapseCampaignMemberEntry>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TimelapseTruceSnapshotEntry {
    pub a: i64,
    pub b: i64,
    pub expires_tick: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TimelapseAllianceSnapshotEntry {
    pub id: i64,
    pub name: String,
    pub color_id: i64,
    pub members: Vec<i64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TimelapseProtectorateSnapshotEntry {
    pub suzerain: i64,
    pub protectorate: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct TimelapseDiplomacySnapshot {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wars: Vec<TimelapseWarSnapshotEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub campaigns: Vec<TimelapseCampaignSnapshotEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub truces: Vec<TimelapseTruceSnapshotEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alliances: Vec<TimelapseAllianceSnapshotEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protectorates: Vec<TimelapseProtectorateSnapshotEntry>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TimelapseDiplomacySnapshotEntry {
    pub from_frame_id: i64,
    pub state: TimelapseDiplomacySnapshot,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TimelapseEvent {
    pub id: i64,
    pub tick_number: i64,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faction_a: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faction_b: Option<i64>,
    pub payload: serde_json::Value,
    pub created_at: String,
}

/// 指定時点の公開外交状態（戦争・同盟戦・不可侵・同盟）を決定論的にソートした JSON として取得する。
pub async fn capture_diplomacy_snapshot_json_in_tx(
    conn: &mut SqliteConnection,
    season_id: i64,
    tick_number: i64,
) -> Result<String, String> {
    let war_rows = sqlx::query(
        r#"
        SELECT faction_a, faction_b, attacker_faction_id, faction_a_captures, faction_b_captures, war_id
        FROM diplomacy_wars
        WHERE season_id = ?
        ORDER BY faction_a ASC, faction_b ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| format!("タイムラプス戦争スナップショット取得失敗: {e}"))?;

    let mut wars = Vec::with_capacity(war_rows.len());
    for r in war_rows {
        wars.push(TimelapseWarSnapshotEntry {
            a: r.get("faction_a"),
            b: r.get("faction_b"),
            attacker: r.get("attacker_faction_id"),
            a_captures: r.get("faction_a_captures"),
            b_captures: r.get("faction_b_captures"),
            war_id: r.get("war_id"),
        });
    }

    let campaign_rows = sqlx::query(
        r#"
        SELECT c.id AS id, c.origin, c.target, c.attack_name, c.defense_name,
               g.parent, g.attack_name parent_attack, g.defense_name parent_defense, 0 archived
        FROM campaigns c LEFT JOIN campaign_groups g ON g.war_id=c.id
        WHERE c.season_id = ?1
        UNION ALL
        SELECT war_id, archived->>'$.attacker', archived->>'$.defender',
               archived->>'$.attack_name', archived->>'$.defense_name',
               parent, attack_name, defense_name, 1
        FROM campaign_groups WHERE season_id=?1 AND archived IS NOT NULL
        ORDER BY id ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| format!("タイムラプス同盟戦スナップショット取得失敗: {e}"))?;

    let mut campaigns = Vec::with_capacity(campaign_rows.len());
    if !campaign_rows.is_empty() {
        let member_rows = sqlx::query(
            r#"
            SELECT wr.war_id, wr.fid, wr.attacking, wr.joined, wr.alive, wr.captured, wr.lost, wr.name
            FROM war_roster wr
            JOIN campaigns c ON c.id = wr.war_id
            WHERE c.season_id = ?1 AND wr.joined
            UNION ALL
            SELECT g.war_id, m.value->>'$.id', m.value->>'$.attacking', m.value->>'$.joined',
                   m.value->>'$.alive', m.value->>'$.captured', m.value->>'$.lost', m.value->>'$.name'
            FROM campaign_groups g, json_each(json_extract(g.archived,'$.members')) m
            WHERE g.season_id=?1 AND g.archived IS NOT NULL
            ORDER BY 1, 2
            "#,
        )
        .bind(season_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| format!("タイムラプス同盟戦メンバー取得失敗: {e}"))?;

        let mut members_by_war: BTreeMap<i64, Vec<TimelapseCampaignMemberEntry>> = BTreeMap::new();
        for r in member_rows {
            let wid: i64 = r.get("war_id");
            members_by_war
                .entry(wid)
                .or_default()
                .push(TimelapseCampaignMemberEntry {
                    name: r.get("name"),
                    fid: r.get("fid"),
                    attacking: r.get::<i64, _>("attacking") != 0,
                    joined: r.get::<i64, _>("joined") != 0,
                    alive: r.get::<i64, _>("alive") != 0,
                    captured: r.get("captured"),
                    lost: r.get("lost"),
                });
        }
        for r in campaign_rows {
            let id: i64 = r.get("id");
            campaigns.push(TimelapseCampaignSnapshotEntry {
                id,
                parent_id: r.get("parent"),
                parent_attack_name: r.get("parent_attack"),
                parent_defense_name: r.get("parent_defense"),
                archived: r.get::<i64, _>("archived") != 0,
                origin: r.get("origin"),
                target: r.get("target"),
                attack_name: r.get("attack_name"),
                defense_name: r.get("defense_name"),
                members: members_by_war.remove(&id).unwrap_or_default(),
            });
        }
    }

    let truce_rows = sqlx::query(
        r#"
        SELECT faction_a, faction_b, remaining_ticks
        FROM diplomacy_truces
        WHERE season_id = ? AND remaining_ticks > 0
        ORDER BY faction_a ASC, faction_b ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| format!("タイムラプス不可侵スナップショット取得失敗: {e}"))?;

    let mut truces = Vec::with_capacity(truce_rows.len());
    for r in truce_rows {
        let remaining: i64 = r.get("remaining_ticks");
        truces.push(TimelapseTruceSnapshotEntry {
            a: r.get("faction_a"),
            b: r.get("faction_b"),
            expires_tick: tick_number.saturating_add(remaining),
        });
    }

    let alliance_rows = sqlx::query(
        r#"
        SELECT id, name, color_id
        FROM alliances
        WHERE season_id = ?
        ORDER BY id ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| format!("タイムラプス同盟スナップショット取得失敗: {e}"))?;

    let mut alliances = Vec::with_capacity(alliance_rows.len());
    if !alliance_rows.is_empty() {
        let am_rows = sqlx::query(
            r#"
            SELECT alliance_id, faction_id
            FROM live_alliance_members
            WHERE season_id = ?
            ORDER BY alliance_id, designated DESC, id
            "#,
        )
        .bind(season_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| format!("タイムラプス同盟員スナップショット取得失敗: {e}"))?;

        let mut members_by_alliance: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
        for r in am_rows {
            members_by_alliance
                .entry(r.get("alliance_id"))
                .or_default()
                .push(r.get("faction_id"));
        }
        for r in alliance_rows {
            let id: i64 = r.get("id");
            let Some(members) = members_by_alliance.remove(&id) else { continue };
            alliances.push(TimelapseAllianceSnapshotEntry {
                id,
                name: r.get("name"),
                color_id: r.get("color_id"),
                members,
            });
        }
    }

    let prot_rows: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT suzerain_faction_id, protectorate_faction_id
        FROM protectorates
        WHERE season_id = ?
        ORDER BY suzerain_faction_id ASC, protectorate_faction_id ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| format!("タイムラプス保護国スナップショット取得失敗: {e}"))?;
    let protectorates: Vec<TimelapseProtectorateSnapshotEntry> = prot_rows
        .into_iter()
        .map(|(suzerain, protectorate)| TimelapseProtectorateSnapshotEntry {
            suzerain,
            protectorate,
        })
        .collect();

    let snapshot = TimelapseDiplomacySnapshot {
        wars,
        campaigns,
        truces,
        alliances,
        protectorates,
    };
    serde_json::to_string(&snapshot)
        .map_err(|e| format!("タイムラプス外交スナップショットシリアライズ失敗: {e}"))
}

/// 指定シーズンの最新タイムラプスフレーム（未確定キュー含む）の Tick 番号を返す（未記録時は 0）。
pub async fn current_or_latest_tick_in_tx(
    conn: &mut SqliteConnection,
    season_id: i64,
) -> i64 {
    sqlx::query_scalar(
        "SELECT MAX(t) FROM (
            SELECT COALESCE(MAX(tick_number), 0) AS t FROM timelapse_frames WHERE season_id = ?1
            UNION ALL
            SELECT COALESCE(MAX(tick_number), 0) AS t FROM timelapse_pending_captures WHERE season_id = ?1
        )",
    )
    .bind(season_id)
    .fetch_one(conn)
    .await
    .unwrap_or(0)
}

/// 指定シーズンの最新タイムラプスイベント ID を返す（未記録時は 0）。
pub async fn latest_timelapse_event_id_in_tx(
    conn: &mut SqliteConnection,
    season_id: i64,
) -> Result<i64, String> {
    sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM timelapse_events WHERE season_id = ?")
        .bind(season_id)
        .fetch_one(conn)
        .await
        .map_err(|e| format!("最新タイムラプス出来事ID取得失敗: {e}"))
}

/// タイムラプス用の公開外交・戦争・滅亡イベントを既存トランザクション内へ記録する。
#[allow(clippy::too_many_arguments)]
pub async fn record_timelapse_event_in_tx(
    conn: &mut SqliteConnection,
    season_id: i64,
    tick_number: i64,
    kind: &str,
    faction_a: Option<i64>,
    faction_b: Option<i64>,
    payload: &serde_json::Value,
    created_at: &str,
) -> Result<i64, sqlx::Error> {
    let payload_json = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string());
    let res = sqlx::query(
        r#"
        INSERT INTO timelapse_events (season_id, tick_number, kind, faction_a, faction_b, payload_json, created_at)
        VALUES (?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(season_id)
    .bind(tick_number)
    .bind(kind)
    .bind(faction_a)
    .bind(faction_b)
    .bind(payload_json)
    .bind(created_at)
    .execute(conn)
    .await?;
    Ok(res.last_insert_rowid())
}

/// 直前フレームの外交スナップショットと異なる場合のみ `timelapse_diplomacy_snapshots` へ追記する。
/// `state_json` が空（旧未確定キュー等）の場合は書き込みをスキップし、直前キャッシュをそのまま返す。
pub async fn record_diplomacy_snapshot_if_changed_in_tx(
    conn: &mut SqliteConnection,
    season_id: i64,
    frame_id: i64,
    cached_latest_json: Option<String>,
    state_json: &str,
) -> Result<Option<String>, String> {
    if state_json.is_empty() {
        return Ok(cached_latest_json);
    }
    let latest_json = match cached_latest_json {
        Some(prev) => Some(prev),
        None => sqlx::query_scalar::<_, String>(
            r#"
            SELECT state_json
            FROM timelapse_diplomacy_snapshots
            WHERE season_id = ?
            ORDER BY frame_id DESC
            LIMIT 1
            "#,
        )
        .bind(season_id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(|e| format!("直近タイムラプス外交スナップショット取得失敗: {e}"))?,
    };
    if latest_json.as_deref() != Some(state_json) {
        sqlx::query(
            r#"
            INSERT OR REPLACE INTO timelapse_diplomacy_snapshots (season_id, frame_id, state_json)
            VALUES (?, ?, ?)
            "#,
        )
        .bind(season_id)
        .bind(frame_id)
        .bind(state_json)
        .execute(&mut *conn)
        .await
        .map_err(|e| format!("タイムラプス外交スナップショット保存失敗: {e}"))?;
        return Ok(Some(state_json.to_string()));
    }
    Ok(latest_json)
}

/// 指定シーズンの外交スナップショット一覧と出来事一覧を API / バンドル出力用に取得する。
pub async fn fetch_timelapse_diplomacy_data(
    conn: &mut SqliteConnection,
    season_id: i64,
) -> Result<(Vec<TimelapseDiplomacySnapshotEntry>, Vec<TimelapseEvent>), sqlx::Error> {
    let snap_rows = sqlx::query(
        r#"
        SELECT frame_id, state_json
        FROM timelapse_diplomacy_snapshots
        WHERE season_id = ?
        ORDER BY frame_id ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await?;

    let mut snapshots = Vec::with_capacity(snap_rows.len());
    for r in snap_rows {
        let frame_id: i64 = r.get("frame_id");
        let state_json: String = r.get("state_json");
        if let Ok(state) = serde_json::from_str::<TimelapseDiplomacySnapshot>(&state_json) {
            snapshots.push(TimelapseDiplomacySnapshotEntry {
                from_frame_id: frame_id,
                state,
            });
        }
    }

    let event_rows = sqlx::query(
        r#"
        SELECT id, tick_number, kind, faction_a, faction_b, payload_json, created_at
        FROM timelapse_events
        WHERE season_id = ?
        ORDER BY id ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await?;

    let mut events = Vec::with_capacity(event_rows.len());
    for r in event_rows {
        let payload_json: String = r.get("payload_json");
        let payload = serde_json::from_str::<serde_json::Value>(&payload_json)
            .unwrap_or_else(|_| serde_json::json!({}));
        events.push(TimelapseEvent {
            id: r.get("id"),
            tick_number: r.get("tick_number"),
            kind: r.get("kind"),
            faction_a: r.get("faction_a"),
            faction_b: r.get("faction_b"),
            payload,
            created_at: r.get("created_at"),
        });
    }

    Ok((snapshots, events))
}
