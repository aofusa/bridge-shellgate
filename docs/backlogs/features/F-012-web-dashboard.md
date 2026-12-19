# F-012 Web ダッシュボード

- 状態: 進行中
- 一覧: [backlog.md](../backlog.md)

## やること

単独バイナリに内蔵（`include_str!`、外部ファイル・CDN 非依存）され、ブラウザから本アプリの各機能を直感的に操作できる Web ダッシュボードを実装する。

## 設計

- **有効化制御**: `--enable-ui`（`APP_ENABLE_UI`、既定 `true`）。無効時は `404`。
- **ルーティングと認証**:
  - `GET /`（および `GET /ui`）: 単一 HTML/CSS/JS のダッシュボード画面を配信。
  - 画面上で Bearer トークンを入力し `sessionStorage` に保持（ログアウトで即消去）。全 API 呼び出しは既存の Bearer 認証で保護。
  - 追加 REST API（Bearer 認証必須）:
    - `GET /api/v1/info`: OS・アーキテクチャ・バージョン・有効プロキシ・`allow_shell`・上限値（MCP `server_info` と共通）。
    - `POST /api/v1/http/request`: サーバ側から内部 Web サービスへ HTTP/HTTPS リクエストを実行（MCP `proxy_http_request` と共通、`EgressAcl` 適用）。
- **画面構成（タブ UI）**:
  1. **Terminal（シェル / コマンド実行）**: `GET /api/v1/exec/ws` によるリアルタイム `stdout`/`stderr` 色分けストリーミング、実行中キャンセル、`shell: true` トグル、`cwd`/タイムアウト指定、コマンド実行履歴と再実行。
  2. **HTTP Client（ブラウザ版 cURL）**: サーバ側プロキシ経路での HTTP/HTTPS リクエスト送信（メソッド・URL・ヘッダ・ボディ・自己署名 TLS 許可）、ステータス・所要時間・ヘッダ・ボディ（JSON 自動整形・コピー）表示。
  3. **DNS Lookup（DNS 解決診断）**: `GET /api/v1/dns/resolve` によるサーバ視点の名前解決結果表示。
  4. **Overview（サーバ情報 & 接続スニペット）**: 稼働環境・有効機能のステータス表示と、`curl --proxy` / ブラウザ設定 / MCP 設定 JSON のワンクリックコピー。

## 完了条件

- `GET /`, `GET /api/v1/info`, `POST /api/v1/http/request` のテストがすべて通る。
- 外部 CDN や外部静的ファイルに依存せず単独バイナリで動作する。
