# Veil ベース フォワードプロキシ & コマンド実行アプリケーション 設計・実装仕様書（v2）

- **対象基盤**: `veil-proxy` **v0.11.0**（ライブラリモード / `features = ["api"]`、`tokio` クレート非依存）
- **将来移行先**: `veil-proxy` **v0.12.0**（正式リリース後に追従アップデート）
- **本書の目的**: 本ドキュメント単体を受け取った AI エージェント（または開発者）が、**設計の妥当性レビューから実装・単体テスト・結合テストまでを完結できる** 自己完結型の仕様書兼実装ガイドである。

---

## 1. 要件と全体アーキテクチャ

### 1.1 機能要件

1. **フォワードプロキシ & リモート DNS 解決機能**
   - 本アプリが稼働しているサーバからのみ到達可能な Web サイト・内部サービスへクライアントからアクセスできること。
   - 本アプリが稼働しているサーバからしか解決できないドメイン名（内部 DNS、`/etc/hosts` 等）も、本アプリ経由で名前解決できること。
   - **SOCKS5 プロキシ**（RFC 1928 / RFC 1929）および **HTTP プロキシ**（`CONNECT` トンネリング + 平文 HTTP 転送）の双方を実装し、起動引数・環境変数で個別にオン/オフを切り替えられること（単一ポートでの自動判別にも対応可能とする）。
2. **JSON コマンド実行 & 出力確認機能**
   - JSON 形式で実行リクエストを送信すると、本アプリが稼働しているサーバ上で指定プロセスが実行されること。
   - 実行結果の標準出力（`stdout`）、標準エラー出力（`stderr`）、および終了コード（`exit_code`）を確認できること（短時間処理向けの同期 REST API と、長時間処理向けの WebSocket リアルタイムストリーミングの両方を提供）。
3. **`veil-proxy` 単体での完結**
   - `tokio` 本体を依存に追加せず、`veil-proxy`（`features = ["api"]`）の API サーバ機能・組み込み `veil::tokio` ランタイム互換レイヤーのみを基盤として構築する。

### 1.2 2 プレーン統合アーキテクチャ

1 つの Rust バイナリ内に以下の 2 つのプレーンを統合して起動する。

```text
+-------------------------------------------------------------------------+
| プロセス: bridge-shellgate (veil-proxy v0.11.0 / features = ["api"])    |
|                                                                         |
|  [Main Thread: main()]                                                  |
|   ├── 1. CLI / 環境変数パース (clap)                                    |
|   ├── 2. AppState 登録 (App::state) & API Config 構築 (ConfigBuilder)   |
|   ├── 3. App::on_setup 内でプロキシ専用スレッドを起動 (std::thread)     |
|   │     └── veil::tokio::runtime::Builder::new_multi_thread()           |
|   │           ├── SOCKS5 Listener (veil::tokio::net::TcpListener)       |
|   │           └── HTTP Proxy Listener (veil::tokio::net::TcpListener)   |
|   │                 └── lookup_host -> ACL検証 -> TcpStream::connect    |
|   │                     -> copy_bidirectional (全二重リレー)            |
|   └── 4. App::run() -> veil::serve 相当のワーカー群を起動               |
|         ├── POST /api/v1/exec        (認証 -> spawn_blocking -> Command)|
|         ├── GET  /api/v1/exec/ws     (認証 -> WebSocketUpgrade)         |
|         └── GET  /api/v1/dns/resolve (認証 -> lookup_host 診断)         |
+-------------------------------------------------------------------------+
```

---

## 2. 設計レビュー観点（Architecture Decision Records）

レビュー担当エージェントは、以下の設計判断と根拠を検証対象とすること。

### ADR-01: フォワードプロキシに `App::l4_tcp` ではなく `veil::tokio::net::TcpListener` を使う理由

