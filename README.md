# bridge-shellgate

**bridge-shellgate** は、単一の実行バイナリで以下の 4 つの機能を提供するネットワーク・リモート操作ツールです。

1. **フォワードプロキシ（SOCKS5 / HTTP / 単一ポート自動判別）**
   - このアプリが稼働しているサーバからしか到達・名前解決できない内部 Web サービスや社内ネットワークへ、外部のブラウザや `curl` からアクセスできます。
2. **リモートコマンド実行 API（REST / WebSocket）**
   - 外部クライアントから JSON 形式でコマンドを送信し、稼働サーバ上で実行して標準出力・標準エラー・終了コードを取得できます（長時間処理は WebSocket でリアルタイム受信・途中キャンセル可能）。
3. **AI エージェント向け MCP（Model Context Protocol）サーバ**
   - AI クライアントから直接、稼働サーバ上でのコマンド実行・内部 DNS 解決・内部 Web サービスへの HTTP/HTTPS リクエスト・サーバ情報取得を行えます。Streamable HTTP（`POST /mcp`）とローカル `stdio` ブリッジ（`mcp-stdio`）の両方に対応します。
4. **内蔵 Web ダッシュボード**
   - ブラウザで `http://<server>:8080/` を開くだけで、リモートコマンド実行（単発 + 永続 PTY セッション）・ファイル送受信・リアルタイム画面キャプチャ閲覧・サーバ側ネットワーク経由の HTTP/HTTPS クライアント（ブラウザ版 cURL）・DNS 解決診断・接続スニペット確認を行えます。

Linux（musl 静的リンク）・macOS（Intel / Apple Silicon）・Windows の 3 OS（`x86_64` / `aarch64`）で、外部設定ファイル不要の単独バイナリとして動作します。

---

## 利用構成イメージ

```text
[外部クライアント / ブラウザ / curl / AI (MCP)]
                     |
                     |  SOCKS5 / HTTP Proxy / Web Dashboard / API / MCP
                     v
+-----------------------------------------------------+
| 稼働サーバ (Linux / macOS / Windows)                |
|   bridge-shellgate (単独バイナリ)                   |
+--------------------+--------------------------------+
                     |
       +-------------+-------------+
       |                           |
       v                           v
[閉域・内部 Web サービス]    [稼働サーバ OS / シェル]
 (サーバからのみ到達・       (コマンド実行・出力取得)
  名前解決が可能)
```

---

## クイックスタート

### 1. ダウンロードまたはビルドして最小起動

