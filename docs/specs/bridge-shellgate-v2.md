# bridge-shellgate 設計・実装仕様書（v2.1 改訂版）

- **対象アプリケーション**: `bridge-shellgate`（フォワードプロキシ + リモートコマンド実行 API + MCP サーバ）
- **対象基盤**: `veil-proxy` **v0.11.0**（最小 feature: `handler`, `macro`, `tokio-compat` + Linux 限定 `epoll`、`tokio` クレート非依存、アロケータは `mimalloc`）
- **対象 OS / アーキテクチャ**:
  - Linux: `x86_64-unknown-linux-musl` / `aarch64-unknown-linux-musl`
  - Windows: `x86_64-pc-windows-msvc` / `aarch64-pc-windows-msvc`（`+crt-static`）
  - macOS: `x86_64-apple-darwin` / `aarch64-apple-darwin` / `universal2-apple-darwin`
- **配布形態**: 外部設定ファイル・外部共有ライブラリに極力依存しない**単独バイナリ配布**

---

## 1. 要件と全体アーキテクチャ

### 1.1 機能要件

1. **フォワードプロキシ & リモート DNS 解決機能**
   - 本アプリが稼働しているサーバからのみ到達可能な Web サイト・内部サービスへ、外部クライアントからアクセスできること。
   - 本アプリが稼働しているサーバからしか解決できないドメイン名（内部 DNS、`/etc/hosts`、Docker 内部 DNS 等）も、本アプリ経由でサーバ側名前解決できること。
   - **SOCKS5 プロキシ**（RFC 1928 / RFC 1929）および **HTTP プロキシ**（`CONNECT` トンネリング + 平文 HTTP 転送）の双方を実装し、起動引数・環境変数で個別にオン/オフを切り替えられること（単一ポートでの先頭バイト自動判別にも対応）。
2. **JSON コマンド実行 & 出力確認機能**
   - 外部クライアントから JSON 形式で実行リクエストを送信すると、本アプリが稼働しているサーバ上で指定プロセスまたはシェルコマンドが実行されること。
   - 実行結果の標準出力（`stdout`）、標準エラー出力（`stderr`）、終了コード（`exit_code`）、タイムアウト・切り詰め有無を確認できること（短時間処理向けの同期 REST API と、長時間処理向けの WebSocket リアルタイムストリーミングの両方を提供）。
   - Linux / macOS / Windows のいずれの稼働先 OS でも直接実行・`shell: true` 実行・タイムアウト/キャンセル時の子プロセスツリー回収が機能すること。
3. **AI 向け MCP（Model Context Protocol）サーバ機能**
   - AI エージェントから本アプリ経由でコマンド実行・内部 DNS 解決・内部 Web サービスへの HTTP リクエスト・サーバ情報取得を行えること。
   - サーバ内蔵の **Streamable HTTP（`POST /mcp`）** に加え、ローカル stdio 専用 MCP クライアントからリモートサーバへ接続するための **`mcp-stdio` ブリッジサブコマンド** を同一バイナリに同梱すること。
4. **単独バイナリ配布と `veil-proxy` 単体での完結**
   - `tokio` クレート本体を依存に追加せず、`veil-proxy`（`features = ["api"]`）の API サーバ機能・組み込み `veil::tokio` ランタイム互換レイヤーのみを基盤として構築する。
   - 作業ディレクトリの外部 `config.toml` に依存せず、CLI 引数・環境変数のみで完結起動できること。
   - 利用者向け表示（`--help`、HTTP 407 `realm` 等）には内部基盤名を出さず、`bridge-shellgate` に統一する。

### 1.2 2 プレーン + MCP 統合アーキテクチャ

1 つの Rust バイナリ内にサーバモード（デフォルト）と `mcp-stdio` ブリッジモードを統合する。

