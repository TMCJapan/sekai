# フェッチ

```sh
# origin の全 ref をリモート追跡 ref に取得
sekai fetch

# 登録済みリモートからブランチを1つ取得
sekai fetch upstream main

# リモートブランチを独自のリモート追跡 ref に割り当て、巻き戻しを強制
sekai fetch upstream +feature/nightly:refs/remotes/upstream/nightly

# 登録済みの全リモートを取得し、不要になったリモート追跡 ref を削除
sekai fetch --all --prune

# オブジェクトをダウンロードせず、ref も書き換えずに変更内容だけ表示
sekai fetch --dry-run
```

`sekai fetch` は `sekai remote add` で登録したリモートから、不足している
オブジェクトをダウンロードし、選択したリモート追跡 ref（必要に応じてタグも）
を更新します。動作は `git fetch` に相当します。ローカルブランチ、`HEAD`、
ワールドは変更しません。取得した ref は `sekai checkout ./world origin/main`
や `sekai log origin/main` のように明示的に利用してください。

ストアが作成済み（`sekai init`）であり、リモートが登録済みである必要が
あります:

```sh
sekai remote add origin my-org/my-world --remote https://sekai.example
```

引数を省略した `sekai fetch` は `origin` という名前のリモートを使います。

## 取得対象 ref の選択

位置引数は `[REMOTE] [REFSPEC]...` です。

- refspec を指定しない場合、リモートが広告するすべての ref が対象に
  なります。ブランチは `refs/remotes/<remote>/<branch>` に、タグは
  `refs/tags/<tag>` に保存されます。
- `--tags` は refspec を明示した場合でも、広告されたすべてのタグを追加
  取得します。`--no-tags` はタグを取得しません。両者は同時に指定できません。
- `--all` は登録済みの全リモートを名前順に取得します。リモート名の位置
  引数や refspec とは併用できません。いずれかのリモートが失敗しても残りは
  試行され、通常出力では成功したレポートを表示したうえで、ループ後に
  非ゼロで終了します。
- refspec は `[+]<source>[:<destination>]` の形式です。`<source>` は ref 名で、
  短い名前でも完全修飾名でも指定できます（`main`、`refs/heads/main`、
  `origin/main` など）。`<destination>` を指定する場合は `refs/remotes/`
  配下の完全修飾されたリモート追跡 ref（`refs/remotes/<remote>/<name>`）で
  なければなりません。`fetch` がローカルブランチやタグを移動することは
  ありません。
  - `<source>` はリモートの広告と照合されます。存在しない場合は
    `couldn't find remote ref ...` エラーになり、短い名前が複数の広告
    ref と一致する場合は曖昧さのエラーになります。
  - destination を省略した場合、ブランチは
    `refs/remotes/<remote>/<branch>` に、タグは `refs/tags/<tag>` に
    割り当てられます。
  - 先頭に `+` を付けると、その refspec の更新を fast-forward でなくても
    強制します。
  - Git の glob refspec、否定 refspec、オブジェクト ID を source に
    する指定には対応していません（使い方の誤りとして終了コード 2 に
    なります）。

## 更新ルールとフラグ

- **デフォルトは fast-forward のみ。** 既存のリモート追跡 ref を移動する
  には、旧コミットが新コミットの祖先である必要があります。`--force`
  （または個別 refspec の先頭 `+`）で非 fast-forward 更新を許可します。
  既存タグを別コミットへ置き換える場合も `--force` が必要です。
- **`--prune` (`-p`)** は、このリモートの `refs/remotes/<remote>/...` 配下で
  リモートがもう広告していないブランチ ref を削除します。タグやローカル
  ブランチは削除しません。
- **`--dry-run`** はリモートの広告だけを取得し、予定されている ref 更新と
  削除を表示します。オブジェクトのダウンロードやストアへの書き込み、
  ref の更新は行いません。対象コミットがローカルになく fast-forward を
  検証できない更新は、妥当として報告せずエラーになります。
- **`--quiet` (`-q`)** は通常出力の ref ごとの行を抑制します。
  `--verbose`、`--json` とは併用できません。
- **`--verbose` (`-v`)** は既に最新だった ref も一覧に表示します。
- **`--json`** は標準の JSON エンベロープを出力します。結果は 1 リモート分の
  レポートオブジェクトで、`--all` の場合はレポートの配列になります:

  ```jsonc
  {
    "remote": "origin",
    "refs": [{
      "name": "refs/remotes/origin/main",
      "commit": "3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f",
      "previous": null
    }],
    "pruned": [{
      "name": "refs/remotes/origin/old",
      "commit": "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a"
    }]
  }
  ```

  `refs` には新規作成または移動した ref だけが入ります。新規 ref の
  `previous` は `null` です。`pruned` には削除したリモート追跡 ref が入ります。
  `--dry-run` でも同じ形式で予定されている変更を報告します。

## プロトコルと安全性

fetch は sekai リモートの HTTP API（ADR-0041）と通信します:

1. `GET <base>/v1/repos/<organization>/<name>/info/refs` でリモートの ref
   一覧を取得します。応答に `protocol` が含まれる場合は `2`、`hash` が
   含まれる場合は `blake3-256` であることを要求します。
2. 選択した対象コミットのうちローカルに無いものがある場合だけ、
   `POST <base>/v1/repos/<organization>/<name>/fetch` に
   `{"want": [...], "have": [...]}` を送ります。`want` には不足している
   対象コミットだけを、`have` にはローカル ref のターゲットとグラフの先端
   コミット（ローカル履歴の閉包を覆う集合）を入れます。応答は型付きの
   バイナリオブジェクトストリームです。ホスト版のエンドポイントは 1 応答を
   32 MiB、コミット閉包の走査を 100,000 コミットに制限し、ページングや再開は
   まだありません。それを超える閉包は `413 response_too_large` で失敗します。

受け取ったオブジェクトは参照される前に検証されます:

- コミットレコードは内容から計算した content-addressed ID と一致すること;
- root / dimension / region のツリーノードは正規エンコーディングとハッシュに
  一致すること;
- Blob はデコード・正規化したチャンクハッシュと一致すること（インジェストと
  同じ規則で、生バイトへのフォールバックはありません）。

受け取ったコミットのツリーと Blob の参照閉包をすべて確認してからメタデータを
書き込みます。取得対象のコミットから到達可能なオブジェクトだけを保存し、
応答に含まれる到達不可能なレコードは破棄します。Blob は CAS に永続化してから
`receive_objects` がツリーとコミットを `HEAD` から切り離して保存し、その後に
選択した ref の作成・移動・削除を行います。取得に失敗しても ref は動きませんが、
追記専用の CAS・ツリー・コミットには参照されない孤児オブジェクトが残る場合が
あります。同じ fetch を再実行しても安全です（冪等です）。

そのサーバーについて保存済みで有効期限内の認証情報がある場合、fetch は
Bearer トークンとして送信します。無い場合は匿名リクエストになります。
リモートが拒否した場合は HTTP ステータスとリモートの `code` / `message` を
含むエラーになります。

## 通常の出力

ref に変更があった場合、デフォルトでは取得元リポジトリを 1 行表示し、その後に
作成・更新・削除された ref を 1 行ずつ表示します:

```text
From https://sekai.example/v1/repos/my-org/my-world
 * [new branch]      main -> origin/main
   abc1234..def5678  feature -> origin/feature
 - [deleted]         (none) -> origin/old
```

`--verbose` を付けると、最新だった選択対象 ref も
` = [up to date]` として表示されます。`--dry-run` では見出しに
`(dry run)` が付きます。`--quiet` では成功時の出力は何も表示されません。