- **背景**: `veil-proxy` の L4 API（`App::l4_tcp`）は `L4Connection` をハンドラへ渡す。
- **制約**: `veil-proxy` v0.11.0 の `L4Connection`（`src/api/l4.rs`）は内部の `TcpStream` を非公開としており、**すべての `read` / `write_all` / `write_bytes` が `&mut self` を要求する**。`split()` や `into_split()`、あるいは `readable()` のような準備待ち API が公開されていない。
- **問題**: フォワードプロキシはクライアント側と宛先側の双方で同時に送受信を継続する**全二重（full-duplex）通信**が必須である。`&mut self` の `L4Connection` を `select!` 等でキャンセルすると、`io_uring` 環境では未完了の読み込みバッファが破棄されてデータ欠損を招く。
- **決定**: `veil-proxy` の `api` feature に標準同梱されている `veil::tokio::net::TcpListener` / `TcpStream`（実体は `veil` 独自の `src/runtime/` ドライバ上で動作する readiness 互換層）と `veil::tokio::io::copy_bidirectional` を使用する。これにより外部 `tokio` クレートを追加せずに安全かつ高速な全二重プロキシを実現できる。

### ADR-02: `App::on_setup` 内で `std::thread::spawn` + `veil::tokio::runtime::Runtime` を起こす理由

- **背景**: `App::on_setup` のクロージャは `veil` のワーカースレッド群が起動する前の**メインスレッド上**で同期実行される。
- **落とし穴**: この時点ではメインスレッドに `veil::runtime` のドライバ（`io_uring` / reactor）が存在しないため、`on_setup` 内で直接 `veil::tokio::spawn(...)` や `veil::api::block_on(...)`（実体は `futures::executor::block_on` であり I/O ドライバを持たない）を呼ぶと実行時に panic する。
- **決定**: `on_setup`（または `App::run()` 直前）で `std::thread::spawn` により専用スレッドを起動し、その中で `veil::tokio::runtime::Builder::new_multi_thread().enable_all().build()`（または単一スレッドなら `new_current_thread()`）を生成して `rt.block_on(...)` でフォワードプロキシの accept ループを駆動する。
- **副次的利点**: v0.11.0 には `App::on_worker_start` が存在しないため、別スレッドで `veil::tokio::runtime` を持つことで SIGHUP リロードとも干渉せず、v0.12.0 以降への移行も容易になる。

### ADR-03: プロセス実行に `tokio::process` を使わない理由

- **制約**: `veil::tokio`（`tokio-compat`）には `tokio::process` モジュールが存在しない。一方、`tokio-compat-bridge` を使うと本物の `tokio` クレートを同梱することになる。
- **決定**: `std::process::Command` を利用する。同期 API では `veil::tokio::task::spawn_blocking`（`veil` 内部のハンドラ用オフロードプール）で実行し、WebSocket ストリーミング API では `std::thread::spawn` で管理スレッドを立てて `WsSender`（`WebSocket::split()` で得られるスレッドセーフな送信キュー）経由でワーカーへチャンクを送信する。

### ADR-04: セキュリティサンドボックス（`seccomp` / `Landlock`）を無効に保つ理由

- **制約**: `veil` の `enable_seccomp = true` や `enable_landlock = true` を有効にすると、子プロセスの生成や外部プログラムの実行がカーネルレベルで拒否される。
- **決定**: ライブラリモードの既定値（`enable_seccomp = false`, `enable_landlock = false`）を維持する。その代わり、アプリケーション層で **Bearer トークン認証（定数時間比較）・プロキシ認証・宛先 CIDR ACL・`--allow-shell` フラグ制御** を厳格に強制する。

---

## 3. `veil-proxy` v0.11.0 正確な API リファレンス（実装者用）

AI 実装者が存在しないメソッドを推測してコンパイルエラーを起こさないよう、v0.11.0 で確認済みの公開 API シグネチャを以下に固定する。

### 3.1 `Cargo.toml`

```toml
[package]
name = "bridge-shellgate"
version = "0.1.0"
edition = "2021"

[dependencies]
veil-proxy = { version = "0.11.0", features = ["api"] }
# Git タグ参照する場合の例:
# veil-proxy = { git = "https://github.com/aofusa/veil-proxy", tag = "v0.11.0", features = ["api"] }

clap = { version = "4", features = ["derive", "env"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
bytes = "1"
futures = "0.3"
ftlog = "0.2"
ipnet = "2"
subtle = "2"
base64 = "0.22"
```

