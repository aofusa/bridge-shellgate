# bridge-shellgate

`veil-proxy` v0.11.0（最小 feature: `handler`, `macro`, `tokio-compat` + Linux 限定 `epoll`）と `mimalloc` アロケータを用いた、単独バイナリ配布向けのフォワードプロキシ・コマンド実行 API・MCP サーバ・Web ダッシュボード。

## ドキュメントと運用ルール

- 仕様: [docs/specs/bridge-shellgate-v2.md](docs/specs/bridge-shellgate-v2.md)
- タスク一覧: [docs/backlogs/backlog.md](docs/backlogs/backlog.md)。`features/` に機能設計、`bugs/` に不具合詳細と改修案を置き、`backlog.md` と相互リンクする。
- **開発・バグ対応の着手前ルール**: コード修正に着手する前に、必ず `docs/backlogs/backlog.md` および対応する `features/` / `bugs/` ドキュメントを作成・更新（状態を `進行中`）してから作業を開始する。完了時も `完了` へ更新する。
- リリースノート: `docs/releases/vX.Y.Z.md`（日本語）。タグ `vX.Y.Z` を push すると `.github/workflows/release.yml` が `Cargo.toml` の版とリリースノートの存在を検証し、GitHub Release を自動作成する。
- `docs/artifacts/` は一時成果物の置き場（`.gitignore` 除外）。リポジトリに含めない。

## 技術制約・注意事項

- `tokio` クレートは依存に追加しない。フォワードプロキシは専用スレッドの `veil::tokio` ランタイムで動かす。
- `veil::api` ハンドラ内では `veil::tokio::net::TcpStream` や `veil::tokio::time::timeout` を直接呼ばず、ブロッキング I/O は `veil::tokio::task::spawn_blocking` へ逃がす。
- Linux 専用の `epoll` feature は `[target.'cfg(target_os = "linux")'.dependencies]` のみに指定する（非 Linux ターゲットへ付けると `veil-proxy` の `build.rs` がエラーになる）。
- `security.enable_seccomp` と `security.enable_landlock` は無効のまま維持する。
- **ビルドは並列実行せず直列に 1 つずつ行う**（特に Docker クロスビルド）。
- **公開リポジトリ衛生**: 検証端末の接続情報（SSH ホスト名・IP・鍵パス・個人ローカルパス）や実トークンをコード・ドキュメント・コミットに含めない。
