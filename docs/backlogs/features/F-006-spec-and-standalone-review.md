# F-006 仕様書の全面レビュー・改訂および単独バイナリ配布対応

- 状態: 未着手
- 一覧: [backlog.md](../backlog.md)
- 仕様: [bridge-shellgate-v2.md](../../specs/bridge-shellgate-v2.md)

## やること

1. 本質要求（外部からプロキシ経由で内部 Web サービスへアクセス、外部からコマンド実行、3 OS 対応、単独バイナリ配布、AI 向け MCP）の観点で仕様書を全面レビューし、改訂する。
2. 現行実装が仕様書を満たしているか全項目を突合し、未達点や不具合を修正する。
3. 単独バイナリ配布観点での改善を行う。
   - `Cargo.toml` に `[profile.dist]`（LTO / strip 等）を追加する。
   - CLI `--help` や HTTP 407 `Proxy-Authenticate` の realm 等から内部基盤名（`veil-proxy`）を取り除き、`bridge-shellgate` に統一する。
   - `openapi_enabled` の既定値を見直し、認証なしでエンドポイント仕様が露出しないようにする（安全側既定）。
   - `GET /healthz`（または最小限の稼働確認手段）の要否を整理し、仕様へ反映する。

## 完了条件

- 仕様書が 3 OS・単独配布・MCP・Docker 検証を含めて最新化されている。
- 現行実装と仕様書の間に矛盾がない。
- `cargo test` がすべて通過する。