> `veil-proxy` は `[lib] name = "veil"` であるため、Rust コード上のクレート名は **`veil`**（例: `use veil::prelude::*;`）となる。

### 3.2 `Config` / `ConfigBuilder` / `App`（`veil::api`）

- **設定構築**:
  ```rust
  let mut builder = veil::api::Config::load()?.builder()
      .listen_cleartext(&args.api_listen); // 平文待受（デフォルトは "127.0.0.1:8080"）
  // TLS 有効化時は listen と tls を両方指定する（listen_tls というメソッドは無い）
  // builder = builder.listen(&args.api_listen).tls(cert_path, key_path);
  let config = builder.build();
  ```
- **状態共有**:
  - 登録: `App::new().state(app_state)`
  - 参照: `veil::api::state::<AppState>()` → `Option<Arc<AppState>>`
- **ルート登録 & ミドルウェア**:
  - マクロで定義したルートを有効化する場合は `.route_from_macros()` を呼ぶか、あるいは `.post("/api/v1/exec", exec_handler)` / `.get("/api/v1/exec/ws", exec_ws_handler)` で直接登録する。
  - 認証はハンドラ共通の認証検証ヘルパー関数、または `.wrap_on("/api/v1", auth_middleware)`（型: `impl Fn(HandlerFn) -> HandlerFn + Send + Sync + 'static`）で実装する。
- **起動**:
  - `App::new().config(config)...on_setup(...).run()`（同期的・ブロッキングで終了まで待機）。

### 3.3 `Request` / `Response` / `WebSocket`（`veil::api`）

- `Request`（`veil::api::Request`）:
  - `req.headers`: `Vec<(Bytes, Bytes)>` 等（または `veil::api::extract::{Headers, Json, Query}` 抽出子を利用可能）。
- `Response`（`veil::api::Response`）:
  - `Response::json(&val)` / `Response::new(status)` / `Response::error(status, msg)` / `response.with_header(name, val)`
- `WebSocket`（`veil::api::ws::{Message, WebSocket, WebSocketUpgrade}`）:
  - `upgrade.on_upgrade(|ws: WebSocket| async move { ... }) -> Response`
  - `let (tx, mut rx) = ws.split();`
    - `tx: WsSender` は `Clone + Send` であり、**他スレッドから `tx.send(Message::Text(...))` を直接呼べる**。
    - `rx: WsReceiver` は `rx.recv().await -> Option<Result<Message, WsError>>` をループで回し続けることで、`tx` に積まれたメッセージを自動フラッシュ送信する。終了時は `rx.close(code, reason).await`。

### 3.4 `veil::tokio`（組み込み非同期ランタイム互換層）

- ランタイム生成:
  ```rust
  let rt = veil::tokio::runtime::Builder::new_multi_thread()
      .worker_threads(2)
      .enable_all()
      .build()?;
  rt.block_on(async move { ... });
  ```
- ネットワーク・I/O・タスク・時間:
  - `veil::tokio::net::{TcpListener, TcpStream, lookup_host}`
  - `veil::tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional}`
  - `veil::tokio::spawn(async move { ... })`
  - `veil::tokio::task::spawn_blocking(move || { ... })`
  - `veil::tokio::time::{timeout, Duration}`

---

## 4. CLI 引数・環境変数仕様

`clap`（`Parser` derive）で以下を受け取る。

