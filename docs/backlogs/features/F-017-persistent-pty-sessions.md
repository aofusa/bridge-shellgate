# F-017 v0.2.0 永続シェルセッション（PTY 常駐・再接続・WebSocket 双方向操作）

- 状態: 未着手
- 一覧: [backlog.md](../backlog.md)

## 背景と課題

現行の `POST /api/v1/exec`・`GET /api/v1/exec/ws` はリクエストごとに `Stdio::null()`（PTY なし）で単発プロセスを起動する設計のため:
- `tmux send-keys` + `tmux capture-pane` による間接的なセッション再利用は可能（Windows の `psmux` / Linux の `tmux` で動作確認済み）だが、対話的な操作や `tmux attach` はできない。
- クライアントやブラウザタブを閉じた後も同一のシェル状態（作業ディレクトリ・環境変数・対話プロセス）を使い回したいユースケースに標準対応できていない。

## 設計（アプリ内蔵の永続 PTY セッション）

- **PTY バックエンド**: `portable-pty`（Unix: POSIX PTY、Windows: ConPTY。単独バイナリ・3 OS クロスビルド対応）。
- **有効化制御**: `--allow-shell` 有効時のみ利用可能（または `--enable-pty` で個別制御。既定無効）。
- **セッション管理（`src/session/`）**:
  - サーバメモリ上に名前付き PTY セッション（例: `default`, `work1`）を保持（最大同時セッション数上限あり、例: 8）。
  - 各セッションは直近出力のリングバッファ（例: 64 KiB）を保持し、再接続時に直近の画面出力を復元できる。
  - シェルは Unix では `$SHELL`（既定 `/bin/sh`）、Windows では `pwsh.exe` / `powershell.exe` / `cmd.exe` を起動。
  - セッション内で `tmux attach` 等の TUI もそのまま操作可能。
- **API**:
  - `GET /api/v1/sessions`: 稼働中セッション一覧。
  - `POST /api/v1/sessions`: 新規セッション作成（`name`, `shell`, `cwd`, `cols`, `rows`）。
  - `DELETE /api/v1/sessions/:id`: セッション終了・プロセスツリー回収。
  - `GET /api/v1/sessions/:id/ws`: WebSocket 双方向 I/O（キー入力 `{"type":"input","data":"..."}`、リサイズ `{"type":"resize","cols":120,"rows":40}`、出力ストリーム）。
  - MCP ツール `session_exec` / `session_list`（任意連携）。
- **Web ダッシュボード連携**:
  - Terminal タブに「単発実行（Stateless）」と「永続セッション（Persistent PTY）」の切替を追加し、セッション作成・選択・再接続・終了をブラウザ上で完結させる。

## 完了条件

- セッション作成 -> コマンド実行（環境変数・`cd` 変更）-> 切断 -> 再接続後に状態が維持されていることのテストが通る。
- セッション削除時に子プロセスツリーが確実に回収される。
- Linux / Windows / macOS のクロスビルドが通る。
