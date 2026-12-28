//! 各要求は提出後に編集しない。内容変更時は取り下げて別IDで同意を取り直す。
use super::*;
use crate::db::ceasefire_terms::{self as ct, CeasefireTerm as Term};
use sqlx::SqliteConnection;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Adopt,
    Drop,
    Agree,
    Refuse,
    Revoke,
    Withdraw,
}

#[derive(serde::Serialize)]
pub(super) struct Demand {
    id: i64,
    author: i64,
    target: i64,
    own_rep: i64,
    enemy_rep: i64,
    adopted: bool,
    agreed: bool,
    offer_id: Option<i64>,
    terms: Vec<Term>,
}

fn db(e: sqlx::Error) -> Response {
    api_internal_err("講和会議の処理失敗", e)
}
fn stale() -> Response {
    api_err(
        StatusCode::CONFLICT,
        "要求または参戦資格が変わりました。講和会議を更新してください",
    )
}
type Notice = ([i64; 4], &'static str);

pub(super) async fn read(
    state: &AppState,
    headers: &HeaderMap,
    war: i64,
    id: Option<i64>,
) -> Result<Response, Response> {
    let _lifecycle = state.season_lifecycle_lock.read().await;
    let season = state.current_season_id();
    let (uid, mut tx) = faction_read_session(state, headers).await?;
    let role = fetch_user_faction_role_ex(&mut *tx, season, uid).await?;
    verify_confirmed_actor(headers, uid, role.faction_id)?;
    if role.faction_id <= 0 || !(role.is_leader || role.is_vice_leader) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "勢力主・副主のみ閲覧できます",
        ));
    }
    let rows = query(&mut tx, season, war, role.faction_id, id, id.is_none()).await?;
    tx.commit().await.map_err(db)?;
    if id.is_some() && rows.is_empty() {
        return Err(stale());
    }
    Ok(Json(serde_json::json!({"ok":true,"demands":rows,"user_id":uid,"faction_id":role.faction_id,
        "season_id":season,"war_id":war,"map_generation":state.map_generation.load(std::sync::atomic::Ordering::Acquire)})).into_response())
}

pub(super) async fn list(
    conn: &mut SqliteConnection,
    season: i64,
    war: i64,
    fid: i64,
) -> Result<Vec<Demand>, Response> {
    query(conn, season, war, fid, None, false).await
}

