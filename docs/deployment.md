# ビルド・配信・環境変数ガイド

[← README に戻る](../README.md)

本番・リリース用のビルド、単体起動、環境変数、公開時の必須前提をまとめたガイドです。ローカル開発モードでの起動は [README のクイックスタート](../README.md#クイックスタート) を、公開チェックリスト・復旧訓練・監査手順は [公開・復旧・監査手順](security-operations.md) を参照してください。

## 目次

- [リリースビルド](#リリースビルド)
- [本番・リリース起動（フロントエンド同時配信）](#本番リリース起動フロントエンド同時配信)
- [環境変数](#環境変数)
- [本番公開時の必須前提](#本番公開時の必須前提)

## リリースビルド

各コマンド例はリポジトリのルートから実行してください。前提ツールの導入手順は [開発環境のセットアップ](setup.md) を参照してください。

### 1. フロントエンドビルド

```sh
cd client
npm install
npm run build
```

`npm run build` は型チェック（`tsc --noEmit`）・本体ビルド・スタンドアロンタイムラプスビューア（`timelapse-viewer.iife.js`）のビルドを連続実行します。

### 2. バックエンドビルド

```sh
cd server
cargo build --release --locked
```

Linux 本番環境等で OS 側の `libsqlite3` を動的リンクする場合は、フィーチャーを切り替えてビルドします（`libsqlite3` 開発パッケージ、`pkg-config`、bindgen 用の libclang が必要です）。

```sh
cd server
cargo build --release --locked --no-default-features --features sqlite-unbundled
```

#### SQLite の確認

[WAL-reset による破損](https://sqlite.org/wal.html#the_wal_reset_bug) は [3.51.3](https://sqlite.org/releaselog/3_51_3.html) で修正されました。既定は SQLx 0.9.1 と libsqlite3-sys 0.40.0 を完全一致で固定し、[SQLite 3.54.1 の公式ソース ID](https://sqlite.org/releaselog/3_54_1.html) と照合します。更新時は `Cargo.lock`、`server/src/db/sqlite_version.rs`、回帰テストを一緒に確認してください。DB スキーマは v34 です。

`server/` でビルドした配布対象そのものに対し、実行先と同じライブラリ検索環境で確認します。診断は設定読込・ポート確保・ファイル DB 接続より前にインメモリ接続だけで終了します。通常起動時にも同じ検査を行い、不一致なら終了コード 1 で停止します。

```sh
cargo tree --locked -i libsqlite3-sys
./target/release/seiryokuzu-server --sqlite-version
# Windows では .\target\release\seiryokuzu-server.exe --sqlite-version
```

- 既定の期待値は `SQLite 3.54.1 link_feature=sqlite-bundled source_id=2026-10-16 14:45:20 555e07ef33f69a0957d24d8e555b702464a131d6f1607f4c3c1e4551e8e6ca76`。`link_feature` は Cargo の選択で、実際の外部依存は Linux の `ldd` で確認します。既定ビルドでは `LIBSQLITE3_SYS_USE_PKG_CONFIG` による外部リンク強制を拒否します。
- `sqlite-unbundled` では `link_feature=sqlite-unbundled` と 3.51.3 以上を確認します。Linux では `ldd` で解決先を調べ、配布元の修正情報とソース ID を照合してください。OS の sqlite3 CLI の版だけでは判定できません。例外は [公式 3.50.7](https://sqlite.org/src/info/c7facf7ac58d2cda) とソース ID `2026-03-05 01:44:06 c7facf7ac58d2cdac619a2da838c5fd5c5270f52b3458c7881b5a4fca1ca4791` の組だけです。公式修正版 3.44.6 は libsqlite3-sys 0.40.0 が pkg-config に要求する最低版 3.45.3 を満たさないので対象外です。

v34 への移行で統合戦争の保存トリガーを置換し、履歴・名簿を JSON 配列で保存します。既存の配列・文字列形式は変換せずに読み取ります。文字列形式に非対応の旧版は v34 を開けません。更新前にバックアップを保全し、切り戻し時は更新前のコピーを隔離環境で検証してください。user_version の手動引き下げは禁止です。

#### 旧版 DB の復元検証

親コミット `1afa198bf5eb8af26eaf0308fb2c8f5f7e785cb4` を含むチェックアウトで、リポジトリルートから `python server/compat/verify_legacy.py` を実行します。旧版を一時ディレクトリでビルドし、SQLite 3.46.0 の実接続で作ったゲーム DB を正常に閉じてから、新版の起動処理、通常 Tick・決算、バックアップ復元、再起動まで検証します。テストは生成元の盤面・開発度・解凍した初期録画とも照合します。通常の `cargo test` ではこの検証は ignored です。専用手順は fixture 不足やテスト件数ゼロで失敗します。

GCE 向けは依存変更後に `-SkipBuild` を使わず再ビルドします。以下はデプロイを伴わない検証例です。Windows の PowerShell で出した SHA-256 と隔離 Linux 上の SHA-256 が一致し、診断が上記の同梱版を示し、`ldd` に外部 SQLite がないことを確認してから配布します。

```powershell
cd server
cargo zigbuild --release --locked --target x86_64-unknown-linux-gnu.2.36 --bin seiryokuzu-server --target-dir target
Get-FileHash -Algorithm SHA256 target/x86_64-unknown-linux-gnu/release/seiryokuzu-server
```

```sh
# 配布前に必須。隔離 Linux でリポジトリルートから、ビルド側で記録した SHA-256 を指定
bash server/compat/check-gce.sh /path/to/seiryokuzu-server "$EXPECTED_SHA256"
```

### 3. 生成バイナリ・成果物の出力先

| 種別                       | プラットフォーム | 出力パス（リポジトリルート基準）                    |
| :------------------------- | :--------------- | :-------------------------------------------------- |
| バックエンド（リリース）   | Windows          | `server/target/release/seiryokuzu-server.exe`       |
| バックエンド（リリース）   | Linux / macOS    | `server/target/release/seiryokuzu-server`           |
| バックエンド（デバッグ）   | Windows          | `server/target/debug/seiryokuzu-server.exe`         |
| バックエンド（デバッグ）   | Linux / macOS    | `server/target/debug/seiryokuzu-server`             |
| フロントエンド静的ファイル | 全 OS 共通       | `client/dist/`（`timelapse-viewer.iife.js` を含む） |

> バックエンドバイナリはフロントエンド静的ファイルをバイナリ内部へ埋め込まず、実行時に `SEIRYOKUZU_STATIC_DIR`（デフォルト `../client/dist`）から配信します。

## 本番・リリース起動（フロントエンド同時配信）

`server/` ディレクトリから `cargo run --release` で起動する場合:

```sh
cd server
cargo run --release
```

ビルド済みバイナリを直接起動する場合（デフォルトの `SEIRYOKUZU_DB_PATH=data/seiryokuzu.db`・`SEIRYOKUZU_STATIC_DIR=../client/dist` はカレントディレクトリ基準の相対パスで解決されるため、`server/` からの実行、または環境変数での明示指定が必要です）:

- **Linux / macOS（`server/` から実行）**:
  ```sh
  cd server
  ./target/release/seiryokuzu-server
  ```
- **Windows PowerShell（`server/` から実行）**:
  ```powershell
  cd server
  .\target\release\seiryokuzu-server.exe
  ```
- **任意ディレクトリから起動する場合（例）**:
  ```sh
  SEIRYOKUZU_STATIC_DIR=/opt/seiryokuzu/dist \
  SEIRYOKUZU_DB_PATH=/var/lib/seiryokuzu/seiryokuzu.db \
  /opt/seiryokuzu/seiryokuzu-server
  ```

起動後、既定の設定ではブラウザで `http://127.0.0.1:3000` を開くとプレイでき、管理画面は `http://127.0.0.1:3000/admin` から利用できます。

## 環境変数

サーバーは `.env` ファイルを自動読み込みしないため、シェル環境変数・`systemd` の `EnvironmentFile`・コンテナ設定等で注入してください（本番設定サンプル: [`.env.example`](../.env.example)）。

### 基本設定・DB

| 変数名                  | デフォルト値         | 説明                                                         |
| :---------------------- | :------------------- | :----------------------------------------------------------- |
| `SEIRYOKUZU_BIND_ADDR`  | `127.0.0.1:3000`     | サーバー待受アドレス                                         |
| `SEIRYOKUZU_DB_PATH`    | `data/seiryokuzu.db` | SQLite DB ファイルパス                                       |
| `SEIRYOKUZU_STATIC_DIR` | `../client/dist`     | フロントエンド静的ファイルディレクトリ（本番同時配信時は `index.html` の読込成功が起動・`/readyz` に必須。意図的な API 専用起動時は空文字 `""` を明示） |
| `SEIRYOKUZU_DEVMODE`    | `0`                  | 本番では必ず無効。`1` で開発パネルとデバッグ機能を限定有効化 |
| `SEIRYOKUZU_MAP_SEED`   | ランダム             | 地形プロシージャル生成シード値                               |

### 管理者認証・セキュリティ（本番重要）

| 変数名                            | デフォルト値 | 説明                                                                                                                                                  |
| :-------------------------------- | :----------- | :---------------------------------------------------------------------------------------------------------------------------------------------------- |
| `SEIRYOKUZU_ADMIN_ID`             | `admin`      | 管理者ページ (`/admin`) ログイン ID                                                                                                                   |
| `SEIRYOKUZU_ADMIN_PASS`           | 未設定       | 未指定時（`SEIRYOKUZU_DEVMODE=0`）は管理者ログイン無効（`SEIRYOKUZU_DEVMODE=1` のみ `admin`）。本番運用時は必ず 12 文字以上の強固な値を設定すること   |
| `SEIRYOKUZU_COOKIE_SECURE`        | 自動         | 未指定時は `SEIRYOKUZU_BIND_ADDR` が `127.0.0.1:` / `localhost:` / `[::1]:` 以外、または `SEIRYOKUZU_TRUST_PROXY=1` なら `1`。HTTPS 運用時は `1` 推奨 |
| `SEIRYOKUZU_ALLOWED_ORIGINS`      | 未設定       | 追加許可するオリジン（カンマ区切り、任意）。本番で `SEIRYOKUZU_COOKIE_SECURE=1` の場合、HTTP が含まれると起動を拒否します。                           |
| `SEIRYOKUZU_INVITE_CODE`          | 未設定       | 設定時は新規登録時に一致する招待コードが必要                                                                                                          |
| `SEIRYOKUZU_TURNSTILE_SITE_KEY`   | 未設定       | 新規登録時の Cloudflare Turnstile に使う公開サイトキー                                                                                                |
| `SEIRYOKUZU_TURNSTILE_SECRET_KEY` | 未設定       | サーバーで登録時のトークンを検証するための秘密キー                                                                                                    |

Turnstile を有効にするには両方のキーを設定します。両方とも未設定なら無効です。片方だけ設定すると、本番モードでは起動に失敗し、開発モードでは警告を出して Turnstile を無効にします。

### リバースプロキシ設定

| 変数名                          | デフォルト値           | 説明                                                                                                                                   |
| :------------------------------ | :--------------------- | :------------------------------------------------------------------------------------------------------------------------------------- |
| `SEIRYOKUZU_TRUST_PROXY`        | `0`                    | リバースプロキシ背後で転送ヘッダを信頼する場合のみ `1`                                                                                 |
| `SEIRYOKUZU_TRUSTED_PROXIES`    | `127.0.0.1/32,::1/128` | `SEIRYOKUZU_TRUST_PROXY=1` 時に転送ヘッダを信頼するプロキシ IP/CIDR（カンマ区切り）                                                    |
| `SEIRYOKUZU_PROXY_IP_HEADER`    | `auto`                 | 本番で転送を信頼する場合は前段で上書きするヘッダの明示が必須（開発用の `auto` / `x-forwarded-for` / `x-real-ip` / `cf-connecting-ip`） |
| `SEIRYOKUZU_PROXY_TRUSTED_HOPS` | `1`                    | `X-Forwarded-For` 右端からの信頼ホップ数（`1..=10`）                                                                                   |

### 登録制限・DB 運用・バックアップ

| 変数名                                   | デフォルト値          | 説明                                                                                                                                                        |
| :--------------------------------------- | :-------------------- | :---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `SEIRYOKUZU_MAX_USERS_PER_SEASON`        | `2000`                | シーズンあたりの最大登録ユーザー数（`0` で無制限）                                                                                                          |
| `SEIRYOKUZU_REGISTER_DAILY_LIMIT_PER_IP` | `10`                  | IP（IPv6 は `/64` 単位）ごとの登録枠。設定値を容量とし、24時間で同数を連続補充する（`10` なら満杯から10件分、以後平均144分に1件分。`0` でこの制限を無効化） |
| `SEIRYOKUZU_DB_SYNCHRONOUS`              | `normal`              | SQLite の `PRAGMA synchronous` 設定（`normal` / `full`。不正値・非 UTF-8 値は起動エラー）                                                                   |
| `SEIRYOKUZU_BACKUP_DIR`                  | `<db_path親>/backups` | オンライン DB バックアップ保存先ディレクトリ                                                                                                                |
| `SEIRYOKUZU_BACKUP_INSTANCE_ID`          | 未設定                | バックアップ世代を環境ごとに分離する明示 ID（未指定時は DB 親ディレクトリの `.seiryokuzu_deploy_id` を自動利用）                                            |
| `SEIRYOKUZU_BACKUP_INTERVAL_HOURS`       | `0`                   | 自動バックアップ間隔（時間、`0..=8760`、`0` で無効。範囲外・非数値・非 UTF-8 値は起動エラー）                                                              |
| `SEIRYOKUZU_BACKUP_KEEP`                 | `7`                   | 保持する最大世代数（`1..=100`、`101` 以上は警告の上 `100`、`0`/非数値は `7`）。自動削除は Unix のみ実行。詳細は後述 |

### 監視・Web Push・パフォーマンス・ログ設定

| 変数名                          | デフォルト値                      | 説明                                                                                                                         |
| :------------------------------ | :-------------------------------- | :--------------------------------------------------------------------------------------------------------------------------- |
| `SEIRYOKUZU_METRICS_TOKEN`      | 未設定                            | 設定時は `GET /metrics` への `Authorization: Bearer <token>` アクセスを許可                                                  |
| `SEIRYOKUZU_VAPID_PUBLIC_KEY`   | 自動生成                          | Web Push 用 VAPID 公開鍵（非圧縮 SEC1 65B Base64URL。未設定時は自動生成して SQLite DB に永続化）                             |
| `SEIRYOKUZU_VAPID_PRIVATE_KEY`  | 自動生成                          | Web Push 用 VAPID 秘密鍵（P-256 32B スカラー Base64URL、`PUBLIC_KEY` とペア指定。未設定時は自動生成して SQLite DB に永続化） |
| `SEIRYOKUZU_VAPID_SUBJECT`      | `mailto:noreply@seiryokuzu.local` | VAPID `sub` クレーム（`mailto:` または `https://`）                                                                          |
| `SEIRYOKUZU_PUSH_ALLOWED_HOSTS` | 未設定                            | 標準ブラウザ以外の Web Push 配信先を追加許可するホスト一覧（カンマ区切り、完全一致または `.` 始まりでサフィックス一致）      |
| `SEIRYOKUZU_DISABLE_PUSH`       | `0`                               | `1` で Web Push 配信ワーカーと送信キュー投入を抑止（復旧訓練・隔離検証環境での誤送信防止用）                                 |
| `SEIRYOKUZU_RAYON_THREADS`      | 自動算出                          | CPU 並列処理 (Rayon) スレッド数（`1..=64`。未指定時は `RAYON_NUM_THREADS` を優先、両方未指定なら利用可能コア数から自動算出） |
| `RUST_LOG`                      | `info,sqlx=warn`                  | ログ出力レベル・フィルタ（`tracing-subscriber` の `EnvFilter` 形式）                                                         |

## 本番公開時の必須前提

リリースごとに [公開チェックリスト](security-operations.md#公開チェックリスト) を確認してください。復旧訓練や監査ログの保管手順も同じ文書にあります。権限ごとの期待動作は [脅威モデル](threat-model.md) にまとめています。

- **転送元 IP の設定**: `SEIRYOKUZU_TRUST_PROXY=1` の場合、本番では `auto` のまま起動できません。開発時の `auto` は `X-Forwarded-For` があれば `X-Real-IP` より優先します。前段が `X-Real-IP` だけを上書きする場合は開発時も `SEIRYOKUZU_PROXY_IP_HEADER=x-real-ip` を指定し、外部から届いた未検証の転送ヘッダを破棄してください。誤設定すると IP 単位の制限や記録が正しく機能しません。
- **リバースプロキシ必須**: 外部公開時は前段に Nginx / Caddy 等のリバースプロキシを配置し、以下を実施してください（設定例: [`deploy/nginx.conf.example`](../deploy/nginx.conf.example), [`deploy/Caddyfile.example`](../deploy/Caddyfile.example), [`.env.example`](../.env.example)）。
  - TLS 終端・Slowloris 対策・同時接続数制限、および `/admin`・`/api/admin/*` への IP/VPN アクセス制限を行う。
  - Nginx / Caddy で `X-Real-IP` を渡す場合、サーバーは `.env` を自動読込しないため、`SEIRYOKUZU_TRUST_PROXY=1`・`SEIRYOKUZU_TRUSTED_PROXIES`（接続元プロキシの IP/CIDR）・`SEIRYOKUZU_PROXY_IP_HEADER=x-real-ip` を必ずセットで注入する（転送元信頼が無効だと全員がプロキシ IP 扱いとなり、11本目以降の同時 WebSocket 接続が拒否されます）。
  - [`deploy/Caddyfile.example`](../deploy/Caddyfile.example) 単体では Nginx の `limit_conn` のような IP 単位の同時接続数制限を満たさないため、必要なら前段の L4/ファイアウォール制限や接続制限モジュールを併用する。
- **COOP / COEP ヘッダと `SharedArrayBuffer`**: バックエンドと開発用 Vite サーバーは `Cross-Origin-Opener-Policy: same-origin` を付与します。`Cross-Origin-Embedder-Policy` はバックエンドでは通常 `require-corp`、Turnstile 有効時は `credentialless` です。Vite は常に `credentialless` を使います。リバースプロキシや CDN 側でこれらを削除・上書きせずそのまま透過させてください。なお、ヘッダが欠落した場合や `SharedArrayBuffer` 非対応環境でも、クライアントは通常の `ArrayBuffer` 転送方式へ自動フォールバックして動作します。
- **DB / バックアップ配置の制約**: `SEIRYOKUZU_STATIC_DIR` 配下に DB ファイルやバックアップディレクトリを置くと、本番モード（`SEIRYOKUZU_DEVMODE=0`）では静的配信による漏洩防止のため起動エラーで拒否されます。また、同一 DB に対するサーバーバイナリの更新・切り戻しでは、旧版と新版を混在起動せず必ず全プロセスを停止してから起動してください。なお、SQLite スキーマ版（`SCHEMA_VERSION`）が上がる更新後は旧バイナリで同一 DB を開けないため（起動前検査で拒否されます）、更新前に必ずバックアップを取得し、切り戻し時は更新前バックアップから DB を復元してください。
### 環境識別子 (`.seiryokuzu_deploy_id`) とバックアップの保全・確認

- **世代の分離**: 定期・手動バックアップは DB 内の所有元 ID、環境識別子、正規化した DB パスの組み合わせで世代を分離します。環境識別子には `SEIRYOKUZU_BACKUP_INSTANCE_ID` を優先し、未指定時は DB の実体親ディレクトリに自動生成する `.seiryokuzu_deploy_id` を使います。別環境にコピーせず各環境で保持してください。
  - 明示 ID が有効でも旧識別子ファイルを読み取れない場合、一覧には警告が出ます。現行分と判別できる旧形式は表示し、照合できない旧 16 桁タグのファイルは表示も自動削除もしません。
- **旧形式バックアップと復元**: スコープ ID 導入前の旧形式バックアップ（`seiryokuzu_backup_YYYYMMDD_HHMMSS_mmm.db`）および帰属不明なファイルは自動削除されません。`SEIRYOKUZU_BACKUP_DIR` と `.seiryokuzu_deploy_id` を定期的に確認し、不要な旧世代は復元不要であることを確認して手動退避・削除してください。復元時は保管先の外へ通常の DB ファイル名（例: `seiryokuzu.db`）でコピーしてから起動します。
- **権限保護の範囲**: Unix 系 OS では新規作成した専用ディレクトリに `0700`、公開前の一時ファイルに `0600` を設定します（`0600` 設定に失敗した場合は公開・世代整理を行わず既存バックアップを保持）。Windows 等の非 Unix 環境では POSIX 権限ビットが適用されないため、NTFS ACL を運用側で制限してください。
- **Windows の保存先**: 先に運用側で保存先を作成してください。定期バックアップは未作成・未同期の保存先へのコピーを保留します。手動作成でアプリが新設した保存先が未確定になった場合は、別の保存先を事前作成して `SEIRYOKUZU_BACKUP_DIR` を切り替え、再起動してください。

| 状態・コード | 状況と対応 |
| --- | --- |
| `backup_pre_publish_failed` | 公開前の失敗。新しいコピーは公開されません（環境識別子の確保失敗時はコピー自体を開始しません）。ログで識別子と保存先を確認してください。 |
| `backup_post_publish_failed` / `partial_reason=protection_commit_failed` | 公開後の失敗。未確定コピーが残る可能性があります。旧世代を保持し、原因を解消してから新しく作成してください（整理のみの再試行では確定しません）。 |
| `can_retry_rotation=true` | Unix 環境で作成・保護情報の確定後に、自動削除（整理）だけが失敗した状態です。整理を再試行できます。 |
| `partial=false` / `auto_prune_applied=false` | Windows 等で作成は成功したが自動整理を見送った状態です。再作成は不要です。`auto_prune_skipped_reason` を確認し、不要な旧世代を手動で整理してください。 |
- **FD 上限 (`nofile`)**: WebSocket 最大 2,000 接続を受け付けるため、本番環境では `LimitNOFILE=65536` 相当の引き上げが必要です。
- **運用監視エンドポイント**: `GET /healthz`（プロセス・バックグラウンドタスク生存）、`GET /readyz`（受入可否・SQLite 疎通）、`GET /metrics`（Prometheus 形式、管理者認証または `SEIRYOKUZU_METRICS_TOKEN` 必須）を利用できます。
