import type { Dictionary } from "../content";

const repo = "https://github.com/tmcjapan/sekai";

const DIMENSION_NAMES: Record<string, string> = {
  overworld: "オーバーワールド",
  nether: "ネザー",
  end: "エンド",
};

export const copy: Dictionary = {
  metaDescription:
    "Minecraft Java 版のための、チャンク単位のバックアップ、バージョン管理ツール。",
  nav: {
    feature: "機能",
    install: "導入",
    github: "GitHub",
  },
  ui: {
    copy: "コピー",
    copied: "コピーしました",
    skipToContent: "本文へ移動",
    language: "表示言語",
    primaryNav: "メインナビゲーション",
  },
  hero: {
    titleLine: "Sekai",
    lead: "Minecraft Java 版のための、チャンク単位のバックアップ、バージョン管理ツール。",
    primaryCta: "導入手順を見る",
    secondaryCta: "GitHub で見る",
    note: "<todo>",
    commits: ["spawn の整地", "港を拡張", "雪原の拠点"],
    plate: {
      title: "overworld",
      file: "r.0.0.mca / 32 × 32 chunks",
      demo: "demo",
      vertical: "記録された世界",
      idle: "セルにカーソルを合わせるか、タップすると検査できます",
      changedTag: "このコミットで更新",
      sharedTag: "共有済みの blob",
      newLabel: "新規チャンク",
      reusedLabel: "再利用",
      commitPickerLabel: "コミットを選ぶ",
      head: "HEAD",
      summary: (changed, reused) =>
        `デモ: 32 × 32 チャンクのうち、${changed.toLocaleString("en-US")} 個が新規、${reused.toLocaleString("en-US")} 個が再利用されます。`,
    },
  },
  thesis: {
    headingLines: ["変更差分のみ", "保存する"],
    body: "<todo------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------>",
    diagram: {
      caption: "20GB のワールドを 5 回保存したとき",
      fullLabel: "毎回すべて保存",
      fullDetail: "20GB × 5",
      sekaiLabel: "sekai（差分のみ）",
      sekaiDetail: "20GB + 1MB × 4",
      total: "合計",
      description: (fullGb, backups) =>
        `20GB のワールドを ${backups} 回保存する場合の比較。毎回すべて保存すると ${fullGb}GB、sekai では初回の 20GB に加えて変更差分だけを保存します。`,
    },
  },
  feature: {
    heading: "できること",
    intro: "日々進化しています！ ぜひ開発にご参加ください。",
    items: [
      {
        title: "保存",
        body: "<todo>",
        detail: "<todo>",
      },
      {
        title: "戻す",
        body: "<todo>",
        detail: "<todo>",
      },
      {
        title: "共有, 公開",
        body: "<todo>",
        detail: "<todo>",
      },
    ],
    footnote: "<todo>",
    link: "<todo>",
  },
  install: {
    heading: "はじめる",
    intro:
      "Rust ツールチェーンがあれば Cargo から。ビルド済みバイナリは Releases にあります。",
    cargoLabel: "Cargo でインストール",
    cargo: "cargo install --git https://github.com/tmcjapan/sekai",
    releasesLabel: "ビルド済みバイナリ",
    releasesBody:
      "各 GitHub Release に、ターゲット別のアーカイブ（sekai-<target triple>.tar.gz）を添付しています。",
    releasesCta: "Releases を開く",
    quickstartLabel: "最初のコミットまで",
    quickstart: ["sekai init", "sekai status ./world", "sekai commit ./world"],
    caution:
      "コミットの前に、サーバーで save-off と save-all を実行し、ワールドへの書き込みを止めてください。サーバーの停止は不要です。",
    guideJa: "日本語ガイド",
    guideEn: "English guide",
  },
  footer: {
    tagline: "ワールドをセカイに記録する",
    docsHeading: "ドキュメント",
    docs: [
      {
        label: "日本語ガイド",
        href: "https://tmcjapan.github.io/sekai/ja/",
      },
      {
        label: "English guide",
        href: "https://tmcjapan.github.io/sekai/en/",
      },
      {
        label: "コマンド",
        href: `${repo}/tree/main/book/ja/src/commands`,
      },
      { label: "JSON 出力", href: `${repo}/blob/main/docs/json.md` },
      { label: "設計", href: `${repo}/blob/main/ARCHITECTURE.md` },
    ],
    projectHeading: "プロジェクト",
    project: [
      { label: "GitHub", href: repo },
      { label: "Releases", href: `${repo}/releases` },
      {
        label: "ライセンス (Apache-2.0)",
        href: `${repo}/blob/main/LICENSE`,
      },
    ],
    built: "Vue 3 と Vize で構築",
    copyright: "© 2026 sekai contributors",
  },
  auth: {
    meta: {
      login: {
        title: "ログイン / 新規登録 — sekai",
        description:
          "Discord / GitHub アカウントで sekai にログイン、または新規登録します。",
      },
      account: {
        title: "アカウント — sekai",
        description:
          "sekai アカウントの認証方法と、ログイン中の端末を管理します。",
      },
      device: {
        title: "CLI ログインの承認 — sekai",
        description:
          "ターミナルに表示されたワンタイムコードを承認して、sekai CLI をアカウントに接続します。",
      },
    },
    login: "ログイン",
    account: "アカウント",
    eyebrow: "sekai account",
    loginHeading: "ログイン / 新規登録",
    loginLead:
      "Discord / GitHub アカウントで続けられます。初回のログイン時にアカウントが作成されるため、登録とログインは同じ入口です。",
    facts: [
      {
        title: "複数の端末で同じアカウント",
        body: "端末ごとに独立したセッションを発行します。ブラウザを変えても、同じアカウントでログインできます。",
      },
      {
        title: "認証方法を追加できる設計",
        body: "認証方法はアカウントに紐づけて保存します。Discord と GitHub を連携でき、今後メールアドレスを追加しても同じアカウントを使えます。",
      },
      {
        title: "端末ごとにログアウト",
        body: "アカウント画面でログイン中の端末を確認し、使わなくなったセッションだけを解除できます。",
      },
    ],
    cardLabel: "sign in",
    cardHeading: "アカウントに接続",
    cardBody:
      "下のボタンから各サービスの認可画面に進みます。sekai が受け取るのは、ユーザー名、表示名、アイコンだけです。",
    discord: "Discord で続ける",
    github: "GitHub で続ける",
    pending: "その他の認証方法は準備中です。",
    privacy: "パスワードは保存しません。認証情報は各サービスが管理します。",
    signedInHeading: "ログインしています",
    signedInBody: "このブラウザはアカウントに接続されています。",
    openAccount: "アカウントを開く",
    signOut: "ログアウト",
    unavailable:
      "認証サーバーに接続できませんでした。時間をおいて、もう一度お試しください。",
    linked: "認証方法を連携しました。",
    errors: {
      unconfigured: "このログイン方法はまだ設定されていません。",
      denied: "ログインがキャンセルされました。",
      state: "ログインの有効期限が切れました。もう一度お試しください。",
      provider:
        "認証サービスとの通信に失敗しました。時間をおいて、もう一度お試しください。",
      identity_conflict: "この認証方法は、別のアカウントに連携されています。",
      link_requires_login: "認証方法を連携するには、先にログインしてください。",
      invalid_request: "リクエストを処理できませんでした。",
      unauthorized: "ログインが必要です。",
      not_found:
        "このコードは見つかりませんでした。ターミナルのコードを確認してください。",
      expired_token:
        "このログインの有効期限が切れました。ターミナルでやり直してください。",
      already_approved: "このコードは別のアカウントで承認済みです。",
      unknown: "ログインに失敗しました。もう一度お試しください。",
    },
  },
  device: {
    heading: "CLI ログインの承認",
    lead: "ターミナルで `sekai auth login` を実行するとワンタイムコードが表示されます。このページでそのコードを承認すると、CLI がアカウントに接続されます。",
    codeLabel: "ワンタイムコード",
    entryHeading: "コードを入力",
    entryBody: "ターミナルに表示された 8 文字のコードを入力してください。",
    entryPlaceholder: "BCDF-GHJK",
    entryAction: "次へ",
    entryInvalid:
      "コードは XXXX-XXXX 形式（母音を除く英字 8 文字）で入力してください。",
    signInHeading: "ログインして承認",
    signInBody:
      "CLI で使うアカウントにログインしてください。ログイン後、このページに戻ります。",
    approveHeading: "このログインを承認しますか?",
    approveBody: "このアカウントで CLI からのログインを承認します。",
    approveWarning:
      "必ず自分がターミナルで開始したログインのみを承認してください。心当たりがない場合は承認しないでください。",
    approve: "承認する",
    approving: "承認中...",
    switchAccount: "別のアカウントでログイン",
    approvedHeading: "承認しました",
    approvedBody:
      "ターミナルに戻ってください。CLI が自動的にログインを完了します。",
  },
  account: {
    eyebrow: "account",
    heading: "アカウント",
    lead: "ログイン中の端末と、このアカウントに接続されている認証方法を管理します。",
    signInFirst: "アカウントを表示するにはログインしてください。",
    profileLabel: "profile",
    memberSince: "登録日",
    accountId: "アカウント ID",
    identitiesTitle: "認証方法",
    identitiesLead: "複数の認証方法を同じアカウントに連携できます。",
    identitiesPending:
      "Discord と GitHub を連携できます。ほかの認証方法は準備中です。",
    linkProvider: (name) => `${name} を連携`,
    identityLinked: "連携日",
    identityLinkedNotice: "認証方法を連携しました。",
    sessionsTitle: "ログイン中の端末",
    sessionsLead:
      "このアカウントでログインしている端末の一覧です。使わなくなった端末は個別にログアウトできます。",
    current: "この端末",
    deviceUnknown: "不明な端末",
    sessionCreated: "ログイン",
    sessionLastSeen: "最終利用",
    revoke: "ログアウト",
    revoking: "処理中…",
    revokeError: "端末のログアウトに失敗しました。",
    logoutError: "ログアウトに失敗しました。",
    sessionsError: "ログイン中の端末を取得できませんでした。",
    loading: "読み込み中…",
    noSessions: "ログイン中の端末はありません。",
    refresh: "再読み込み",
    createRepo: "リポジトリを作成",
    createOrganization: "organization を作成",
    viewPublicProfile: "公開プロフィールを見る",
    openAdmin: "管理ページを開く",
  },
  admin: {
    meta: {
      title: "管理 — sekai",
      description: "sekai のアカウントとロールの割り当てを確認します。",
    },
    eyebrow: "admin",
    heading: "管理",
    lead: "アカウントと付与されているロールを確認します。",
    loading: "アカウントを読み込み中…",
    forbiddenLabel: "403 / admin",
    forbiddenTitle: "管理者のみ",
    forbiddenBody: "このページを表示するには admin ロールが必要です。",
    errorLabel: "admin",
    errorTitle: "管理ページを読み込めませんでした",
    errorBody:
      "アカウント一覧を取得できませんでした。時間をおいて、もう一度お試しください。",
    retry: "再読み込み",
    backToAccount: "アカウントに戻る",
    accountsTitle: "アカウント",
    count: (count) => `${count.toLocaleString("en-US")} アカウント`,
    empty: "アカウントはまだありません。",
    memberSince: (date) => `${date} から利用`,
    rolesLabel: "ロール",
    noRoles: "ロールなし",
    loadMore: "さらに読み込む",
    loadingMore: "読み込み中…",
    loadMoreError:
      "追加のアカウントを読み込めませんでした。もう一度お試しください。",
  },
  newRepo: {
    meta: {
      title: "リポジトリを作成 — sekai",
      description:
        "sekai にホストするリポジトリを organization/name のアドレスで作成します。",
    },
    eyebrow: "new repository",
    heading: "リポジトリを作成",
    lead: "ワールドのリモート保存先を、organization/name のアドレスで登録します。作成済みのアドレスを送信した場合は、既存のリポジトリがそのまま返ります。",
    facts: [
      {
        title: "organization は名前空間",
        body: "organization はアカウントではなく、リポジトリをまとめる名前空間です。同じ organization に複数のリポジトリを持てます。",
      },
      {
        title: "同じアドレスは安全",
        body: "同じ organization/name を送信しても、既存のリポジトリは変更されません。新規に作成されたかどうかが結果でわかります。",
      },
      {
        title: "名前の文法",
        body: "organization とリポジトリ名はそれぞれ 1〜255 バイトの英数字と . _ - で指定します。大文字と小文字は区別されます。",
      },
    ],
    formLabel: "create repository",
    formHeading: "ホストするリポジトリ",
    formBody:
      "organization/name のアドレスで登録します。説明は任意で、あとからリポジトリの用途を思い出せるように残せます。",
    organization: "Organization",
    organizationPlaceholder: "organization を選択",
    organizationHint: "参加中の organization だけが表示されます。",
    organizationsLoading: "参加中の organization を読み込み中…",
    organizationsError: "参加中の organization を取得できませんでした。",
    noOrganizations:
      "参加中の organization がありません。リポジトリを作成する前に organization を作成してください。",
    createOrganization: "organization を作成",
    retry: "再読み込み",
    name: "リポジトリ名",
    nameHint: "organization 内で一意になる名前。",
    description: "説明",
    descriptionOptional: "任意",
    descriptionHint: "リポジトリの用途などを残せます。",
    descriptionCount: (used, max) =>
      `${used.toLocaleString("en-US")} / ${max.toLocaleString("en-US")} バイト`,
    previewLabel: "アドレス",
    previewEmpty: "organization/name",
    submit: "リポジトリを作成",
    submitting: "作成中…",
    createdTitle: "リポジトリを作成しました",
    existingTitle: "リポジトリは既に存在します",
    createdBody: "このアドレスでリポジトリを登録しました。",
    existingBody:
      "同じアドレスのリポジトリが登録済みです。既存の記録は変更されていません。",
    createAnother: "続けて作成",
    viewAccount: "アカウントに戻る",
    viewRepository: "リポジトリを開く",
    loading: "読み込み中…",
    signInFirst:
      "リポジトリを作成するにはログインが必要です。ログインページに移動します。",
    errors: {
      required: "入力してください。",
      invalidName:
        "英数字と . _ - だけを使い、1〜255 バイトで入力してください。",
      tooLong: (max) => `${max} バイト以内で入力してください。`,
      descriptionTooLong: (max) =>
        `説明は ${max} バイト以内で入力してください。`,
      invalidDescription: "説明の長さを確認してください。",
      invalidRequest:
        "送信内容を処理できませんでした。入力内容を確認してください。",
      notOrganizationMember:
        "この organization のメンバーではありません。organization の一覧を読み込み直してから、もう一度お試しください。",
      organizationNotFound:
        "この organization は存在しません。organization の一覧を読み込み直してください。",
      storage:
        "リポジトリを保存できませんでした。時間をおいて、もう一度お試しください。",
      unauthorized: "ログインが必要です。ログインページに移動します。",
      unknown: "リポジトリを作成できませんでした。もう一度お試しください。",
    },
  },
  newOrg: {
    meta: {
      title: "organization を作成 — sekai",
      description:
        "リポジトリとそのメンバーをまとめる sekai の organization を作成します。",
    },
    eyebrow: "new organization",
    heading: "organization を作成",
    lead: "organization はリポジトリが属する名前空間です。作成すると、同じ名前の下でリポジトリをホストし、メンバーを招いて作業できます。",
    facts: [
      {
        title: "フォルダではなく名前空間",
        body: "organization 名は、my-org/my-world のようにリポジトリのアドレスの前半になります。",
      },
      {
        title: "作成者は自動で参加",
        body: "organization を作成すると、作成者がメンバーとして参加します。リポジトリ作成画面には、参加中の organization だけが表示されます。",
      },
      {
        title: "名前の文法",
        body: "名前は 1〜255 バイトの英数字と . _ - で指定します。大文字と小文字は区別され、重複はできません。",
      },
    ],
    formLabel: "create organization",
    formHeading: "organization の詳細",
    formBody:
      "リポジトリをまとめる名前を決めてください。この名前は各リポジトリのアドレスの一部になります。",
    name: "organization 名",
    nameHint: "英数字と . _ - を使った 1〜255 バイト。",
    submit: "organization を作成",
    submitting: "作成中…",
    createdTitle: "organization を作成しました",
    createdBody:
      "この organization のメンバーになりました。この organization の下にリポジトリを作成できます。",
    createRepo: "リポジトリを作成",
    createAnother: "続けて作成",
    viewAccount: "アカウントに戻る",
    loading: "読み込み中…",
    signInFirst:
      "organization を作成するにはログインが必要です。ログインページに移動します。",
    errors: {
      required: "入力してください。",
      invalidName:
        "英数字と . _ - だけを使い、1〜255 バイトで入力してください。",
      tooLong: (max) => `${max} バイト以内で入力してください。`,
      exists:
        "同じ名前の organization が既に存在します。別の名前を入力してください。",
      invalidRequest:
        "送信内容を処理できませんでした。入力内容を確認してください。",
      storage:
        "organization を保存できませんでした。時間をおいて、もう一度お試しください。",
      unauthorized: "ログインが必要です。ログインページに移動します。",
      unknown: "organization を作成できませんでした。もう一度お試しください。",
    },
  },
  organization: {
    meta: (name) => ({
      title: `${name} — sekai`,
      description: `${name} のリポジトリとメンバーの一覧。`,
    }),
    eyebrow: "organization",
    loading: "リポジトリとメンバーを読み込み中…",
    notFoundLabel: "404 / organization",
    notFoundTitle: "organization が見つかりません",
    notFoundBody: (name) =>
      `「${name}」という organization は、このホストに存在しません。`,
    backHome: "ホームに戻る",
    errorLabel: "organization",
    errorTitle: "organization を読み込めませんでした",
    errorBody:
      "リポジトリとメンバーの一覧を取得できませんでした。時間をおいて、もう一度お試しください。",
    retry: "再読み込み",
    repositories: "リポジトリ",
    members: "メンバー",
    summary: (repositories, members) =>
      `${repositories.toLocaleString("en-US")} リポジトリ / ${members.toLocaleString("en-US")} メンバー`,
    followersCount: (count) =>
      `${count.toLocaleString("en-US")} 人のフォロワー`,
    follow: "フォローする",
    following: "フォロー中",
    followLabel: (following, name) =>
      `${following ? "フォロー中" : "未フォロー"}、${name}。${
        following ? "クリックでフォローを解除。" : "クリックでフォローする。"
      }`,
    followError: "フォロー状態を更新できませんでした。もう一度お試しください。",
    noRepositories: "リポジトリはまだありません。",
    noMembers: "メンバーはまだいません。",
    noDescription: "説明はありません。",
    member: "メンバー",
    settings: "設定",
  },
  organizationFollowers: {
    meta: (name) => ({
      title: `${name} のフォロワー — sekai`,
      description: `${name} をフォローしている人の一覧。`,
    }),
    eyebrow: "followers",
    loading: "フォロワーを読み込み中…",
    notFoundLabel: "404 / organization",
    notFoundTitle: "organization が見つかりません",
    notFoundBody: (name) =>
      `「${name}」という organization は、このホストに存在しません。`,
    backHome: "ホームに戻る",
    errorLabel: "followers",
    errorTitle: "フォロワーを読み込めませんでした",
    errorBody:
      "フォロワーの一覧を取得できませんでした。時間をおいて、もう一度お試しください。",
    retry: "再読み込み",
    breadcrumb: "パンくずリスト",
    heading: "フォロワー",
    summary: (count) => `${count.toLocaleString("en-US")} 人のフォロワー`,
    listTitle: "フォローしている人",
    empty: "この organization にはまだフォロワーがいません。",
    viewOrganization: "organization を開く",
  },
  organizationSettings: {
    meta: (name) => ({
      title: `${name} の設定 — sekai`,
      description: `${name} のメンバーと設定を管理します。`,
    }),
    eyebrow: "organization settings",
    loading: "organization の設定を読み込み中…",
    notFoundLabel: "404 / organization settings",
    notFoundTitle: "organization が見つかりません",
    notFoundBody: (name) =>
      `「${name}」という organization は、このホストに存在しません。`,
    forbiddenLabel: "403 / organization settings",
    forbiddenTitle: "メンバー限定",
    forbiddenBody: (name) =>
      `「${name}」の設定を表示するには、この organization のメンバーである必要があります。`,
    errorLabel: "organization settings",
    errorTitle: "organization の設定を読み込めませんでした",
    errorBody:
      "organization の設定を取得できませんでした。時間をおいて、もう一度お試しください。",
    retry: "再読み込み",
    backToOrganization: "organization を表示",
    tabsLabel: "organization の設定",
    generalTab: "一般",
    membersTab: "メンバー",
    summary: (members) => `${members.toLocaleString("en-US")} メンバー`,
    general: {
      title: "organization のプロフィール",
      lead: "organization 名は、各リポジトリのアドレスの前半部分になります。",
      nameLabel: "organization 名",
      nameHint:
        "リポジトリのアドレスに使われます。名前の変更はまだできません。",
      publicPage: "公開ページを表示",
      createRepository: "リポジトリを作成",
      memberCount: (count) => `${count.toLocaleString("en-US")} メンバー`,
      manageNote:
        "メンバーは誰でも、メンバータブからメンバーの追加と削除ができます。",
      avatar: {
        label: "organization のアイコン",
        hint: "PNG・JPEG・GIF・WebP 形式、2MB 以下。メンバーなら誰でも変更できます。",
        choose: "画像をアップロード",
        uploading: "アップロード中…",
        remove: "アイコンを削除",
        removing: "削除中…",
        saved: "organization のアイコンを更新しました。",
        removed: "organization のアイコンを削除しました。",
        errors: {
          required: "画像ファイルを選択してください。",
          tooLarge: "画像は 2MB 以下にしてください。",
          unsupported: "PNG・JPEG・GIF・WebP 形式の画像を選択してください。",
          invalid: "画像をアップロードできませんでした。",
          notMember: "この organization のメンバーではありません。",
          unauthorized: "ログインが必要です。",
          storage:
            "アイコンを保存できませんでした。時間をおいて、もう一度お試しください。",
          unknown: "アイコンを更新できませんでした。もう一度お試しください。",
        },
      },
    },
    members: {
      title: "メンバー",
      lead: "この organization の下にリポジトリを作成できるユーザーです。",
      count: (count) => `${count.toLocaleString("en-US")} メンバー`,
      you: "あなた",
      addTitle: "メンバーを追加",
      addBody:
        "表示名またはログイン用のユーザー名で検索し、アカウントを追加します。",
      searchLabel: "アカウントを検索",
      searchPlaceholder: "表示名またはユーザー名",
      searchHint: "まだメンバーになっていないアカウントを検索します。",
      searchAction: "検索",
      searching: "検索中…",
      searchEmpty: "一致するアカウントが見つかりませんでした。",
      addAction: "追加",
      adding: "追加中…",
      added: (name) => `${name} を organization に追加しました。`,
      empty: "メンバーはまだいません。",
      remove: "削除",
      removeConfirm: (name) => `${name} を organization から削除しますか?`,
      removeAction: "メンバーを削除",
      cancel: "キャンセル",
      removing: "削除中…",
      removed: (name) => `${name} を organization から削除しました。`,
      lastMember: "最後のメンバーは削除できません。",
      errors: {
        notMember: "この organization のメンバーではありません。",
        userNotFound: "このアカウントは存在しません。",
        alreadyMember: "このアカウントは既にメンバーです。",
        memberNotFound: "このアカウントはメンバーではありません。",
        lastMember: "最後のメンバーは削除できません。",
        invalidQuery: "検索キーワードを短くしてください。",
        invalidUserId:
          "選択したアカウントが無効です。もう一度検索してください。",
        storage:
          "変更を保存できませんでした。時間をおいて、もう一度お試しください。",
        unauthorized: "ログインが必要です。",
        unknown: "変更を完了できませんでした。もう一度お試しください。",
      },
    },
  },
  repository: {
    meta: (organization, name) => ({
      title: `${organization}/${name} — sekai`,
      description: `${organization}/${name} のリポジトリ情報。`,
    }),
    eyebrow: "repository",
    loading: "リポジトリを読み込み中…",
    notFoundLabel: "404 / repository",
    notFoundTitle: "リポジトリが見つかりません",
    notFoundBody: (organization, name) =>
      `「${organization}/${name}」というリポジトリは、このホストに存在しません。`,
    backHome: "ホームに戻る",
    errorLabel: "repository",
    errorTitle: "リポジトリを読み込めませんでした",
    errorBody:
      "リポジトリの情報を取得できませんでした。時間をおいて、もう一度お試しください。",
    retry: "再読み込み",
    breadcrumb: "パンくずリスト",
    summary: "ホストされているリポジトリ",
    about: "概要",
    noDescription: "説明はありません。",
    details: "詳細",
    organization: "organization",
    address: "アドレス",
    viewOrganization: "organization を開く",
    star: "スター",
    starred: "スター済み",
    starLabel: (starred, count) =>
      `${starred ? "スター済み" : "未スター"}、${count} 件。${
        starred ? "クリックでスターを解除。" : "クリックでスターを付ける。"
      }`,
    starError: "スターを更新できませんでした。もう一度お試しください。",
    stargazers: "スターした人",
    storage: "容量",
    noStorage:
      "まだデータがありません。コミットを push するとディメンションごとの容量が表示されます。",
    dimensionName: (dimension) => DIMENSION_NAMES[dimension] ?? dimension,
  },
  repositoryCommits: {
    meta: (organization, name, revision) => ({
      title: `${organization}/${name} の ${revision} までのコミット — sekai`,
      description: `${organization}/${name} の ${revision} までのコミット履歴。`,
    }),
    eyebrow: "commits",
    loading: "コミットを読み込み中…",
    notFoundLabel: "404 / commits",
    notFoundTitle: "リビジョンが見つかりません",
    notFoundBody: (organization, name, revision) =>
      `「${organization}/${name}」に「${revision}」というリビジョンは存在しません。`,
    repositoryNotFoundTitle: "リポジトリが見つかりません",
    repositoryNotFoundBody: (organization, name) =>
      `「${organization}/${name}」というリポジトリは、このホストに存在しません。`,
    backHome: "ホームに戻る",
    invalidLabel: "commits",
    invalidTitle: "リビジョンが不正です",
    invalidBody: (revision) =>
      `「${revision}」はコミットハッシュ、ブランチ名、タグ名のいずれでもありません。`,
    ambiguousLabel: "409 / 曖昧なリビジョン",
    ambiguousTitle: "名前が曖昧です",
    ambiguousBody: (revision) =>
      `「${revision}」は複数の ref に一致します。開きたい ref を選んでください。`,
    ambiguousCommitBody: (organization, name, revision) =>
      `省略コミット ID「${revision}」は「${organization}/${name}」の複数のコミットに一致します。より長いプレフィックスを指定してください。`,
    ambiguousHint: "明示的な ref を開く:",
    errorLabel: "commits",
    errorTitle: "コミット履歴を読み込めませんでした",
    errorBody:
      "コミット履歴を取得できませんでした。時間をおいて、もう一度お試しください。",
    retry: "再読み込み",
    breadcrumb: "パンくずリスト",
    heading: "コミット履歴",
    summary: (count, capped) =>
      capped
        ? `最新 ${count.toLocaleString("en-US")} コミットまで表示`
        : `${count.toLocaleString("en-US")} コミット`,
    listCountCapped: (count) => `最大 ${count.toLocaleString("en-US")}`,
    cappedNotice: (limit) =>
      `履歴が ${limit.toLocaleString("en-US")} コミットを超える場合は、最新 ${limit.toLocaleString("en-US")} コミットまでを表示します。`,
    listTitle: "コミット",
    target: "対象",
    kinds: {
      commit: "コミット",
      branch: "ブランチ",
      tag: "タグ",
      ref: "ref",
    },
    empty: "このリビジョンにはコミットがありません。",
    viewRepository: "リポジトリを開く",
  },
  repositoryStargazers: {
    meta: (organization, name) => ({
      title: `${organization}/${name} のスター — sekai`,
      description: `${organization}/${name} にスターを付けた人の一覧。`,
    }),
    eyebrow: "stargazers",
    loading: "スターした人を読み込み中…",
    notFoundLabel: "404 / stargazers",
    notFoundTitle: "リポジトリが見つかりません",
    notFoundBody: (organization, name) =>
      `「${organization}/${name}」というリポジトリは、このホストに存在しません。`,
    backHome: "ホームに戻る",
    errorLabel: "stargazers",
    errorTitle: "スターした人を読み込めませんでした",
    errorBody:
      "スターした人の一覧を取得できませんでした。時間をおいて、もう一度お試しください。",
    retry: "再読み込み",
    breadcrumb: "パンくずリスト",
    heading: "スターした人",
    summary: (count) => `${count.toLocaleString("en-US")} スター`,
    listTitle: "スターした人",
    empty: "このリポジトリにはまだスターがありません。",
    viewRepository: "リポジトリを開く",
  },
  user: {
    meta: {
      title: "ユーザープロフィール — sekai",
      description:
        "sekai アカウントの公開プロフィールと、フォロー・フォロワー、所属 organization、スターを付けたリポジトリ。",
    },
    eyebrow: "user",
    loading: "プロフィールを読み込み中…",
    notFoundLabel: "404 / user",
    notFoundTitle: "ユーザーが見つかりません",
    notFoundBody: (id) =>
      `「${id}」という ID のアカウントは、このホストに存在しません。`,
    backHome: "ホームに戻る",
    errorLabel: "user",
    errorTitle: "プロフィールを読み込めませんでした",
    errorBody:
      "プロフィールを取得できませんでした。時間をおいて、もう一度お試しください。",
    retry: "再読み込み",
    memberSince: (date) => `${date} から利用`,
    accountId: "アカウント ID",
    accountSettings: "アカウント設定",
    follow: "フォローする",
    following: "フォロー中",
    followLabel: (following, name) =>
      `${following ? "フォロー中" : "未フォロー"}、${name}。${
        following ? "クリックでフォローを解除。" : "クリックでフォローする。"
      }`,
    followError: "フォロー状態を更新できませんでした。もう一度お試しください。",
    followingCount: (count) => `${count.toLocaleString("en-US")} フォロー中`,
    followersCount: (count) =>
      `${count.toLocaleString("en-US")} 人のフォロワー`,
    followingOrganizationsCount: (count) =>
      `${count.toLocaleString("en-US")} organization`,
    organizations: "所属 organization",
    noOrganizations: "このアカウントはまだ organization に所属していません。",
    starredRepositories: "スターを付けたリポジトリ",
    noStarredRepositories:
      "このアカウントはまだリポジトリにスターを付けていません。",
    noDescription: "説明はありません。",
  },
  userFollows: {
    meta: {
      title: "フォロー — sekai",
      description:
        "sekai ユーザーがフォローしているアカウントと、そのユーザーをフォローしているアカウントの一覧。",
    },
    eyebrow: "follows",
    loading: "フォロー一覧を読み込み中…",
    notFoundLabel: "404 / user",
    notFoundTitle: "ユーザーが見つかりません",
    notFoundBody: (id) =>
      `「${id}」という ID のアカウントは、このホストに存在しません。`,
    backHome: "ホームに戻る",
    errorLabel: "follows",
    errorTitle: "フォロー一覧を読み込めませんでした",
    errorBody:
      "フォロー一覧を取得できませんでした。時間をおいて、もう一度お試しください。",
    listError: "この一覧を読み込めませんでした。もう一度お試しください。",
    listNotFound: "このアカウントは見つかりません。",
    retry: "再読み込み",
    breadcrumb: "パンくずリスト",
    followingHeading: "フォロー中",
    followersHeading: "フォロワー",
    organizationsHeading: "organization",
    tabsLabel: "フォロー一覧の切り替え",
    followingListTitle: "フォロー中のユーザー",
    followersListTitle: "フォロワー",
    followingOrganizationsListTitle: "フォロー中の organization",
    followingEmpty: "このアカウントはまだ誰もフォローしていません。",
    followersEmpty: "このアカウントにはまだフォロワーがいません。",
    followingOrganizationsEmpty:
      "このアカウントはまだ organization をフォローしていません。",
    viewProfile: "プロフィールを開く",
  },
};

export const siteMeta = {
  title: "セカイを記録する — sekai",
  description: copy.metaDescription,
};
