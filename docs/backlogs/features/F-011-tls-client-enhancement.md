# F-011 mcp-stdio およびプロキシ HTTP リクエストの HTTPS (TLS) 対応強化

- 状態: 進行中
- 一覧: [backlog.md](../backlog.md)

## やること

既存の依存ツリーに含まれる `rustls` / `webpki-roots` / `rustls-native-certs`（`aws-lc-rs` プロバイダ）を活用し、`tokio` を追加せずに以下を HTTPS 対応する。

1. **`mcp-stdio` サブコマンドの `https://` 対応**
   - `--url https://...` で TLS 有効化されたリモートサーバの `/mcp` へ接続できるようにする。
   - 自己署名証明書・社内 CA 向けに `--ca-cert <path>`（`APP_MCP_CA_CERT`）および検証スキップ用 `--insecure`（`APP_MCP_INSECURE`、既定 `false`）を追加する。
2. **サーバ側 HTTP リクエスト機能（MCP `proxy_http_request` および REST API `POST /api/v1/http/request`）の `https://` 対応**
   - `https://` URL をパースし、サーバ側 DNS 解決 -> `EgressAcl` 検証 -> TCP 接続 -> TLS ハンドシェイク（SNI 対応）-> HTTP/1.1 送受信を行う。
   - 社内自己署名証明書向けにリクエスト単位の `insecure_tls: bool`（既定 `false`）に対応する。

## 完了条件

- `http://` と `https://` の両方で `mcp-stdio` および `proxy_http_request` の単体・結合テストが通る。
- 接続前に `EgressAcl` が適用されることがテストで確認されている。
