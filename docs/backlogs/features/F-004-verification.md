# F-004 検証

- 状態: 完了
- 一覧: [backlog.md](../backlog.md)
- 関連: [F-001](F-001-startup.md)、[F-002](F-002-forward-proxy.md)、[F-003](F-003-exec-api.md)
- 仕様: [bridge-shellgate-v2.md](../../specs/bridge-shellgate-v2.md) の 10 節

## 設計レビュー

| 観点 | 確認方法 |
|---|---|
| `Cargo.toml` に `tokio` が無い | 依存一覧 |
| `on_setup` から `veil::tokio::spawn` を呼ばない | `src/main.rs` は `proxy::install` だけ |
| サーバ側 `lookup_host` | `src/proxy/outbound.rs` と DNS ルート |
| 解決後の IP に ACL | `resolve_and_connect` |
| 定数時間比較 | `src/auth.rs` |
| shell 拒否 | ハンドラの `403` とランナーの検証 |
| 子プロセス回収 | `ChildGuard` とストリーミングのキャンセルテスト |
| seccomp / landlock は無効 | `src/main.rs` の `build_config` が `false` を固定する |

## 結合テストと仕様 10.2 の対応

この環境に `internal.corp.local` は無い。サーバ側で解決できる名前の代替として `localhost` と `127.0.0.1` を使う。

| # | 仕様の項目 | 自動テストで見ること |
|---|---|---|
| 1 | SOCKS5 リモート DNS | `ATYP=0x03` の `localhost` 経由でエコーが返る |
| 2 | HTTP `CONNECT` | `127.0.0.1` へ `200` のあとエコーが返る。実 TLS の終端は置いていない |
| 3 | DNS 診断 API | `GET /api/v1/dns/resolve?host=localhost&port=80` がアドレス一覧を返す |
| 4 | 同期コマンド実行 | `echo hi` が `exit_code: 0` と stdout を返す |
| 5 | WebSocket ストリーミング | TestClient ではアップグレードできない。ランナーが stdout イベントと `exit` を出すことは、キャンセルテストのイベント列で一部だけ見る |
| 6 | タイムアウトと切断回収 | `sleep 30` の 1 秒タイムアウト、および `sleep` を孫にした shell のキャンセル後に `/proc/<pid>` が消える |

`cargo test` は 17 件すべて成功した（2026-12-18）。プロキシ結合テストは約 1 秒で、SOCKS5 の IPv4 と `localhost`、HTTP `CONNECT`、絶対 URI の書き換え、`127.0.0.0/8` の拒否（REP `0x02`）、ユーザ名パスワード方式の拒否、単一ポートの先頭バイト判別を確認した。

未実施のまま残るもの: 仕様 2 の「TLS 通信が通る」実サーバ、仕様 5 の生の WebSocket クライアント。WebSocket のプロセス回収は `run_streaming` の単体テストで確認した。ここが落ちたら [bugs](../bugs/) に追加し、[backlog.md](../backlog.md) を更新する。
