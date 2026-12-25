#[tokio::test]
async fn export_legacy_game() {
    let dest = PathBuf::from(std::env::var_os("WAL_GAME_FIXTURE").unwrap());
    let (dir, cfg) = temp_bootstrap_config("legacy_game");
    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    let state = &ctx.state;
    let pool = &state.pool;
    let version: String = sqlx::query_scalar("SELECT sqlite_version()")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(version, "3.46.0");
    let sid = state.current_season_id();
    let now = db::now_rfc3339();
    sqlx::query("INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES(7,'legacy','dummy',17,5,?)")
        .bind(&now).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,points,created_at)
        VALUES(5,?,'Legacy',2,7,1,1,123,?)").bind(sid).bind(&now).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(5,7,?)")
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
    db::save_setting(pool, "game_title", "Legacy Game")
        .await
        .unwrap();
    db::save_setting(pool, "point_settlement_elapsed_ticks", "9")
        .await
        .unwrap();
    {
        let mut b = state.board.write();
        let (x, y) = find_first_land_cell(&b);
        let i = b.idx(x, y);
        b.cells[i].faction_id = 5;
        b.cells[i].layers = 1;
        b.cells[i].set_core(true);
        b.mark_chunk_dirty(x, y);
        b.set_development_in_place(x, y, 1);
        std::fs::write(dest.join("board"), b.as_bytes_le()).unwrap();
        std::fs::write(dest.join("development"), b.development_as_bytes()).unwrap();
    }
    state.flush_dirty_chunks().await.unwrap();
    let gz: Vec<u8> =
        sqlx::query_scalar("SELECT snapshot_gz FROM timelapse_frames WHERE tick_number=0")
            .fetch_one(pool)
            .await
            .unwrap();
    let raw = crate::timelapse::decompress_gzip_bounded(&gz, 64 << 20).unwrap();
    std::fs::write(dest.join("frame"), raw).unwrap();
    std::fs::write(dest.join("season"), sid.to_string()).unwrap();
    assert_eq!(db::checkpoint_wal_truncate(pool).await.unwrap().0, 0);
    pool.close().await;
    drop(ctx);
    std::fs::copy(cfg.db_path, dest.join("game.db")).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
