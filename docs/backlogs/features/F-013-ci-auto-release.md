# F-013 GitHub Actions CI およびタグ push 時の自動リリース

- 状態: 進行中
- 一覧: [backlog.md](../backlog.md)

## やること

`../veil-proxy/.github/workflows/release.yml` および `docs/releases/` を参考に、以下を整備する。

1. **通常 CI（`.github/workflows/ci.yml`）**
   - `push` / `pull_request` で `cargo clippy --all-targets -- -D warnings` および `cargo test` を自動実行する。
2. **リリースノート運用（`docs/releases/`）**
   - 初回リリース用テンプレート兼リリースノートとして `docs/releases/v0.1.0.md` を作成する。
3. **自動リリース（`.github/workflows/release.yml`）**
   - `v*` タグの push（および `workflow_dispatch`）をトリガーに実行する。
   - タグ版と `Cargo.toml` の `version` 一致、および `docs/releases/<tag>.md` の存在を検証する。
   - 3 OS x 2 アーキテクチャ（Linux musl x86_64/aarch64、Windows MSVC x86_64/aarch64、macOS universal2）を `docker/Dockerfile.*` でビルドし、配布アーカイブ（`.tar.gz` / `.zip`）と `SHA256SUMS` を生成する。
   - `docs/releases/<tag>.md` の本文にチェックサム一覧を添えて GitHub Release を自動作成（成果物一式をアップロード、`-` を含むタグはプレリリース扱い）する。

## 完了条件

- `.github/workflows/ci.yml`, `.github/workflows/release.yml`, `docs/releases/v0.1.0.md` が整備され、YAML 構文およびタグ検証ロジックに誤りがないことを確認する。
