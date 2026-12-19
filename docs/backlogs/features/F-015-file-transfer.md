# F-015 v0.2.0 クライアント・サーバ間ファイル転送 API と Web ダッシュボード Files タブ

- 状態: 未着手
- 一覧: [backlog.md](../backlog.md)

## 概要

クライアントと稼働サーバ間で安全にファイルを送受信できる専用 API（`/api/v1/files/*`）と、Web ダッシュボードの「Files」タブを実装する。単独バイナリ配布および 3 OS（Linux / macOS / Windows）互換性を維持する。

## CLI / 環境変数（安全側既定）

| 引数 | 環境変数 | 既定値 | 説明 |
|---|---|---|---|
| `--enable-files` | `APP_ENABLE_FILES` | `false` | ファイル転送機能を有効化（デフォルト無効） |
| `--files-root` | `APP_FILES_ROOT` | なし | 操作を許可するルートディレクトリ（`--enable-files=true` 時は必須） |
| `--max-file-bytes` | `APP_MAX_FILE_BYTES` | `104857600` (100 MiB) | 1 ファイルあたりの最大アップロードサイズ |

## API 設計（全エンドポイントで `require_bearer` 必須）

- `GET /api/v1/files?path=<rel>`: 指定ディレクトリ配下のエントリ一覧（`name`, `path`, `is_dir`, `size`, `modified_unix`）を JSON で返却。
- `POST /api/v1/files/upload?path=<rel>&offset=<u64>&truncate=<bool>`:
  - `application/octet-stream` の生バイナリまたはチャンク追記アップロード。
  - `offset=0` かつ `truncate=true`（既定）で新規作成/上書き、`offset > 0` で追記。これによりブラウザから 1〜4 MiB 単位のチャンク分割アップロードと進捗バー表示、`curl --data-binary @file` による 1 行アップロードの両方を実現。
  - `offset + chunk.len() > max_file_bytes` の場合は `413 Payload Too Large`。
- `GET /api/v1/files/download?path=<rel>`:
  - ファイルダウンロード（`Content-Disposition: attachment`）。
  - `Range: bytes=<start>-<end>` ヘッダによる `206 Partial Content` に対応し、`veil::api::Response::stream` またはチャンク読み出しで低メモリ配信する。
- `POST /api/v1/files/mkdir`: `{"path": "..."}` でディレクトリ作成。
- `DELETE /api/v1/files?path=<rel>`: ファイルまたは空ディレクトリの削除。

## セキュリティ要件

- 相対パスのみ受け付け、絶対パス・`..` セグメント・NUL バイトを即 `400 Bad Request` で拒否。
- 起動時に `--files-root` を `std::fs::canonicalize` して保持。リクエストごとに解決先（アップロード時は親ディレクトリ）を `canonicalize` し、`starts_with(&canonical_root)` を満たさないシンボリックリンク脱出を `403 Forbidden` で遮断。
- ブロッキングファイル I/O はすべて `veil::tokio::task::spawn_blocking` 内で実行する。

## Web ダッシュボード（Files タブ）

- パンくずリスト付きファイル一覧、ドラッグ&ドロップ対応のアップロードエリア（チャンク分割送信 + 進捗バー）、ダウンロードボタン、フォルダ作成、削除（確認付き）。
- `GET /api/v1/info` に `enable_files` / `max_file_bytes` を追加し、無効時は UI 上で明示する。

## 完了条件

- パストラバーサル（`..`・絶対パス・シンボリックリンク脱出）、サイズ上限超過（413）、未認証（401）、チャンクアップロード、Range ダウンロード、一覧・削除の単体・結合テストがすべて通る。