[GitHub Releases](https://github.com/aofusa/bridge-shellgate/releases) からお使いの OS・アーキテクチャ向けバイナリを取得するか、後述のビルド手順で生成してください。

API / MCP / Web ダッシュボードの認証用トークン（`--auth-token` または環境変数 `APP_AUTH_TOKEN`）は必須です。

```bash
./bridge-shellgate --auth-token "your-secret-token"
```

既定ではすべてループバックアドレス（`127.0.0.1`）で待ち受けます。

| 役割 | 既定の待ち受けアドレス | 無効化・変更オプション |
|---|---|---|
| API / MCP / Web ダッシュボード | `127.0.0.1:8080` | `--api-listen` / `--enable-mcp=false` / `--enable-ui=false` |
| SOCKS5 プロキシ | `127.0.0.1:1080` | `--socks5-listen` / `--enable-socks5=false` |
| HTTP プロキシ | `127.0.0.1:3128` | `--http-proxy-listen` / `--enable-http-proxy=false` |
| 単一ポート統合プロキシ | 無効 | `--unified-proxy-listen <addr>` |

### 2. 外部から接続する場合の推奨起動例

外部ネットワークへ公開する場合は、**プロキシ認証（`--proxy-user` / `--proxy-pass`）・TLS（`--tls-cert` / `--tls-key`）・宛先 CIDR 制限（`--allow-cidr` / `--deny-cidr`）** を併用してください。

```bash
export APP_AUTH_TOKEN="strong-random-api-token"
export APP_PROXY_USER="proxyuser"
export APP_PROXY_PASS="strong-proxy-password"

./bridge-shellgate \
  --api-listen 0.0.0.0:8080 \
  --tls-cert /path/to/cert.pem \
  --tls-key /path/to/key.pem \
  --socks5-listen 0.0.0.0:1080 \
  --http-proxy-listen 0.0.0.0:3128 \
  --allow-cidr "10.0.0.0/8,172.16.0.0/12,192.168.0.0/16" \
  --allow-shell
```

- プロキシ認証なしで非ループバック（`0.0.0.0` 等）を待ち受けると起動時に警告が出ます。
- `--tls-cert` と `--tls-key`、`--proxy-user` と `--proxy-pass` は指定する場合どちらもペアで必須です。

---

## 機能ごとの使い方

### 1. Web ダッシュボードを使う

起動後、ブラウザで `http://<server>:8080/`（または `https://<server>:8080/`）を開き、画面右上の入力欄に `--auth-token` で指定したトークンを入力して **Connect** を押します。

- **Terminal**: 稼働サーバ上でコマンドやシェルを実行できます。単発実行（履歴・キャンセル対応）に加え、`--allow-shell` 有効時は切断・再接続しても作業ディレクトリや環境変数が引き継がれる **Persistent Shell Session (PTY)** を利用できます（端末エミュレータを内蔵しており、`vim` や `tmux attach` 等のフルスクリーン TUI 操作・自動リサイズ・補助キー `Ctrl+C` / `Ctrl+B` / `Esc` / `Tab` に対応）。
- **Files**: `--enable-files --files-root <DIR>` 有効時に、ドラッグ&ドロップによるチャンクアップロード（進捗表示付き）・ダウンロード・フォルダ作成・削除を行えます。
- **Screen**: `--enable-screen` 有効時に、稼働サーバのデスクトップ画面を WebSocket 経由でリアルタイム閲覧できます（画質・縮小率・更新間隔の調整、単発スナップショット対応）。
- **HTTP Client (cURL)**: 稼働サーバのネットワーク経由で内部 Web サービスへ `http://` / `https://` リクエストを送信し、ステータス・ヘッダ・ボディ（JSON 整形可）を確認できます。
- **DNS Lookup**: 稼働サーバのネットワーク視点で内部ホスト名の名前解決結果を確認できます。
- **Overview & Snippets**: 稼働 OS・有効プロキシの確認と、`curl --proxy` / `mcp-stdio` の接続コマンド例を表示します。

ダッシュボードを無効化したい場合は `--enable-ui=false`（または `APP_ENABLE_UI=false`）を指定してください。

---

### 2. フォワードプロキシ（内部 Web サービスへのアクセス）

名前解決は稼働サーバ側で行われるため、クライアント側で解決できない内部ホスト名もそのまま指定できます。

#### コマンドライン（`curl`）での利用

```bash
# SOCKS5 プロキシ（リモート DNS 解決: socks5h://）
curl --proxy socks5h://proxyuser:strong-proxy-password@<server>:1080 \
  http://internal-service.local:8000/

# HTTP プロキシ（平文 HTTP / HTTPS CONNECT トンネル）
curl --proxy http://proxyuser:strong-proxy-password@<server>:3128 \
  https://internal-service.local/
```

`--unified-proxy-listen 0.0.0.0:3129` を指定すると、1 つのポートで SOCKS5 と HTTP プロキシの両方を自動判別して受け付けます。

#### Web ブラウザでプロキシを指定して使う

内部 Web サービスを普段のブラウザでそのまま閲覧したい場合、以下の手順でプロキシを指定します。

**Firefox（もっとも簡単・リモート DNS 対応）**

1. 設定画面で「プロキシ」と検索し、**ネットワーク設定 -> 接続設定** を開く。
2. **手動でプロキシを設定する** を選択し、**SOCKS ホスト** に `<server>`、ポートに `1080`、種別に **SOCKS v5** を入力する。
3. 下部の **「SOCKS v5 を使用するときは DNS もプロキシする」** にチェックを入れて OK を押す（内部ドメインをサーバ側で名前解決するために重要）。
   - ※HTTP プロキシ（ポート `3128`）を使う場合は、HTTP プロキシ欄に `<server>` / `3128` を入力し、「HTTPS にもこのプロキシを使用する」にチェックを入れます。

**Google Chrome / Microsoft Edge（コマンドライン起動で一時利用）**

普段のブラウザ設定を汚さず、別ウィンドウだけプロキシ経由で起動できます。

```bash
# Linux / macOS の例（SOCKS5 + リモート DNS）
google-chrome --proxy-server="socks5://<server>:1080" \
  --host-resolver-rules="MAP * ~NOTFOUND , EXCLUDE <server>"

# HTTP プロキシを使う場合
google-chrome --proxy-server="http://<server>:3128"
```

```powershell
# Windows (PowerShell) の例
& "C:\Program Files\Google\Chrome\Application\chrome.exe" `
  --proxy-server="socks5://<server>:1080" `
  --host-resolver-rules="MAP * ~NOTFOUND , EXCLUDE <server>"
```

- ※プロキシ認証（`--proxy-user` / `--proxy-pass`）を有効にしている場合、HTTP プロキシではブラウザ上に認証ダイアログが表示されます。Chrome の SOCKS5 は認証ダイアログ非対応のため、認証付きで Chrome から使う場合は HTTP プロキシ（ポート `3128`）を利用してください。

---

### 3. リモートコマンド実行 API & 診断 API

`/api/v1/*` エンドポイントはすべて `Authorization: Bearer <token>` ヘッダが必要です。

- `POST /api/v1/exec`: 同期コマンド実行（`program`, `args`, `shell`, `cwd`, `env`, `timeout_secs`）。`shell: true` は `--allow-shell` 有効時のみ許可（Unix は `sh -c`、Windows は `cmd.exe /C`）。
- `GET /api/v1/exec/ws`: WebSocket ストリーミング実行。初回テキストフレームに `ExecRequest` JSON を送信すると `stdout` / `stderr` / `exit` / `error` イベントが逐次届き、`{"type":"cancel"}` または切断でプロセスツリーごと停止します。
- `POST /api/v1/http/request`: 稼働サーバ経由で内部 Web サービスへ `http://` / `https://` リクエストを送信（宛先 CIDR ACL 適用）。
- `GET /api/v1/files`, `POST /api/v1/files/upload`, `GET /api/v1/files/download`, `POST /api/v1/files/mkdir`, `DELETE /api/v1/files`: `--enable-files --files-root <DIR>` 有効時のファイル転送 API（パストラバーサル・シンボリックリンク脱出防止、Range ダウンロード対応）。
- `GET /api/v1/screen/capture`, `GET /api/v1/screen/ws`: `--enable-screen` 有効時の単発 JPEG 取得および WebSocket リアルタイム画面配信。
- `GET/POST/DELETE /api/v1/sessions`, `GET /api/v1/sessions/ws`: `--allow-shell` 有効時の永続 PTY シェルセッション管理および双方向操作。
  - ローカルのシェル端末から直接接続したい場合は、同じバイナリの `attach` サブコマンドを利用できます（`Ctrl+]` でデタッチ、リモート側のセッションは生存継続）。
    ```bash
    # 新規セッションを作成して接続
    ./bridge-shellgate attach --url http://<server>:8080 --token "your-secret-token" --name work1
    # 既存セッションへ再接続
    ./bridge-shellgate attach --url http://<server>:8080 --token "your-secret-token" --id work1
    ```
- `POST /api/v1/auth/ws-ticket`: ブラウザ WebSocket 接続用の短命ワンタイムチケット発行。
- `GET /api/v1/dns/resolve?host=<host>&port=<port>`: サーバ側名前解決診断。
- `GET /api/v1/info`: 稼働 OS・アーキテクチャ・有効プロキシ・設定上限の取得。
- `GET /healthz`: 認証不要のヘルスチェック（`{"status":"ok"}`）。

```bash
curl -X POST http://<server>:8080/api/v1/exec \
  -H "Authorization: Bearer your-secret-token" \
  -H "Content-Type: application/json" \
  -d '{"program":"uname","args":["-a"]}'
```

---

### 4. AI エージェント（MCP）からの利用

既定で `POST /mcp`（Streamable HTTP / JSON-RPC 2.0、Bearer 認証必須）が有効です。

| ツール名 | 内容 |
|---|---|
| `exec_command` | 稼働サーバ上でコマンドを実行し、`stdout` / `stderr` / `exit_code` を返却 |
| `dns_resolve` | 稼働サーバのネットワーク視点でホスト名を名前解決 |
| `proxy_http_request` | 稼働サーバから内部 Web サービスへ `http://` / `https://` リクエストを実行（宛先 CIDR ACL 適用、`insecure_tls` 対応） |
| `server_info` | 稼働サーバの OS・アーキテクチャ・有効プロキシ・コマンド実行上限を返却 |

#### Streamable HTTP 対応 MCP クライアント
- Endpoint URL: `http://<server>:8080/mcp`（または `https://<server>:8080/mcp`）
- Header: `Authorization: Bearer your-secret-token`

#### stdio 専用 MCP クライアント（`mcp-stdio` ブリッジ）
ローカルの `stdio` 接続のみ対応する MCP クライアント（Claude Desktop 等）からは、同じバイナリの `mcp-stdio` サブコマンドでリモートサーバへ接続できます（`http://`・`https://` 両対応、自己署名証明書向けに `--ca-cert <path>` / `--insecure` に対応）。

```json
{
  "mcpServers": {
    "bridge-shellgate": {
      "command": "/path/to/bridge-shellgate",
      "args": [
        "mcp-stdio",
        "--url", "https://<server>:8080/mcp",
        "--token", "your-secret-token",
        "--ca-cert", "/path/to/ca.pem"
      ]
    }
  }
}
```

---

## 主な起動オプション・環境変数

| オプション | 環境変数 | 既定値 | 説明 |
|---|---|---|---|
| `--api-listen` | `APP_API_LISTEN` | `127.0.0.1:8080` | API / MCP / Web UI 待受アドレス |
| `--tls-cert` / `--tls-key` | `APP_TLS_CERT` / `APP_TLS_KEY` | なし | API / MCP / Web UI の TLS 証明書・秘密鍵 |
| `--enable-socks5` | `APP_ENABLE_SOCKS5` | `true` | SOCKS5 プロキシ有効化 |
| `--socks5-listen` | `APP_SOCKS5_LISTEN` | `127.0.0.1:1080` | SOCKS5 待受アドレス |
| `--enable-http-proxy` | `APP_ENABLE_HTTP_PROXY` | `true` | HTTP プロキシ有効化 |
| `--http-proxy-listen` | `APP_HTTP_PROXY_LISTEN` | `127.0.0.1:3128` | HTTP プロキシ待受アドレス |
| `--unified-proxy-listen` | `APP_UNIFIED_PROXY_LISTEN` | なし | SOCKS5/HTTP 自動判別の単一ポート |
| `--auth-token` | `APP_AUTH_TOKEN` | **必須** | API / MCP / Web UI 用 Bearer トークン |
| `--proxy-user` / `--proxy-pass` | `APP_PROXY_USER` / `APP_PROXY_PASS` | なし | プロキシ認証のユーザ名・パスワード |
| `--allow-cidr` | `APP_ALLOW_CIDR` | なし（全許可） | プロキシ宛先の許可 CIDR（カンマ区切り） |
| `--deny-cidr` | `APP_DENY_CIDR` | なし | プロキシ宛先の拒否 CIDR（`allow` より優先） |
| `--allow-shell` | `APP_ALLOW_SHELL` | `false` | `shell: true` 実行の許可 |
| `--pty-env-mode` | `APP_PTY_ENV_MODE` | `clean` | 永続 PTY セッションの環境初期化モード（`clean`: クリーン環境 + ログインシェル / `inherit`: 親環境継承 + `TMUX` 等衝突変数除去） |
| `--enable-mcp` | `APP_ENABLE_MCP` | `true` | `POST /mcp` の有効化 |
| `--enable-ui` | `APP_ENABLE_UI` | `true` | Web ダッシュボード（`GET /`）の有効化 |
| `--enable-files` | `APP_ENABLE_FILES` | `false` | ファイル転送 API（`/api/v1/files/*`）の有効化 |
| `--files-root` | `APP_FILES_ROOT` | なし | ファイル転送の許可ルートディレクトリ（`--enable-files` 時は必須） |
| `--max-file-bytes` | `APP_MAX_FILE_BYTES` | `104857600` | ファイル転送 1 ファイルの最大サイズ（バイト） |
| `--enable-screen` | `APP_ENABLE_SCREEN` | `false` | 画面キャプチャ（`/api/v1/screen/*`）の有効化 |
| `--screen-min-interval-ms` | `APP_SCREEN_MIN_INTERVAL_MS` | `200` | 連続キャプチャの最小間隔（ミリ秒） |
| `--screen-default-quality` | `APP_SCREEN_DEFAULT_QUALITY` | `70` | 既定 JPEG 画質（1〜100） |
| `--screen-default-scale` | `APP_SCREEN_DEFAULT_SCALE` | `75` | 既定縮小率（10〜100%） |
| `--exec-timeout-secs` | `APP_EXEC_TIMEOUT_SECS` | `60` | コマンド実行タイムアウト上限（秒） |
| `--max-output-bytes` | `APP_MAX_OUTPUT_BYTES` | `1048576` | 出力・HTTP ボディの最大保持バイト数 |

全オプションは `./bridge-shellgate --help` および `./bridge-shellgate mcp-stdio --help` で確認できます。

---

## ビルド手順

### 1. 手動でのネイティブビルド（Linux / macOS / Windows）

前提: Rust ツールチェーン（`rustup` / `cargo`）、および CMake・C コンパイラ（Linux は `build-essential cmake`、macOS は Xcode Command Line Tools + `cmake`、Windows は Visual Studio Build Tools + `cmake`）。

```bash
# テスト実行
cargo test --locked

# 配布用最適化ビルド（strip + thin LTO）
cargo build --profile dist --locked
```

生成先:
- Linux / macOS: `target/dist/bridge-shellgate`
- Windows: `target\dist\bridge-shellgate.exe`

Linux で musl 静的リンクバイナリを手動ビルドする場合:

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --profile dist --target x86_64-unknown-linux-musl --locked
```

### 2. Docker を使った 3 OS 向けクロスビルド

Linux ホスト上の Docker から、以下の 3 OS x 2 アーキテクチャの単独配布バイナリを生成できます。

- **Linux (musl 静的リンク)**: `x86_64-unknown-linux-musl` / `aarch64-unknown-linux-musl`
- **Windows (MSVC 静的 CRT)**: `x86_64-pc-windows-msvc` / `aarch64-pc-windows-msvc`
- **macOS (Darwin)**: `universal2-apple-darwin`（`x86_64` + `aarch64`）/ 各単体ターゲット

詳細なビルドコマンドと成果物の取り出し手順は [docker/README.md](docker/README.md) を参照してください。Linux バイナリは `epoll` ベースで動作するため、Docker コンテナの既定 seccomp 環境でも追加の権限オプションなしでそのまま稼働します。

---

## セキュリティ上の注意

- 本アプリはリモートからコマンドを実行できる強力なツールです。十分に長いランダムな `--auth-token` を設定し、インターネット等へ直接露出させないでください（VPN / 踏み台 / TLS 併用を推奨）。
- `--allow-shell`、`--enable-files`、`--enable-screen` はいずれも既定無効です。必要な場合のみ明示的に有効化し、`--files-root` には専用ディレクトリを指定してください。
- 画面キャプチャを Windows で使う場合は、SSH サービス等の非対話型セッションではなく、デスクトップにログオン済みの対話型セッションから起動してください。macOS では「画面収録」権限が必要です。
- 意図しない内部ネットワークやクラウドメタデータ IP（`169.254.169.254/32` 等）へのアクセスを防ぐため、`--allow-cidr` / `--deny-cidr` の設定を推奨します。

## ライセンス

このアプリケーションは、次のどちらかを選んで利用できます。

- Apache License, Version 2.0（[LICENSE-APACHE](LICENSE-APACHE)）
- MIT License（[LICENSE-MIT](LICENSE-MIT)）
