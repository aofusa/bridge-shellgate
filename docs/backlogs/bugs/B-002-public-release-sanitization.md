# B-002 GitHub 公開前の機密・検証端末接続情報の除去と git 履歴修正

- 状態: 未着手
- 一覧: [backlog.md](../backlog.md)

## 症状

GitHub 公開前の全ファイル・全 git 履歴検査の結果、以下のファイルおよび過去コミット履歴に検証用端末の接続情報・ローカルパスが含まれていた。

- `docs/backlogs/features/F-009-cross-build-and-os-verification.md`（コミット `eb60b63` で追加）:
  - Windows 検証端末の SSH ホスト名および作業ディレクトリパス
  - macOS 検証端末の SSH 鍵パス・ユーザ名・プライベート IP・作業ディレクトリパス

## 原因

バックログ起票時に、検証用の個別環境情報をそのままドキュメントに記載してしまった。

## 改修案

1. `docs/backlogs/features/F-009-cross-build-and-os-verification.md` から具体的な SSH ホスト名・IP・ユーザ名・鍵パス・ローカルディレクトリパスを削除し、汎用的な表現へ置き換える。
2. git 履歴（`eb60b63` 以降）を書き換え、過去コミットの diff からも該当文字列を完全に除去する。
3. 書き換え後に `git log --all -p` および全追跡ファイルを再スキャンし、接続情報・鍵・秘密情報・ローカル絶対パスが 0 件であることを検証する。