| 引数 | 環境変数 | デフォルト | 説明 |
|---|---|---|---|
| `--api-listen` | `APP_API_LISTEN` | `127.0.0.1:8080` | API サーバの待ち受けアドレス |
| `--tls-cert` | `APP_TLS_CERT` | なし | TLS 証明書パス（`--tls-key` と併用） |
| `--tls-key` | `APP_TLS_KEY` | なし | TLS 秘密鍵パス |
| `--enable-socks5` | `APP_ENABLE_SOCKS5` | `true` | SOCKS5 プロキシを有効化 |
| `--socks5-listen` | `APP_SOCKS5_LISTEN` | `127.0.0.1:1080` | SOCKS5 待ち受けアドレス |
| `--enable-http-proxy` | `APP_ENABLE_HTTP_PROXY` | `true` | HTTP プロキシを有効化 |
| `--http-proxy-listen` | `APP_HTTP_PROXY_LISTEN` | `127.0.0.1:3128` | HTTP プロキシ待ち受けアドレス |
| `--unified-proxy-listen` | `APP_UNIFIED_PROXY_LISTEN` | なし | 指定時、1 ポートで SOCKS5/HTTP を先頭バイト自動判別 |
| `--proxy-threads` | `APP_PROXY_THREADS` | `2` | フォワードプロキシ用ランタイムのスレッド数 |
| `--auth-token` | `APP_AUTH_TOKEN` | **必須** | API 認証用 Bearer トークン |
| `--proxy-user` | `APP_PROXY_USER` | なし | プロキシ認証ユーザ名（`--proxy-pass` と併用） |
| `--proxy-pass` | `APP_PROXY_PASS` | なし | プロキシ認証パスワード |
| `--allow-cidr` | `APP_ALLOW_CIDR` | なし（全許可※） | 許可する宛先 CIDR（カンマ区切り） |
| `--deny-cidr` | `APP_DENY_CIDR` | なし | 拒否する宛先 CIDR（カンマ区切り、`allow` より優先） |
| `--allow-shell` | `APP_ALLOW_SHELL` | `false` | リクエストの `shell: true` を許可する |
| `--exec-timeout-secs` | `APP_EXEC_TIMEOUT_SECS` | `60` | コマンド実行タイムアウト上限（秒） |
| `--max-output-bytes` | `APP_MAX_OUTPUT_BYTES` | `1048576` | `stdout` / `stderr` それぞれの最大保持バイト数 |
| `--proxy-connect-timeout-secs` | `APP_PROXY_CONNECT_TIMEOUT_SECS` | `10` | 上流 TCP 接続タイムアウト（秒） |
| `--proxy-idle-timeout-secs` | `APP_PROXY_IDLE_TIMEOUT_SECS` | `300` | プロキシ通信の無通信タイムアウト（秒） |

> **起動時バリデーション**:
> - `--tls-cert` と `--tls-key` は片方のみ指定された場合は起動エラーとする。
> - `--proxy-user` と `--proxy-pass` も片方のみ指定は起動エラーとする。
> - `--proxy-user` 未設定かつプロキシ待ち受けアドレスが非ループバック（例: `0.0.0.0:...`）の場合は、`ftlog::warn!` で警告を出力する。

---

## 5. 機能 1: フォワードプロキシ & リモート DNS 解決

### 5.1 共通アウトバウンド接続モジュール（`src/proxy/outbound.rs`）

```rust
#[derive(Debug, Clone)]
pub enum TargetAddr {
    Ip(std::net::SocketAddr),
    Domain(String, u16),
}

pub enum ProxyError {
    DnsFailed(std::io::Error),
    Forbidden,
    ConnectionRefused(std::io::Error),
    TimedOut,
    Io(std::io::Error),
}
```

**`resolve_and_connect` の処理手順**:
1. **サーバ側 DNS 解決**:
   - `TargetAddr::Ip(addr)` → `[addr]`
   - `TargetAddr::Domain(host, port)` → `veil::tokio::net::lookup_host((host.as_str(), port)).await` を呼び出す。これによりアプリ稼働サーバの `/etc/hosts`・`/etc/resolv.conf`・内部 DNS を使って解決される。
2. **宛先 ACL 検査 (`EgressAcl`)**:
   - 解決された各 `SocketAddr` に対し、**接続前**に `acl.check(addr.ip())` を判定する。
   - `deny_cidrs` に 1 つでも一致すれば拒否。
   - `allow_cidrs` が非空で、かつ 1 つも一致しなければ拒否。
   - 解決された全 IP が拒否された場合は `ProxyError::Forbidden` を返す。
3. **接続確立**:
   - 許可された IP に対し順番に `veil::tokio::time::timeout(connect_timeout, TcpStream::connect(addr)).await` を試行し、最初に成功した `TcpStream` と接続先 `SocketAddr` を返す。
4. **双方向リレー (`relay_bidirectional`)**:
   - `veil::tokio::io::copy_bidirectional(&mut client, &mut upstream)` を基本とする。
   - アイドルタイムアウト（`--proxy-idle-timeout-secs`）を適用する場合は、`into_split()` で `(cr, cw)` と `(ur, uw)` に分け、読み取り側でタイムアウト付きコピーを行う。

