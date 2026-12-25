# プッシュ

```sh
# 現在のブランチを `origin` にプッシュする
sekai push

# ローカルブランチを別名のリモートブランチにプッシュする
sekai push origin feature/nightly:nightly

# 既存のリモートブランチを強制的に巻き戻す
sekai push --force origin old:main

# リモートブランチを削除する（アクティブな ref は削除できない）
sekai push origin --delete old

# すべてのローカルブランチとタグをプッシュする
sekai push --all --tags

# オブジェクトを送信せずに予定される ref 更新を表示する
sekai push --dry-run
```

`sekai push` は `sekai remote add` で登録したリモートに対して、ローカル
ref が必要とするオブジェクトをアップロードし、リモートの ref を更新します
（`git push` と同様）。ワールドは変更せず、ローカルのブランチやタグも
移動しません。引数なしの `sekai push` は現在のブランチを `origin` の同じ
名前のブランチへプッシュします。

ストアが存在し（`sekai init`）、コミットを保持している必要があり、事前に
リモートを登録してください:

```sh
sekai remote add origin my-org/my-world --remote https://sekai.example
```

## ref の選択

位置引数は `[REMOTE] [REFSPEC]...` です。

- refspec を省略すると、現在のブランチをリモートの同名ブランチへ
  プッシュします。detached HEAD では明示的な refspec が必要です。
- `--all` はすべてのローカルブランチをプッシュします。refspec や
  `--delete` とは併用できません。
- `--tags` は指定した refspec に加えて（または単独で）すべてのローカル
  タグをプッシュします。`--all --tags` は両方をプッシュします。
- `--delete` は位置引数を削除するリモート ref 名として扱います。
  アクティブな ref（`refs/heads/main`）は削除できません。
- refspec は `[+][<source>][:<destination>]` の形です。
  - `<source>` はローカルのリビジョンです: `HEAD`、`@`、完全または省略した
    コミット ID、またはローカル ref 名で、任意で `~<n>` を 1 つ付けられます。
    短い名前が複数のローカル ref に一致する場合は曖昧エラーになります。
  - destination を省略すると、source ref のブランチ名またはタグ名を
    そのまま使います。明示する場合は短い名前（`feature` は source が
    タグでない限りブランチ）か、完全修飾名（`refs/heads/main`、
    `refs/tags/v1`）を指定します。
  - `:<destination>` は何もプッシュせずにリモート ref を削除します。
  - 先頭の `+` は fast-forward でない更新も強制します。
  - Git の glob refspec、negative refspec、オブジェクト ID の
    destination には対応していません。使用すると usage error になります。

## 更新ルールとフラグ

- **既定では fast-forward のみ。** 既存ブランチを移動するには、リモートの
  現在のコミットがプッシュするコミットの祖先である必要があります。
  `--force`（または refspec の先頭の `+`）で巻き戻しや fast-forward でない
  移動を許可します。既存タグを別のコミットに置き換える場合も `--force`
  が必要です。
- **Compare-and-swap。** プッシュはリモート ref が現在指しているべきコミット
  （存在しなければ `null`）を送ります。その間に別のプッシュが ref を動かして
  いた場合、サーバーは HTTP 409 でプッシュ全体を拒否し、どの ref も変更
  しません。
- **アトミック。** サーバーはアップロードされたすべてのオブジェクトを検証し、
  すべての ref 移動を 1 つのトランザクションで適用します。拒否された
  プッシュは ref を変更しません。オブジェクトは内容アドレス指定なので、
  中断したプッシュの再実行は冪等です。
- **`--dry-run` (`-n`)** はリモートの advertisement のみを読み、オブジェクト
  のアップロード、プッシュリクエスト、ローカル remote-tracking ref の更新を
  行わずに予定される ref 更新を報告します。ローカルで検証できない
  fast-forward チェックは明示的に失敗します。
- **`--quiet` (`-q`)** は成功時の ref 出力を抑制します。`--verbose` と
  `--json` とは併用できません。
- **`--verbose` (`-v`)** は最新状態の ref も一覧に表示します。
- **`--json`** は標準エンベロープを出力します:

  ```jsonc
  {
    "remote": "origin",
    "refs": [{
      "name": "refs/heads/main",
      "commit": "3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f",
      "previous": null
    }],
    "deleted": [{
      "name": "refs/heads/old",
      "commit": "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a"
    }]
  }
  ```

  `refs` は作成または移動されたリモート ref のみを含み、新しい ref では
  `previous` が `null` です。`deleted` は削除されたリモート ref と削除前の
  コミットを含みます。`--dry-run` では同じ形で予定される変更を報告します。

## プロトコルと安全性

プッシュは sekai リモート HTTP API（ADR-0041）と通信します:

1. `GET <base>/v1/repos/<organization>/<name>/info/refs` でリモートの
   ref を取得します。プッシュは選択したローカル ref と比較し、
   compare-and-swap コマンドを計画します。
2. `POST <base>/v1/repos/<organization>/<name>/push` で 1 つの型付き
   バイナリオブジェクトストリームを送信します。先頭は `commands` レコード
   （JSON の ref 更新）、続いて新しい tip が必要とする blob、ツリーノード、
   コミットです。サーバーは何かを適用する前にすべてのオブジェクトを検証
   します。

アップロードされた blob はチャンクハッシュへ正規化されることを検証され
ます（ingest と同じ規則で、生バイトへのフォールバックはありません）。
ツリーノードは正規エンコードとハッシュに一致する必要があり、コミットは
内容アドレス指定の ID に一致する必要があります。クライアントは新しい
tip のクロージャから、リモートの advertised tip とそのリモートのローカル
remote-tracking ref がすでにカバーしている分を除いてアップロードします。
サーバー側でも内容ハッシュで重複排除されます。

プッシュが受理されると、ブランチの destination に応じて
`refs/remotes/<remote>/<branch>` がローカルで更新され、ブランチの削除では
その remote-tracking ref が削除されます。タグとローカルブランチは変更
されません。プッシュは `repo create` と同様にサーバーへ保存された有効
期限切れでない認証情報を必要とし、それを bearer トークンとして送信します。
認証情報が存在しないか期限切れの場合、プッシュリクエストを送る前に失敗
します。リモートの拒否は HTTP ステータスとリモートの `code`、`message`
付きで報告されます。

## 人向け出力

ref が変更されるプッシュは、既定で送信先リポジトリを 1 行表示し、その後
に作成・更新・削除された ref ごとの行を表示します:

```text
To https://sekai.example/v1/repos/my-org/my-world
 * [new branch]      main -> main
   abc1234..def5678  feature -> feature
 - [deleted]         old
```

変更がなければ `Everything up-to-date` と表示します。`--verbose` では最新
状態の選択 ref も ` = [up to date]` として表示します。`--dry-run` では
ヘッダーに `(dry run) ` が付きます。`--quiet` では成功時の出力を表示しません。