async fn query(
    conn: &mut SqliteConnection,
    season: i64,
    war: i64,
    fid: i64,
    id: Option<i64>,
    summary: bool,
) -> Result<Vec<Demand>, Response> {
    // 未採用の要求は提出国と自陣営代表だけに見せる。
    let rows:Vec<(i64,i64,i64,i64,i64,bool,bool,Option<i64>,String)>=sqlx::query_as(
        "SELECT d.id,author,target,own_rep,enemy_rep,adopted,agreed,offer_id,
        CASE WHEN ?5 THEN (SELECT json_group_array(json(CASE WHEN value->>'kind'='cession'
            THEN json_set(value,'$.spans',json('[]')) ELSE value END)) FROM json_each(d.terms_json))
        ELSE terms_json END
        FROM peace_demands d
        JOIN war_joint j ON j.war_id=d.war_id AND j.faction_a=min(author,target) AND j.faction_b=max(author,target)
        WHERE d.war_id IN (SELECT id FROM campaigns WHERE season_id=?1) AND d.war_id=?2 AND (?4 IS NULL OR d.id=?4) AND (?3 IN (author,own_rep) OR (adopted AND ?3 IN (target,enemy_rep)))
        AND own_rep=CASE WHEN author=j.faction_a THEN rep_a ELSE rep_b END
        AND enemy_rep=CASE WHEN target=j.faction_a THEN rep_a ELSE rep_b END ORDER BY d.id")
        .bind(season).bind(war).bind(fid).bind(id).bind(summary).fetch_all(conn).await.map_err(db)?;
    rows.into_iter()
        .map(
            |(id, author, target, own_rep, enemy_rep, adopted, agreed, offer_id, raw)| {
                let terms = ct::parse_terms_json_strict(&raw).map_err(|_| stale())?;
                Ok(Demand {
                    id,
                    author,
                    target,
                    own_rep,
                    enemy_rep,
                    adopted,
                    agreed,
                    offer_id,
                    terms,
                })
            },
        )
        .collect()
}

pub(super) async fn representatives(
    conn: &mut SqliteConnection,
    season: i64,
    war: i64,
    fid: i64,
    target: i64,
) -> Result<(i64, i64), Response> {
    let (own,enemy):(i64,i64)=sqlx::query_as(
        "SELECT CASE WHEN faction_a=?1 THEN rep_a ELSE rep_b END,CASE WHEN faction_a=?2 THEN rep_a ELSE rep_b END
        FROM war_joint j JOIN campaigns c ON c.id=j.war_id WHERE j.war_id=?3 AND c.season_id=?4
        AND faction_a=min(?1,?2) AND faction_b=max(?1,?2) AND rep_a!=rep_b")
        .bind(fid).bind(target).bind(war).bind(season).fetch_optional(&mut *conn).await.map_err(db)?.ok_or_else(stale)?;
    Ok((own, enemy))
}

pub(super) async fn submit(
    conn: &mut SqliteConnection,
    war: i64,
    fid: i64,
    target: i64,
    own: i64,
    enemy: i64,
    terms: &[Term],
) -> Result<Notice, Response> {
    // 代表交代後、以前の代表宛ての同意を引き継がない。
    sqlx::query("DELETE FROM peace_demands WHERE war_id=? AND author=? AND target=? AND offer_id IS NULL AND (own_rep!=? OR enemy_rep!=?)")
        .bind(war).bind(fid).bind(target).bind(own).bind(enemy).execute(&mut *conn).await.map_err(db)?;
    let raw = ct::serialize_terms(terms).map_err(|_| stale())?;
    let result=sqlx::query("INSERT OR IGNORE INTO peace_demands(war_id,author,target,own_rep,enemy_rep,terms_json)
        SELECT ?,?,?,?,?,? WHERE (SELECT count(*) FROM peace_demands WHERE war_id=? AND author=?)<20")
        .bind(war).bind(fid).bind(target).bind(own).bind(enemy).bind(raw).bind(war).bind(fid)
        .execute(conn).await.map_err(db)?;
    if result.rows_affected() != 1 {
        return Err(api_err(
            StatusCode::CONFLICT,
            "同じ相手への要求は1件、各国20件までです。既存の要求を取り下げてください",
        ));
    }
    Ok(([fid, own, fid, own], "要求が提出されました"))
}

fn check_display(terms: &[Term], version: Option<u32>) -> Result<(), Response> {
    if version.unwrap_or_default() < 3 && terms.iter().any(|t| matches!(t,
        Term::DisbandAlliance { .. } | Term::AllianceBan { .. })) {
        return Err(api_err(StatusCode::CONFLICT, "同盟条件を確認するため画面を更新してください"));
    }
    Ok(())
}

pub(super) async fn decide(
    conn: &mut SqliteConnection,
    rows: &[Demand],
    id: i64,
    fid: i64,
    decision: Decision,
    version: Option<u32>,
) -> Result<Notice, Response> {
    let d = rows
        .iter()
        .find(|d| d.id == id && d.offer_id.is_none())
        .ok_or_else(stale)?;
    if matches!(decision, Decision::Adopt | Decision::Agree) {
        check_display(&d.terms, version)?;
    }
    let private = !d.adopted && matches!(decision, Decision::Withdraw);
    let (sql, label) = match decision {
        Decision::Adopt if fid == d.own_rep && !d.adopted => (
            "UPDATE peace_demands SET adopted=1 WHERE id=?",
            "代表が要求を採用しました",
        ),
        Decision::Drop if fid == d.own_rep && d.adopted => (
            "UPDATE peace_demands SET adopted=0,agreed=0 WHERE id=?",
            "代表が採用を取り消しました",
        ),
        Decision::Agree if fid == d.target && d.adopted && !d.agreed => (
            "UPDATE peace_demands SET agreed=1 WHERE id=?",
            "対象国が同意しました",
        ),
        Decision::Revoke if fid == d.target && d.adopted && d.agreed => (
            "UPDATE peace_demands SET agreed=0 WHERE id=?",
            "対象国が同意を撤回しました",
        ),
        Decision::Refuse if fid == d.target && d.adopted && !d.agreed => (
            "DELETE FROM peace_demands WHERE id=?",
            "対象国が要求を拒否しました",
        ),
        Decision::Withdraw if fid == d.author => (
            "DELETE FROM peace_demands WHERE id=?",
            "要求が取り下げられました",
        ),
        _ => return Err(stale()),
    };
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .execute(conn)
        .await
        .map_err(db)?;
    let parties = if private {
        [d.author, d.own_rep, d.author, d.own_rep]
    } else {
        [d.author, d.own_rep, d.target, d.enemy_rep]
    };
    Ok((parties, label))
}

pub(super) async fn assemble(
    conn: &mut SqliteConnection,
    season: i64,
    war: i64,
    fid: i64,
    other: i64,
    ids: &[i64],
    version: Option<u32>,
) -> Result<String, Response> {
    if ids.is_empty() || ids.len() > 40 {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "講和案には1～40件の要求を指定してください",
        ));
    }
    let rows = list(conn, season, war, fid).await?;
    let selected: Vec<_> = rows
        .into_iter()
        .filter(|d| {
            d.adopted
                && d.agreed
                && d.offer_id.is_none()
                && [(fid, other), (other, fid)].contains(&(d.own_rep, d.enemy_rep))
        })
        .collect();
    if !selected.iter().map(|d| d.id).eq(ids.iter().copied()) {
        return Err(stale());
    }
    let terms: Vec<_> = selected.into_iter().flat_map(|d| d.terms).collect();
    check_display(&terms, version)?;
    validate_bundle(&terms).map_err(|msg| api_err(StatusCode::BAD_REQUEST, msg))?;
    ct::serialize_terms(&terms).map_err(|_| stale())
}

fn validate_bundle(terms: &[Term]) -> Result<(), &'static str> {
    let mut spans = Vec::new();
    let mut releases = std::collections::HashSet::new();
    let mut formed = false;
    let mut disbands = std::collections::HashSet::new();
    let mut bans = std::collections::HashSet::new();
    for term in terms {
        match term {
            Term::Cession { spans: part, .. } => {
                if spans.len() + part.len() > crate::board::MAX_CESSION_SPANS {
                    return Err("割譲範囲が上限を超えています");
                }
                spans.extend_from_slice(part);
            }
            Term::Protectorate { .. } => {
                if formed {
                    return Err("保護国化は講和案につき1件までです");
                }
                formed = true;
            }
            Term::ReleaseProtectorate {
                suzerain_faction_id,
                protectorate_faction_id,
                ..
            } => {
                if !releases.insert((suzerain_faction_id, protectorate_faction_id))
                    || releases.len() > ct::MAX_CEASEFIRE_RELEASE_TERMS
                {
                    return Err("保護国解除の重複または件数超過です");
                }
            }
            Term::DisbandAlliance { alliance_id, .. } => {
                if !disbands.insert(alliance_id) { return Err("同盟解散が重複しています"); }
            }
            Term::AllianceBan { faction_id, .. } => {
                if !bans.insert(faction_id) { return Err("同盟加入禁止が重複しています"); }
            }
            Term::PointTransfer { .. } => {}
        }
    }
    spans.sort_unstable();
    if spans
        .windows(2)
        .any(|p| p[0][0] == p[1][0] && p[0][2] >= p[1][1])
    {
        return Err("割譲範囲が重複しています");
    }
    Ok(())
}

