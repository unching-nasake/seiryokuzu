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

#[cfg(test)]
tokio::task_local! {
    pub(crate) static ALLIANCE_PARSE: std::sync::Arc<dyn Fn() + Send + Sync>;
}

/// 読取TX中は生の行だけを回収し、解析はTX解放後に1行ずつ行う。
#[derive(Default)]
pub(crate) struct History {
    alliances: Vec<(i64, String)>,
    #[cfg(test)]
    alliance_parse: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    snapshots: Vec<(i64,String)>,
    events: Vec<(i64,i64,String,Option<i64>,Option<i64>,String,String)>,
    bytes: usize,
}

impl History {
    fn row_count(&self) -> usize {
        self.alliances.len() + self.snapshots.len() + self.events.len()
    }

    pub(crate) fn heavy(&self, frames: usize) -> bool {
        frames + self.row_count() > 2000 || self.bytes >= 256 * 1024
    }

    fn reserve_row(&mut self, bytes: usize) -> Result<(), sqlx::Error> {
        self.bytes = self.bytes.saturating_add(bytes);
        // 入力の保持量は行管理分を含めて制限する。TLB出力長とは別の作業予算。
        if self.bytes.saturating_add((self.row_count() + 1) * 256) > 192*1024*1024 {
            return Err(sqlx::Error::Protocol("外交履歴の作業領域上限".into()));
        }
        Ok(())
    }

    fn snapshots(&self) -> impl Iterator<Item=TimelapseDiplomacySnapshotEntry> + '_ {
        self.snapshots.iter().filter_map(|(id,json)| Some(TimelapseDiplomacySnapshotEntry {
            from_frame_id:*id, state:serde_json::from_str(json).ok()?,
        }))
    }

    fn events(&self) -> impl Iterator<Item=TimelapseEvent> + '_ {
        self.events.iter().map(|(id,tick,kind,a,b,json,date)| TimelapseEvent {
            id:*id, tick_number:*tick, kind:kind.clone(), faction_a:*a, faction_b:*b,
            payload:serde_json::from_str(json).unwrap_or_else(|_| serde_json::json!({})),
            created_at:date.clone(),
        })
    }
}

// 全イベントを Value として同時保持しない。壊れた旧スナップショットは従来通り除外する。
impl Serialize for History {
    fn serialize<S: serde::Serializer>(&self, serializer:S) -> Result<S::Ok,S::Error> {
        use serde::ser::SerializeMap;
        struct Rows<I>(std::cell::RefCell<I>);
        impl<I:Iterator> Serialize for Rows<I> where I::Item: Serialize {
            fn serialize<T:serde::Serializer>(&self,s:T)->Result<T::Ok,T::Error>{
                s.collect_seq(self.0.borrow_mut().by_ref())
            }
        }
        let mut map = serializer.serialize_map(None)?;
        if !self.alliances.is_empty() {
            #[derive(Serialize)]
            struct AllianceHistoryEntry {
                from_frame_id: i64,
                alliances: Vec<crate::state::TimelapseAllianceSnapshot>,
            }
            // 旧録画は壊れた行も残し、そのフレームから同盟なしとして扱う。
            let entries = self.alliances.iter().map(|&(from_frame_id, ref json)| {
                #[cfg(test)]
                if let Some(probe) = &self.alliance_parse {
                    probe();
                }
                AllianceHistoryEntry {
                    from_frame_id,
                    alliances: serde_json::from_str(json).unwrap_or_default(),
                }
            });
            map.serialize_entry("alliance_history", &Rows(std::cell::RefCell::new(entries)))?;
        }
        let mut snaps = self.snapshots().peekable();
        if snaps.peek().is_some() {
            map.serialize_entry("diplomacy_snapshots",&Rows(std::cell::RefCell::new(snaps)))?;
        }
        if !self.events.is_empty() {
            map.serialize_entry("events",&Rows(std::cell::RefCell::new(self.events())))?;
        }
        map.end()
    }
}

pub(crate) async fn history(conn:&mut SqliteConnection, season_id:i64) -> Result<History,sqlx::Error> {
    use futures_util::TryStreamExt;
    let mut data = History::default();
    #[cfg(test)]
    {
        data.alliance_parse = ALLIANCE_PARSE.try_with(Clone::clone).ok();
    }
    {
        let mut rows = sqlx::query("SELECT frame_id,alliances_json FROM timelapse_alliances WHERE season_id=? ORDER BY frame_id")
            .bind(season_id).fetch(&mut *conn);
        while let Some(r) = rows.try_next().await? {
            let json: &str = r.try_get(1)?;
            data.reserve_row(json.len())?;
            data.alliances.push((r.try_get(0)?, json.to_owned()));
        }
    }
    {
        let mut rows = sqlx::query("SELECT frame_id,state_json FROM timelapse_diplomacy_snapshots WHERE season_id=? ORDER BY frame_id")
            .bind(season_id).fetch(&mut *conn);
        while let Some(r) = rows.try_next().await? {
            let json: &str = r.try_get(1)?;
            data.reserve_row(json.len())?;
            data.snapshots.push((r.try_get(0)?,json.to_owned()));
        }
    }
    let mut rows = sqlx::query("SELECT id,tick_number,kind,faction_a,faction_b,payload_json,created_at FROM timelapse_events WHERE season_id=? ORDER BY id")
        .bind(season_id).fetch(&mut *conn);
    while let Some(r) = rows.try_next().await? {
        let kind: &str = r.try_get(2)?;
        let payload: &str = r.try_get(5)?;
        let date: &str = r.try_get(6)?;
        data.reserve_row(kind.len()+payload.len()+date.len())?;
        data.events.push((r.try_get(0)?,r.try_get(1)?,kind.into(),r.try_get(3)?,r.try_get(4)?,payload.into(),date.into()));
    }
    Ok(data)
}

#[cfg(test)]
pub async fn fetch_timelapse_diplomacy_data(
    conn: &mut SqliteConnection, season_id: i64,
) -> Result<(Vec<TimelapseDiplomacySnapshotEntry>, Vec<TimelapseEvent>), sqlx::Error> {
    let data = history(conn,season_id).await?;
    Ok((data.snapshots().collect(),data.events().collect()))
}

#[test]
fn history_volume_and_legacy_json() {
    let mut data = History::default();
    assert!(data.heavy(2001));
    assert!(!data.heavy(1));
    data.snapshots.push((1,"broken".into()));
    data.events.push((1,1,"test".into(),None,None,"broken".into(),String::new()));
    data.reserve_row(300000).unwrap();
    assert!(data.heavy(1));
    #[derive(Serialize)]
    struct Output { #[serde(flatten)] history: History }
    let value = serde_json::to_value(Output {history:data}).unwrap();
    assert!(value.get("diplomacy_snapshots").is_none());
    assert_eq!(value["events"][0]["payload"],serde_json::json!({}));
}

#[test]
fn legacy_alliances_share_history_limits() {
    let mut data = History::default();
    data.alliances.resize(1999, (1, String::new()));
    assert!(!data.heavy(1));
    assert!(data.heavy(2));
    data.reserve_row(256 * 1024 - 1).unwrap();
    assert!(!data.heavy(1));
    data.reserve_row(1).unwrap();
    assert!(data.heavy(1));
    assert!(data.reserve_row(192 * 1024 * 1024 - data.bytes - 1999 * 256).is_err());
}
