import type { Dictionary } from "../content";

const repo = "https://github.com/tmcjapan/sekai";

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
        label: "ライセンス (MIT)",
        href: `${repo}/blob/main/LICENSE`,
      },
    ],
    built: "Vue 3 と Vize で構築",
    copyright: "© 2026 sekai contributors",
  },
};

export const siteMeta = {
  title: "セカイを記録する — sekai",
  description: copy.metaDescription,
};