```text
+-----------------------------------------------------------------------------+
| プロセス: bridge-shellgate (単独バイナリ / Linux・macOS・Windows)           |
|                                                                             |
|  [CLI ルーティング (clap)]                                                  |
|   ├── (デフォルト: サーバモード)                                            |
|   │     ├── 1. CLI / 環境変数パース & バリデーション                        |
|   │     ├── 2. AppState 登録 & API Config 構築 (Config::new ベース)         |
|   │     ├── 3. App::on_setup 内でプロキシ専用スレッド起動 (std::thread)     |
|   │     │     └── veil::tokio::runtime::Builder::new_multi_thread()         |
|   │     │           ├── SOCKS5 Listener (Unix: SO_REUSEPORT / Win: 単一)    |
|   │     │           ├── HTTP Proxy Listener                                 |
|   │     │           └── Unified Listener (先頭バイト自動判別)               |
|   │     │                 └── lookup_host -> EgressAcl -> TcpStream::connect|
|   │     │                     -> relay_bidirectional (全二重リレー)         |
|   │     └── 4. App::run() -> API ワーカー群を起動                           |
|   │           ├── GET  /healthz            (稼働確認: {"status":"ok"})      |
|   │           ├── POST /api/v1/exec        (認証 -> spawn_blocking -> Exec) |
|   │           ├── GET  /api/v1/exec/ws     (認証 -> WebSocketUpgrade)       |
|   │           ├── GET  /api/v1/dns/resolve (認証 -> lookup_host 診断)       |
|   │           └── POST /mcp                (認証 -> MCP JSON-RPC 2.0)       |
|   │                                                                         |
|   └── (サブコマンド: mcp-stdio)                                             |
|         └── stdin (JSON-RPC) <-> HTTP POST (/mcp, Bearer) <-> stdout        |
+-----------------------------------------------------------------------------+
```

---

## 2. 設計レビュー観点（Architecture Decision Records）

### ADR-01: フォワードプロキシに `App::l4_tcp` ではなく `veil::tokio::net::TcpListener` を使う理由

- `veil-proxy` v0.11.0 の `L4Connection` は `split()` / `into_split()` が公開されておらず、全二重リレーでデータ欠損の恐れがある。
- `veil::tokio::net::{TcpListener, TcpStream}` と `into_split()` / `copy_bidirectional` を使うことで、外部 `tokio` 依存なしに安全な全二重プロキシを実現する。

### ADR-02: `App::on_setup` 内で `std::thread::spawn` + `veil::tokio::runtime::Runtime` を起こす理由

- `App::on_setup` はワーカー起動前のメインスレッドで同期実行されるため、直接 `veil::tokio::spawn` は呼べない。
- 専用スレッド内で `veil::tokio::runtime` を構築し、ガードをプロセス寿命の `static` に保持する。

### ADR-03: プロセス実行に `std::process::Command` を使う理由

- `veil::tokio` には `tokio::process` がないため、`std::process::Command` を利用する。同期 API は `spawn_blocking`、WebSocket ストリーミングは専用スレッド + `WsSender` で送信する。

### ADR-04: セキュリティサンドボックス（`seccomp` / `Landlock`）を無効に保つ理由

- コマンド実行機能のため `security.enable_seccomp = false`、`security.enable_landlock = false` を明示固定する。
- 代わりにアプリケーション層で **Bearer トークン認証（定数時間比較）・プロキシ認証・宛先 CIDR ACL・`--allow-shell` 制御・`--enable-mcp` 制御** を強制する。

### ADR-05: 単独バイナリ配布と `Config::new()` 固定

- `veil::api::Config::load()` は実行時のカレントディレクトリにある `config.toml` を暗黙に読み込むため、単独配布バイナリの挙動が配置場所によって変わるリスクがある。
- `veil::api::Config::new().builder()` をベースにコード内で設定を固定し、`openapi_enabled(false)` を既定として未認証の情報露出を防ぐ。

### ADR-06: クロスプラットフォームのプロキシ待ち受けとプロセス管理

- **プロキシ待受**: Unix ではワーカー数分のリスナーを `SO_REUSEPORT` でバインドする。Windows には `SO_REUSEPORT` が無いため、各アドレスにつき 1 つのリスナーのみをバインドし、`accept` した接続をマルチスレッドランタイムへ `spawn` する。
- **シェル実行とプロセスツリー回収**: Unix は `sh -c` + `process_group(0)` + `kill(-pid, SIGKILL)`、Windows は `cmd.exe /C` + `taskkill /PID <pid> /T /F`（失敗時フォールバックで `child.kill()`）を用いる。

### ADR-07: MCP サーバの軽量自前実装（`tokio` 非依存）

- 既存の Rust MCP SDK の多くは `tokio` 本体に依存するため、本プロジェクトの制約と衝突する。
- MCP 仕様（Streamable HTTP / JSON-RPC 2.0）の必要十分なサブセットを `serde_json` + `veil::api` 上に自前実装し、単一バイナリの軽量性と `tokio` 非依存を両立する。

