# F-001 起動配線

- 状態: 完了
- 一覧: [backlog.md](../backlog.md)
- 仕様: [bridge-shellgate-v2.md](../../specs/bridge-shellgate-v2.md) の 1 節、3 節、4 節、7.2 のステップ 1、ADR-02、ADR-04

## やること

1 つのバイナリで API サーバとフォワードプロキシを起動する。依存は crates.io の `veil-proxy` 0.11.0（`features = ["api"]`）で、クレート名は `veil`。`tokio` クレートは追加しない。

## 設計

- CLI は `clap` の `Parser`。`true` が既定のフラグは `ArgAction::Set` と `num_args = 0..=1` にして、`--enable-socks5=false` を受け付ける。
- `--tls-cert` / `--tls-key` と `--proxy-user` / `--proxy-pass` は片方だけだと起動エラー。トークン空、`proxy-threads == 0`、待ち受けアドレスの解釈失敗、CIDR の解釈失敗も起動エラー。
- `--unified-proxy-listen` は専用ポートと重なると起動エラー。両方のプロトコルを止めたまま指定しても起動エラー。
- プロキシ認証が無く、待ち受けが非ループバック（`0.0.0.0` を含む）のときは `ftlog::warn!` を出す。veil がロガーを初期化するのは `on_setup` の後なので、同じ内容を標準エラーの起動表示にも出す。
- TLS ありは `listen` と `tls` の両方。`listen_tls` は無い。平文は `listen_cleartext`。同じアドレスに平文を重ねない。
- 設定は `build_config` に固定する。作業ディレクトリの `config.toml` は読まない。ログレベルは `info`、OpenAPI は有効、`security.enable_seccomp` と `security.enable_landlock` は `false`。
- `App::on_setup` はワーカー起動前のメインスレッドで同期実行される。ここで `veil::tokio::spawn` や `veil::api::block_on` は呼ばない。`proxy::install` が専用スレッドを立て、そのガードをプロセス寿命の `static` に置く。
- `App::state` の中身は `App::run` / `into_test_client` でプロセス全体の `OnceLock` に確定する。`on_setup` の時点ではまだ読めないので、クロージャが `AppState` をクローンして持つ。
- ルートは `#[veil::route]` と `route_from_macros()`。API の失敗応答は `{"error": ...}`。`Response::error` は `{"detail": ...}` になるため、この API では使わない。
- v0.11.0 のタグには `App::on_worker_start` がある。ADR-02 の「存在しない」はタグと一致しない。SIGHUP と独立に止めるため、専用スレッド構成は維持する。

## 完了条件

`cargo test` が、CLI の組と ACL の単体テストを含めて通る。
