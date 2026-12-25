use crate::db::{self, sqlite_version};
use sqlx::SqlitePool;

#[tokio::test]
async fn linked_sqlite_has_wal_reset_fix() {
    let (version, source) = sqlite_version::probe().await.unwrap();
    assert!(
        sqlite_version::supported(&version, &source),
        "{version} {source}"
    );
    assert!(!sqlite_version::supported("3.51.2", &source));
    assert!(!sqlite_version::supported("3.46.0", &source));
    assert!(!sqlite_version::supported(&version, ""));
    #[cfg(feature = "sqlite-bundled")]
    {
        assert_eq!(version, "3.54.1");
        assert!(!sqlite_version::supported(&version, "unknown"));
    }
}

async fn seed(pool: &sqlx::SqlitePool) {
    for statement in [
        "INSERT INTO game_settings VALUES ('wal_fixture','設定','now')",
        "INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES(7,'user','dummy',17,5,'now')",
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,points,created_at) VALUES(5,1,'勢力',2,7,-123,'now')",
        "INSERT INTO chunks VALUES(1,0,X'01234567','now')",
        "INSERT INTO timelapse_frames(season_id,tick_number,board_width,board_height,snapshot_gz,created_at) VALUES(1,2,1,1,X'1F8B00','now')",
    ] {
        sqlx::query(statement).execute(pool).await.unwrap();
    }
}

async fn verify(pool: &SqlitePool) {
    let integrity: Vec<String> = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(integrity, ["ok"]);
    assert!(sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(pool)
        .await
        .unwrap()
        .is_empty());
    let row: (i64, String, String, i64, String, i64, Vec<u8>, Vec<u8>) = sqlx::query_as(
        "SELECT (SELECT user_version FROM pragma_user_version), s.value, u.username, u.ap,
                f.name, f.points, c.data, t.snapshot_gz
         FROM users u JOIN factions f ON f.id=u.faction_id AND f.leader_user_id=u.id
         JOIN chunks c ON c.season_id=f.season_id JOIN timelapse_frames t ON t.season_id=c.season_id
         JOIN game_settings s ON s.key='wal_fixture'
         WHERE u.id=7 AND f.id=5 AND c.chunk_id=0 AND t.tick_number=2",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            db::schema::SCHEMA_VERSION,
            "設定".into(),
            "user".into(),
            17,
            "勢力".into(),
            -123,
            vec![1, 35, 69, 103],
            vec![31, 139, 0]
        )
    );
}

#[tokio::test]
async fn wal_reopen_and_restore_preserve_game_data() {
    let dir = std::env::temp_dir().join(format!("wal_upgrade_{}", rand::random::<u64>()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("game.db");
    let backup = dir.join("backups/snapshot.db");
    // 旧バイナリで seed と同じデータを保存して正常終了した場合は、そのコピーで検証できる。
    if let Some(fixture) = std::env::var_os("SEIRYOKUZU_TEST_WAL_FIXTURE") {
        std::fs::copy(fixture, &path).unwrap();
    } else {
        let pool = db::init_db(&path).await.unwrap();
        seed(&pool).await;
        pool.close().await;
    }
    let pool = db::init_db(&path).await.unwrap();
    verify(&pool).await;
    let mut reader = pool.begin().await.unwrap();
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&mut *reader)
        .await
        .unwrap();
    assert_eq!(mode, "wal");
    let count = "SELECT count(*) FROM game_settings WHERE key='wal_write'";
    assert_eq!(
        sqlx::query_scalar::<_, i64>(count)
            .fetch_one(&mut *reader)
            .await
            .unwrap(),
        0
    );
    db::save_setting(&pool, "wal_write", "committed")
        .await
        .unwrap();
    db::checkpoint_wal_periodic_ex(&pool, false).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(count)
            .fetch_one(&mut *reader)
            .await
            .unwrap(),
        0
    );
    reader.commit().await.unwrap();
    db::backup_database(&pool, &backup).await.unwrap();
    assert_eq!(db::checkpoint_wal_truncate(&pool).await.unwrap().0, 0);
    pool.close().await;
    for file in [path, backup] {
        let pool = db::init_db(&file).await.unwrap();
        verify(&pool).await;
        assert_eq!(
            db::load_setting(&pool, "wal_write").await.as_deref(),
            Some("committed")
        );
        pool.close().await;
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_verified_backport_is_allowed_for_external_sqlite() {
    use sqlite_version::supported_external;
    let id = "2026-03-05 01:44:06 c7facf7ac58d2cdac619a2da838c5fd5c5270f52b3458c7881b5a4fca1ca4791";
    assert!(supported_external("3.50.7", id));
    assert_eq!(sqlite_version::supported("3.50.7", id), !cfg!(feature = "sqlite-bundled"));
    for version in ["3.44.6", "3.50.6", "3.51.2"] {
        assert!(!supported_external(version, id));
    }
    assert!(!supported_external("3.50.7", "unknown"));
    assert!(!supported_external("3.50.7", &format!("{id}alt1")));
}
