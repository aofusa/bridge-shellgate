# バックログ

状態は `未着手` / `進行中` / `完了` のいずれか。機能の設計は [features](features/)、不具合は [bugs](bugs/) に置き、この表のリンクを必ず一緒に更新する。

| ID | 状態 | 種別 | 内容 |
|---|---|---|---|
| [F-001](features/F-001-startup.md) | 完了 | 機能 | プロジェクト骨格、CLI、API サーバの起動配線 |
| [F-002](features/F-002-forward-proxy.md) | 完了 | 機能 | SOCKS5 / HTTP / 単一ポートのフォワードプロキシと宛先 ACL |
| [F-003](features/F-003-exec-api.md) | 完了 | 機能 | 同期実行、WebSocket ストリーミング、DNS 診断 API |
| [F-004](features/F-004-verification.md) | 完了 | 機能 | 仕様 10 節のレビューと結合テスト |
| [F-005](features/F-005-docs-and-process.md) | 完了 | 機能 | AGENTS.md 運用ルール追記と利用者向け README.md 刷新 |
| [F-006](features/F-006-spec-and-standalone-review.md) | 完了 | 機能 | 仕様書の全面レビュー・改訂および単独バイナリ配布対応 |
| [B-001](bugs/B-001-cross-platform-compat.md) | 完了 | 不具合 | Windows / macOS でのプロキシ待ち受け・シェル実行・プロセス回収・テスト非互換 |
| [F-007](features/F-007-mcp-server.md) | 完了 | 機能 | MCP サーバ（Streamable HTTP + stdio ブリッジモード）の設計・実装 |
| [F-008](features/F-008-docker-proxy-verification.md) | 完了 | 機能 | Docker 内部ネットワークによるフォワードプロキシ機能検証 |
| [F-009](features/F-009-cross-build-and-os-verification.md) | 完了 | 機能 | 3 OS (x86_64 / aarch64) Docker クロスビルド整備と実機動作確認 |
| [B-002](bugs/B-002-public-release-sanitization.md) | 完了 | 不具合 | GitHub 公開前の機密・検証端末接続情報の除去と git 履歴修正 |
| [F-010](features/F-010-veil-epoll-and-minimal-features.md) | 完了 | 機能 | veil-proxy の Linux epoll 採用・mimalloc 採用・最小限 feature 化によるサイズ・ビルド最適化 |
| [F-011](features/F-011-tls-client-enhancement.md) | 完了 | 機能 | mcp-stdio およびプロキシ HTTP リクエストの HTTPS (TLS) 対応強化 |
| [F-012](features/F-012-web-dashboard.md) | 完了 | 機能 | ブラウザから操作できる Web ダッシュボード（シェル・HTTP クライアント・DNS・ステータス） |
| [F-013](features/F-013-ci-auto-release.md) | 完了 | 機能 | GitHub Actions による CI およびタグ push 時の自動リリース（リリースノート・成果物添付） |
| [F-014](features/F-014-readme-build-and-browser-guide.md) | 完了 | 機能 | README.md への手動ビルド手順・ブラウザプロキシ設定ガイド・ダッシュボード説明の追記 |
| [F-015](features/F-015-file-transfer.md) | 完了 | 機能 | v0.2.0 クライアント・サーバ間ファイル転送 API と Web ダッシュボード Files タブ |
| [F-016](features/F-016-realtime-screen-capture.md) | 完了 | 機能 | v0.2.0 リアルタイム画面キャプチャ（REST + WebSocket）と Web ダッシュボード Screen タブ |
| [F-017](features/F-017-persistent-pty-sessions.md) | 完了 | 機能 | v0.2.0 永続シェルセッション（PTY 常駐・再接続・WebSocket 双方向操作） |
| [F-018](features/F-018-v020-docs-and-release.md) | 完了 | 機能 | v0.2.0 仕様書・README 更新、3 OS クロスビルド検証、リリースノート整備 |
| [F-019](features/F-019-dashboard-pty-ux-and-tui.md) | 完了 | 機能 | Web ダッシュボード PTY UX 改善（初回自動ロード・ANSI/OSC 完全対応・TUI 端末エミュレーション） |
| [F-020](features/F-020-cli-attach-subcommand.md) | 完了 | 機能 | シェルから永続 PTY セッションへ直接接続する `attach` サブコマンド（http/https・raw 端末・リサイズ対応） |
| [F-021](features/F-021-terminal-tab-pty-focus-and-autoswitch.md) | 完了 | 機能 | Web ダッシュボード Terminal タブの PTY 専有化・セッション選択時自動切替・`--allow-shell false` 代替表示 |
| [B-003](bugs/B-003-pty-clean-login-shell-env.md) | 完了 | 不具合 | tmux 等の親環境変数継承により PTY セッションから tmux アタッチできない不具合（クリーン環境 + ログインシェル化） |
