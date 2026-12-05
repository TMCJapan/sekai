import type { Dictionary } from "../content";

const repo = "https://github.com/tmcjapan/sekai";

export const copy: Dictionary = {
  metaDescription:
    "Chunk-level backup and version control for Minecraft Java Edition.",
  nav: {
    feature: "Features",
    install: "Install",
    github: "GitHub",
  },
  ui: {
    copy: "Copy",
    copied: "Copied",
    skipToContent: "Skip to content",
    language: "Language",
    primaryNav: "Primary navigation",
  },
  hero: {
    titleLine: "Sekai",
    lead: "Chunk-level backup and version control for Minecraft Java Edition.",
    primaryCta: "See install steps",
    secondaryCta: "View on GitHub",
    note: "<todo>",
    commits: ["Clear the spawn", "Extend the harbour", "Snowfield outpost"],
    plate: {
      title: "overworld",
      file: "r.0.0.mca / 32 × 32 chunks",
      demo: "demo",
      vertical: "the world, recorded",
      idle: "Hover over or tap a cell to inspect it",
      changedTag: "updated in this commit",
      sharedTag: "shared blob",
      newLabel: "new chunks",
      reusedLabel: "reused",
      commitPickerLabel: "Choose a commit",
      head: "HEAD",
      summary: (changed, reused) =>
        `Demo: of 32 × 32 chunks, ${changed.toLocaleString("en-US")} are new and ${reused.toLocaleString("en-US")} are reused.`,
    },
  },
  thesis: {
    headingLines: ["Save only", "what changed."],
    body: "<todo------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------>",
    diagram: {
      caption: "Saving a 20GB world five times",
      fullLabel: "Store everything",
      fullDetail: "20GB × 5",
      sekaiLabel: "sekai (deltas only)",
      sekaiDetail: "20GB + 1MB × 4",
      total: "total",
      description: (fullGb, backups) =>
        `Storage comparison for saving a 20GB world ${backups} times: ${fullGb}GB when everything is stored each time; sekai stores the initial 20GB plus only the deltas.`,
    },
  },
  feature: {
    heading: "Features",
    intro:
      "It's evolving every day! We'd love for you to join us in development.",
    items: [
      {
        title: "Save",
        body: "<todo>",
        detail: "<todo>",
      },
      {
        title: "Restore",
        body: "<todo>",
        detail: "<todo>",
      },
      {
        title: "Share & publish",
        body: "<todo>",
        detail: "<todo>",
      },
    ],
    footnote: "<todo>",
    link: "<todo>",
  },
  install: {
    heading: "Get started",
    intro:
      "If you have a Rust toolchain, install from Cargo. Prebuilt binaries are on Releases.",
    cargoLabel: "Install with Cargo",
    cargo: "cargo install --git https://github.com/tmcjapan/sekai",
    releasesLabel: "Prebuilt binaries",
    releasesBody:
      "Each GitHub Release includes a per-target archive (sekai-<target triple>.tar.gz).",
    releasesCta: "Open Releases",
    quickstartLabel: "Up to your first commit",
    quickstart: ["sekai init", "sekai status ./world", "sekai commit ./world"],
    caution:
      "Before committing, run save-off and save-all on the server to stop writes to the world. You don't need to stop the server.",
    guideJa: "Japanese guide",
    guideEn: "English guide",
  },
  footer: {
    tagline: "Save your world in Sekai.",
    docsHeading: "Docs",
    docs: [
      {
        label: "Japanese guide",
        href: "https://tmcjapan.github.io/sekai/ja/",
      },
      {
        label: "English guide",
        href: "https://tmcjapan.github.io/sekai/en/",
      },
      {
        label: "Commands",
        href: `${repo}/tree/main/book/en/src/commands`,
      },
      {
        label: "JSON output",
        href: `${repo}/blob/main/docs/json.md`,
      },
      {
        label: "Architecture",
        href: `${repo}/blob/main/ARCHITECTURE.md`,
      },
    ],
    projectHeading: "Project",
    project: [
      { label: "GitHub", href: repo },
      { label: "Releases", href: `${repo}/releases` },
      { label: "License (MIT)", href: `${repo}/blob/main/LICENSE` },
    ],
    built: "Built with Vue 3 and Vize",
    copyright: "© 2026 sekai contributors",
  },
};

export const siteMeta = {
  title: "Save your world — sekai",
  description: copy.metaDescription,
};
