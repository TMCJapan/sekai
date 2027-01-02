import type { Dictionary } from "../content";

const repo = "https://github.com/tmcjapan/sekai";

const DIMENSION_NAMES: Record<string, string> = {
  overworld: "Overworld",
  nether: "Nether",
  end: "End",
};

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
      { label: "License (Apache-2.0)", href: `${repo}/blob/main/LICENSE` },
    ],
    built: "Built with Vue 3 and Vize",
    copyright: "© 2026 sekai contributors",
  },
  auth: {
    meta: {
      login: {
        title: "Sign in / Create an account — sekai",
        description:
          "Sign in to sekai or create an account with Discord or GitHub.",
      },
      account: {
        title: "Account — sekai",
        description:
          "Manage the sign-in methods and active devices on your sekai account.",
      },
      device: {
        title: "Authorize the CLI — sekai",
        description:
          "Approve the one-time code shown in your terminal to connect the sekai CLI to your account.",
      },
    },
    login: "Sign in",
    account: "Account",
    eyebrow: "sekai account",
    loginHeading: "Sign in / Create an account",
    loginLead:
      "Continue with Discord or GitHub. Your account is created on first sign-in, so registration and sign-in share the same entry point.",
    facts: [
      {
        title: "One account across devices",
        body: "Every browser gets its own session. Sign in from another browser or device with the same account.",
      },
      {
        title: "Built for more sign-in methods",
        body: "Sign-in methods are stored against the account. Link Discord and GitHub today; email can be added later without replacing the account.",
      },
      {
        title: "Sign out device by device",
        body: "Review active sessions on the account page and revoke only the devices you no longer use.",
      },
    ],
    cardLabel: "sign in",
    cardHeading: "Connect your account",
    cardBody:
      "Each button below opens that provider's authorization screen. sekai only receives your username, display name, and avatar.",
    discord: "Continue with Discord",
    github: "Continue with GitHub",
    pending: "More sign-in methods are coming later.",
    privacy:
      "No passwords are stored. Your credentials stay with the sign-in provider.",
    signedInHeading: "You are signed in",
    signedInBody: "This browser is connected to your account.",
    openAccount: "Open account",
    signOut: "Sign out",
    unavailable:
      "The authentication server could not be reached. Please try again later.",
    linked: "The sign-in method was linked.",
    errors: {
      unconfigured: "This sign-in method has not been configured yet.",
      denied: "Sign-in was cancelled.",
      state: "This sign-in link expired. Please try again.",
      provider: "Could not reach the sign-in provider. Please try again later.",
      identity_conflict:
        "This sign-in method is already linked to another account.",
      link_requires_login: "Sign in before linking a sign-in method.",
      invalid_request: "The request could not be processed.",
      unauthorized: "Sign-in is required.",
      not_found: "This code was not found. Check the code in your terminal.",
      expired_token: "This sign-in expired. Start again from your terminal.",
      already_approved: "This code was already approved by another account.",
      unknown: "Sign-in failed. Please try again.",
    },
  },
  device: {
    heading: "Authorize the CLI",
    lead: "Running `sekai auth login` in your terminal shows a one-time code. Approve that code here to connect the CLI to your account.",
    codeLabel: "one-time code",
    entryHeading: "Enter your code",
    entryBody: "Enter the 8-letter code shown in your terminal.",
    entryPlaceholder: "BCDF-GHJK",
    entryAction: "Continue",
    entryInvalid: "Enter the code as XXXX-XXXX (8 letters, no vowels).",
    signInHeading: "Sign in to approve",
    signInBody:
      "Sign in with the account the CLI should use. You will return to this page afterwards.",
    approveHeading: "Authorize this sign-in?",
    approveBody: "This approves the CLI sign-in with this account.",
    approveWarning:
      "Only approve a login you started yourself in your terminal. If you did not start one, do not approve.",
    approve: "Approve",
    approving: "Approving...",
    switchAccount: "Use a different account",
    approvedHeading: "Approved",
    approvedBody:
      "Return to your terminal. The CLI completes the sign-in automatically.",
  },
  account: {
    eyebrow: "account",
    heading: "Account",
    lead: "Manage the devices signed in to this account and the sign-in methods connected to it.",
    signInFirst: "Sign in to view your account.",
    profileLabel: "profile",
    memberSince: "Member since",
    accountId: "Account ID",
    identitiesTitle: "Sign-in methods",
    identitiesLead: "Several sign-in methods can be linked to one account.",
    identitiesPending:
      "Discord and GitHub can be linked. More methods are coming later.",
    linkProvider: (name) => `Link ${name}`,
    identityLinked: "Linked",
    identityLinkedNotice: "The sign-in method was linked.",
    sessionsTitle: "Signed-in devices",
    sessionsLead:
      "Devices currently signed in to this account. Sign out any device you no longer use.",
    current: "This device",
    deviceUnknown: "Unknown device",
    sessionCreated: "Signed in",
    sessionLastSeen: "Last used",
    revoke: "Sign out",
    revoking: "Working…",
    revokeError: "Could not sign the device out.",
    logoutError: "Sign-out failed.",
    sessionsError: "Could not load the signed-in devices.",
    loading: "Loading…",
    noSessions: "No devices are signed in.",
    refresh: "Reload",
    createRepo: "Create repository",
    createOrganization: "Create organization",
    viewPublicProfile: "View public profile",
    openAdmin: "Open admin",
  },
  admin: {
    meta: {
      title: "Administration — sekai",
      description: "Review sekai accounts and their role assignments.",
    },
    eyebrow: "admin",
    heading: "Administration",
    lead: "Review accounts and the roles granted to them.",
    loading: "Loading accounts…",
    forbiddenLabel: "403 / admin",
    forbiddenTitle: "Administrators only",
    forbiddenBody: "You need the admin role to view this page.",
    errorLabel: "admin",
    errorTitle: "Could not load the admin page",
    errorBody:
      "The server did not return the account list. Please try again later.",
    retry: "Try again",
    backToAccount: "Back to account",
    accountsTitle: "Accounts",
    count: (count) =>
      `${count.toLocaleString("en-US")} ${count === 1 ? "account" : "accounts"}`,
    empty: "No accounts yet.",
    memberSince: (date) => `Member since ${date}`,
    rolesLabel: "Roles",
    noRoles: "No roles",
    loadMore: "Load more",
    loadingMore: "Loading more…",
    loadMoreError: "Could not load more accounts. Please try again.",
  },
  newRepo: {
    meta: {
      title: "Create a repository — sekai",
      description:
        "Create a hosted sekai repository with an organization/name address.",
    },
    eyebrow: "new repository",
    heading: "Create a repository",
    lead: "Register a remote destination for your world under an organization/name address. Sending an existing address returns the stored repository unchanged.",
    facts: [
      {
        title: "organization is a namespace",
        body: "An organization is a namespace that groups repositories, not an account. One organization can hold any number of repositories.",
      },
      {
        title: "Existing addresses are safe",
        body: "Sending an organization/name that already exists leaves the stored repository untouched. The response reports whether it was created.",
      },
      {
        title: "Name grammar",
        body: "Each part is 1-255 bytes of ASCII letters, digits, and . _ -. Names are case-sensitive.",
      },
    ],
    formLabel: "create repository",
    formHeading: "Hosted repository",
    formBody:
      "Register the organization/name address. The description is optional and can record what the repository is for.",
    organization: "Organization",
    organizationPlaceholder: "Select an organization",
    organizationHint: "Only organizations you belong to are listed.",
    organizationsLoading: "Loading your organizations…",
    organizationsError: "Could not load your organizations.",
    noOrganizations:
      "You do not belong to any organization yet. Create one before registering a repository.",
    createOrganization: "Create organization",
    retry: "Try again",
    name: "Repository name",
    nameHint: "Unique within the organization.",
    description: "Description",
    descriptionOptional: "optional",
    descriptionHint: "Record what the repository is for.",
    descriptionCount: (used, max) =>
      `${used.toLocaleString("en-US")} / ${max.toLocaleString("en-US")} bytes`,
    previewLabel: "Address",
    previewEmpty: "organization/name",
    submit: "Create repository",
    submitting: "Creating…",
    createdTitle: "Repository created",
    existingTitle: "Repository already exists",
    createdBody: "The repository is now registered at this address.",
    existingBody:
      "A repository with this address is already registered. The stored record was left unchanged.",
    createAnother: "Create another",
    viewAccount: "Back to account",
    viewRepository: "Open repository",
    loading: "Loading…",
    signInFirst:
      "Sign in before creating a repository. Redirecting to the sign-in page.",
    errors: {
      required: "Enter a value.",
      invalidName:
        "Use only letters, digits, and . _ -, between 1 and 255 bytes.",
      tooLong: (max) => `Use at most ${max} bytes.`,
      descriptionTooLong: (max) =>
        `The description must be at most ${max} bytes.`,
      invalidDescription: "Check the description length.",
      invalidRequest: "The request could not be processed. Check the form.",
      notOrganizationMember:
        "You are not a member of this organization. Reload the organization list and try again.",
      organizationNotFound:
        "This organization no longer exists. Reload the organization list.",
      storage: "The repository could not be stored. Please try again later.",
      unauthorized: "Sign-in is required. Redirecting to the sign-in page.",
      unknown: "Could not create the repository. Please try again.",
    },
  },
  newOrg: {
    meta: {
      title: "Create an organization — sekai",
      description:
        "Create a sekai organization that groups repositories and their members.",
    },
    eyebrow: "new organization",
    heading: "Create an organization",
    lead: "An organization is the namespace repositories live under. Create one to host repositories and invite people to work under the same name.",
    facts: [
      {
        title: "A namespace, not a folder",
        body: "The organization name becomes the first half of every repository address, such as my-org/my-world.",
      },
      {
        title: "The creator joins automatically",
        body: "Creating an organization adds you as a member. The repository form offers only organizations you belong to.",
      },
      {
        title: "Name grammar",
        body: "The name is 1-255 bytes of ASCII letters, digits, and . _ -. Names are case-sensitive and unique.",
      },
    ],
    formLabel: "create organization",
    formHeading: "Organization details",
    formBody:
      "Choose a name that groups your repositories. It becomes part of each repository address.",
    name: "Organization name",
    nameHint: "1-255 bytes of letters, digits, and . _ -.",
    submit: "Create organization",
    submitting: "Creating…",
    createdTitle: "Organization created",
    createdBody:
      "You are now a member of this organization. You can create repositories under it.",
    createRepo: "Create a repository",
    createAnother: "Create another",
    viewAccount: "Back to account",
    loading: "Loading…",
    signInFirst:
      "Sign in before creating an organization. Redirecting to the sign-in page.",
    errors: {
      required: "Enter a value.",
      invalidName:
        "Use only letters, digits, and . _ -, between 1 and 255 bytes.",
      tooLong: (max) => `Use at most ${max} bytes.`,
      exists:
        "An organization with this name already exists. Choose another name.",
      invalidRequest: "The request could not be processed. Check the form.",
      storage: "The organization could not be stored. Please try again later.",
      unauthorized: "Sign-in is required. Redirecting to the sign-in page.",
      unknown: "Could not create the organization. Please try again.",
    },
  },
  organization: {
    meta: (name) => ({
      title: `${name} — sekai`,
      description: `Repositories and members of ${name} on sekai.`,
    }),
    eyebrow: "organization",
    loading: "Loading repositories and members…",
    notFoundLabel: "404 / organization",
    notFoundTitle: "Organization not found",
    notFoundBody: (name) =>
      `No organization named "${name}" exists on this host.`,
    backHome: "Back to home",
    errorLabel: "organization",
    errorTitle: "Could not load this organization",
    errorBody:
      "The server did not return the repository and member lists. Please try again later.",
    retry: "Try again",
    repositories: "Repositories",
    members: "Members",
    summary: (repositories, members) =>
      `${repositories.toLocaleString("en-US")} ${
        repositories === 1 ? "repository" : "repositories"
      } · ${members.toLocaleString("en-US")} ${
        members === 1 ? "member" : "members"
      }`,
    followersCount: (count) =>
      `${count.toLocaleString("en-US")} ${
        count === 1 ? "Follower" : "Followers"
      }`,
    follow: "Follow",
    following: "Following",
    followLabel: (following, name) =>
      `${following ? "Following" : "Not following"} ${name}. ${
        following ? "Click to unfollow." : "Click to follow."
      }`,
    followError: "Could not update the follow state. Please try again.",
    noRepositories: "No repositories yet.",
    noMembers: "No members yet.",
    noDescription: "No description.",
    member: "member",
    settings: "Settings",
  },
  organizationFollowers: {
    meta: (name) => ({
      title: `Followers of ${name} — sekai`,
      description: `People following ${name} on sekai.`,
    }),
    eyebrow: "followers",
    loading: "Loading followers…",
    notFoundLabel: "404 / organization",
    notFoundTitle: "Organization not found",
    notFoundBody: (name) =>
      `No organization named "${name}" exists on this host.`,
    backHome: "Back to home",
    errorLabel: "followers",
    errorTitle: "Could not load followers",
    errorBody:
      "The server did not return the follower list. Please try again later.",
    retry: "Try again",
    breadcrumb: "Breadcrumb",
    heading: "Followers",
    summary: (count) =>
      `${count.toLocaleString("en-US")} ${
        count === 1 ? "follower" : "followers"
      }`,
    listTitle: "People who follow",
    empty: "No one follows this organization yet.",
    viewOrganization: "Open organization",
  },
  organizationSettings: {
    meta: (name) => ({
      title: `${name} settings — sekai`,
      description: `Manage members and settings for ${name} on sekai.`,
    }),
    eyebrow: "organization settings",
    loading: "Loading organization settings…",
    notFoundLabel: "404 / organization settings",
    notFoundTitle: "Organization not found",
    notFoundBody: (name) =>
      `No organization named "${name}" exists on this host.`,
    forbiddenLabel: "403 / organization settings",
    forbiddenTitle: "Membership required",
    forbiddenBody: (name) =>
      `You must be a member of "${name}" to view its settings.`,
    errorLabel: "organization settings",
    errorTitle: "Could not load organization settings",
    errorBody:
      "The server did not return the organization settings. Please try again later.",
    retry: "Try again",
    backToOrganization: "View organization",
    tabsLabel: "Organization settings",
    generalTab: "General",
    membersTab: "Members",
    summary: (members) =>
      `${members.toLocaleString("en-US")} ${
        members === 1 ? "member" : "members"
      }`,
    general: {
      title: "Organization profile",
      lead: "The organization name is the first half of every repository address.",
      nameLabel: "Organization name",
      nameHint: "Used in repository addresses. Renaming is not available yet.",
      publicPage: "View public page",
      createRepository: "Create repository",
      memberCount: (count) =>
        `${count.toLocaleString("en-US")} ${
          count === 1 ? "member" : "members"
        }`,
      manageNote: "Any member can add and remove members from the Members tab.",
      avatar: {
        label: "Organization avatar",
        hint: "PNG, JPEG, GIF, or WebP, up to 2 MB. Any member can change it.",
        choose: "Upload image",
        uploading: "Uploading…",
        remove: "Remove avatar",
        removing: "Removing…",
        saved: "Organization avatar updated.",
        removed: "Organization avatar removed.",
        errors: {
          required: "Choose an image file.",
          tooLarge: "The image must be 2 MB or smaller.",
          unsupported: "Use a PNG, JPEG, GIF, or WebP image.",
          invalid: "The image could not be uploaded.",
          notMember: "You are no longer a member of this organization.",
          unauthorized: "Sign-in is required.",
          storage: "The avatar could not be saved. Please try again later.",
          unknown: "The avatar could not be updated. Please try again.",
        },
      },
    },
    members: {
      title: "Members",
      lead: "People who can create repositories under this organization.",
      count: (count) =>
        `${count.toLocaleString("en-US")} ${
          count === 1 ? "member" : "members"
        }`,
      you: "you",
      addTitle: "Add a member",
      addBody:
        "Search by display name or sign-in username, then add the account.",
      searchLabel: "Find an account",
      searchPlaceholder: "Display name or username",
      searchHint: "Searches accounts that are not members yet.",
      searchAction: "Search",
      searching: "Searching…",
      searchEmpty: "No matching accounts were found.",
      addAction: "Add",
      adding: "Adding…",
      added: (name) => `${name} was added to the organization.`,
      empty: "No members yet.",
      remove: "Remove",
      removeConfirm: (name) => `Remove ${name} from the organization?`,
      removeAction: "Remove member",
      cancel: "Cancel",
      removing: "Removing…",
      removed: (name) => `${name} was removed from the organization.`,
      lastMember: "The last member cannot be removed.",
      errors: {
        notMember: "You are no longer a member of this organization.",
        userNotFound: "This account no longer exists.",
        alreadyMember: "This account is already a member.",
        memberNotFound: "This account is not a member.",
        lastMember: "The last member cannot be removed.",
        invalidQuery: "Enter a shorter search query.",
        invalidUserId: "The selected account is invalid. Search again.",
        storage: "The change could not be saved. Please try again later.",
        unauthorized: "Sign-in is required.",
        unknown: "The change could not be completed. Please try again.",
      },
    },
  },
  repository: {
    meta: (organization, name) => ({
      title: `${organization}/${name} — sekai`,
      description: `Repository details for ${organization}/${name} on sekai.`,
    }),
    eyebrow: "repository",
    loading: "Loading repository…",
    notFoundLabel: "404 / repository",
    notFoundTitle: "Repository not found",
    notFoundBody: (organization, name) =>
      `No repository named "${organization}/${name}" exists on this host.`,
    backHome: "Back to home",
    errorLabel: "repository",
    errorTitle: "Could not load this repository",
    errorBody:
      "The server did not return the repository. Please try again later.",
    retry: "Try again",
    breadcrumb: "Breadcrumb",
    summary: "Hosted repository",
    about: "About",
    noDescription: "No description.",
    details: "Details",
    organization: "Organization",
    address: "Address",
    viewOrganization: "Open organization",
    star: "Star",
    starred: "Starred",
    starLabel: (starred, count) =>
      `${starred ? "Starred" : "Not starred"}, ${count} ${
        count === 1 ? "star" : "stars"
      }. ${starred ? "Click to unstar." : "Click to star."}`,
    starError: "Could not update the star. Please try again.",
    stargazers: "Stargazers",
    storage: "Storage",
    noStorage:
      "Nothing is stored yet. Push a commit to see each dimension's capacity.",
    dimensionName: (dimension) => DIMENSION_NAMES[dimension] ?? dimension,
  },
  repositoryCommits: {
    meta: (organization, name, revision) => ({
      title: `Commits for ${organization}/${name} at ${revision} — sekai`,
      description: `Commit history up to ${revision} in ${organization}/${name} on sekai.`,
    }),
    eyebrow: "commits",
    loading: "Loading commits…",
    notFoundLabel: "404 / commits",
    notFoundTitle: "Revision not found",
    notFoundBody: (organization, name, revision) =>
      `No revision named "${revision}" exists in "${organization}/${name}" on this host.`,
    repositoryNotFoundTitle: "Repository not found",
    repositoryNotFoundBody: (organization, name) =>
      `No repository named "${organization}/${name}" exists on this host.`,
    backHome: "Back to home",
    invalidLabel: "commits",
    invalidTitle: "Invalid revision",
    invalidBody: (revision) =>
      `"${revision}" is not a commit hash, branch name, or tag name.`,
    ambiguousLabel: "409 / ambiguous revision",
    ambiguousTitle: "This name is ambiguous",
    ambiguousBody: (revision) =>
      `"${revision}" matches more than one ref. Choose the ref you meant.`,
    ambiguousCommitBody: (organization, name, revision) =>
      `The abbreviated commit ID "${revision}" matches more than one commit in "${organization}/${name}". Enter a longer prefix.`,
    ambiguousHint: "Open one explicitly:",
    errorLabel: "commits",
    errorTitle: "Could not load the commit history",
    errorBody:
      "The server did not return the commit history. Please try again later.",
    retry: "Try again",
    breadcrumb: "Breadcrumb",
    heading: "Commit history",
    summary: (count, capped) =>
      capped
        ? `Showing up to ${count.toLocaleString("en-US")} commits`
        : `${count.toLocaleString("en-US")} ${count === 1 ? "commit" : "commits"}`,
    listCountCapped: (count) => `up to ${count.toLocaleString("en-US")}`,
    cappedNotice: (limit) =>
      `If this history has more than ${limit.toLocaleString("en-US")} commits, only the latest ${limit.toLocaleString("en-US")} are shown.`,
    listTitle: "Commits",
    target: "target",
    kinds: {
      commit: "commit",
      branch: "branch",
      tag: "tag",
      ref: "ref",
    },
    empty: "This revision has no commits.",
    viewRepository: "Open repository",
  },
  repositoryStargazers: {
    meta: (organization, name) => ({
      title: `Stargazers of ${organization}/${name} — sekai`,
      description: `People who starred ${organization}/${name} on sekai.`,
    }),
    eyebrow: "stargazers",
    loading: "Loading stargazers…",
    notFoundLabel: "404 / stargazers",
    notFoundTitle: "Repository not found",
    notFoundBody: (organization, name) =>
      `No repository named "${organization}/${name}" exists on this host.`,
    backHome: "Back to home",
    errorLabel: "stargazers",
    errorTitle: "Could not load stargazers",
    errorBody:
      "The server did not return the stargazer list. Please try again later.",
    retry: "Try again",
    breadcrumb: "Breadcrumb",
    heading: "Stargazers",
    summary: (count) =>
      `${count.toLocaleString("en-US")} ${count === 1 ? "star" : "stars"}`,
    listTitle: "People who starred",
    empty: "No one has starred this repository yet.",
    viewRepository: "Open repository",
  },
  user: {
    meta: {
      title: "User profile — sekai",
      description:
        "A public sekai account profile with its followers, following, organizations, and starred repositories.",
    },
    eyebrow: "user",
    loading: "Loading profile…",
    notFoundLabel: "404 / user",
    notFoundTitle: "User not found",
    notFoundBody: (id) => `No account with the id "${id}" exists on this host.`,
    backHome: "Back to home",
    errorLabel: "user",
    errorTitle: "Could not load this profile",
    errorBody: "The server did not return the profile. Please try again later.",
    retry: "Try again",
    memberSince: (date) => `Member since ${date}`,
    accountId: "Account ID",
    accountSettings: "Account settings",
    follow: "Follow",
    following: "Following",
    followLabel: (following, name) =>
      `${following ? "Following" : "Not following"} ${name}. ${
        following ? "Click to unfollow." : "Click to follow."
      }`,
    followError: "Could not update the follow state. Please try again.",
    followingCount: (count) => `${count.toLocaleString("en-US")} Following`,
    followersCount: (count) =>
      `${count.toLocaleString("en-US")} ${
        count === 1 ? "Follower" : "Followers"
      }`,
    followingOrganizationsCount: (count) =>
      `${count.toLocaleString("en-US")} ${
        count === 1 ? "Organization" : "Organizations"
      }`,
    organizations: "Organizations",
    noOrganizations: "This account does not belong to any organization yet.",
    starredRepositories: "Starred repositories",
    noStarredRepositories: "This account has not starred any repositories yet.",
    noDescription: "No description.",
  },
  userFollows: {
    meta: {
      title: "Follows — sekai",
      description:
        "Accounts a sekai user follows and the accounts that follow them.",
    },
    eyebrow: "follows",
    loading: "Loading follows…",
    notFoundLabel: "404 / user",
    notFoundTitle: "User not found",
    notFoundBody: (id) => `No account with the id "${id}" exists on this host.`,
    backHome: "Back to home",
    errorLabel: "follows",
    errorTitle: "Could not load follows",
    errorBody:
      "The server did not return the follow list. Please try again later.",
    listError: "Could not load this list. Please try again.",
    listNotFound: "This account could not be found.",
    retry: "Try again",
    breadcrumb: "Breadcrumb",
    followingHeading: "Following",
    followersHeading: "Followers",
    organizationsHeading: "Organizations",
    tabsLabel: "Follow lists",
    followingListTitle: "Accounts followed",
    followersListTitle: "Accounts that follow",
    followingOrganizationsListTitle: "Organizations followed",
    followingEmpty: "This account is not following anyone yet.",
    followersEmpty: "This account has no followers yet.",
    followingOrganizationsEmpty:
      "This account is not following any organizations yet.",
    viewProfile: "Open profile",
  },
};

export const siteMeta = {
  title: "Save your world — sekai",
  description: copy.metaDescription,
};
