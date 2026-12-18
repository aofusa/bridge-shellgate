# F-003 コマンド実行と DNS 診断

- 状態: 完了
- 一覧: [backlog.md](../backlog.md)
- 関連: [F-001](F-001-startup.md)
- 仕様: [bridge-shellgate-v2.md](../../specs/bridge-shellgate-v2.md) の 6 節、ADR-03

## やること

`POST /api/v1/exec`、`GET /api/v1/exec/ws`、`GET /api/v1/dns/resolve` を実装する。プロセス実行は `std::process::Command`。`tokio::process` は使わない。

## 設計

- Bearer 比較は長さを見てから `subtle::ConstantTimeEq`。不一致は `401` と `{"error":"unauthorized"}`。
- 空の `program` は `400`。`shell: true` で `--allow-shell` が無いときは `403`。タイムアウトは `min(要求, --exec-timeout-secs)`。
- 同期 API は `veil::tokio::task::spawn_blocking` の中で `run_sync`。出力は `from_utf8_lossy`。各ストリームが `--max-output-bytes` を超えたら打ち切り、`truncated: true`。
- `shell: false` は `Command::new(program).args(args)`。`shell: true` は `sh -c <program> -- <args...>`。環境変数は置き換えではなく上書き。stdin は null。
- Unix では `process_group(0)` を付け、タイムアウトとキャンセルでは `kill(-pid, SIGKILL)` のあと `wait` する。`Child` を握っているガードの `Drop` でも同じ回収をする。
- WebSocket はアップグレード抽出の前に Bearer を見る。未認証はハンドシェイク不正の `400` より先に `401`。`WebSocketUpgrade` をルート引数にすると、マクロがハンドラより先に抽出し、未認証の非ハンドシェイクが `400` になるため、認証後に `FromRequest` を呼ぶ。
- 最初のテキストが `ExecRequest`。不正と shell 禁止は `{"type":"error",...}` を送ってコールバックを抜ける。veil はコールバック戻りで送信キューを流す。
- 実行は `std::thread`。`WsSender::send` は `Clone + Send` で、リーダースレッドから直接呼ぶ。ワーカー側は `rx.recv().await` を閉じるまで回し、`{"type":"cancel"}` か `Close` でキャンセルフラグを立てる。
- DNS 診断は `lookup_host((host, port))`。`port` の既定は 80。失敗は `502`。
- `into_test_client` は状態を一度だけ確定する。API のテストクライアントは 1 本にまとめる。WebSocket の実接続は TestClient では張れないので、キャンセルとプロセス回収は `run_streaming` の単体テストで見る。

## 完了条件

同期 API の認証・実行・shell 拒否・DNS と、ランナーのタイムアウト・打ち切り・プロセスグループ回収のテストが通る。
