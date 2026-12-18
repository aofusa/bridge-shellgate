# B-001 Windows / macOS でのプロキシ待ち受け・シェル実行・プロセス回収・テスト非互換

- 状態: 未着手
- 一覧: [backlog.md](../backlog.md)

## 症状

1. Windows で既定設定（`--proxy-threads 2`）のまま起動すると、2 つ目のプロキシリスナーが同一アドレスへ `bind` して `AddrInUse` で起動失敗する。
2. Windows で `shell: true` のコマンド実行を行うと、`sh` が存在せず `failed to spawn` で失敗する。
3. Windows でタイムアウトや WebSocket キャンセルが発生した際、子プロセスのみ `kill()` され孫プロセスが残留する恐れがある。
4. `cargo test` の一部テストが `sh` / `sleep` / `/proc/{pid}` に依存しており、Windows や macOS（`/proc` 非存在）で失敗する。

## 再現手順

1. Windows 向けにクロスビルドしたバイナリを既定引数で起動する。
2. Windows 上で `{"program":"echo hi","shell":true}` を実行する。
3. macOS または Windows で `cargo test` を実行する。

## 原因

- `src/proxy/mod.rs`: `#[cfg(unix)]` で `SO_REUSEPORT` を設定する一方、リスナーループ自体は OS を問わず `threads` 回 `bind_listener` を呼んでいる。
- `src/exec/runner.rs`: `spawn_command` が OS 分岐なしで `Command::new("sh")` を呼び、`kill_tree` が `#[cfg(unix)]` のみプロセスグループ終了を行っている。テストも Linux 固有の `/proc` を参照している。

## 改修案

1. `src/proxy/mod.rs`: `#[cfg(unix)]` は従来通りワーカー毎の `SO_REUSEPORT` リスナーとし、`#[cfg(not(unix))]`（Windows）ではリスナーを各アドレス 1 つだけ `bind` して `accept` し、接続処理をランタイムへ `spawn` する。
2. `src/exec/runner.rs`: `shell: true` 時に `#[cfg(windows)]` では `cmd.exe /C` を使用する。また Windows の `kill_tree` では `taskkill /PID <pid> /T /F` を呼び出してプロセスツリーごと停止する。
3. テストを 3 OS で動くコマンド・プロセス存在確認（Unix は `libc::kill(pid, 0)`、Windows は OS 適用の終了確認）へ書き換える。
