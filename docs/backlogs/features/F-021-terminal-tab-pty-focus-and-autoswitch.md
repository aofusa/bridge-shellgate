# F-021: Web ダッシュボード Terminal タブの PTY 専有化・セッション選択時自動切替・`--allow-shell false` 代替表示

- 状態: `完了`
- 種別: 機能

## 背景と課題

1. Web ダッシュボードの Terminal タブには `Remote Command Execution`、`Output`、`Persistent Shell Session (PTY)` の 3 カードが縦に並んでおり、普段使いする PTY 端末が下部に押し込まれ高さも固定（360px）で窮屈だった。
2. 起動済み PTY セッションをドロップダウン（`#pty-select`）で選択しても自動で切り替わらず、毎回 `Connect` ボタンを押す必要があった。
3. 切り替え時に `ptyTerm.clear()` を使っていたため、`vim` や `tmux` の代替スクリーン・カーソル状態が残る問題や、旧 WebSocket の遅延 `onclose` が新接続を切断するレースコンディションがあった。

## 設計・改修内容

1. **Terminal タブの PTY 専有化と `--allow-shell false` 代替表示**:
   - 通常時（未接続および `--allow-shell true` 接続時）は `Persistent Shell Session (PTY)` カードのみを表示し、端末エリアの高さを `calc(100vh - 260px)`（最小 420px）へ拡大する。
   - `--allow-shell false` のサーバへ接続したときは、PTY 利用に `--allow-shell true` が必要である旨の案内バナーを表示するとともに、代替手段として `Remote Command Execution` と `Output` カードを表示する（`shell: true` チェックボックスは無効化）。
2. **セッション選択時の自動切替と初回自動接続**:
   - `#pty-select` の `change` イベントで即座に選択中セッションへ接続し、画面内容を切り替える。
   - 初回 Connect 時（`allow_shell === true`）、既存セッションが 1 件以上あれば自動で先頭（または選択中）セッションへ接続する。
   - `Kill` 後に残存セッションがあれば自動で次のセッションへ切り替え、0 件なら端末表示をリセットして `disconnected` 状態に戻す。
3. **端末リセットと WebSocket レース対策**:
   - セッション切り替え時は `ptyTerm.reset()` で代替スクリーン・色属性・カーソル位置を完全初期化してからサーバ側 64KB 履歴を再描画する。
   - WebSocket インスタンスごとに `if (ptyWs !== ws) return;` でガードし、切断時は `onclose = null` にしてから `close()` する。

## 検証項目

- `cargo clippy --all-targets -- -D warnings` が警告 0 件で通ること。
- `cargo test` が全件通過すること（`src/ui/mod.rs` の埋め込み HTML 検証を含む）。
- ローカルで複数 PTY セッションを起動し、セッション切り替え・履歴再送・`--allow-shell false` 代替表示が意図どおり動作すること。
- Windows (`x86_64-pc-windows-msvc`)・macOS (`universal2-apple-darwin`) 向けクロスビルド（直列実行）および配置・動作確認が完了すること。
