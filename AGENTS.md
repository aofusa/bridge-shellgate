# veil-proxy-app

`veil-proxy` v0.11.0（`features = ["api"]`）上のフォワードプロキシとコマンド実行 API。

- 仕様: [docs/specs/veil-proxy-app-v2.md](docs/specs/veil-proxy-app-v2.md)
- タスク: [docs/backlogs/backlog.md](docs/backlogs/backlog.md)。機能の詳細は `docs/backlogs/features/`、不具合は `docs/backlogs/bugs/`。追加や状態変更のときは `backlog.md` のリンクを必ず更新する。
- `docs/artifacts/` は一時成果物。リポジトリに含めない。
- `tokio` クレートは依存に追加しない。プロキシは専用スレッドの `veil::tokio` ランタイムで動かす。`enable_seccomp` と `enable_landlock` は無効のままにする。

このファイルは運用方針が変わったときだけ、短く更新する。
