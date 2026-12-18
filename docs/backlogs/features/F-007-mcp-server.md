# F-007 MCP サーバ（Streamable HTTP + stdio ブリッジモード）

- 状態: 未着手
- 一覧: [backlog.md](../backlog.md)
- 仕様: [bridge-shellgate-v2.md](../../specs/bridge-shellgate-v2.md)

## やること

AI エージェントから本アプリの機能（コマンド実行・内部ネットワーク DNS 解決・内部 Web サービスへの HTTP リクエスト・サーバ情報取得）を安全に利用できるよう、MCP（Model Context Protocol）サーバを本アプリの一部として実装する。

## 設計

- **依存制約**: `tokio` クレートを追加せず、`serde` / `serde_json` および既存の `veil::api` / `veil::tokio` 上に軽量 JSON-RPC 2.0 ベースで実装する。
- **モード 1: サーバ内蔵 Streamable HTTP（`POST /mcp`）**
  - 既存の API サーバ上で提供し、既存の Bearer トークン認証（`Authorization: Bearer <token>`）を必須とする。
  - `--enable-mcp`（環境変数 `APP_ENABLE_MCP`、既定 `true`）で有効/無効を切り替え可能にする。
  - JSON-RPC 2.0 の `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call` に対応する。
- **提供ツール（4 種）**
  1. `exec_command`: 同期コマンド実行（`program`, `args`, `shell`, `cwd`, `env`, `timeout_secs`）。`--allow-shell`・タイムアウト上限・出力上限をそのまま適用。
  2. `dns_resolve`: サーバ側ネットワーク視点での名前解決（`host`, `port`）。
  3. `server_info`: 稼働 OS・アーキテクチャ・有効なプロキシ種別・`allow_shell` 状態・上限値を返却。
  4. `proxy_http_request`: サーバ側から内部 Web サービスへ HTTP リクエスト（`url`, `method`, `headers`, `body`, `timeout_secs`）を実行し、ステータス・ヘッダ・ボディを返却。接続前に既存の `EgressAcl` を適用する。
- **モード 2: `stdio` ブリッジモード（`bridge-shellgate mcp-stdio` サブコマンド）**
  - ローカルの stdio 専用 MCP クライアント（Claude Desktop 等）からリモートサーバ上の `POST /mcp` へ中継するサブコマンド。
  - 引数: `--url`（`APP_MCP_URL`、例: `http://host:8080/mcp`）、`--token`（`APP_AUTH_TOKEN`）、`--timeout-secs`。
  - 標準入力から 1 行ずつ JSON-RPC メッセージを読み、HTTP POST でリモート `/mcp` へ転送し、応答を標準出力へ返す（通知等で HTTP 202 / 空応答の場合は出力しない）。

## 完了条件

- `POST /mcp` のハンドシェイク、ツール一覧、4 ツールの実行、認証エラー（401）、ACL 拒否、エラー応答の単体・結合テストが通る。
- `mcp-stdio` サブコマンドの標準入出力ブリッジ動作をテストで確認する。
