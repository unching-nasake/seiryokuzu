# 勢力図

256色ドット絵＆オンライン陣取りゲームです。Rust バックエンド（`axum` / `sqlx` / SQLite WAL）と TypeScript / WebGL2 / Web Workers フロントエンドで構成されています。

![勢力図 メイン画面](docs/assets/screenshot-main.png)

<details>
<summary>プレイデモ（Tick 進行による勢力拡大の様子）</summary>

![Tick 進行デモ](docs/assets/demo.gif)

</details>

## 主な特徴

- **陣取りとドット絵**: 重ね塗りや包囲で領土を広げ、自勢力のマスには AP を使わずに256色で絵を描けます。
- **勢力と外交**: 他の勢力と開戦・停戦したり、領土の一部を譲ったり、所属する勢力から独立したりできます。
- **シーズンと定期ターン（Tick）**: 自動塗りを設定しておくと、通常の Tick に合わせて領土を広げられます。シーズンの展開はタイムラプスで振り返れます。

初めて遊ぶ方は [機能別の操作ガイド](docs/game-rules.md#操作自動塗り便利機能) をご覧ください。詳しいルール・仕様は [ゲームシステム詳細](docs/game-rules.md) を参照してください。

## 目次

- [主な特徴](#主な特徴)
- [クイックスタート](#クイックスタート)
- [テスト実行](#テスト実行)
- [関連ドキュメント](#関連ドキュメント)
- [ライセンス](#ライセンス)

## クイックスタート

ローカルでホットリロード付きの開発モードを起動します。Rust / Cargo、C コンパイラとリンカ、Node.js（LTS 20 以上推奨）/ npm、WebGL2・ES2022・Web Workers・WebSocket 対応ブラウザが必要です。未導入の場合は [OS 別のセットアップ手順](docs/setup.md) を参照してください。

ターミナルを2つ開き、どちらもリポジトリのルートから始めてください。手順1〜3はターミナル1で実行します。

1. **前提ツールの確認**:
   ```sh
   rustc --version
   cargo --version
   node -v
   npm -v
   ```
2. **フロントエンド依存関係のインストール（初回のみ）**:
   ```sh
   cd client
   npm install
   cd ..
   ```
3. **ターミナル1 — バックエンド起動（ポート `3000`、開発・デバッグ機能有効）**:
   - bash:
     ```sh
     cd server
     SEIRYOKUZU_DEVMODE=1 cargo run
     ```
   - PowerShell:
     ```powershell
     cd server
     $env:SEIRYOKUZU_DEVMODE="1"; cargo run
     ```
4. **ターミナル2 — フロントエンド起動（ポート `5173`、API / WebSocket は `3000` へ自動プロキシ）**:
   ```sh
   cd client
   npm run dev
   ```
5. Vite が表示する URL（通常 `http://localhost:5173`）を開くとプレイできます。

### 管理画面（開発用）

同じ URL の `/admin`（通常 `http://localhost:5173/admin`）を開きます。管理者 ID の初期値は `admin` です。`SEIRYOKUZU_DEVMODE=1` かつ `SEIRYOKUZU_ADMIN_PASS` 未設定の場合に限り、初期パスワードも `admin` です。本番では開発モードを無効にし、[本番用の認証設定](docs/deployment.md#管理者認証セキュリティ本番重要) を確認してください。

> [!WARNING]
> マップ再生成やタイムラプスの保持上限引き下げはデータを削除します。実行前に管理画面から DB バックアップ作成や「HTML保存」を行ってください。詳細は [管理画面の設定](docs/game-rules.md#管理画面の設定) を参照してください。

## テスト実行

[GitHub Actions](.github/workflows/checks.yml) は push とプルリクエスト時にサーバーとクライアントの全通常テスト・ビルドを実行します。ローカルでは各コマンド例をリポジトリのルートから実行してください。

バックエンド:

```sh
cd server
cargo test
cargo build
```

フロントエンド（単体テスト・型チェック＋ビルド確認）:

```sh
cd client
npm test
npm run build
```

デバッグ用シミュレーションスクリプト（回帰テスト）:

```sh
python -m unittest discover -s scripts/tests -p "test_start_debug_sim*.py"
```

## 関連ドキュメント

- [開発環境のセットアップ](docs/setup.md) — ブラウザ要件と Windows・macOS・Linux の導入手順
- [ゲームシステム詳細](docs/game-rules.md) — シーズン・Tick・陣取り・外交・自動塗り・タイムラプスの詳細仕様
- [ビルド・配信・環境変数ガイド](docs/deployment.md) — リリースビルド、単体起動、環境変数一覧、本番公開時の必須前提
- [公開・復旧・監査手順](docs/security-operations.md) — 公開チェックリスト、セッション仕様、バックアップ・復旧訓練、監査ログ
- [脅威モデル](docs/threat-model.md) — 権限ごとの期待動作と回帰テストの対応
- 本番設定・プロキシ設定例: [`.env.example`](.env.example), [`deploy/nginx.conf.example`](deploy/nginx.conf.example), [`deploy/Caddyfile.example`](deploy/Caddyfile.example)
- 開発用シミュレーション起動スクリプト: [`scripts/start_debug_sim.py`](scripts/start_debug_sim.py) — 既存 DB の設定を読み取り専用で参照し、隔離 DB 上でデバッグ環境を起動（詳細は `python scripts/start_debug_sim.py --help`）

## ライセンス

本プロジェクトは [MIT License](LICENSE) のもとで公開されています。