pub(super) async fn verify_offer(
    conn: &mut SqliteConnection,
    season: i64,
    war: i64,
    fid: i64,
    other: i64,
    offer: i64,
) -> Result<Vec<(i64, i64)>, Response> {
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM peace_demands WHERE offer_id=?")
        .bind(offer)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut pairs = std::collections::BTreeSet::new();
    let mut found = 0;
    for d in list(conn, season, war, fid).await? {
        if d.offer_id == Some(offer)
            && d.agreed
            && d.adopted
            && [(fid, other), (other, fid)].contains(&(d.own_rep, d.enemy_rep))
        {
            pairs.insert((d.author.min(d.target), d.author.max(d.target)));
            found += 1;
        }
    }
    if found != count {
        return Err(stale());
    }
    Ok(pairs.into_iter().collect())
}

#[test]
fn conference_rejects_conflicting_terms() {
    let cession = |to, x| Term::Cession {
        from_faction_id: 4,
        to_faction_id: to,
        spans: vec![[2, x, x + 1]],
        cell_count: 2,
        core_count: 0,
        bbox: None,
    };
    assert!(validate_bundle(&[cession(1, 2), cession(3, 3)]).is_err());
    assert!(validate_bundle(&[cession(1, 2), cession(3, 4)]).is_ok());
    let form = Term::Protectorate {
        suzerain_faction_id: 3,
        protectorate_faction_id: 2,
    };
    let release = Term::ReleaseProtectorate {
        suzerain_faction_id: 4,
        protectorate_faction_id: 5,
        protectorate_name: None,
    };
    assert!(validate_bundle(&[form.clone(), release.clone()]).is_ok());
    assert!(validate_bundle(&[form.clone(), form]).is_err());
    assert!(validate_bundle(&[release.clone(), release]).is_err());
}

#[tokio::test]
async fn conference_refusal_and_withdrawal_remove_demand() {
    let pool = crate::db::init_memory_db().await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    for (fid, decision) in [(1, Decision::Withdraw), (2, Decision::Refuse)] {
        let id = sqlx::query("INSERT INTO peace_demands(war_id,author,target,own_rep,enemy_rep,terms_json,adopted) VALUES(1,1,2,1,2,'[]',1)")
            .execute(&mut *conn).await.unwrap().last_insert_rowid();
        let row = Demand {
            id,
            author: 1,
            target: 2,
            own_rep: 1,
            enemy_rep: 2,
            adopted: true,
            agreed: false,
            offer_id: None,
            terms: vec![],
        };
        decide(&mut conn, &[row], id, fid, decision, None).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM peace_demands")
                .fetch_one(&mut *conn)
                .await
                .unwrap(),
            0
        );
    }
}

#[tokio::test]
async fn conference_reader_allows_independent_writer() {
    let path = std::env::temp_dir().join(format!("peace-read-{}.db", rand::random::<u64>()));
    let pool = crate::db::init_db(&path).await.unwrap();
    let mut read = pool.begin().await.unwrap();
    let rows = query(&mut read, 1, 1, 1, None, true).await.unwrap();
    assert!(rows.is_empty());
    // 読取スナップショットを保持したまま、別接続で書き込みを確定する。
    let mut writer = crate::db::begin_immediate(&pool).await.unwrap();
    sqlx::query("UPDATE membership_clock SET ticks=ticks+1")
        .execute(&mut *writer)
        .await
        .unwrap();
    writer.commit().await.unwrap();
    read.commit().await.unwrap();
    pool.close().await;
    std::fs::remove_file(path).unwrap();
}
