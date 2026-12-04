import { copy as en, siteMeta as enMeta } from "./lang/en_us";
import { copy as ja, siteMeta as jaMeta } from "./lang/ja_jp";

export type Locale = "ja" | "en";

export interface FeatItem {
  title: string;
  body: string;
  detail: string;
}

export interface WorkflowStep {
  id: string;
  name: string;
  summary: string;
  body: string;
  result: string;
  commands: string[];
}

export interface Dictionary {
  metaDescription: string;
  nav: {
    feature: string;
    install: string;
    github: string;
  };
  ui: {
    copy: string;
    copied: string;
    skipToContent: string;
    language: string;
    primaryNav: string;
  };
  hero: {
    titleLine: string;
    lead: string;
    primaryCta: string;
    secondaryCta: string;
    note: string;
    commits: [string, string, string];
    plate: {
      title: string;
      file: string;
      demo: string;
      vertical: string;
      idle: string;
      changedTag: string;
      sharedTag: string;
      newLabel: string;
      reusedLabel: string;
      commitPickerLabel: string;
      head: string;
      summary: (changed: number, reused: number) => string;
    };
  };
  thesis: {
    headingLines: string[];
    body: string;
    diagram: {
      caption: string;
      fullLabel: string;
      fullDetail: string;
      sekaiLabel: string;
      sekaiDetail: string;
      total: string;
      description: (fullGb: number, backups: number) => string;
    };
  };
  feature: {
    heading: string;
    intro: string;
    items: [FeatItem, FeatItem, FeatItem];
    footnote: string;
    link: string;
  };
  install: {
    heading: string;
    intro: string;
    cargoLabel: string;
    cargo: string;
    releasesLabel: string;
    releasesBody: string;
    releasesCta: string;
    quickstartLabel: string;
    quickstart: string[];
    caution: string;
    guideJa: string;
    guideEn: string;
  };
  footer: {
    tagline: string;
    docsHeading: string;
    docs: Array<{ label: string; href: string }>;
    projectHeading: string;
    project: Array<{ label: string; href: string }>;
    built: string;
    copyright: string;
  };
}

export const repoUrl = "https://github.com/tmcjapan/sekai";

export const copy = { ja, en } satisfies Record<Locale, Dictionary>;

export const siteMeta = { ja: jaMeta, en: enMeta } satisfies Record<
  Locale,
  { title: string; description: string }
>;
