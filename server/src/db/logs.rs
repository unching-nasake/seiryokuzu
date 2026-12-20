use super::now_rfc3339;
use sqlx::SqlitePool;

/// player_logs に存在するシーズンIDを idx_player_logs_season_id のシークのみで降順取得する
pub async fn fetch_distinct_log_seasons(pool: &SqlitePool) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar(
        r#"
        WITH RECURSIVE distinct_seasons(sid) AS (
            SELECT MAX(season_id) FROM player_logs
            UNION ALL
            SELECT (SELECT MAX(season_id) FROM player_logs WHERE season_id < sid)
            FROM distinct_seasons
            WHERE sid IS NOT NULL
        )
        SELECT sid FROM distinct_seasons WHERE sid IS NOT NULL
        "#,
    )
    .fetch_all(pool)
    .await
}

/// 行動ログの公開範囲（全体公開）
pub const LOG_VISIBILITY_PUBLIC: i64 = 0;
/// 行動ログの公開範囲（自勢力メンバー限定）
pub const LOG_VISIBILITY_FACTION: i64 = 1;
/// 行動ログの公開範囲（勢力管理権限保持者＋実行者本人限定）
pub const LOG_VISIBILITY_FACTION_MANAGER: i64 = 2;
/// 行動ログの公開範囲（勢力管理権限保持者限定・実行者本人の権限剥奪/脱退後は非公開）
pub const LOG_VISIBILITY_FACTION_MANAGER_ONLY: i64 = 3;
/// 行動ログの公開範囲（当事者2勢力メンバー限定・非公開外交交渉用）
pub const LOG_VISIBILITY_DIPLOMACY_PARTIES: i64 = 4;
/// 行動ログの公開範囲（管理者監査ログ限定・一般プレイヤー非公開）
pub const LOG_VISIBILITY_ADMIN_ONLY: i64 = 5;

/// 行動ログ1件に紐づける範囲ハイライト座標の最大件数
pub const MAX_LOG_HIGHLIGHT_CELLS: usize = 500;
/// 行動ログ1件に紐づける範囲ハイライト水平スパンの最大件数
pub const MAX_LOG_HIGHLIGHT_SPANS: usize = 4_000;

/// 座標一覧をソート・重複除去して水平ランレングス圧縮形式 `[y, x1, x2]` に変換する
pub fn compress_cells_to_spans(cells: &[(u16, u16)]) -> Vec<[u16; 3]> {
    if cells.is_empty() {
        return Vec::new();
    }
    let mut sorted = cells.to_vec();
    sorted.sort_unstable_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    sorted.dedup();
    let mut spans = Vec::new();
    let mut cur_y = sorted[0].1;
    let mut cur_x1 = sorted[0].0;
    let mut cur_x2 = sorted[0].0;
    for &(x, y) in sorted.iter().skip(1) {
        if y == cur_y && x <= cur_x2.saturating_add(1) {
            cur_x2 = cur_x2.max(x);
        } else {
            spans.push([cur_y, cur_x1, cur_x2]);
            cur_y = y;
            cur_x1 = x;
            cur_x2 = x;
        }
    }
    spans.push([cur_y, cur_x1, cur_x2]);
    spans
}

/// 範囲ハイライト用の水平スパン配列を上限付きで JSON 文字列 `{"spans":[[y,x1,x2],...]}` へシリアライズする
pub fn serialize_highlight_spans(spans: &[[u16; 3]]) -> Option<String> {
    if spans.is_empty() {
        return None;
    }
    let limit = spans.len().min(MAX_LOG_HIGHLIGHT_SPANS);
    serde_json::to_string(&serde_json::json!({ "spans": &spans[..limit] })).ok()
}