---

## 3. `veil-proxy` v0.11.0 実装リファレンス

- `Cargo.toml` 依存:
  - `veil-proxy = { version = "0.11.0", default-features = false, features = ["handler", "macro", "tokio-compat"] }`
  - `[target.'cfg(target_os = "linux")'.dependencies]` に `veil-proxy = { version = "0.11.0", default-features = false, features = ["epoll"] }`
  - グローバルアロケータ: `mimalloc = "0.1"`（`src/main.rs` で `#[global_allocator]` 宣言）
  - HTTPS クライアント: `rustls`（`aws_lc_rs`）+ `rustls-pki-types` + `webpki-roots`
  - `tokio` は追加しない。
- 設定構築:
  ```rust
  let mut builder = veil::api::Config::new()
      .builder()
      .log_level("info");
  // TLS 有効時: builder.listen(&addr).tls(cert, key)
  // 平文時:     builder.listen_cleartext(&addr)
  ```
- 配布プロファイル（`Cargo.toml`）:
  ```toml
  [profile.dist]
  inherits = "release"
  opt-level = "s"
  lto = "thin"
  codegen-units = 1
  strip = true
  ```

---

## 4. CLI 引数・サブコマンド・環境変数仕様

### 4.1 サーバモード（デフォルト）

| 引数 | 環境変数 | デフォルト | 説明 |
|---|---|---|---|
| `--api-listen` | `APP_API_LISTEN` | `127.0.0.1:8080` | API / MCP サーバの待ち受けアドレス |
| `--tls-cert` | `APP_TLS_CERT` | なし | TLS 証明書パス（`--tls-key` と併用） |
| `--tls-key` | `APP_TLS_KEY` | なし | TLS 秘密鍵パス |
| `--enable-socks5` | `APP_ENABLE_SOCKS5` | `true` | SOCKS5 プロキシを有効化 |
| `--socks5-listen` | `APP_SOCKS5_LISTEN` | `127.0.0.1:1080` | SOCKS5 待ち受けアドレス |
| `--enable-http-proxy` | `APP_ENABLE_HTTP_PROXY` | `true` | HTTP プロキシを有効化 |
| `--http-proxy-listen` | `APP_HTTP_PROXY_LISTEN` | `127.0.0.1:3128` | HTTP プロキシ待ち受けアドレス |
| `--unified-proxy-listen` | `APP_UNIFIED_PROXY_LISTEN` | なし | 指定時、1 ポートで SOCKS5/HTTP を先頭バイト自動判別 |
| `--proxy-threads` | `APP_PROXY_THREADS` | `2` | フォワードプロキシ用ランタイムのスレッド数 |
| `--auth-token` | `APP_AUTH_TOKEN` | **必須** | API / MCP 認証用 Bearer トークン |
| `--proxy-user` | `APP_PROXY_USER` | なし | プロキシ認証ユーザ名（`--proxy-pass` と併用） |
| `--proxy-pass` | `APP_PROXY_PASS` | なし | プロキシ認証パスワード |
| `--allow-cidr` | `APP_ALLOW_CIDR` | なし（全許可） | 許可する宛先 CIDR（カンマ区切り） |
| `--deny-cidr` | `APP_DENY_CIDR` | なし | 拒否する宛先 CIDR（カンマ区切り、`allow` より優先） |
| `--allow-shell` | `APP_ALLOW_SHELL` | `false` | リクエストの `shell: true` を許可する |
| `--pty-env-mode` | `APP_PTY_ENV_MODE` | `clean` | 永続 PTY セッションの環境変数初期化モード（`clean`: クリーン環境 + ログインシェル / `inherit`: 親継承 + マルチプレクサ・機密変数除去） |
| `--enable-mcp` | `APP_ENABLE_MCP` | `true` | `POST /mcp` エンドポイントを有効化 |
| `--enable-ui` | `APP_ENABLE_UI` | `true` | Web ダッシュボード（`GET /`, `GET /ui`）を有効化 |
| `--enable-files` | `APP_ENABLE_FILES` | `false` | ファイル転送 API（`/api/v1/files/*`）を有効化 |
| `--files-root` | `APP_FILES_ROOT` | なし | ファイル転送の許可ルートディレクトリ（`--enable-files` 時は必須） |
| `--max-file-bytes` | `APP_MAX_FILE_BYTES` | `104857600` | ファイル転送の 1 ファイル上限サイズ（バイト） |
| `--enable-screen` | `APP_ENABLE_SCREEN` | `false` | リアルタイム画面キャプチャ（`/api/v1/screen/*`）を有効化 |
| `--screen-min-interval-ms` | `APP_SCREEN_MIN_INTERVAL_MS` | `200` | 連続キャプチャ最小間隔（ミリ秒） |
| `--screen-default-quality` | `APP_SCREEN_DEFAULT_QUALITY` | `70` | 既定 JPEG 画質（1〜100） |
| `--screen-default-scale` | `APP_SCREEN_DEFAULT_SCALE` | `75` | 既定縮小率（10〜100%） |
| `--exec-timeout-secs` | `APP_EXEC_TIMEOUT_SECS` | `60` | コマンド実行タイムアウト上限（秒） |
| `--max-output-bytes` | `APP_MAX_OUTPUT_BYTES` | `1048576` | `stdout` / `stderr` / `proxy_http_request` ボディの最大保持バイト数 |
| `--proxy-connect-timeout-secs` | `APP_PROXY_CONNECT_TIMEOUT_SECS` | `10` | 上流 TCP 接続タイムアウト（秒） |
| `--proxy-idle-timeout-secs` | `APP_PROXY_IDLE_TIMEOUT_SECS` | `300` | プロキシ通信の無通信タイムアウト（秒、0 で無効） |

