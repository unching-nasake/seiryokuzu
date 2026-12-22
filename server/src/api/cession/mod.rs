mod auto_cancel;
mod propose;
mod query;
mod respond;

pub use auto_cancel::*;
pub use propose::*;
pub use query::*;
pub use respond::*;

pub(super) const MAX_OUTGOING_CESSIONS_PER_FACTION: i64 = 5;

// 旧クライアントは両ヘッダーを送らない。片方だけ届いた場合は操作を拒否する。
pub(super) fn matches_cession_owner(headers: &axum::http::HeaderMap, faction_id: i64) -> bool {
    if !headers.contains_key("x-expected-faction-id") && !headers.contains_key("x-logout-id") {
        return true;
    }
    headers.get("x-expected-faction-id")
        .and_then(|v| v.to_str().ok()?.parse::<i64>().ok()) == Some(faction_id)
        && super::extract_token(headers)
            .is_some_and(|token| super::auth_api::matches_logout_id(headers, &token))
}

// 重ね塗り数は承認時の値を引き継ぐため照合対象に含めない。
// 併合時は負債額（負値、0以上なら0）も含め、承認直前の決算で負債が発生・増加した場合に再確認させる。
fn confirmation_token(
    spans: &[[u16; 3]],
    cores: u32,
    transferred_members: i64,
    absorbed_debt: i64,
) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(cores.to_le_bytes());
    hash.update(transferred_members.to_le_bytes());
    hash.update(absorbed_debt.min(0).to_le_bytes());
    for span in spans {
        for value in span {
            hash.update(value.to_le_bytes());
        }
    }
    hex::encode(hash.finalize())
}

#[test]
fn cession_confirmation_distinguishes_equal_size_territories() {
    assert_ne!(
        confirmation_token(&[[10, 10, 12]], 1, 0, 0),
        confirmation_token(&[[10, 11, 13]], 1, 0, 0)
    );
}

#[test]
fn cession_confirmation_distinguishes_absorbed_debt() {
    assert_ne!(
        confirmation_token(&[[10, 10, 12]], 1, 1, 0),
        confirmation_token(&[[10, 10, 12]], 1, 1, -100)
    );
    assert_ne!(
        confirmation_token(&[[10, 10, 12]], 1, 1, -100),
        confirmation_token(&[[10, 10, 12]], 1, 1, -200)
    );
    assert_eq!(
        confirmation_token(&[[10, 10, 12]], 1, 1, 0),
        confirmation_token(&[[10, 10, 12]], 1, 1, 50)
    );
}

async fn member_count<'a>(pool: impl sqlx::Executor<'a, Database = sqlx::Sqlite>, fid: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT COUNT(*) FROM faction_members WHERE faction_id = ?")
        .bind(fid)
        .fetch_one(pool)
        .await
}

#[inline]
pub(super) fn is_request_direction(direction: &str) -> bool {
    direction == "request"
}

/// `direction` に応じて (送信側勢力ID, 応答側勢力ID) を返す
#[inline]
pub(super) fn initiator_and_responder(direction: &str, from_fid: i64, to_fid: i64) -> (i64, i64) {
    if is_request_direction(direction) {
        (to_fid, from_fid)
    } else {
        (from_fid, to_fid)
    }
}

/// 指定勢力が起点（提案または要求の送信側）として保持している未処理件数を合算で取得する
pub(super) async fn count_outgoing_cessions(
    pool: &sqlx::SqlitePool,
    season_id: i64,
    faction_id: i64,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM cession_proposals
        WHERE season_id = ?
          AND ((direction = 'offer' AND from_faction_id = ?) OR (direction = 'request' AND to_faction_id = ?))
        "#,
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(faction_id)
    .fetch_one(pool)
    .await
}

pub(super) fn format_cession_cells(cells: u32) -> String {
    format!("{} マス", cells)
}

pub(super) fn parse_stored_spans(raw: &str) -> Vec<[u16; 3]> {
    serde_json::from_str::<Vec<[u16; 3]>>(raw).unwrap_or_default()
}

pub(super) fn parse_stored_bbox(raw: &str) -> Option<[u16; 4]> {
    serde_json::from_str::<Option<[u16; 4]>>(raw).ok().flatten()
}

pub(super) fn bbox_contains_any_cell(bbox: [u16; 4], cells: &[(u16, u16)]) -> bool {
    let [min_x, min_y, max_x, max_y] = bbox;
    cells
        .iter()
        .any(|&(x, y)| x >= min_x && x <= max_x && y >= min_y && y <= max_y)
}
