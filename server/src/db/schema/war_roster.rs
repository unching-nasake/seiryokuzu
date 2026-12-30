// v41 は同じ版番号で別々に公開された。旧ビューと対応する列の組だけを移行する。
pub(super) async fn validate_war_roster(
    conn: &mut sqlx::SqliteConnection,
    version: i64,
) -> Result<(), sqlx::Error> {
    let invalid = |name: &str| {
        sqlx::Error::Protocol(format!(
            "戦役名簿が不正です (user_version={version}, {name})。復元手順は docs/war-roster-recovery.md を参照してください"
        ))
    };
    let columns: Vec<(String, bool)> = sqlx::query_as(
        "SELECT name, upper(type)='INTEGER' AND [notnull]=0 AND pk=0 AND hidden=0 AND dflt_value IS NULL
         FROM pragma_table_xinfo('war_members')
         WHERE name IN ('join_requested_at_ms','defense_suzerain_seat')",
    ).fetch_all(&mut *conn).await?;
    let mut request = false;
    let mut defense = false;
    for (name, valid) in columns {
        if !valid {
            return Err(invalid(&name));
        }
        match name.as_str() {
            "join_requested_at_ms" => request = true,
            "defense_suzerain_seat" => defense = true,
            _ => unreachable!(),
        }
    }
    let expected = match (version, request, defense) {
        (41, true, false) => include_str!("migrations/war_roster_d85112d2.sql"),
        (41, false, true) | (42.., true, true) => super::migrations::DEFENSE_ROSTER,
        _ => {
            return Err(invalid(
                "war_members.join_requested_at_ms / defense_suzerain_seat",
            ))
        }
    };
    let view: String =
        sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE type='view' AND name='war_roster'")
            .fetch_one(&mut *conn)
            .await?;
    if !view.split_whitespace().eq(expected.split_whitespace()) {
        return Err(invalid("war_roster"));
    }
    // 依存ビューの欠損や p.* から消えた列も、実際に名前解決して検出する。
    sqlx::query(
        "SELECT war_id,fid,name,seat,attacking,joined,captured,lost,protectorate_id,
        defense_protectorate_id,defense_suzerain_fid,alliance_id,alive,representative,
        protectorate_active,defense_invite_active FROM war_roster LIMIT 0",
    )
    .execute(&mut *conn)
    .await?;
    if request
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM war_members WHERE join_requested_at_ms IS NOT NULL
         AND (typeof(join_requested_at_ms)!='integer' OR join_requested_at_ms<0))",
        )
        .fetch_one(&mut *conn)
        .await?
    {
        return Err(invalid("war_members.join_requested_at_ms"));
    }
    // 参戦済みの宗主国は戦役削除まで名簿に残る。脱退・保護解除で消える現役の席や
    // 保護関係ではなく、途中加盟時の招待元と同じ戦役の履歴を照合する。
    if defense
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM war_members invite WHERE defense_suzerain_seat IS NOT NULL
         AND (typeof(defense_suzerain_seat)!='integer' OR defense_suzerain_seat<=0
              OR typeof(defense_protectorate_id)!='integer' OR defense_protectorate_id<=0
              OR typeof(defense_suzerain_fid)!='integer' OR defense_suzerain_fid<=0
              OR attacking!=0 OR seat IS NULL
              OR NOT EXISTS (
                  SELECT 1 FROM war_members src
                  WHERE src.war_id=invite.war_id AND src.fid=invite.defense_suzerain_fid
                    AND src.seat=invite.defense_suzerain_seat
                    AND src.protectorate_id=invite.defense_protectorate_id
                    AND src.attacking=0 AND src.joined=1
              )))",
        )
        .fetch_one(&mut *conn)
        .await?
    {
        return Err(invalid("war_members.defense_suzerain_seat"));
    }
    Ok(())
}
