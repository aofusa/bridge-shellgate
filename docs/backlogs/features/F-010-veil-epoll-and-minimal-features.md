# F-010 veil-proxy の Linux epoll 採用と最小限 feature 化

- 状態: 完了
- 一覧: [backlog.md](../backlog.md)

## やること

1. `Cargo.toml` の `veil-proxy` 依存を `default-features = false` に変更し、本アプリが実際に使用する最小限の feature（`handler`, `macro`, `tokio-compat`, `mimalloc`）のみへ絞る。
   - アロケータは `mimalloc` を採用し、不要な `ktls`, `openapi`, `openapi-ui-embedded`（約 0.8MB + `flate2`）, `l4-handler`, `grpc-handler`, `tower-compat` を除外してビルド時間とバイナリサイズを最適化する。
2. Linux ターゲット限定で `epoll` feature を有効化する（`[target.'cfg(target_os = "linux")'.dependencies]`）。
   - 非 Linux（Windows / macOS）では `epoll` を有効化しないことで `veil-proxy` の `build.rs` 制約と両立させる。
   - Docker コンテナの既定 seccomp プロファイル（`--security-opt seccomp=unconfined` なし）でそのまま動作することを確認する。

## 完了条件

- `cargo clippy --all-targets -- -D warnings` と `cargo test` が通過する。
- Linux musl バイナリが Docker 既定 seccomp（`seccomp=unconfined` なし）のコンテナ内で正常起動・プロキシ動作する。
- バイナリサイズとビルド時間の改善結果を記録する。
