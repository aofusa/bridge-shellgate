# B-003 tmux 等の親環境変数継承により PTY セッションから tmux アタッチできない不具合

- 状態: 完了
- 一覧: [backlog.md](../backlog.md)

## 症状

1. `tmux` 内で `bridge-shellgate` を起動した状態で、Web ダッシュボードの Terminal タブ（または `bridge-shellgate attach`）から永続 PTY セッションを開き `tmux attach` を実行すると、`sessions should be nested with care, unset $TMUX to force` 等のエラーが発生して接続できない。
2. 同様に、GNU `screen` や `zellij`、Python 仮想環境（`venv`）、一時的な環境変数（`APP_AUTH_TOKEN`、`APP_PROXY_PASS` 等）を含むシェルから起動した場合、親シェルの環境変数がそのまま子 PTY セッションへ漏洩する。
3. 非対話環境（systemd 等、`TERM` 未設定や `TERM=dumb`）から起動した場合や、`tmux` 内から起動した場合（`TERM=tmux-256color`）、子 PTY セッションに不適切な `TERM` が引き継がれ、TUI アプリや `tmux attach` が失敗・表示崩れを起こす。また、Unix の既定シェルが非ログインシェルとして起動されるため、ユーザのログインプロファイルが読み込まれない。

## 再現手順

1. `tmux` セッション内で `bridge-shellgate --allow-shell true --auth-token <TOKEN>` を起動する。
2. Web ダッシュボードの Terminal タブから PTY セッションを作成・接続する。
3. セッション内で `tmux attach` を実行すると `sessions should be nested with care, unset $TMUX to force` で終了コード 1 になる。

## 原因

- `src/session/mod.rs` が `portable_pty::CommandBuilder::new(&shell)` をそのまま使用しており、`portable-pty` の既定動作（`std::env::vars_os()` の全コピー）により親プロセスの環境変数が無加工で子シェルへ継承され、さらに非ログインシェルとして起動されるため。
- `src/exec/runner.rs` も `std::process::Command` で親環境変数をそのまま継承しており、`TMUX` / `TMUX_PANE` やサーバ機密変数が子プロセスへ渡るため。

## 改修案（案 B: 既定 `clean` モード + `--pty-env-mode` 切替）

1. **CLI 設定追加（`src/config.rs`）**:
   - `--pty-env-mode clean|inherit`（環境変数 `APP_PTY_ENV_MODE`、既定 `clean`）を追加する。
2. **PTY セッションのクリーン環境 + ログインシェル起動（`src/session/mod.rs`）**:
   - `clean` モード（既定）:
     - Unix: `cmd.env_clear()` 後、必須ベース（`HOME`, `USER`, `LOGNAME`, `SHELL`, 安全な初期 `PATH`, `TERM=xterm-256color`, `COLORTERM=truecolor`）と安全なホワイトリスト（`LANG`, `LC_*`, `TZ`, `TMPDIR`, `TMUX_TMPDIR`, `XDG_RUNTIME_DIR`, `DISPLAY`, `WAYLAND_DISPLAY`, `DBUS_SESSION_BUS_ADDRESS`, `SSH_AUTH_SOCK`）のみを設定する。`shell` 未指定時は `CommandBuilder::new_default_prog()` でログインシェル起動（`-bash` / `-zsh` 等）とする。
     - Windows: Win32 `CreateEnvironmentBlock(bInherit = FALSE)` によりシステム + ユーザの最新レジストリ環境からクリーンな環境ブロックを構築して投入する（失敗時は `inherit` 相当のサニタイズへフォールバック）。
   - `inherit` モード:
     - 親環境をベースに、マルチプレクサ系（`TMUX`, `TMUX_PANE`, `STY`, `WINDOW`, `TERMCAP`, `ZELLIJ`, `ZELLIJ_SESSION_NAME`, `ZELLIJ_PANE_ID`）、階層（`SHLVL`）、サーバ機密変数（`APP_AUTH_TOKEN`, `APP_PROXY_PASS`）を除去し、Unix では `TERM=xterm-256color` を設定する。
3. **単発コマンド実行 API のサニタイズ（`src/exec/runner.rs`）**:
   - 非対話・高速起動を維持したまま、マルチプレクサ系および `APP_AUTH_TOKEN`, `APP_PROXY_PASS` を `env_remove` する（リクエストの `req.env` 指定時は上書き優先）。
4. **検証**:
   - `clean` / `inherit` 両モード、ログインシェル起動、`exec` API の環境変数サニタイズと `req.env` 上書き優先のユニットテストを追加し、`cargo clippy`・`cargo test`・隔離 `tmux` 実機検証を通す。
