# F-020 シェルから永続 PTY セッションへ直接接続する `attach` サブコマンド

- 状態: 未着手
- 一覧: [backlog.md](../backlog.md)

## 背景と課題

現在、シェル/CLI からリモートの永続 PTY セッションへ接続するには `curl` と外部 WebSocket クライアント（`websocat` や Python スクリプト等）を組み合わせる必要がある。`mcp-stdio` と同様に、配布される単独バイナリ自身にクライアントサブコマンド `attach` を同梱すれば、追加ツールなしで普段のローカル端末から SSH と同じ感覚でリモート永続セッション（およびその中の `vim` / `tmux`）を操作できる。

## CLI 仕様

```text
bridge-shellgate attach --url http(s)://<server>:8080 --token <token> [--id <session_id>] [--create] [--name <name>] [--ca-cert <path>] [--insecure]
```

| 引数 | 環境変数 | デフォルト | 説明 |
|---|---|---|---|
| `--url` | `APP_URL` | **必須** | 接続先サーバのベース URL（例: `http://127.0.0.1:8080` または `https://<server>:8080`） |
| `--token` | `APP_AUTH_TOKEN` | **必須** | Bearer 認証トークン |
| `--id` | なし | なし | 接続する既存セッション ID（省略時は `--create` 相当で新規作成または既存先頭へ接続） |
| `--name` | なし | なし | 新規作成時のセッション名 |
| `--ca-cert` | `APP_CA_CERT` | なし | 自己署名・社内 CA の PEM 証明書パス（`https://` 接続時） |
| `--insecure` | `APP_INSECURE` | `false` | TLS 証明書検証スキップ（開発・検証用） |

## 設計（`tokio` 非依存・追加クレート最小）

- **モジュール**: `src/session/client.rs`（`SubCommand::Attach(AttachArgs)` から呼び出し）。
- **接続フロー**:
  1. `--id` が未指定なら `POST /api/v1/sessions`（既存の同期 HTTP/HTTPS クライアント `src/mcp/http_client.rs` を流用）で新規セッションを作成し `id` を取得。
  2. `GET /api/v1/sessions/ws?id=<id>` へ `Authorization: Bearer <token>` 付きで軽量 RFC 6455 WebSocket ハンドシェイクを実行（`http://` は `StdTcpStream`、`https://` は既存の `rustls` 設定を流用）。
  3. ローカル端末を raw モードへ切り替え（Unix: `libc::tcgetattr`/`tcsetattr` + `RAII` ガードで終了時必ず復元、Windows: `windows-sys` の `GetConsoleMode`/`SetConsoleMode` + 仮想端末処理有効化）。
  4. 現在の端末サイズ（`TIOCGWINSZ` / `GetConsoleScreenBufferInfo`）を `{"type":"resize",...}` で送信（Unix では `SIGWINCH` 検知で追従）。
  5. 入力スレッド（`stdin` -> `{"type":"input","data":...}`）と受信ループ（`{"type":"output","data":...}` -> `stdout` へそのまま書き出し）を並行実行。
  6. デタッチキー（`Ctrl+]` = `0x1d`）でローカル端末を安全に復元して終了（リモートセッションは生かしたまま維持）。

## 完了条件

- `bridge-shellgate attach` でセッション作成・接続・コマンド実行・`Ctrl+]` デタッチ・再接続（状態と履歴の復元）が動作する。
- RFC 6455 フレームエンコード/デコードおよび `attach` 引数パースの単体テストが通る。
- Linux / Windows / macOS の 3 OS クロスビルドが成功する。
