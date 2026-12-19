# F-019 Web ダッシュボード PTY UX 改善（初回自動ロード・ANSI/OSC 対応・TUI 端末エミュレーション）

- 状態: 未着手
- 一覧: [backlog.md](../backlog.md)

## 背景と課題

v0.2.0 の永続 PTY セッション動作確認において、Web ダッシュボード（`src/ui/dashboard.html`）に以下の改善点が見つかった。

1. 上部の **Connect**（および `sessionStorage` 自動再接続）時に `refreshPtySessions()` が呼ばれず、既存セッションがあっても手動で **Refresh** を押すまでプルダウンが空になる。
2. 現在の `stripAnsi()` は CSI（`\x1b[...`）と BEL 終端の OSC（`\x1b]...\x07`）のみ除去しており、`ST`（`\x1b\\`）終端の OSC や `\r` が一部残る場合がある。
3. 現在は `<pre>` + 1 行入力欄の簡易端末のため、`vim` や `tmux attach` などのフルスクリーン TUI の画面再描画・キー入力（矢印キー、Esc、Tab、tmux プレフィックス `Ctrl+B`）を快適に操作できない。

## 設計

単独バイナリ配布・オフライン閉域動作（外部 CDN 非依存）を維持したまま、以下を実装する。

1. **初回接続時の自動ロード**
   - `connectAndLoadInfo()` 成功時に `serverInfo.allow_shell` が `true` なら `refreshPtySessions()` を自動実行する（`enable_files` が `true` の場合は Files タブ初回表示時に自動ロード）。
2. **本格的な端末エミュレーション（推奨: `@xterm/xterm` + `@xterm/addon-fit` のバイナリ内蔵）**
   - MIT ライセンスの事前ビルド済み `xterm.min.js` / `xterm-addon-fit.min.js` / `xterm.css` をリポジトリ内（例: `third_party/xterm/`、ライセンス本文同梱）へ配置し、`include_str!` でバイナリへ静的埋め込みし、専用ルート（`/ui/xterm.js`, `/ui/xterm.css` 等）または単一 HTML 内へ配信する。
   - キー入力（文字・矢印・Esc・Tab・`Ctrl+C`・`Ctrl+B` 等）をそのまま `{"type":"input","data":"..."}` で送信し、リサイズ（`FitAddon` + `ResizeObserver`）で `{"type":"resize","cols":...,"rows":...}` を自動送信する。
   - ブラウザのショートカット競合対策として、補助ボタン（`Ctrl+C`, `Ctrl+B`, `Esc`, `Tab`）および画面クリアボタンを併設する。
   - 併せて、フォールバック用の `stripAnsi()` も `ST` 終端 OSC（`\x1b\\`）や `\r` 制御に対応させる。

## 完了条件

- Connect 直後に既存 PTY セッション一覧が自動表示される。
- ブラウザ上の Terminal タブで `vim` / `tmux attach` / カラー出力 / 矢印キー / リサイズが外部 CDN なしで動作する。
- `cargo clippy --all-targets -- -D warnings` と `cargo test` が通る。
