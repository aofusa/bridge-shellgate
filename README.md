# veil-proxy-app

`veil-proxy` v0.11.0（`features = ["api"]`）の上で動くフォワードプロキシと、コマンド実行 API です。外部の `tokio` クレートは使いません。

仕様は [docs/specs/veil-proxy-app-v2.md](docs/specs/veil-proxy-app-v2.md)、タスクは [docs/backlogs/backlog.md](docs/backlogs/backlog.md) です。

## 起動

```bash
cargo run -- --auth-token "$APP_AUTH_TOKEN"
```

`--auth-token`（または `APP_AUTH_TOKEN`）は必須です。既定では次のアドレスで待ち受けます。

| 役割 | 既定 |
|---|---|
| API | `127.0.0.1:8080` |
| SOCKS5 | `127.0.0.1:1080` |
| HTTP プロキシ | `127.0.0.1:3128` |

プロキシの待ち受けがループバック以外で、プロキシ認証が無いときは警告します。`--tls-cert` と `--tls-key`、`--proxy-user` と `--proxy-pass` は、指定するなら両方必要です。

## API

すべての `/api/v1/*` は `Authorization: Bearer <token>` を要求します。

- `POST /api/v1/exec` — 同期実行。`stdout` / `stderr` / `exit_code` を JSON で返します。
- `GET /api/v1/exec/ws` — 最初のテキストフレームに同じ JSON を送り、`stdout` / `stderr` / `exit` を逐次受けます。
- `GET /api/v1/dns/resolve?host=example&port=80` — このサーバ側の名前解決結果を返します。

`shell: true` は `--allow-shell` があるときだけ実行されます。

## テスト

```bash
cargo test
```

結合テストは `localhost` と `127.0.0.1` を宛先に使います。仕様書の `internal.corp.local` は、この環境では名前が無いため代替しています。

## ライセンス

このアプリケーションは、次のどちらかを選んで利用できます。

- Apache License, Version 2.0（[LICENSE-APACHE](LICENSE-APACHE)）
- MIT License（[LICENSE-MIT](LICENSE-MIT)）

`veil-proxy` に同梱されている第三者コンポーネントの LICENSE も、同じ相対パスで置いてあります。

- [third_party/quinn-udp/LICENSE-APACHE](third_party/quinn-udp/LICENSE-APACHE)
- [third_party/quinn-udp/LICENSE-MIT](third_party/quinn-udp/LICENSE-MIT)
- [third_party/swagger-ui-dist/5.34.0/LICENSE](third_party/swagger-ui-dist/5.34.0/LICENSE)
- [third_party/wasmtime/LICENSE](third_party/wasmtime/LICENSE)
