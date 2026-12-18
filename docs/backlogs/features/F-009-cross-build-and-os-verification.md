# F-009 3 OS (x86_64 / aarch64) Docker クロスビルド整備と実機動作確認

- 状態: 進行中
- 一覧: [backlog.md](../backlog.md)

## やること

1. `../veil-proxy/docker/` を参考に、本プロジェクト用の Docker クロスビルド環境を整備する。
   - Windows: `docker/Dockerfile.windows`（`x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc`、`+crt-static`）
   - macOS: `docker/Dockerfile.macos`（`universal2-apple-darwin`, `x86_64-apple-darwin`, `aarch64-apple-darwin`）
   - Linux: `docker/Dockerfile.linux-musl`（`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`）
   - 成果物取り出し手順（`docker create` + `docker cp`）を `docker/README.md` にまとめる。
2. この Linux 端末上でクロスビルドを実行し、Windows / macOS / Linux 向けバイナリを生成する。
3. 以下の 3 環境でクロスビルド成果物を使った実機動作確認を行う。
   - **Windows 実機**: 指定された専用作業ディレクトリ配下のみ使用し、外部にファイルを作成しない。
   - **macOS 実機**: 指定された専用作業ディレクトリ配下のみ使用し、外部にファイルを作成しない。
   - **Linux**（本端末）: musl 静的リンクバイナリで全機能を検証。

## 完了条件

- 3 OS（x86_64 / aarch64）向けの Docker ビルド定義が動作し、実機検証対象アーキテクチャのバイナリが生成・動作確認されている。
- Windows / macOS / Linux のすべてで、プロキシ・コマンド実行・WebSocket・DNS 解決・MCP（HTTP + stdio ブリッジ）の動作が確認されている。
