use super::*;

#[tokio::test]
async fn reject_newer_schema_without_changing_version() {
    let pool = init_memory_db().await.unwrap();
    let future = SCHEMA_VERSION + 1;
    sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA user_version = {future}")))
        .execute(&pool).await.unwrap();
    let err = create_schema(&pool).await.unwrap_err();
    assert!(err.to_string().contains("対応上限"));
    let actual: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&pool).await.unwrap();
    assert_eq!(actual, future);
}

#[tokio::test]
async fn reject_newer_schema_file_db_before_wal_changes_the_file() {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    let path = std::env::temp_dir().join(format!("seiryokuzu_future_{}.db", rand::random::<u64>()));
    let pool = crate::db::init_db(&path).await.unwrap();
    pool.close().await;

    let future = SCHEMA_VERSION + 1;
    let opts = SqliteConnectOptions::new().filename(&path);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    sqlx::query("PRAGMA journal_mode = DELETE").execute(&mut conn).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA user_version = {future}"))).execute(&mut conn).await.unwrap();
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = crate::db::init_db(&path).await.unwrap_err().to_string();
    let after = std::fs::read(&path).unwrap();
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal_exists = std::path::PathBuf::from(wal).exists();
    let _ = std::fs::remove_file(&path);

    assert!(err.contains("対応上限"), "{err}");
    assert_eq!(before, after, "上位バージョンDBのファイル内容がWAL切替で書き換わってはいけません");
    assert!(!wal_exists, "上位バージョンDBに対して -wal ファイルを作成してはいけません");
}

#[tokio::test]
async fn reject_newer_schema_empty_file_db_before_wal_changes_the_file() {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    let path = std::env::temp_dir().join(format!("seiryokuzu_future_empty_{}.db", rand::random::<u64>()));
    let future = SCHEMA_VERSION + 1;
    let opts = SqliteConnectOptions::new().filename(&path).create_if_missing(true);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode = DELETE")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert!(mode.eq_ignore_ascii_case("delete"), "事前状態は DELETE モードであるべきです: {mode}");
    sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA user_version = {future}"))).execute(&mut conn).await.unwrap();
    let object_count: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_master")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(object_count, 0, "テーブルを持たない空DBであるべきです");
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = crate::db::init_db(&path).await.unwrap_err().to_string();
    let after = std::fs::read(&path).unwrap();
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal_exists = std::path::PathBuf::from(wal).exists();
    let _ = std::fs::remove_file(&path);

    assert!(err.contains("対応上限"), "{err}");
    assert_eq!(before, after, "空の上位バージョンDBのファイル内容がWAL切替やVACUUMで書き換わってはいけません");
    assert!(!wal_exists, "空の上位バージョンDBに対して -wal ファイルを作成してはいけません");
}

