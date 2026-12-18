# バックログ

状態は `未着手` / `進行中` / `完了` のいずれか。機能の設計は [features](features/)、不具合は [bugs](bugs/) に置き、この表のリンクを必ず一緒に更新する。

| ID | 状態 | 種別 | 内容 |
|---|---|---|---|
| [F-001](features/F-001-startup.md) | 完了 | 機能 | プロジェクト骨格、CLI、API サーバの起動配線 |
| [F-002](features/F-002-forward-proxy.md) | 完了 | 機能 | SOCKS5 / HTTP / 単一ポートのフォワードプロキシと宛先 ACL |
| [F-003](features/F-003-exec-api.md) | 完了 | 機能 | 同期実行、WebSocket ストリーミング、DNS 診断 API |
| [F-004](features/F-004-verification.md) | 完了 | 機能 | 仕様 10 節のレビューと結合テスト |
| [F-005](features/F-005-docs-and-process.md) | 進行中 | 機能 | AGENTS.md 運用ルール追記と利用者向け README.md 刷新 |
| [F-006](features/F-006-spec-and-standalone-review.md) | 進行中 | 機能 | 仕様書の全面レビュー・改訂および単独バイナリ配布対応 |
| [B-001](bugs/B-001-cross-platform-compat.md) | 未着手 | 不具合 | Windows / macOS でのプロキシ待ち受け・シェル実行・プロセス回収・テスト非互換 |
| [F-007](features/F-007-mcp-server.md) | 未着手 | 機能 | MCP サーバ（Streamable HTTP + stdio ブリッジモード）の設計・実装 |
| [F-008](features/F-008-docker-proxy-verification.md) | 未着手 | 機能 | Docker 内部ネットワークによるフォワードプロキシ機能検証 |
| [F-009](features/F-009-cross-build-and-os-verification.md) | 未着手 | 機能 | 3 OS (x86_64 / aarch64) Docker クロスビルド整備と実機動作確認 |
