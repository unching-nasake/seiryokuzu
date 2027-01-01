# 開発環境のセットアップ

[← README のクイックスタートに戻る](../README.md#クイックスタート)

## 対応ブラウザ要件

- **必須 API**: **WebGL2**（非対応環境では描画不可）、ES2022、Web Workers、WebSocket に対応したモダンブラウザ（Chrome / Edge / Firefox / Safari 等）
- **任意機能（対応環境で自動有効化）**:
  - `SharedArrayBuffer`（COOP / COEP ヘッダ下でのゼロコピー盤面共有。非対応・非隔離環境では `ArrayBuffer` 転送方式へ自動フォールバック）
  - ブラウザ通知（`Notification` API）
  - バックグラウンド Web Push 通知（Service Worker + `PushManager`）

## 前提環境とセットアップ

- **Rust / Cargo（Edition 2021）**（SQLx 0.9.1 は Rust 1.94.0 以上が必要。最新の stable を推奨）
- **C コンパイラ / リンカ**（デフォルト設定では SQLite をソースから同梱ビルドするため必須）
- **Node.js（LTS 20 以上推奨）/ npm**（`package.json` 上の `engines` 明示なし）
- **OS 側 `libsqlite3` 3.51.3 以上（例外は配布手順の公式 3.50.7）の開発パッケージ + `pkg-config` + libclang**（`sqlite-unbundled` で動的リンクする場合のみ必要。詳細は [ビルド・配信・環境変数ガイド](deployment.md#2-バックエンドビルド) を参照。HTTP クライアントは `rustls-tls` を使用しているため OpenSSL 開発パッケージは不要）

Windows・Linux の既定は SQLite 3.54.1 同梱です。`server/` で `cargo run --locked --bin seiryokuzu-server -- --sqlite-version` を実行すると、サーバーを起動せずインメモリ接続で実バージョンとソース ID を確認できます。動的リンクの場合は同じコマンドの `--bin` の前に `--no-default-features --features sqlite-unbundled` を付けます。OS 付属版が古い場合は同梱ビルドを使用してください。

> 注: 本リポジトリには `Dockerfile` や `compose.yaml` は同梱されていません。コンテナ環境でビルド・運用する場合は、上記前提を満たすベースイメージを各自で構成してください。

## Windows（PowerShell）

1. **Visual Studio Build Tools（C++ によるデスクトップ開発）**:
   ```powershell
   winget install Microsoft.VisualStudio.2022.BuildTools --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   ```
2. **Rustup & Node.js LTS**:
   ```powershell
   winget install Rustlang.Rustup
   winget install OpenJS.NodeJS.LTS
   ```
   インストール後、新しいターミナルを開き直してパスを反映します。

## macOS

1. **Xcode Command Line Tools（C コンパイラ / リンカ）**:
   ```sh
   xcode-select --install
   ```
2. **Rustup & Node.js（Homebrew 利用例）**:
   ```sh
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   brew install node
   ```

## Linux（Ubuntu / Debian）

```sh
sudo apt-get update
sudo apt-get install -y build-essential curl pkg-config
# 動的リンク (--features sqlite-unbundled) を使う場合のみ追加:
# sudo apt-get install -y libsqlite3-dev libclang-dev

# Rustup
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"

# Node.js LTS（NodeSource 例。または nvm / Volta 等を利用）
curl -fsSL https://deb.nodesource.com/setup_lts.x | sudo -E bash -
sudo apt-get install -y nodejs
```

## Linux（Fedora / RHEL 系）

```sh
sudo dnf install -y gcc gcc-c++ make curl pkg-config
# 動的リンク (--features sqlite-unbundled) を使う場合のみ追加:
# sudo dnf install -y sqlite-devel clang-libs

# Rustup
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"

# Node.js（システムパッケージまたは nvm 等を利用）
sudo dnf install -y nodejs npm
```

## Linux（Arch Linux）

```sh
sudo pacman -S --needed base-devel curl pkgconf rustup nodejs npm
# 動的リンク (--features sqlite-unbundled) を使う場合のみ追加:
# sudo pacman -S --needed sqlite clang

rustup default stable
```

ツールを導入したら、[クイックスタート](../README.md#クイックスタート) に進んでください。

### マップ描画が中断された場合

表示中に復旧待ちが15秒続くと再読み込みを案内します。タブを再表示すると待ち時間を数え直します。遅れて復旧した場合は操作を再開できます。ブラウザのコンソールで BoardGLRenderer の警告から描画サイズ・表示モード・復旧の停止段階を確認できます。