### 5.2 SOCKS5 プロキシ仕様（`src/proxy/socks5.rs`）

1. **Greeting（バージョン & 認証方式選択）**:
   - クライアントから `VER` (1 byte), `NMETHODS` (1 byte), `METHODS` (`NMETHODS` bytes) を受信。
   - `VER != 0x05` なら即切断。
   - 認証有効時（`proxy_auth` が `Some`）:
     - `METHODS` に `0x02` (Username/Password) が含まれれば `0x05 0x02` を返し、RFC 1929 サブネゴシエーションへ進む（`VER=0x01`, `ULEN`, `UNAME`, `PLEN`, `PASSWD` を読み、`subtle::ConstantTimeEq` で照合。成功なら `0x01 0x00`、失敗なら `0x01 0x01` を返して切断）。
     - 含まれなければ `0x05 0xFF` を返して切断。
   - 認証無効時: `METHODS` に `0x00` があれば `0x05 0x00` を返し、無ければ `0x05 0xFF` で切断。
2. **Request 解析**:
   - `VER` (`0x05`), `CMD`, `RSV` (`0x00`), `ATYP` を受信。
   - `CMD != 0x01` (CONNECT 以外) → `REP = 0x07` (Command not supported) を返して切断。
   - `ATYP`:
     - `0x01`: IPv4 (4 bytes) + Port (2 bytes BE) → `TargetAddr::Ip`
     - `0x03`: Domain len `L` (1 byte) + Domain (`L` bytes UTF-8) + Port (2 bytes BE) → `TargetAddr::Domain`
     - `0x04`: IPv6 (16 bytes) + Port (2 bytes BE) → `TargetAddr::Ip`
     - その他 → `REP = 0x08` (Address type not supported) で切断。
3. **接続と応答**:
   - `resolve_and_connect` を実行。
   - 成功時: `0x05 0x00 0x00 0x01 0.0.0.0 0`（または `upstream.local_addr()`）を返送し、双方向リレー開始。
   - 失敗時の `REP` マッピング: `Forbidden` → `0x02`, `DnsFailed`/`TimedOut` → `0x04`, `ConnectionRefused` → `0x05`, その他 → `0x01`。

### 5.3 HTTP プロキシ仕様（`src/proxy/http.rs`）

1. **リクエストヘッダ読み取り**:
   - クライアントから `\r\n\r\n` までを読み取る（上限 16 KiB。超過時は `431 Request Header Fields Too Large`）。
   - `\r\n\r\n` の後ろに既に読み込まれた先読みバイト列（`leftover`）は保持しておく。
2. **プロキシ認証**:
   - 認証有効時、`Proxy-Authorization: Basic <base64>` ヘッダを検証（大文字小文字非区別でヘッダ名照合、`subtle::ConstantTimeEq` で検証）。
   - 失敗/欠如時は `HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm="veil-proxy"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n` を返して切断。
3. **分岐 A: `CONNECT` メソッド（HTTPS / TCP トンネル）**:
   - リクエストターゲット `host:port`（ポート省略時は `443`、IPv6 `[::1]:443` にも対応）をパースして `TargetAddr` を生成。
   - `resolve_and_connect` 成功後、`HTTP/1.1 200 Connection Established\r\n\r\n` をクライアントへ送信。
   - `leftover` が非空なら上流へ書き込み、双方向リレーを開始。
   - 失敗時は `Forbidden` → `403`, `TimedOut` → `504`, その他 → `502` を返して切断。
4. **分岐 B: 通常 HTTP メソッド（`GET http://internal.local/path HTTP/1.1` 等）**:
   - 絶対 URI `http://host[:port]/path?query` をパース。
   - `resolve_and_connect` で上流へ接続。
   - リクエストラインをオリジン形式（`METHOD /path?query HTTP/1.1`）に書き換え、`Proxy-Authorization` / `Proxy-Connection` / `Connection` を除去して `Connection: close` を付与し、上流へ送信する。
   - `leftover` があれば続けて上流へ送り、以降双方向リレーする。