> **起動時バリデーション**:
> - `--tls-cert` と `--tls-key` は片方のみ指定で起動エラー。
> - `--proxy-user` と `--proxy-pass` は片方のみ指定で起動エラー。
> - `--auth-token` はサーバモードで必須かつ非空。
> - `--proxy-user` 未設定かつプロキシ待ち受けアドレスが非ループバック（例: `0.0.0.0:...`）の場合は警告を出力する。

### 4.2 `mcp-stdio` サブコマンド（stdio ブリッジモード）

```text
bridge-shellgate mcp-stdio --url http://<host>:8080/mcp --token <token> [--timeout-secs 65]
```

| 引数 | 環境変数 | デフォルト | 説明 |
|---|---|---|---|
| `--url` | `APP_MCP_URL` | **必須** | 接続先リモートサーバの `/mcp` URL（`http://...` / `https://...`） |
| `--token` | `APP_AUTH_TOKEN` | **必須** | Bearer 認証トークン |
| `--timeout-secs` | `APP_MCP_TIMEOUT_SECS` | `65` | 1 リクエストあたりの HTTP タイムアウト（秒） |
| `--ca-cert` | `APP_MCP_CA_CERT` | なし | 自己署名・社内 CA の PEM 証明書パス |
| `--insecure` | `APP_MCP_INSECURE` | `false` | TLS 証明書検証スキップ（開発・検証用） |

---

## 5. 機能 1: フォワードプロキシ & リモート DNS 解決

### 5.1 共通アウトバウンド接続（`src/proxy/outbound.rs`）

1. **サーバ側 DNS 解決**: `TargetAddr::Domain(host, port)` は `veil::tokio::net::lookup_host` で稼働サーバの DNS / hosts を使って解決する。
2. **宛先 ACL 検査 (`EgressAcl`)**: 接続前に解決済み IP を判定（`deny` が `allow` に優先）。全 IP 拒否時は `ProxyError::Forbidden`。
3. **接続確立と双方向リレー**: タイムアウト付きで接続し、アイドルタイムアウト付き双方向リレー（0 の場合は `copy_bidirectional`）を実行する。

### 5.2 SOCKS5 プロキシ（`src/proxy/socks5.rs`）

- RFC 1928 / RFC 1929（Username/Password 認証、`subtle::ConstantTimeEq` で照合）。
- `CMD=0x01` (CONNECT) および `ATYP` 0x01 (IPv4) / 0x03 (Domain) / 0x04 (IPv6) に対応。

### 5.3 HTTP プロキシ（`src/proxy/http.rs`）

- ヘッダ読み取り上限 16 KiB（超過時は `431`）。
- プロキシ認証失敗時は `407 Proxy Authentication Required`（`Proxy-Authenticate: Basic realm="bridge-shellgate"`）。
- `CONNECT` トンネリング（HTTPS / 任意 TCP）および絶対 URI 平文 HTTP 転送（`Proxy-*` ヘッダ除去 + `Connection: close` 付与）に対応。