/// 範囲ハイライト用のセル座標配列を重複除去・上限付きでコンパクト JSON 文字列へシリアライズする
pub fn serialize_highlight_cells(cells: &[[u16; 2]]) -> Option<String> {
    if cells.is_empty() {
        return None;
    }
    let mut seen = std::collections::HashSet::with_capacity(cells.len().min(MAX_LOG_HIGHLIGHT_CELLS));
    let mut deduped = Vec::with_capacity(cells.len().min(MAX_LOG_HIGHLIGHT_CELLS));
    for &[x, y] in cells {
        if deduped.len() >= MAX_LOG_HIGHLIGHT_CELLS {
            break;
        }
        if seen.insert((x, y)) {
            deduped.push([x, y]);
        }
    }
    if deduped.is_empty() {
        None
    } else {
        serde_json::to_string(&deduped).ok()
    }
}

/// プレイヤー行動ログ 1 件分の挿入パラメータ
pub struct PlayerLogInput<'a> {
    pub season_id: i64,
    pub user_id: i64,
    pub actor_user_id: i64,
    pub username: &'a str,
    pub faction_id: i64,
    pub target_faction_id: i64,
    pub category: &'a str,
    pub summary: &'a str,
    pub visibility: i64,
    pub highlight_cells: Option<&'a str>,
}

impl<'a> PlayerLogInput<'a> {
    pub fn new(
        season_id: i64,
        user_id: i64,
        username: &'a str,
        faction_id: i64,
        category: &'a str,
        summary: &'a str,
    ) -> Self {
        Self {
            season_id,
            user_id,
            actor_user_id: 0,
            username,
            faction_id,
            target_faction_id: 0,
            category,
            summary,
            visibility: LOG_VISIBILITY_PUBLIC,
            highlight_cells: None,
        }
    }

    pub fn with_actor(mut self, actor_user_id: i64) -> Self {
        self.actor_user_id = actor_user_id;
        self
    }

    pub fn with_target(mut self, target_faction_id: i64) -> Self {
        self.target_faction_id = target_faction_id;
        self
    }

    pub fn with_visibility(mut self, visibility: i64) -> Self {
        self.visibility = visibility;
        self
    }

    pub fn with_cells(mut self, highlight_cells: Option<&'a str>) -> Self {
        self.highlight_cells = highlight_cells;
        self
    }
}

/// 行動ログ INSERT の共通実装（トランザクション・プール両対応）
pub async fn insert_player_log<'e, E>(executor: E, input: PlayerLogInput<'_>) -> Result<(), sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    let now = now_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO player_logs (season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, highlight_cells, created_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(input.season_id)
    .bind(input.user_id)
    .bind(input.actor_user_id)
    .bind(input.username)
    .bind(input.faction_id)
    .bind(input.target_faction_id)
    .bind(input.category)
    .bind(input.summary)
    .bind(input.visibility)
    .bind(input.highlight_cells)
    .bind(&now)
    .execute(executor)
    .await?;
    Ok(())
}

/// 勢力滅亡・無人解散ログの本文を生成する（滅ぼした側が特定できる場合は攻撃側勢力名も含める）
pub fn format_faction_extinction_summary(
    defender_name: &str,
    attacker_name: Option<&str>,
    reason: &str,
) -> String {
    if reason == "empty_faction" {
        return format!("無人・無領土のため勢力「{}」を解散した", defender_name);
    }
    match (attacker_name, reason) {
        (Some(att), "no_territory") => {
            format!("勢力「{}」が勢力「{}」によって全領土を失い滅亡した", defender_name, att)
        }
        (Some(att), _) => {
            format!("勢力「{}」が勢力「{}」によって中核マスを全て失い滅亡した", defender_name, att)
        }
        (None, "no_territory") => {
            format!("勢力「{}」が全領土を失い滅亡した", defender_name)
        }
        (None, _) => {
            format!("勢力「{}」が中核マスを全て失い滅亡した", defender_name)
        }
    }
}

/// 行動ログをプール直接実行で 1 件記録し、失敗時はエラーログを出して継続する
#[cfg(test)]
pub async fn insert_player_log_logged(pool: &SqlitePool, input: PlayerLogInput<'_>) {
    let season_id = input.season_id;
    let category = input.category;
    if let Err(e) = insert_player_log(pool, input).await {
        tracing::error!(
            "行動ログ記録失敗 (season_id={}, category={}): {}",
            season_id,
            category,
            e
        );
    }
}