### 5.4 単一ポート自動判別（`--unified-proxy-listen`）

- 1 ポートで両方受け付ける場合、accept 直後に `client.peek(&mut buf[..1]).await` を 1 回だけ行う。
- 先頭バイトが `0x05` なら `socks5::handle(client, state)`、それ以外の可視 ASCII 文字なら `http::handle(client, state)` へディスパッチする。

---

## 6. 機能 2: JSON コマンド実行 & stdout/stderr 確認 API

### 6.1 認証仕様（`src/auth.rs`）

- すべての `/api/v1/*` エンドポイントで `Authorization: Bearer <token>` を検証する。
- トークン比較は `subtle::ConstantTimeEq` で定数時間比較を行う。
- 失敗時は `401 Unauthorized`（`{"error": "unauthorized"}`）を返す。

### 6.2 API エンドポイント一覧

#### (1) `POST /api/v1/exec`（同期コマンド実行）

- **Request Body (`ExecRequest`)**:
  ```json
  {
    "program": "uname",
    "args": ["-a"],
    "shell": false,
    "cwd": "/tmp",
    "env": { "LC_ALL": "C" },
    "timeout_secs": 15
  }
  ```
  - `program: String`（必須、空文字は `400`）
  - `args: Vec<String>`（省略時 `[]`）
  - `shell: bool`（省略時 `false`。`true` の場合、起動フラグ `--allow-shell` が `false` なら **`403 Forbidden`** を返す）
  - `cwd: Option<String>`
  - `env: Option<HashMap<String, String>>`
  - `timeout_secs: Option<u64>`（指定時は `min(timeout_secs, args.exec_timeout_secs)` でクランプ）
- **Response Body (`ExecResponse`, HTTP 200)**:
  ```json
  {
    "exit_code": 0,
    "stdout": "Linux ...\n",
    "stderr": "",
    "timed_out": false,
    "truncated": false,
    "duration_ms": 23
  }
  ```
  - バイナリ出力が含まれる場合は `String::from_utf8_lossy` で安全に文字列化する。
  - `stdout` または `stderr` が `--max-output-bytes` を超えた場合は上限までで切り詰め、`truncated: true` とする。
  - 実装: ハンドラ内で `veil::tokio::task::spawn_blocking(move || runner::run_sync(req, limits)).await` を呼び出す。

#### (2) `GET /api/v1/exec/ws`（WebSocket リアルタイムストリーミング）

- **プロトコル**: `WebSocketUpgrade`（`#[veil::route(path = "/api/v1/exec/ws", method = "GET")]`）
- **フロー**:
  1. ハンドラ冒頭で Bearer 認証を検証（不一致なら `401` でアップグレード前に拒否）。
  2. `upgrade.on_upgrade(|ws: WebSocket| async move { ... })` 内で `let (tx, mut rx) = ws.split();` を取得。
  3. 最初のメッセージとして `ExecRequest` の JSON テキストフレームを受信・パース。不正な JSON や `--allow-shell=false` 時の `shell: true` なら `{"type": "error", "message": "..."}` を送って終了。
  4. `std::sync::Arc<AtomicBool>` のキャンセルフラグ `cancelled` を用意し、`std::thread::spawn` で管理スレッドを起動する。
  5. 管理スレッドは `std::process::Command`（`Stdio::piped()`）を起動し、`stdout` 用・`stderr` 用に 2 本のリーダースレッドを立て、チャンク（例: 4 KiB 単位）を読むたびに `tx.send(Message::Text(...))` を直接呼ぶ。
     - `tx`（`WsSender`）は `Clone + Send` のため、リーダースレッド・管理スレッドからロックなしで安全に送信できる。
  6. 管理スレッドは 50ms ポーリング等で `child.try_wait()` と `cancelled.load(...)`・タイムアウトを監視し、タイムアウトまたはキャンセル検知時は子プロセスを停止し `wait()` で回収する。
  7. リーダースレッドの `join()` 完了後、管理スレッドが `{"type": "exit", "exit_code": ..., "timed_out": ..., "duration_ms": ...}` を `tx.send(...)` で送信する。
  8. 一方、ワーカー上の `async move` 側では `while let Some(msg) = rx.recv().await` を回し続ける（これにより `tx` からの送信が即座にフラッシュされる）。クライアントから `{"type": "cancel"}` または `Message::Close` を受け取るか、`rx.recv()` が `None`/エラーになったら `cancelled.store(true, Ordering::Release)` を立ててループを抜ける。
