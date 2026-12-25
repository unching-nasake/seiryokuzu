mod api;
mod auth;
mod board;
mod config;
mod db;
mod debug_bot;
mod map_gen;
mod palette;
mod protocol;
mod push;
mod runtime;
mod season;
mod state;
mod tick;
mod timelapse;
mod turnstile;
mod ws;

use config::Config;
use std::sync::Arc;
use tracing::{error, info, warn};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=warn".into()),
        )
        .init();

    // 診断時も通常起動時も、設定・待受・実 DB に触れる前に同じリンク先を検査する。
    let diagnostic = std::env::args_os().skip(1).any(|arg| arg == "--sqlite-version");
    let (version, source) = db::sqlite_version::probe().await.unwrap_or_else(|e| {
        eprintln!("SQLite 診断失敗: {e}");
        std::process::exit(1);
    });
    let link_feature = db::sqlite_version::LINK_FEATURE;
    if diagnostic {
        println!("SQLite {version} link_feature={link_feature} source_id={source}");
    } else {
        info!(%version, %source, %link_feature, "SQLite");
    }
    if !db::sqlite_version::supported(&version, &source) {
        eprintln!("SQLite の WAL-reset 修正を確認できません。リンク先を確認してください。");
        std::process::exit(1);
    }
    if diagnostic {
        return;
    }

    let config = match Config::from_env_strict() {
        Ok(cfg) => cfg,
        Err(msg) => {
            error!("{}", msg);
            std::process::exit(1);
        }
    };
    if let Err(msg) = config::is_push_disabled_env_strict() {
        error!("{}", msg);
        std::process::exit(1);
    }
    if let Err(msg) = config.validate_db_path_for_runtime() {
        error!("{}", msg);
        std::process::exit(1);
    }
    if let Err(msg) = config.validate_static_dir_safety() {
        error!("{}", msg);
        std::process::exit(1);
    }
    if let Err(msg) = config.validate_production_readiness() {
        error!("{}", msg);
        std::process::exit(1);
    }
    if let Some(threads) = config.effective_rayon_threads() {
        if let Err(e) = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build_global()
        {
            warn!("Rayon グローバルスレッドプールの初期化をスキップしました: {}", e);
        }
    }
    info!(
        "勢力図サーバー起動中... bind={}, db={}, dev_mode={}, rayon_threads={}",
        config.bind_addr,
        config.db_path.display(),
        config.dev_mode,
        rayon::current_num_threads()
    );
    if config.dev_mode {
        warn!("SEIRYOKUZU_DEVMODE が有効です。開発用エンドポイントが公開されています（本番環境では無効化してください）");
    }

    // 二重起動時に DB やバックグラウンドタスクへ触れる前にポートを確保する
    let listener = tokio::net::TcpListener::bind(&config.bind_addr)
        .await
        .expect("ポートのバインドに失敗しました");

    let startup_ctx = match runtime::startup::bootstrap_server(config).await {
        Ok(ctx) => ctx,
        Err(msg) => {
            error!("{}", msg);
            std::process::exit(1);
        }
    };
    let bg_tasks = runtime::tasks::spawn_all(&startup_ctx);
    let app = runtime::router::build_app_router(Arc::clone(&startup_ctx.state));
    let runtime::startup::StartupContext {
        state,
        db_lock,
        ..
    } = startup_ctx;

    let local_addr = listener
        .local_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| state.config.bind_addr.clone());
    info!("サーバー起動完了: http://{}", local_addr);

    let abnormal_exit =
        runtime::lifecycle::serve_and_shutdown(listener, app, state, bg_tasks).await;
    // DBクローズ完了後まで排他ロックを保持してから解放する
    drop(db_lock);
    if abnormal_exit {
        error!("終了処理またはバックグラウンドタスクの異常によりサーバーを非ゼロ終了します");
        std::process::exit(1);
    }
}
