# bridge-shellgate

**bridge-shellgate** は、単一の実行バイナリで以下の 3 つの機能を提供するネットワーク・リモート操作ツールです。

1. **フォワードプロキシ（SOCKS5 / HTTP / 単一ポート自動判別）**
   - このアプリが稼働しているサーバからしか到達・名前解決できない内部 Web サービスや社内ネットワークへ、外部クライアントからアクセスできます。
2. **リモートコマンド実行 API（REST / WebSocket）**
   - 外部クライアントから JSON 形式でコマンドを送信し、稼働サーバ上で実行して標準出力・標準エラー・終了コードを取得できます（長時間処理は WebSocket でリアルタイム受信・途中キャンセル可能）。
3. **AI エージェント向け MCP（Model Context Protocol）サーバ**
   - AI クライアントから直接、稼働サーバ上でのコマンド実行・内部 DNS 解決・内部 Web サービスへの HTTP リクエスト・サーバ情報取得を行えます。Streamable HTTP（`POST /mcp`）とローカル `stdio` ブリッジ（`mcp-stdio`）の両方に対応します。

Linux（musl 静的リンク）・macOS（Intel / Apple Silicon）・Windows の 3 OS（`x86_64` / `aarch64`）で、外部設定ファイル不要の単独バイナリとして動作します。

---

## 利用構成イメージ

```text
[外部クライアント / ブラウザ / curl / AI (MCP)]
                     |
                     |  SOCKS5 / HTTP Proxy / REST API / WebSocket / MCP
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

### 1. ローカルでの最小起動

API / MCP 認証用のトークン（`--auth-token` または環境変数 `APP_AUTH_TOKEN`）は必須です。

```bash
./bridge-shellgate --auth-token "your-secret-token"
```

既定ではすべてループバックアドレス（`127.0.0.1`）で待ち受けます。

| 役割 | 既定の待ち受けアドレス | 無効化・変更オプション |
|---|---|---|
| API / MCP サーバ | `127.0.0.1:8080` | `--api-listen` / `--enable-mcp=false` |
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

### 1. フォワードプロキシ（内部 Web サービスへのアクセス）

名前解決は稼働サーバ側で行われるため、クライアント側で解決できない内部ホスト名もそのまま指定できます。

**SOCKS5 プロキシ（リモート DNS 解決: `socks5h://`）**

```bash
curl --proxy socks5h://proxyuser:strong-proxy-password@<server>:1080 \
  http://internal-service.local:8000/
```

**HTTP プロキシ（平文 HTTP / HTTPS `CONNECT` トンネル）**

```bash
# 平文 HTTP
curl --proxy http://proxyuser:strong-proxy-password@<server>:3128 \
  http://internal-service.local:8000/

# HTTPS（CONNECT トンネル）
curl --proxy http://proxyuser:strong-proxy-password@<server>:3128 \
  https://internal-service.local/
```

**単一ポート自動判別（`--unified-proxy-listen`）**

`--unified-proxy-listen 0.0.0.0:3129` を指定すると、1 つのポートで SOCKS5 と HTTP プロキシの両方を自動判別して受け付けます。

---

### 2. リモートコマンド実行 API & DNS 解決診断 API

`/api/v1/*` エンドポイントはすべて `Authorization: Bearer <token>` ヘッダが必要です。

#### 同期コマンド実行（`POST /api/v1/exec`）

```bash
curl -X POST http://<server>:8080/api/v1/exec \
  -H "Authorization: Bearer your-secret-token" \
  -H "Content-Type: application/json" \
  -d '{
    "program": "uname",
    "args": ["-a"],
    "shell": false,
    "timeout_secs": 15
  }'
```

レスポンス例:

```json
{
  "exit_code": 0,
  "stdout": "Linux server 6.8.0 ...\n",
  "stderr": "",
  "timed_out": false,
  "truncated": false,
  "duration_ms": 18
}
```

- `shell: true` を指定すると、Linux / macOS では `sh -c`、Windows では `cmd.exe /C` で実行します（サーバ起動時に `--allow-shell` が指定されている場合のみ許可、未指定時は `403 Forbidden`）。
- タイムアウトやキャンセル時は、子プロセスだけでなく孫プロセスを含むプロセスツリーごと停止・回収します。

#### ストリーミング実行（`GET /api/v1/exec/ws`）

WebSocket 接続後、最初のテキストフレームで `POST /api/v1/exec` と同じ形式の JSON を送信すると、以下のイベントが逐次届きます。

- `{"type": "stdout", "data": "..."}`
- `{"type": "stderr", "data": "..."}`
- `{"type": "exit", "exit_code": 0, "timed_out": false, "duration_ms": 1240}`
- `{"type": "error", "message": "..."}`

実行中に `{"type": "cancel"}` を送信するか接続を閉じると、サーバ側のコマンド実行を即座に中断します。

#### サーバ側 DNS 解決診断（`GET /api/v1/dns/resolve`）

```bash
curl -H "Authorization: Bearer your-secret-token" \
  "http://<server>:8080/api/v1/dns/resolve?host=internal-service.local&port=8000"
```

#### ヘルスチェック（`GET /healthz`）

認証不要で `{"status":"ok"}` を返します。

---

### 3. AI エージェント（MCP）からの利用

既定で `POST /mcp`（Streamable HTTP / JSON-RPC 2.0、Bearer 認証必須）が有効です。

#### 提供される MCP ツール

