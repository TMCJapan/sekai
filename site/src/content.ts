import { copy as en, siteMeta as enMeta } from "./lang/en_us";
import { copy as ja, siteMeta as jaMeta } from "./lang/ja_jp";
import type { AuthErrorCode } from "./api-types";

export type Locale = "ja" | "en";

export interface FeatItem {
  title: string;
  body: string;
  detail: string;
}

export interface AuthFact {
  title: string;
  body: string;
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
  auth: {
    meta: {
      login: { title: string; description: string };
      account: { title: string; description: string };
      device: { title: string; description: string };
    };
    login: string;
    account: string;
    eyebrow: string;
    loginHeading: string;
    loginLead: string;
    facts: AuthFact[];
    cardLabel: string;
    cardHeading: string;
    cardBody: string;
    discord: string;
    github: string;
    pending: string;
    privacy: string;
    signedInHeading: string;
    signedInBody: string;
    openAccount: string;
    signOut: string;
    unavailable: string;
    linked: string;
    errors: Record<AuthErrorCode | "unknown", string>;
  };
  device: {
    heading: string;
    lead: string;
    codeLabel: string;
    entryHeading: string;
    entryBody: string;
    entryPlaceholder: string;
    entryAction: string;
    entryInvalid: string;
    signInHeading: string;
    signInBody: string;
    approveHeading: string;
    approveBody: string;
    approveWarning: string;
    approve: string;
    approving: string;
    switchAccount: string;
    approvedHeading: string;
    approvedBody: string;
  };
  account: {
    eyebrow: string;
    heading: string;
    lead: string;
    signInFirst: string;
    profileLabel: string;
    memberSince: string;
    accountId: string;
    identitiesTitle: string;
    identitiesLead: string;
    identitiesPending: string;
    linkProvider: (name: string) => string;
    identityLinked: string;
    identityLinkedNotice: string;
    sessionsTitle: string;
    sessionsLead: string;
    current: string;
    deviceUnknown: string;
    sessionCreated: string;
    sessionLastSeen: string;
    revoke: string;
    revoking: string;
    revokeError: string;
    logoutError: string;
    sessionsError: string;
    loading: string;
    noSessions: string;
    refresh: string;
    createRepo: string;
    createOrganization: string;
    viewPublicProfile: string;
    openAdmin: string;
  };
  admin: {
    meta: { title: string; description: string };
    eyebrow: string;
    heading: string;
    lead: string;
    loading: string;
    forbiddenLabel: string;
    forbiddenTitle: string;
    forbiddenBody: string;
    errorLabel: string;
    errorTitle: string;
    errorBody: string;
    retry: string;
    backToAccount: string;
    accountsTitle: string;
    count: (count: number) => string;
    empty: string;
    memberSince: (date: string) => string;
    rolesLabel: string;
    noRoles: string;
    loadMore: string;
    loadingMore: string;
    loadMoreError: string;
  };
  newRepo: {
    meta: { title: string; description: string };
    eyebrow: string;
    heading: string;
    lead: string;
    facts: AuthFact[];
    formLabel: string;
    formHeading: string;
    formBody: string;
    organization: string;
    organizationPlaceholder: string;
    organizationHint: string;
    organizationsLoading: string;
    organizationsError: string;
    noOrganizations: string;
    createOrganization: string;
    retry: string;
    name: string;
    nameHint: string;
    description: string;
    descriptionOptional: string;
    descriptionHint: string;
    descriptionCount: (used: number, max: number) => string;
    previewLabel: string;
    previewEmpty: string;
    submit: string;
    submitting: string;
    createdTitle: string;
    existingTitle: string;
    createdBody: string;
    existingBody: string;
    createAnother: string;
    viewAccount: string;
    viewRepository: string;
    loading: string;
    signInFirst: string;
    errors: {
      required: string;
      invalidName: string;
      tooLong: (max: number) => string;
      descriptionTooLong: (max: number) => string;
      invalidDescription: string;
      invalidRequest: string;
      notOrganizationMember: string;
      organizationNotFound: string;
      storage: string;
      unauthorized: string;
      unknown: string;
    };
  };
  newOrg: {
    meta: { title: string; description: string };
    eyebrow: string;
    heading: string;
    lead: string;
    facts: AuthFact[];
    formLabel: string;
    formHeading: string;
    formBody: string;
    name: string;
    nameHint: string;
    submit: string;
    submitting: string;
    createdTitle: string;
    createdBody: string;
    createRepo: string;
    createAnother: string;
    viewAccount: string;
    loading: string;
    signInFirst: string;
    errors: {
      required: string;
      invalidName: string;
      tooLong: (max: number) => string;
      exists: string;
      invalidRequest: string;
      storage: string;
      unauthorized: string;
      unknown: string;
    };
  };
  organization: {
    meta: (name: string) => { title: string; description: string };
    eyebrow: string;
    loading: string;
    notFoundLabel: string;
    notFoundTitle: string;
    notFoundBody: (name: string) => string;
    backHome: string;
    errorLabel: string;
    errorTitle: string;
    errorBody: string;
    retry: string;
    repositories: string;
    members: string;
    summary: (repositories: number, members: number) => string;
    followersCount: (count: number) => string;
    follow: string;
    following: string;
    followLabel: (following: boolean, name: string) => string;
    followError: string;
    noRepositories: string;
    noMembers: string;
    noDescription: string;
    member: string;
    settings: string;
  };
  organizationFollowers: {
    meta: (name: string) => { title: string; description: string };
    eyebrow: string;
    loading: string;
    notFoundLabel: string;
    notFoundTitle: string;
    notFoundBody: (name: string) => string;
    backHome: string;
    errorLabel: string;
    errorTitle: string;
    errorBody: string;
    retry: string;
    breadcrumb: string;
    heading: string;
    summary: (count: number) => string;
    listTitle: string;
    empty: string;
    viewOrganization: string;
  };
  organizationSettings: {
    meta: (name: string) => { title: string; description: string };
    eyebrow: string;
    loading: string;
    notFoundLabel: string;
    notFoundTitle: string;
    notFoundBody: (name: string) => string;
    forbiddenLabel: string;
    forbiddenTitle: string;
    forbiddenBody: (name: string) => string;
    errorLabel: string;
    errorTitle: string;
    errorBody: string;
    retry: string;
    backToOrganization: string;
    tabsLabel: string;
    generalTab: string;
    membersTab: string;
    summary: (members: number) => string;
    general: {
      title: string;
      lead: string;
      nameLabel: string;
      nameHint: string;
      publicPage: string;
      createRepository: string;
      memberCount: (count: number) => string;
      manageNote: string;
      avatar: {
        label: string;
        hint: string;
        choose: string;
        uploading: string;
        remove: string;
        removing: string;
        saved: string;
        removed: string;
        errors: {
          required: string;
          tooLarge: string;
          unsupported: string;
          invalid: string;
          notMember: string;
          unauthorized: string;
          storage: string;
          unknown: string;
        };
      };
    };
    members: {
      title: string;
      lead: string;
      count: (count: number) => string;
      you: string;
      addTitle: string;
      addBody: string;
      searchLabel: string;
      searchPlaceholder: string;
      searchHint: string;
      searchAction: string;
      searching: string;
      searchEmpty: string;
      addAction: string;
      adding: string;
      added: (name: string) => string;
      empty: string;
      remove: string;
      removeConfirm: (name: string) => string;
      removeAction: string;
      cancel: string;
      removing: string;
      removed: (name: string) => string;
      lastMember: string;
      errors: {
        notMember: string;
        userNotFound: string;
        alreadyMember: string;
        memberNotFound: string;
        lastMember: string;
        invalidQuery: string;
        invalidUserId: string;
        storage: string;
        unauthorized: string;
        unknown: string;
      };
    };
  };
  repository: {
    meta: (
      organization: string,
      name: string,
    ) => { title: string; description: string };
    eyebrow: string;
    loading: string;
    notFoundLabel: string;
    notFoundTitle: string;
    notFoundBody: (organization: string, name: string) => string;
    backHome: string;
    errorLabel: string;
    errorTitle: string;
    errorBody: string;
    retry: string;
    breadcrumb: string;
    summary: string;
    about: string;
    noDescription: string;
    details: string;
    organization: string;
    address: string;
    viewOrganization: string;
    star: string;
    starred: string;
    starLabel: (starred: boolean, count: number) => string;
    starError: string;
    stargazers: string;
    storage: string;
    noStorage: string;
    dimensionName: (dimension: string) => string;
  };
  repositoryCommits: {
    meta: (
      organization: string,
      name: string,
      revision: string,
    ) => { title: string; description: string };
    eyebrow: string;
    loading: string;
    notFoundLabel: string;
    notFoundTitle: string;
    notFoundBody: (
      organization: string,
      name: string,
      revision: string,
    ) => string;
    repositoryNotFoundTitle: string;
    repositoryNotFoundBody: (organization: string, name: string) => string;
    backHome: string;
    invalidLabel: string;
    invalidTitle: string;
    invalidBody: (revision: string) => string;
    ambiguousLabel: string;
    ambiguousTitle: string;
    ambiguousBody: (revision: string) => string;
    ambiguousCommitBody: (
      organization: string,
      name: string,
      revision: string,
    ) => string;
    ambiguousHint: string;
    errorLabel: string;
    errorTitle: string;
    errorBody: string;
    retry: string;
    breadcrumb: string;
    heading: string;
    summary: (count: number, capped: boolean) => string;
    listCountCapped: (count: number) => string;
    cappedNotice: (limit: number) => string;
    listTitle: string;
    target: string;
    kinds: {
      commit: string;
      branch: string;
      tag: string;
      ref: string;
    };
    empty: string;
    viewRepository: string;
  };
  repositoryStargazers: {
    meta: (
      organization: string,
      name: string,
    ) => { title: string; description: string };
    eyebrow: string;
    loading: string;
    notFoundLabel: string;
    notFoundTitle: string;
    notFoundBody: (organization: string, name: string) => string;
    backHome: string;
    errorLabel: string;
    errorTitle: string;
    errorBody: string;
    retry: string;
    breadcrumb: string;
    heading: string;
    summary: (count: number) => string;
    listTitle: string;
    empty: string;
    viewRepository: string;
  };
  user: {
    meta: { title: string; description: string };
    eyebrow: string;
    loading: string;
    notFoundLabel: string;
    notFoundTitle: string;
    notFoundBody: (id: string) => string;
    backHome: string;
    errorLabel: string;
    errorTitle: string;
    errorBody: string;
    retry: string;
    memberSince: (date: string) => string;
    accountId: string;
    accountSettings: string;
    follow: string;
    following: string;
    followLabel: (following: boolean, name: string) => string;
    followError: string;
    followingCount: (count: number) => string;
    followersCount: (count: number) => string;
    followingOrganizationsCount: (count: number) => string;
    organizations: string;
    noOrganizations: string;
    starredRepositories: string;
    noStarredRepositories: string;
    noDescription: string;
  };
  userFollows: {
    meta: { title: string; description: string };
    eyebrow: string;
    loading: string;
    notFoundLabel: string;
    notFoundTitle: string;
    notFoundBody: (id: string) => string;
    backHome: string;
    errorLabel: string;
    errorTitle: string;
    errorBody: string;
    listError: string;
    listNotFound: string;
    retry: string;
    breadcrumb: string;
    followingHeading: string;
    followersHeading: string;
    organizationsHeading: string;
    tabsLabel: string;
    followingListTitle: string;
    followersListTitle: string;
    followingOrganizationsListTitle: string;
    followingEmpty: string;
    followersEmpty: string;
    followingOrganizationsEmpty: string;
    viewProfile: string;
  };
}

export const repoUrl = "https://github.com/tmcjapan/sekai";

export const copy = { ja, en } satisfies Record<Locale, Dictionary>;

export const siteMeta = { ja: jaMeta, en: enMeta } satisfies Record<
  Locale,
  { title: string; description: string }
>;
