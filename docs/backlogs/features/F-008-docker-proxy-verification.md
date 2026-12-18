# F-008 Docker 内部ネットワークによるフォワードプロキシ機能検証

- 状態: 進行中
- 一覧: [backlog.md](../backlog.md)

## やること

Docker の内部専用ネットワーク（`--internal`）上にテスト用内部 Web サービスと本アプリを配置し、ホストから直接到達できない内部 Web サービスへ本アプリのプロキシ経由で到達できることを検証する。

## 検証項目

1. ホストから内部 Web サービス（内部ホスト名・内部 IP）へ直接アクセスできないことの確認。
2. SOCKS5 プロキシ（リモート DNS 解決 `socks5h://`、認証あり/なし）経由で内部 Web サービスへ到達できること。
3. HTTP プロキシ（平文 HTTP GET および `CONNECT` トンネル、認証あり/なし）経由で内部 Web サービスへ到達できること。
4. 単一ポート自動判別（`--unified-proxy-listen`）で SOCKS5 と HTTP の両方が通ること。
5. `--deny-cidr` / `--allow-cidr` により内部 Web サービスへのアクセスを制御・遮断できること。
6. `/api/v1/dns/resolve`、`/api/v1/exec`、`/api/v1/exec/ws`、および MCP（`POST /mcp` の `dns_resolve` / `proxy_http_request` / `exec_command` / `server_info`）が内部ネットワーク環境で正常動作すること。

## 完了条件

上記全項目の検証結果を記録し、不具合があれば修正・再検証まで完了すること。検証後に一時コンテナ・ネットワークをクリーンアップする。