- **メッセージ形式（Server → Client）**:
  - `{"type": "stdout", "data": "..."}`
  - `{"type": "stderr", "data": "..."}`
  - `{"type": "exit", "exit_code": 0, "timed_out": false, "duration_ms": 1240}`
  - `{"type": "error", "message": "..."}`

#### (3) `GET /api/v1/dns/resolve`（リモート DNS 解決診断）

- クエリ: `?host=internal.corp.local&port=443`（`port` 省略時 `80`）
- 処理: Bearer 認証後、`veil::tokio::net::lookup_host((host.as_str(), port)).await` を実行し、解決されたアドレス一覧を JSON で返す。
  ```json
  {
    "host": "internal.corp.local",
    "port": 443,
    "addresses": ["10.20.30.40:443"]
  }
  ```

---

## 7. ディレクトリ構成と実装ステップ

### 7.1 ファイル構成

```text
bridge-shellgate/
├── Cargo.toml
├── config.toml                  # 任意（[logging] や [api] の微調整用）
└── src/
    ├── main.rs                  # CLI パース, AppState 生成, App::on_setup, App::run
    ├── config.rs                # CliArgs, AppState, EgressAcl (ipnet)
    ├── auth.rs                  # Bearer トークン検証, Proxy Basic / RFC1929 検証
    ├── proxy/
    │   ├── mod.rs               # veil::tokio::runtime 起動, SOCKS5/HTTP/Unified Accept ループ
    │   ├── outbound.rs          # TargetAddr, resolve_and_connect, 双方向リレー
    │   ├── socks5.rs            # RFC 1928 / 1929 プロトコル実装
    │   └── http.rs              # CONNECT トンネル & 平文 HTTP プロキシ転送
    └── exec/
        ├── mod.rs               # ExecRequest / ExecResponse / WsServerEvent 型定義
        ├── runner.rs            # 同期/非同期コマンド起動、タイムアウト・出力上限制御
        ├── sync_api.rs          # POST /api/v1/exec, GET /api/v1/dns/resolve
        └── ws_api.rs            # GET /api/v1/exec/ws (WebSocketUpgrade)
```

### 7.2 実装順序（AI 実装者向けステップ）

1. **ステップ 1（プロジェクト骨格と起動配線）**: `Cargo.toml`、`src/config.rs`（`CliArgs`・`EgressAcl`）、`src/auth.rs`、`src/main.rs` を作成し、`App::new().config(...).state(...).route_from_macros().on_setup(...).run()` で起動できる最小構成を通す。
2. **ステップ 2（アウトバウンド・プロキシ実装）**: `src/proxy/outbound.rs` → `socks5.rs` → `http.rs` → `mod.rs` を実装し、`veil::tokio::runtime` 上で単体・疎通テストを通す。
3. **ステップ 3（コマンド実行・DNS 診断 API）**: `src/exec/runner.rs` → `sync_api.rs` → `ws_api.rs` を実装し、タイムアウト・キャンセル・出力上限を含めて単体テストを通す。
4. **ステップ 4（結合検証）**: 第 10 節の検証コマンドをすべて実行し、期待結果を確認する。

---

## 8. 実装時の注意事項・禁止事項（Pitfalls）

1. **`tokio` クレートを `Cargo.toml` に直接追加しない**: 必ず `veil::tokio::*` を使用する。
2. **`on_setup` や `main` で直接 `veil::tokio::spawn` を呼ばない**: 必ず `std::thread::spawn` 内で `veil::tokio::runtime::Builder` をビルドし、`rt.block_on(...)` 内でタスクを spawn する。
3. **プロキシに `App::l4_tcp` を使わない**: `L4Connection` の `&mut self` 制約により全二重リレーでデッドロック・キャンセル不整合を起こすため、`veil::tokio::net::TcpListener` を使う。
4. **`std::net::ToSocketAddrs` で同期 DNS 解決をしない**: プロキシおよび API ハンドラでは必ず `veil::tokio::net::lookup_host` を使い、イベントループをブロックさせない。
5. **WebSocket の `WsReceiver::recv().await` を止めない**: `WsSender` からの送信は `WsReceiver` 側が `recv().await` で駆動するため、送信専用スレッドとは別にワーカー側の `rx.recv().await` ループを終了まで回し続けること。
6. **`enable_seccomp` / `enable_landlock` を `true` にしない**: コマンド実行機能がカーネルに拒否されるため `false` を維持する。

