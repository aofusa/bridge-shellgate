# F-014 README.md の手動ビルド手順・ブラウザプロキシ設定・Web ダッシュボード案内

- 状態: 未着手
- 一覧: [backlog.md](../backlog.md)

## やること

`README.md` に以下の利用者向けドキュメントを追記・更新する。

1. **Web ブラウザからプロキシを使う手順**:
   - Firefox（ネットワーク設定での SOCKS5 手動設定 + 「SOCKS v5 を使用するときは DNS もプロキシする」の有効化）
   - Chrome / Edge（`--proxy-server="socks5://..."` 起動オプション、または OS プロキシ設定）
2. **Web ダッシュボードの使い方**:
   - ブラウザで `http://<server>:8080/` を開いてトークン入力する手順、各タブ（Terminal / HTTP Client / DNS Lookup / Overview）の概要、`--enable-ui=false` での無効化方法。
3. **手動でのビルド手順**:
   - Linux / macOS / Windows 各 OS 上でのネイティブ手動ビルド（Rust ツールチェーン前提、`cargo test`, `cargo build --profile dist`、Linux musl ターゲット手動ビルド）と Docker クロスビルド手順。
4. **更新反映**:
   - `epoll` 採用に伴い Docker コンテナ実行時の `--security-opt seccomp=unconfined` 不要化を反映。
   - `mcp-stdio` の `https://`・`--ca-cert` オプションを反映。

## 完了条件

- 利用者が追加調査なしで手動ビルド・ブラウザ設定・Web ダッシュボード利用・リリース利用まで完結できる内容になっている。
