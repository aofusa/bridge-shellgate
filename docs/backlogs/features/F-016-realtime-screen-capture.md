# F-016 v0.2.0 リアルタイム画面キャプチャと Web ダッシュボード Screen タブ

- 状態: 進行中
- 一覧: [backlog.md](../backlog.md)

## 概要

稼働サーバのデスクトップ画面を単独バイナリ単体でキャプチャし、Web ダッシュボード上で低遅延にリアルタイム閲覧できる機能を実装する。

## CLI / 環境変数（安全側既定）

| 引数 | 環境変数 | 既定値 | 説明 |
|---|---|---|---|
| `--enable-screen` | `APP_ENABLE_SCREEN` | `false` | 画面キャプチャ機能を有効化（デフォルト無効） |
| `--screen-min-interval-ms` | `APP_SCREEN_MIN_INTERVAL_MS` | `200` | 連続キャプチャの最小間隔（ミリ秒、過負荷防止） |
| `--screen-default-quality` | `APP_SCREEN_DEFAULT_QUALITY` | `70` | JPEG 画質（1〜100） |
| `--screen-default-scale` | `APP_SCREEN_DEFAULT_SCALE` | `75` | 縮小率（10〜100%） |

## OS 別キャプチャ方式（単独バイナリ & クロスビルド維持）

外部 C 動的ライブラリ（`libxcb` / `libpipewire` 等）による Linux musl 静的リンク破綻を避けつつ、高速・低オーバーヘッドなキャプチャを実現する。

- **Windows**: `windows-sys` の Win32 GDI（`GetDC` / `BitBlt` / `GetDIBits`）でインメモリ直接キャプチャ -> Pure Rust JPEG エンコーダ（`jpeg-encoder` 等）で圧縮（PowerShell 起動オーバーヘッドなし、高速フレーム取得可能）。
  - ※注意: Windows の非対話型サービスセッション（Session 0 / SSH サービス直下）では OS 仕様上デスクトップ取得不可となるため、対話型コンソールセッションから起動する旨をエラーメッセージおよびドキュメントに明記する。
- **Linux**: Pure Rust の `x11rb`（X11 `GetImage`、C ライブラリ非依存で musl 完全静的リンク可能）を第一選択とし、Wayland 環境等では `grim` / `import` 等の利用可能な外部コマンドへ自動フォールバック。
- **macOS**: 標準搭載の `screencapture -x -t jpg -`（追加依存ゼロ、`universal2` クロスビルド完全互換）を基本とし、必要に応じて縮小・再圧縮を行う。
- 同時キャプチャ数制限（`Semaphore` / `AtomicBool`）を設け、複数クライアント接続時でも CPU 枯渇を防ぐ。

## API 設計

1. **単発取得（REST）**: `GET /api/v1/screen/capture?quality=70&scale=75`
   - `require_bearer` 必須。`image/jpeg` バイナリ（`Response::bytes`）を返却。
2. **リアルタイム配信（WebSocket）**: `GET /api/v1/screen/ws`
   - バイナリフレーム（`Message::Binary`）で JPEG フレームを連続送信。
   - **バックプレッシャ制御（pull/ack 型）**: クライアントがフレーム描画後に `{"type":"next"}` を送ることで次フレームを取得する方式とし、回線・端末性能に応じた最適な FPS へ自動追従。
   - 直前フレームとハッシュ同一の場合は送信スキップ（帯域節約）。
   - ※ブラウザの `WebSocket` 認証のため、初回テキストフレームでのトークン認証（または短命ワンタイムチケット発行 API `POST /api/v1/auth/ws-ticket`）を採用し、URL クエリへ長期トークンを露出させない。

## Web ダッシュボード（Screen タブ）

- リアルタイム表示エリア（`<img>` + `URL.createObjectURL`、旧 URL は即 `revokeObjectURL` でメモリリーク防止）。
- ストリーミング開始/停止、更新間隔・画質（Quality）・縮小率（Scale）スライダー、現在 FPS / フレームサイズ表示、単発スナップショット保存ボタン。

## 完了条件

- `--enable-screen=false` 時の 404 拒否、未認証時の 401 拒否、パラメータバリデーション、JPEG エンコード・リサイズ、モックキャプチャによる WS 配信の単体・結合テストが通る。
- Linux / Windows / macOS のクロスビルドが成功する。