### 5.4 単一ポート自動判別（`--unified-proxy-listen`）

- accept 直後に先頭 1 バイトを `peek` し、`0x05` なら SOCKS5、可視 ASCII なら HTTP プロキシへ振り分ける。

### 5.5 クロスプラットフォーム待受（`src/proxy/mod.rs`）

- Unix: `proxy_threads` 個のワーカーそれぞれで `SO_REUSEPORT` により bind & accept。
- Windows: 各アドレスにつき 1 つのソケットを bind & accept し、接続ハンドラをマルチスレッドランタイムへ `spawn`。

---

## 6. 機能 2: JSON コマンド実行 & DNS 診断 API

### 6.1 認証（`src/auth.rs`）

- `/api/v1/*` および `/mcp` は `Authorization: Bearer <token>` を `subtle::ConstantTimeEq` で検証し、不一致時は `401 Unauthorized`（`{"error":"unauthorized"}`）を返す。
- `GET /healthz` は認証不要で `{"status":"ok"}` を返す（情報露出を最小限にするためバージョンやホスト名は含めない）。

### 6.2 エンドポイント

1. **`POST /api/v1/exec`**（同期コマンド実行）
   - リクエスト: `program`（必須）, `args`（任意）, `shell`（既定 `false`、`--allow-shell=false` 時は `403`）, `cwd`, `env`, `timeout_secs`（`exec_timeout_secs` で上限クランプ）。
   - レスポンス: `exit_code`, `stdout`, `stderr`, `timed_out`, `truncated`, `duration_ms`。
   - OS 別シェル実行:
     - Unix: `sh -c <program> [-- <args...>]`
     - Windows: `cmd.exe /C <program> [<args...>]`
   - OS 別プロセスツリー終了:
     - Unix: `process_group(0)` + `kill(-pid, SIGKILL)` + `child.kill()`
     - Windows: `taskkill /PID <pid> /T /F` + `child.kill()`
2. **`GET /api/v1/exec/ws`**（WebSocket リアルタイムストリーミング）
   - Bearer 認証後にアップグレード。初回テキストフレームで `ExecRequest` を受信し、`stdout` / `stderr` / `exit` / `error` イベントを逐次送信。
   - `{"type":"cancel"}` または切断時に子プロセスツリーを即座に終了・回収する。
3. **`GET /api/v1/dns/resolve`**（リモート DNS 解決診断）
   - `?host=<host>&port=<port>`（`port` 省略時 `80`）をサーバ側 `lookup_host` で解決し JSON で返す。

---

## 7. 機能 3: MCP サーバ（`src/mcp/`）

### 7.1 Streamable HTTP エンドポイント（`POST /mcp`）

- `--enable-mcp=false` の場合は `404 Not Found` を返す。
- Bearer 認証必須（不一致時は `401`）。
- リクエストボディは JSON-RPC 2.0 オブジェクトを受け取る。
- 対応メソッド:
  - `initialize`: プロトコルバージョン（`2025-03-26` 等クライアント要求と整合する版）、`capabilities: { "tools": {} }`、`serverInfo: { "name": "bridge-shellgate", "version": "..." }` を返す。
  - `notifications/initialized`: 通知として `202 Accepted`（空ボディ）を返す。
  - `ping`: `{}` を返す。
  - `tools/list`: 提供する 4 ツールの名前・説明・`inputSchema` を返す。
  - `tools/call`: 指定ツールを実行し、MCP 仕様に従い `content: [{ "type": "text", "text": "..." }]` および `isError` を返す。

### 7.2 提供 MCP ツール

1. **`exec_command`**:
   - 引数: `program` (string, required), `args` (string[]), `shell` (bool), `cwd` (string), `env` (object), `timeout_secs` (integer)
   - 処理: 既存の `runner::run_sync` を呼び出す（`--allow-shell` / タイムアウト上限 / 出力上限を厳守）。
2. **`dns_resolve`**:
   - 引数: `host` (string, required), `port` (integer, default 80)
   - 処理: サーバ側 `lookup_host` で解決結果を返す。
3. **`server_info`**:
   - 引数: なし
   - 処理: `os` (`std::env::consts::OS`), `arch` (`std::env::consts::ARCH`), `version`, `allow_shell`, `exec_timeout_secs`, `max_output_bytes`, `proxies`（有効なプロキシ種別）を返す。
