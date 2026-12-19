# F-018 v0.2.0 仕様書・README 更新、3 OS クロスビルド検証、リリースノート整備

- 状態: 進行中
- 一覧: [backlog.md](../backlog.md)

## やること

1. `Cargo.toml` のバージョンを `0.2.0` へ更新。
2. `docs/specs/bridge-shellgate-v2.md`（または v3 改訂）へファイル転送・リアルタイム画面キャプチャ・永続 PTY セッションの仕様を反映。
3. `README.md` へ新機能の利用手順・セキュリティ注意点（`--enable-files` / `--files-root` / `--enable-screen` / Windows コンソールセッション要件 / 永続セッション）を追記。
4. 日本語リリースノート `docs/releases/v0.2.0.md` を作成。
5. Linux (musl) / Windows (MSVC) / macOS (universal2) を直列ビルドし、3 OS 実機で新機能の動作確認を実施。
6. 機密・接続情報スキャン 0 件を確認し、コミットおよび `v0.2.0` タグ push による自動リリースを確認。

## 完了条件

- 全テスト・clippy・3 OS 実機検証・機密情報スキャンが通過している。
