# bridge-shellgate

`veil-proxy` v0.11.0（`features = ["api"]`）上のフォワードプロキシとコマンド実行 API。

- 仕様: [docs/specs/bridge-shellgate-v2.md](docs/specs/bridge-shellgate-v2.md)
- タスク一覧は [docs/backlogs/backlog.md](docs/backlogs/backlog.md)。`features/` には実装予定の機能、詳細、設計を書き、`bugs/` には不具合の詳細と改修案を書く。`backlog.md` と `features/` と `bugs/` は相互にリンクし、追加や状態変更のときは必ず `backlog.md` を更新する。
- `docs/artifacts/` は AI が作る一時成果物の置き場である。ディレクトリごと `.gitignore` で除外し、リポジトリに含めない。
- `tokio` クレートは依存に追加しない。プロキシは専用スレッドの `veil::tokio` ランタイムで動かす。`enable_seccomp` と `enable_landlock` は無効のままにする。

このファイルは最小限の情報だけを維持し、不用意には更新しない。運用方針が変わったときだけ、短く更新する。