4. **`proxy_http_request`**:
   - 引数: `url` (string, required, `http://...`), `method` (string, default `GET`), `headers` (object), `body` (string), `timeout_secs` (integer)
   - 処理: `url` をパースし、`resolve_and_connect`（サーバ側 DNS 解決 + `EgressAcl` 検査）で上流へ接続、HTTP/1.1 リクエストを送信し、ステータスコード・レスポンスヘッダ・ボディ（`max_output_bytes` で上限切り詰め）を返す。

### 7.3 `mcp-stdio` ブリッジサブコマンド

- 標準入力から 1 行ずつ JSON-RPC テキストを読み込み、`--url` に対して `Authorization: Bearer <token>` と `Content-Type: application/json` を付与して HTTP/1.1 POST 送信する。
- レスポンスが `200 OK` で非空ボディの場合は標準出力へ 1 行で書き出し flush する。`202 Accepted` や空ボディ（通知応答）の場合は標準出力へ書き出さない。
- 通信エラー時は JSON-RPC エラーレスポンス（リクエストに `id` がある場合）または標準エラー出力へログを出力する。

---

## 8. クロスビルド & 配布構成（`docker/`）

Linux ホスト上の Docker から 3 OS x 2 アーキテクチャの単独配布バイナリを生成できるよう、以下を整備する。

| ファイル | 対象 OS | 対象ターゲット | 特徴 |
|---|---|---|---|
| `docker/Dockerfile.linux-musl` | Linux | `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` | 完全静的リンク（glibc 非依存） |
| `docker/Dockerfile.windows` | Windows | `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc` | `messense/cargo-xwin` + `+crt-static`（VC++ 再頒布パッケージ不要） |
| `docker/Dockerfile.macos` | macOS | `universal2-apple-darwin`, `x86_64-apple-darwin`, `aarch64-apple-darwin` | `messense/cargo-zigbuild` |

成果物は `FROM scratch AS artifact` ステージに配置し、`docker create` + `docker cp` で安全に取り出す。

---

## 9. 実装時の注意事項・禁止事項

1. `tokio` クレートを `Cargo.toml` に直接追加しない（`veil::tokio::*` のみ使用）。
2. `on_setup` や `main` で直接 `veil::tokio::spawn` を呼ばない。
3. プロキシに `App::l4_tcp` を使わない。
4. 同期 DNS 解決（`std::net::ToSocketAddrs`）をプロキシや API ハンドラで使わない。
5. WebSocket の `WsReceiver::recv().await` を止めない。
6. `enable_seccomp` / `enable_landlock` を `true` にしない。

---

## 10. 検証チェックリスト

### 10.1 設計・セキュリティチェック
- [ ] `Cargo.toml` に外部 `tokio` 依存が無いこと。
- [ ] `on_setup` 内で直接 `veil::tokio::spawn` していないこと。
- [ ] SOCKS5 / HTTP プロキシ / `proxy_http_request` すべてでサーバ側 DNS 解決と `EgressAcl` が適用されていること。
- [ ] トークン・パスワード比較に `subtle::ConstantTimeEq` が使われていること。
- [ ] `--allow-shell=false` 時に REST / WS / MCP いずれでも `shell: true` が拒否されること。
- [ ] 外部 `config.toml` が無くても単体バイナリで起動し、未認証で OpenAPI 等が露出しないこと。

### 10.2 結合・実機検証シナリオ
| # | 検証項目 | 確認内容 |
|---|---|---|
| 1 | Docker 内部ネットワークプロキシ | 外部から直接見えない Docker `--internal` ネットワーク上の Web サービスへ、SOCKS5 (`socks5h://`) / HTTP (`GET` & `CONNECT`) / Unified / 認証 / ACL でアクセス・遮断を検証 |
| 2 | コマンド実行（同期・WS・キャンセル） | `POST /api/v1/exec`、`GET /api/v1/exec/ws`、タイムアウト・キャンセル時の子プロセス回収 |
| 3 | DNS 解決診断 API | `GET /api/v1/dns/resolve` による内部ドメイン解決 |
| 4 | MCP サーバ（HTTP & stdio） | `POST /mcp` の `initialize` / `tools/list` / 4 ツール実行 / 401 拒否、`mcp-stdio` ブリッジ経由の実行 |
| 5 | 3 OS 実機動作 | クロスビルドした単独バイナリで Linux / Windows / macOS 実機にて全機能を検証 |
