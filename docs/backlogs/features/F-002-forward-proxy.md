# F-002 フォワードプロキシ

- 状態: 完了
- 一覧: [backlog.md](../backlog.md)
- 関連: [F-001](F-001-startup.md)
- 仕様: [bridge-shellgate-v2.md](../../specs/bridge-shellgate-v2.md) の 5 節、ADR-01

## やること

SOCKS5（RFC 1928 / 1929）、HTTP `CONNECT`、絶対 URI の平文 HTTP を実装する。名前解決はサーバ側の `veil::tokio::net::lookup_host`。解決後の IP に宛先 ACL を適用してから接続する。

## 設計

- `App::l4_tcp` は使わない。`L4Connection` の入出力が `&mut self` だけで、全二重リレーと相性が悪い。
- 専用スレッドで `veil::tokio::runtime::Builder::new_multi_thread()` を作る。`Runtime::build` がワーカーを起こしたあと、オーナーが `block_on` に入る前に `runtime.spawn` する。`block_on` 中の `spawn` はオーナー上の `spawn_here` になり、I/O を作ったスレッドに固定されるため。
- ワーカーごとに `SO_REUSEADDR` と `SO_REUSEPORT` で同じアドレスへ `bind` し、そのワーカーが `accept` する。接続ごとの処理は `veil::tokio::spawn`（そのワーカー上）で行う。
- 待ち受け失敗は、タスク内で条件変数を待たせず `Notify` で起こしてからランタイムを捨て、`start` の呼び出し元へ `Err` を返す。
- テストと停止用に `ProxyGuard` の `Drop` が停止フラグを立て、オーナーの waker を起こし、スレッドの終了を待つ。本番の `on_setup` はガードを `static` に残し、途中で捨てない。
- ACL は deny が優先。allow が空なら deny 以外を許可する。解決した IP が全部拒否なら、接続せず `Forbidden`。
- アイドル時間はコピー全体の単一期限にしない。共有の最終活動時刻を見て、各方向の read / write の残り時間で待つ。片方がタイムアウトしても相手が活動を更新していれば続行する。`0` のときは `copy_bidirectional`。両方向は `join` で最後まで走らせ、half-close を残す。
- SOCKS の応答コードは仕様の通り。成功時のアドレスは `local_addr()`。失敗時は `0.0.0.0:0`。
- HTTP のヘッダ上限は 16 KiB で 431。認証失敗は仕様の 407 本文。`CONNECT` の既定ポートは 443、絶対 `http://` は 80。`https://` の絶対 URI は 400。失敗は Forbidden が 403、TimedOut が 504、それ以外は 502。
- 転送時は `Proxy-Authorization`、`Proxy-Connection`、`Connection` を除き、`Connection: close` を付ける。
- `--unified-proxy-listen` は専用リスナーに足す。先頭バイト `0x05` は SOCKS5、その他の可視 ASCII は HTTP。該当プロトコルが無効なら閉じる。

## 完了条件

`src/proxy` の単体テストと、エコーサーバ経由の結合テスト（SOCKS5 の IPv4 と `ATYP=0x03`、HTTP `CONNECT`、絶対 URI、deny、認証方式の拒否、単一ポート）が通る。