#[tokio::test]
async fn reject_current_version_empty_file_db_before_wal_changes_the_file() {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    let path = std::env::temp_dir().join(format!("seiryokuzu_current_empty_{}.db", rand::random::<u64>()));
    let opts = SqliteConnectOptions::new().filename(&path).create_if_missing(true);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode = DELETE")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert!(mode.eq_ignore_ascii_case("delete"));
    sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA user_version = {SCHEMA_VERSION}")))
        .execute(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = crate::db::init_db(&path).await.unwrap_err().to_string();
    let after = std::fs::read(&path).unwrap();
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal_exists = std::path::PathBuf::from(wal).exists();
    let _ = std::fs::remove_file(&path);

    assert!(err.contains("空のDBにバージョン番号"), "{err}");
    assert_eq!(before, after, "空の現行バージョンDBのファイル内容が書き換わってはいけません");
    assert!(!wal_exists, "空の現行バージョンDBに対して -wal ファイルを作成してはいけません");
}

#[tokio::test]
async fn reject_empty_db_with_nonzero_version_before_wal_or_schema_write() {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    for bad_version in [1_i64, SCHEMA_VERSION] {
        let path = std::env::temp_dir().join(format!(
            "seiryokuzu_empty_v{bad_version}_{}.db",
            rand::random::<u64>()
        ));
        let opts = SqliteConnectOptions::new().filename(&path).create_if_missing(true);
        let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
        sqlx::query("PRAGMA journal_mode = DELETE").execute(&mut conn).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA user_version = {bad_version}")))
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();

        let before = std::fs::read(&path).unwrap();
        let err = crate::db::init_db(&path).await.unwrap_err().to_string();
        let after = std::fs::read(&path).unwrap();
        let mut wal = path.as_os_str().to_os_string();
        wal.push("-wal");
        let wal_exists = std::path::PathBuf::from(wal).exists();
        let _ = std::fs::remove_file(&path);

        assert!(err.contains("空のDBにバージョン番号"), "{err}");
        assert_eq!(before, after, "空の番号付きDB (v{bad_version}) が書き換わってはいけません");
        assert!(!wal_exists, "空の番号付きDBに対して -wal ファイルを作成してはいけません");
    }
}

#[tokio::test]
async fn reject_db_missing_required_structure_before_wal_or_schema_write() {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    let path = std::env::temp_dir().join(format!(
        "seiryokuzu_missing_struct_{}.db",
        rand::random::<u64>()
    ));
    let pool = crate::db::init_db(&path).await.unwrap();
    pool.close().await;

    // 必須テーブル（membership_clock）が欠けた v7 DB を作成し DELETE モードに戻す
    let opts = SqliteConnectOptions::new().filename(&path);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    sqlx::query("DROP TABLE membership_clock").execute(&mut conn).await.unwrap();
    sqlx::query("PRAGMA journal_mode = DELETE").execute(&mut conn).await.unwrap();
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = crate::db::init_db(&path).await.unwrap_err().to_string();
    let after = std::fs::read(&path).unwrap();
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal_exists = std::path::PathBuf::from(wal).exists();
    let _ = std::fs::remove_file(&path);

    assert!(err.contains("必須構造が不足"), "{err}");
    assert!(err.contains("membership_clock"), "{err}");
    assert_eq!(before, after, "必須構造欠損DBが書き換わってはいけません");
    assert!(!wal_exists, "必須構造欠損DBに対して -wal ファイルを作成してはいけません");
}

#[tokio::test]
async fn reject_db_missing_membership_clock_row_before_wal_changes_file() {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    let path = std::env::temp_dir().join(format!(
        "seiryokuzu_missing_clock_row_{}.db",
        rand::random::<u64>()
    ));
    let pool = crate::db::init_db(&path).await.unwrap();
    pool.close().await;

    // membership_clock の id=1 行を削除して DELETE モードへ戻した破損復元DBを作成
    let opts = SqliteConnectOptions::new().filename(&path);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    sqlx::query("DELETE FROM membership_clock WHERE id = 1")
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::query("PRAGMA journal_mode = DELETE")
        .execute(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = crate::db::init_db(&path).await.unwrap_err().to_string();
    let after = std::fs::read(&path).unwrap();
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal_exists = std::path::PathBuf::from(wal).exists();
    let _ = std::fs::remove_file(&path);

    assert!(err.contains("必須行が不足"), "{err}");
    assert!(err.contains("membership_clock[id=1]"), "{err}");
    assert_eq!(
        before, after,
        "membership_clock 必須行欠損DBがWAL切替で書き換わってはいけません"
    );
    assert!(
        !wal_exists,
        "membership_clock 必須行欠損DBに対して -wal ファイルを作成してはいけません"
    );
}

#[tokio::test]
async fn timelapse_preflight_rejects_incomplete_v9_and_v10_before_wal_or_upgrade() {
    use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};

    let dir = std::env::temp_dir().join(format!("timelapse_preflight_{}", rand::random::<u64>()));
    std::fs::create_dir(&dir).unwrap();
    let template = dir.join("template.db");
    let pool = crate::db::init_db(&template).await.unwrap();
    // テンプレート単体を複製できるよう、作成直後のスキーマを本体へ反映する。
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(&pool).await.unwrap();
    pool.close().await;
    for version in [9, 10] {
        for (i, damage) in [
            "",
            "DROP TABLE timelapse_pending_captures",
            "DROP TABLE timelapse_faction_colors",
            "ALTER TABLE timelapse_pending_captures DROP COLUMN faction_colors_json",
            "ALTER TABLE timelapse_pending_captures DROP COLUMN snapshot_gz",
            "ALTER TABLE timelapse_pending_captures DROP COLUMN max_layers",
            "ALTER TABLE timelapse_pending_captures DROP COLUMN assimilation_required_ticks",
            "ALTER TABLE timelapse_faction_colors DROP COLUMN color_id",
            "ALTER TABLE timelapse_frames DROP COLUMN max_layers",
            "ALTER TABLE timelapse_frames DROP COLUMN assimilation_required_ticks",
            "ALTER TABLE timelapse_frames DROP COLUMN content_hash",
        ].into_iter().enumerate() {
            if version == 9 && damage.ends_with("content_hash") {
                continue;
            }
            let path = dir.join(format!("v{version}_{i}.db"));
            std::fs::copy(&template, &path).unwrap();
            let opts = SqliteConnectOptions::new().filename(&path);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("PRAGMA journal_mode = DELETE").execute(&mut conn).await.unwrap();
            if version == 9 {
                sqlx::query("ALTER TABLE timelapse_frames DROP COLUMN content_hash")
                    .execute(&mut conn).await.unwrap();
            }
            if !damage.is_empty() {
                sqlx::query(damage).execute(&mut conn).await.unwrap();
            }
            sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA user_version = {version}")))
                .execute(&mut conn).await.unwrap();
            conn.close().await.unwrap();
            let before = std::fs::read(&path).unwrap();
            let result = crate::db::init_db(&path).await;
            if damage.is_empty() {
                let pool = result.unwrap();
                let upgraded: i64 = sqlx::query_scalar("PRAGMA user_version")
                    .fetch_one(&pool).await.unwrap();
                assert_eq!(upgraded, SCHEMA_VERSION);
                sqlx::query("SELECT content_hash FROM timelapse_frames")
                    .execute(&pool).await.unwrap();
                pool.close().await;
            } else {
                let err = result.unwrap_err().to_string();
                assert!(err.contains("missing=") && err.contains("timelapse"), "{damage}: {err}");
                assert!(std::fs::read(&path).unwrap() == before, "{damage}");
                assert!(!path.with_extension("db-wal").exists());
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn v15_rejects_missing_lake_area_before_wal() {
    use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};

    let path = std::env::temp_dir().join(format!("lake_preflight_{}.db", rand::random::<u64>()));
    let pool = crate::db::init_db(&path).await.unwrap();
    pool.close().await;
    let opts = SqliteConnectOptions::new().filename(&path);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    for sql in [
        "PRAGMA journal_mode = DELETE",
        "ALTER TABLE season_map_meta DROP COLUMN max_lake_area_pct",
        "PRAGMA user_version = 15",
    ] {
        sqlx::query(sql).execute(&mut conn).await.unwrap();
    }
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = crate::db::init_db(&path).await.unwrap_err().to_string();
    let unchanged = std::fs::read(&path).unwrap() == before;
    let wal = path.with_extension("db-wal").exists();
    std::fs::remove_file(&path).unwrap();
    assert!(err.contains("missing=season_map_meta.max_lake_area_pct"), "{err}");
    assert!(unchanged && !wal);
}

#[tokio::test]
async fn v12_v18_v32_reject_missing_structures_and_rows_before_wal() {
    use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};

    let cases: &[(i64, &[&str], &str)] = &[
        (
            12,
            &["ALTER TABLE users DROP COLUMN auto_paint_versions"],
            "missing=users.auto_paint_versions",
        ),
        (
            18,
            &["DROP TRIGGER assign_faction_member_gen"],
            "missing=trigger:assign_faction_member_gen",
        ),
        (
            18,
            &["DELETE FROM faction_member_gen_seq WHERE id = 1"],
            "missing=faction_member_gen_seq[id=1]",
        ),
        (
            18,
            &[
                "DROP TRIGGER assign_faction_member_gen",
                "DROP TABLE faction_member_gen_seq",
            ],
            "table:faction_member_gen_seq",
        ),
        (
            18,
            &[
                "DROP TABLE faction_member_gen_seq",
                "CREATE TABLE faction_member_gen_seq (id INTEGER PRIMARY KEY CHECK (id = 1))",
                "INSERT INTO faction_member_gen_seq (id) VALUES (1)",
            ],
            "missing=faction_member_gen_seq.next_gen",
        ),
        (
            18,
            &["DROP TABLE faction_member_gen_seq",
              "CREATE TABLE faction_member_gen_seq (id INTEGER PRIMARY KEY CHECK (id = 1), next_gen INTEGER)",
              "INSERT INTO faction_member_gen_seq (id, next_gen) VALUES (1, 0)"],
            "DBの加入採番器が不正です",
        ),
        (
            18,
            &["DROP TABLE faction_member_gen_seq",
              "CREATE TABLE faction_member_gen_seq (id INTEGER PRIMARY KEY CHECK (id = 1), next_gen INTEGER)",
              "INSERT INTO faction_member_gen_seq (id, next_gen) VALUES (1, -5)"],
            "DBの加入採番器が不正です",
        ),
        (
            18,
            &["DROP TABLE faction_member_gen_seq",
              "CREATE TABLE faction_member_gen_seq (id INTEGER PRIMARY KEY CHECK (id = 1), next_gen TEXT)",
              "INSERT INTO faction_member_gen_seq (id, next_gen) VALUES (1, 'abc')"],
            "next_gen_type=text",
        ),
        (
            18,
            &["DROP TABLE faction_member_gen_seq",
              "CREATE TABLE faction_member_gen_seq (id INTEGER PRIMARY KEY CHECK (id = 1), next_gen REAL)",
              "INSERT INTO faction_member_gen_seq (id, next_gen) VALUES (1, 1.5)"],
            "next_gen_type=real",
        ),
        (
            18,
            &["DROP TABLE faction_member_gen_seq",
              "CREATE TABLE faction_member_gen_seq (id INTEGER PRIMARY KEY CHECK (id = 1), next_gen INTEGER)",
              "INSERT INTO faction_member_gen_seq (id, next_gen) VALUES (1, NULL)"],
            "next_gen_type=null",
        ),
        (
            32,
            &["ALTER TABLE cession_proposals DROP COLUMN agreed_debt_floor"],
            "missing=cession_proposals.agreed_debt_floor",
        ),
    ];

    for (idx, &(version, sqls, expected_err)) in cases.iter().enumerate() {
        let path = std::env::temp_dir().join(format!(
            "v12_v18_v32_preflight_{}_{}.db",
            idx,
            rand::random::<u64>()
        ));
        let pool = crate::db::init_db(&path).await.unwrap();
        pool.close().await;

        let opts = SqliteConnectOptions::new().filename(&path);
        let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
        sqlx::query("PRAGMA journal_mode = DELETE").execute(&mut conn).await.unwrap();
        for &sql in sqls {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA user_version = {version}")))
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();

        let before = std::fs::read(&path).unwrap();
        let err = crate::db::init_db(&path).await.unwrap_err().to_string();
        let unchanged = std::fs::read(&path).unwrap() == before;
        let wal = std::path::PathBuf::from(format!("{}-wal", path.display())).exists();
        let ro_opts = SqliteConnectOptions::new().filename(&path).read_only(true);
        let mut ro_conn = SqliteConnection::connect_with(&ro_opts).await.unwrap();
        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&mut ro_conn)
            .await
            .unwrap();
        ro_conn.close().await.unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(err.contains(expected_err), "case={idx}: {err}");
        assert!(unchanged && !wal, "case={idx}: preflight 拒否時は原本・WAL を変更しないこと");
        assert_eq!(journal_mode.to_lowercase(), "delete", "case={idx}: journal_mode が WAL に切り替わらないこと");
    }
}
