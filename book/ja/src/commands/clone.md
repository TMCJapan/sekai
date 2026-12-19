# クローン

```sh
# ホストされたリポジトリを ./my-world にクローン
sekai clone https://sekai.example/v1/repos/my-org/my-world

# 保存先ディレクトリとローカルブランチを指定
sekai clone https://sekai.example/v1/repos/my-org/my-world ./my-world --branch dev

# ワールドを展開せず、ストアと ref だけを準備
sekai clone https://sekai.example/v1/repos/my-org/my-world --no-checkout
```

`sekai clone` は `git clone` と同様にホストされたリポジトリを複製します。
ストアを初期化し、リモート（デフォルトは `origin`）を登録し、リモートの
ref を取得し、リモートのアクティブなブランチ（または `--branch <name>`
で指定したブランチ）をローカルブランチとして有効化し、その先端から
ワールドを再構築します。保存先ディレクトリがワールドのルートで、その
中の `.sekai` がストアになります。そのためディレクトリ内では `--store`
を省略して `sekai log`、`sekai status .`、`sekai commit .` を実行できます。

リポジトリは URL `http(s)://<base>/v1/repos/<organization>/<name>` で
指定します。`<organization>/<name>` だけを指定する場合は
`--remote <base>` を併用します。`<directory>` を省略すると
リポジトリ名のディレクトリにクローンします。

## オプション

- `-b`, `--branch <name>`: リモートのアクティブなブランチではなく、指定した
  ブランチをチェックアウトします。
- `-o`, `--origin <name>`: リモートを `origin` 以外の名前で登録します。
- `-n`, `--no-checkout`: ストア、リモート、ref、HEAD だけを準備し、
  ワールドファイルは再構築しません。
- `--no-tags`: タグを取得しません。
- `-j`, `--jobs <n>`: 再構築のワーカー数（`0` で CPU ごとに 1 つ）。
- `-q`, `--quiet`: 通常出力を抑制します。
- `-v`, `--verbose`: 最新だった取得済み ref も表示します。
- `--json`, `--timing`, `--progress`: 共通のレポートオプションです。
  JSON の形は `docs/json.md` を参照してください。

既存の空でないディレクトリへのクローンは拒否され、途中で失敗した場合は
このコマンドが作成した保存先ディレクトリを削除します。保存済みの認証情報が
ある場合は `sekai fetch` と同様に Bearer トークンとして送信されます。