| ツール名 | 内容 |
|---|---|
| `exec_command` | 稼働サーバ上でコマンドを実行し、`stdout` / `stderr` / `exit_code` を返却（`--allow-shell`・タイムアウト・出力上限を適用） |
| `dns_resolve` | 稼働サーバのネットワーク視点でホスト名を名前解決 |
| `proxy_http_request` | 稼働サーバから内部 Web サービスへ HTTP リクエストを実行してレスポンスを返却（宛先 CIDR ACL を適用） |
| `server_info` | 稼働サーバの OS・アーキテクチャ・有効なプロキシ・コマンド実行上限を返却 |

#### 接続方法 A: Streamable HTTP 対応 MCP クライアント

- Endpoint URL: `http://<server>:8080/mcp`
- Header: `Authorization: Bearer your-secret-token`

#### 接続方法 B: stdio 専用 MCP クライアント（`mcp-stdio` ブリッジ）

ローカルの `stdio` 接続のみ対応する MCP クライアント（Claude Desktop 等）からは、同じバイナリの `mcp-stdio` サブコマンドを使ってリモートサーバへ接続できます。

```json
{
  "mcpServers": {
    "bridge-shellgate": {
      "command": "/path/to/bridge-shellgate",
      "args": [
        "mcp-stdio",
        "--url", "http://<server>:8080/mcp",
        "--token", "your-secret-token"
      ]
    }
  }
}
```

---

## 主な起動オプション・環境変数

| オプション | 環境変数 | 既定値 | 説明 |
|---|---|---|---|
| `--api-listen` | `APP_API_LISTEN` | `127.0.0.1:8080` | API / MCP 待受アドレス |
| `--tls-cert` / `--tls-key` | `APP_TLS_CERT` / `APP_TLS_KEY` | なし | API / MCP の TLS 証明書・秘密鍵 |
| `--enable-socks5` | `APP_ENABLE_SOCKS5` | `true` | SOCKS5 プロキシ有効化 |
| `--socks5-listen` | `APP_SOCKS5_LISTEN` | `127.0.0.1:1080` | SOCKS5 待受アドレス |
| `--enable-http-proxy` | `APP_ENABLE_HTTP_PROXY` | `true` | HTTP プロキシ有効化 |
| `--http-proxy-listen` | `APP_HTTP_PROXY_LISTEN` | `127.0.0.1:3128` | HTTP プロキシ待受アドレス |
| `--unified-proxy-listen` | `APP_UNIFIED_PROXY_LISTEN` | なし | SOCKS5/HTTP 自動判別の単一ポート |
| `--auth-token` | `APP_AUTH_TOKEN` | **必須** | API / MCP 用 Bearer トークン |
| `--proxy-user` / `--proxy-pass` | `APP_PROXY_USER` / `APP_PROXY_PASS` | なし | プロキシ認証のユーザ名・パスワード |
| `--allow-cidr` | `APP_ALLOW_CIDR` | なし（全許可） | プロキシ宛先の許可 CIDR（カンマ区切り） |
| `--deny-cidr` | `APP_DENY_CIDR` | なし | プロキシ宛先の拒否 CIDR（`allow` より優先） |
| `--allow-shell` | `APP_ALLOW_SHELL` | `false` | `shell: true` 実行の許可 |
| `--enable-mcp` | `APP_ENABLE_MCP` | `true` | `POST /mcp` の有効化 |
| `--exec-timeout-secs` | `APP_EXEC_TIMEOUT_SECS` | `60` | コマンド実行タイムアウト上限（秒） |
| `--max-output-bytes` | `APP_MAX_OUTPUT_BYTES` | `1048576` | 出力・HTTP ボディの最大保持バイト数 |

全オプションは `./bridge-shellgate --help` および `./bridge-shellgate mcp-stdio --help` で確認できます。

---

## ビルド・クロスビルド・テスト

### ローカルビルド・テスト

```bash
cargo test
cargo build --profile dist
```

### 3 OS 向け単独バイナリの Docker クロスビルド

Linux ホスト上の Docker から、以下の 3 OS x 2 アーキテクチャの単独配布バイナリを生成できます。

- **Linux (musl 静的リンク)**: `x86_64-unknown-linux-musl` / `aarch64-unknown-linux-musl`
- **Windows (MSVC 静的 CRT)**: `x86_64-pc-windows-msvc` / `aarch64-pc-windows-msvc`
- **macOS (Darwin)**: `universal2-apple-darwin`（`x86_64` + `aarch64`）/ 各単体ターゲット

詳細なビルドコマンドと成果物の取り出し手順は [docker/README.md](docker/README.md) を参照してください。

> **Docker コンテナ内で本アプリを実行する場合の注意**:
> Linux コンテナの既定の seccomp プロファイルでは非同期 I/O システムコールが制限される場合があるため、コンテナ実行時は `--security-opt seccomp=unconfined` を指定してください。

---

## セキュリティ上の注意

- 本アプリはリモートからコマンドを実行できる強力なツールです。十分に長いランダムな `--auth-token` を設定し、インターネット等へ直接露出させないでください（VPN / 踏み台 / TLS 併用を推奨）。
- `--allow-shell` は必要な場合のみ有効にしてください。
- 意図しない内部ネットワークやクラウドメタデータ IP（`169.254.169.254/32` 等）へのアクセスを防ぐため、`--allow-cidr` / `--deny-cidr` の設定を推奨します。

## ライセンス

このアプリケーションは、次のどちらかを選んで利用できます。

- Apache License, Version 2.0（[LICENSE-APACHE](LICENSE-APACHE)）
- MIT License（[LICENSE-MIT](LICENSE-MIT)）