---

## 9. `v0.11.0` → `v0.12.0` アップグレード計画

1. **`Cargo.toml` の更新**: `veil-proxy` を `0.12.0`（または該当タグ）へ更新して `cargo update -p veil-proxy` を実行する。
2. **プロキシ起動のワーカー統合（任意）**: `v0.12.0` では `App::on_worker_start(|info| ...)` が利用可能となるため、専用スレッドの `veil::tokio::runtime` を残す構成から、`veil` 本体のワーカー起動フックへ統合する選択肢も取れる（ただし SIGHUP リロード時の独立制御を優先する場合は専用スレッド構成の維持でも問題ない）。
3. **自動享受される改善**: `veil::api::ws` / JSON 応答 / 圧縮 / アクセスログ / `offload` の通知信頼性や高負荷時レイテンシ改善が、アプリコード無変更で反映される。

---

## 10. 設計レビュー・テスト検証チェックリスト

実装完了後、以下の観点でレビューおよび動作確認を実施すること。

### 10.1 設計レビューチェックリスト

- [ ] `Cargo.toml` に外部 `tokio` 依存が混入していないか。
- [ ] `on_setup` 内で直接 `veil::tokio::spawn` していないか（専用スレッド + `veil::tokio::runtime` になっているか）。
- [ ] SOCKS5 (`ATYP=0x03`) と HTTP プロキシ (`CONNECT` / 絶対 URI) の両方で、クライアント側ではなく**サーバ側**の `lookup_host` が呼ばれているか。
- [ ] DNS 解決後の IP アドレスに対して `EgressAcl` が適用されているか（意図しない内部アドレスへの誤アクセス防止）。
- [ ] トークン・パスワード比較に `subtle::ConstantTimeEq` が使われているか。
- [ ] `--allow-shell=false` のとき `shell: true` リクエストが `403` で拒否されるか。
- [ ] WebSocket 切断またはタイムアウト時に子プロセスが確実に終了・`wait` 回収され、不要なプロセスが残留しないか。

### 10.2 結合テストシナリオ

| # | 検証項目 | 確認方法・送信内容 | 期待結果 |
|---|---|---|---|
| 1 | **SOCKS5 リモート DNS + HTTP** | SOCKS5 (`127.0.0.1:1080`) 経由でリモート名前解決モード（`ATYP=0x03`）を使い、サーバ側でのみ解決できる内部ドメインへ接続 | サーバ側で名前解決され、HTTP レスポンスが返ること |
| 2 | **HTTP プロキシ `CONNECT`** | HTTP プロキシ (`127.0.0.1:3128`) 宛てに `CONNECT internal.corp.local:443` を送信 | `200 Connection Established` 後、TLS 通信が通ること |
| 3 | **DNS 解決診断 API** | `GET /api/v1/dns/resolve?host=internal.corp.local&port=443`（Bearer 認証付き） | 解決済み IP アドレス一覧の JSON が返ること |
| 4 | **同期 JSON コマンド実行** | `POST /api/v1/exec` に `{"program":"uname","args":["-a"]}` を送信 | `exit_code: 0` と `stdout` / `stderr` を含む JSON が返ること |
| 5 | **WebSocket ストリーミング** | `GET /api/v1/exec/ws` に接続し、`ExecRequest` を送信 | `stdout` / `stderr` イベントが逐次受信され、終了時に `exit` イベントが届くこと |
| 6 | **タイムアウト・切断回収** | 長時間スリープするコマンドを実行中にタイムアウトまたは WS 切断 | 子プロセスが即座に停止・回収され、残存プロセスが無いこと |
