<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { RouterLink, useRoute } from "vue-router";
import { ApiError } from "../../api";
import {
  HISTORY_ERROR,
  REPO_ERROR,
  type RepositoryCommit,
  type RepositoryRef,
} from "../../api-types";
import { listRepositoryCommits } from "../../commits";
import { useI18n } from "../../i18n";
import {
  refDisplayName,
  refKind,
  resolveRepositoryRevision,
  shortCommit,
  type ResolvedRevision,
} from "../../revisions";
import { routeParam } from "../../route-params";

type PageState =
  | "loading"
  | "ready"
  | "not-found"
  | "repository-not-found"
  | "invalid"
  | "ambiguous"
  | "ambiguous-commit"
  | "error";

const COMMIT_PAGE_LIMIT = 500;

const { t, locale } = useI18n();
const route = useRoute();

const requestedOrganization = computed(() => routeParam(route.params.org));
const requestedName = computed(() => routeParam(route.params.repo));
const requestedRevision = computed(() => routeParam(route.params.revision));

const organization = ref("");
const name = ref("");
const rawRevision = ref("");
const revision = ref<ResolvedRevision | null>(null);
const commits = ref<RepositoryCommit[]>([]);
const ambiguousRefs = ref<RepositoryRef[]>([]);
const state = ref<PageState>("loading");

let generation = 0;

const capped = computed(() => commits.value.length >= COMMIT_PAGE_LIMIT);

const dateFormat = computed(
  () =>
    new Intl.DateTimeFormat(locale.value === "ja" ? "ja-JP" : "en-US", {
      dateStyle: "medium",
      timeStyle: "short",
    }),
);

const revisionLabel = computed(() => {
  if (!revision.value) {
    return rawRevision.value;
  }
  if (revision.value.ref) {
    const base = refDisplayName(revision.value.ref.name);
    return revision.value.ancestor > 0
      ? `${base}~${revision.value.ancestor}`
      : base;
  }
  return shortCommit(revision.value.commit);
});

const revisionSuffix = computed(() => {
  const tilde = rawRevision.value.indexOf("~");
  return tilde === -1 ? "" : rawRevision.value.slice(tilde);
});

const revisionKind = computed(() =>
  revision.value ? t.value.repositoryCommits.kinds[revision.value.kind] : "",
);

function commitDate(millis: number): string {
  const date = new Date(millis);
  return Number.isNaN(date.getTime()) ? "—" : dateFormat.value.format(date);
}

function commitIso(millis: number): string | undefined {
  const date = new Date(millis);
  return Number.isNaN(date.getTime()) ? undefined : date.toISOString();
}

function refLabel(record: RepositoryRef): string {
  return `${t.value.repositoryCommits.kinds[refKind(record.name)]} ${refDisplayName(record.name)}`;
}

function qualifiedRefName(record: RepositoryRef): string {
  return record.name;
}

async function load(): Promise<void> {
  const current = ++generation;
  const requestedOrg = requestedOrganization.value;
  const requestedRepo = requestedName.value;
  const requested = requestedRevision.value;
  organization.value = requestedOrg;
  name.value = requestedRepo;
  rawRevision.value = requested;
  revision.value = null;
  commits.value = [];
  ambiguousRefs.value = [];

  if (!requestedOrg || !requestedRepo) {
    state.value = "repository-not-found";
    return;
  }

  state.value = "loading";
  try {
    const resolution = await resolveRepositoryRevision(
      requestedOrg,
      requestedRepo,
      requested,
    );
    if (current !== generation) {
      return;
    }
    if (resolution.status === "invalid") {
      state.value = "invalid";
      return;
    }
    if (resolution.status === "unknown") {
      state.value = "not-found";
      return;
    }
    if (resolution.status === "ambiguous") {
      ambiguousRefs.value = resolution.refs;
      state.value = "ambiguous";
      return;
    }
    if (resolution.status === "prefix") {
      const history = await listRepositoryCommits(
        requestedOrg,
        requestedRepo,
        resolution.raw,
        COMMIT_PAGE_LIMIT,
      );
      if (current !== generation) {
        return;
      }
      const target = history[0];
      if (!target) {
        state.value = "not-found";
        return;
      }
      revision.value = {
        raw: resolution.raw,
        commit: target.id.toLowerCase(),
        ref: null,
        kind: "commit",
        ancestor: 0,
      };
      commits.value = history;
      state.value = "ready";
      return;
    }

    const resolved = resolution.revision;
    revision.value = resolved;
    const commitQuery =
      resolved.ancestor > 0
        ? `${resolved.commit}~${resolved.ancestor}`
        : resolved.commit;
    const history = await listRepositoryCommits(
      requestedOrg,
      requestedRepo,
      commitQuery,
      COMMIT_PAGE_LIMIT,
    );
    if (current !== generation) {
      return;
    }
    const target = history[0];
    if (target && resolved.ancestor > 0) {
      revision.value = { ...resolved, commit: target.id.toLowerCase() };
    }
    commits.value = history;
    state.value = "ready";
  } catch (error) {
    if (current !== generation) {
      return;
    }
    if (error instanceof ApiError) {
      if (error.code === REPO_ERROR.repositoryNotFound) {
        state.value = "repository-not-found";
        return;
      }
      if (error.code === HISTORY_ERROR.ambiguousCommit) {
        state.value = "ambiguous-commit";
        return;
      }
      if (error.status === 404) {
        state.value = "not-found";
        return;
      }
    }
    state.value = "error";
  }
}

watch(
  [requestedOrganization, requestedName, requestedRevision],
  () => void load(),
  {
    immediate: true,
  },
);
</script>

<template>
  <section class="commits-page">
    <div class="wrap">
      <div v-if="state === 'loading'" class="commits-loading" role="status">
        <p class="auth-loading">{{ t.repositoryCommits.loading }}</p>
      </div>

      <div
        v-else-if="state === 'repository-not-found'"
        class="commits-state auth-card"
      >
        <p class="auth-card-label">{{ t.repositoryCommits.notFoundLabel }}</p>
        <h1 class="auth-card-title">
          {{ t.repositoryCommits.repositoryNotFoundTitle }}
        </h1>
        <p class="auth-card-text">
          {{ t.repositoryCommits.repositoryNotFoundBody(organization, name) }}
        </p>
        <RouterLink class="btn btn--solid auth-action" to="/">
          {{ t.repositoryCommits.backHome }}
        </RouterLink>
      </div>

      <div v-else-if="state === 'not-found'" class="commits-state auth-card">
        <p class="auth-card-label">{{ t.repositoryCommits.notFoundLabel }}</p>
        <h1 class="auth-card-title">{{ t.repositoryCommits.notFoundTitle }}</h1>
        <p class="auth-card-text">
          {{
            t.repositoryCommits.notFoundBody(organization, name, rawRevision)
          }}
        </p>
        <RouterLink class="btn btn--solid auth-action" to="/">
          {{ t.repositoryCommits.backHome }}
        </RouterLink>
      </div>

      <div v-else-if="state === 'invalid'" class="commits-state auth-card">
        <p class="auth-card-label">{{ t.repositoryCommits.invalidLabel }}</p>
        <h1 class="auth-card-title">{{ t.repositoryCommits.invalidTitle }}</h1>
        <p class="auth-card-text">
          {{ t.repositoryCommits.invalidBody(rawRevision) }}
        </p>
        <RouterLink
          class="btn btn--solid auth-action"
          :to="{
            name: 'repository',
            params: { org: organization, repo: name },
          }"
        >
          {{ t.repositoryCommits.viewRepository }}
        </RouterLink>
      </div>

      <div v-else-if="state === 'ambiguous'" class="commits-state auth-card">
        <p class="auth-card-label">{{ t.repositoryCommits.ambiguousLabel }}</p>
        <h1 class="auth-card-title">
          {{ t.repositoryCommits.ambiguousTitle }}
        </h1>
        <p class="auth-card-text">
          {{ t.repositoryCommits.ambiguousBody(rawRevision) }}
        </p>
        <p class="commits-hint">{{ t.repositoryCommits.ambiguousHint }}</p>
        <ul class="commits-refs">
          <li v-for="matchedRef in ambiguousRefs" :key="matchedRef.name">
            <RouterLink
              class="commits-ref"
              :to="{
                name: 'repository-commits',
                params: {
                  org: organization,
                  repo: name,
                  revision: `${qualifiedRefName(matchedRef)}${revisionSuffix}`,
                },
              }"
            >
              <span class="commits-ref-name">{{ refLabel(matchedRef) }}</span>
              <code>{{ shortCommit(matchedRef.commit) }}</code>
            </RouterLink>
          </li>
        </ul>
        <RouterLink
          class="btn btn--solid auth-action"
          :to="{
            name: 'repository',
            params: { org: organization, repo: name },
          }"
        >
          {{ t.repositoryCommits.viewRepository }}
        </RouterLink>
      </div>

      <div
        v-else-if="state === 'ambiguous-commit'"
        class="commits-state auth-card"
      >
        <p class="auth-card-label">{{ t.repositoryCommits.ambiguousLabel }}</p>
        <h1 class="auth-card-title">
          {{ t.repositoryCommits.ambiguousTitle }}
        </h1>
        <p class="auth-card-text">
          {{
            t.repositoryCommits.ambiguousCommitBody(organization, name, rawRevision)
          }}
        </p>
        <RouterLink
          class="btn btn--solid auth-action"
          :to="{
            name: 'repository',
            params: { org: organization, repo: name },
          }"
        >
          {{ t.repositoryCommits.viewRepository }}
        </RouterLink>
      </div>

      <div
        v-else-if="state === 'error'"
        class="commits-state auth-card"
        role="alert"
      >
        <p class="auth-card-label">{{ t.repositoryCommits.errorLabel }}</p>
        <h1 class="auth-card-title">{{ t.repositoryCommits.errorTitle }}</h1>
        <p class="auth-card-text">{{ t.repositoryCommits.errorBody }}</p>
        <button type="button" class="btn btn--solid auth-action" @click="load">
          {{ t.repositoryCommits.retry }}
        </button>
      </div>

      <template v-else>
        <nav
          class="commits-breadcrumb"
          :aria-label="t.repositoryCommits.breadcrumb"
        >
          <RouterLink
            :to="{ name: 'organization', params: { org: organization } }"
          >
            {{ organization }}
          </RouterLink>
          <span aria-hidden="true">/</span>
          <RouterLink
            :to="{
              name: 'repository',
              params: { org: organization, repo: name },
            }"
          >
            {{ name }}
          </RouterLink>
          <span aria-hidden="true">/</span>
          <span>{{ t.repositoryCommits.eyebrow }}</span>
          <span aria-hidden="true">/</span>
          <span aria-current="page">{{ revisionLabel }}</span>
        </nav>

        <header class="commits-header">
          <div class="commits-heading">
            <p class="auth-eyebrow">{{ t.repositoryCommits.eyebrow }}</p>
            <h1 class="commits-title">{{ t.repositoryCommits.heading }}</h1>
            <p class="commits-summary">
              <RouterLink
                :to="{
                  name: 'repository',
                  params: { org: organization, repo: name },
                }"
              >
                {{ organization }}/{{ name }}
              </RouterLink>
              <span aria-hidden="true">·</span>
              <span>{{
                t.repositoryCommits.summary(commits.length, capped)
              }}</span>
              <span aria-hidden="true">·</span>
              <span class="commits-kind">{{ revisionKind }}</span>
              <code>{{ revisionLabel }}</code>
            </p>
          </div>
        </header>

        <section aria-labelledby="commits-list-title" class="commits-panel">
          <div class="commits-panel-head">
            <h2 id="commits-list-title" class="commits-panel-title">
              {{ t.repositoryCommits.listTitle }}
            </h2>
            <span class="commits-count">{{
              capped
                ? t.repositoryCommits.listCountCapped(commits.length)
                : commits.length
            }}</span>
          </div>
          <p v-if="commits.length === 0" class="commits-empty">
            {{ t.repositoryCommits.empty }}
          </p>
          <ol v-else class="commits-list">
            <li
              v-for="commit in commits"
              :key="commit.id"
              class="commits-row"
              :class="{
                'commits-row--target': commit.id === revision?.commit,
              }"
            >
              <span class="commits-hash" :title="commit.id">
                <code>{{ shortCommit(commit.id) }}</code>
              </span>
              <span
                v-if="commit.id === revision?.commit"
                class="commits-target"
              >
                {{ t.repositoryCommits.target }}
              </span>
              <time
                class="commits-time"
                :datetime="commitIso(commit.createdAtMs)"
              >
                {{ commitDate(commit.createdAtMs) }}
              </time>
            </li>
          </ol>
          <p v-if="capped" class="commits-capped">
            {{ t.repositoryCommits.cappedNotice(COMMIT_PAGE_LIMIT) }}
          </p>
        </section>

        <RouterLink
          class="commits-back"
          :to="{
            name: 'repository',
            params: { org: organization, repo: name },
          }"
        >
          ← {{ t.repositoryCommits.viewRepository }}
        </RouterLink>
      </template>
    </div>
  </section>
</template>

<style scoped>
.commits-page {
  padding-block: clamp(3rem, 7vw, 6.5rem) clamp(4rem, 8vw, 7rem);
  background: var(--paper);
}

.commits-loading {
  display: grid;
  min-height: 34vh;
  place-items: center;
}

.commits-state {
  max-width: 640px;
}

.commits-hint {
  margin-block-start: 1.2rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0.04em;
  line-height: 1.6;
  text-transform: uppercase;
}

.commits-refs {
  display: grid;
  gap: 0.55rem;
  margin-block-start: 0.7rem;
}

.commits-ref {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 1rem;
  padding: 0.65rem 0.85rem;
  border: 1px solid var(--line-strong);
  font-family: var(--font-data);
  font-size: 0.68rem;
  line-height: 1.6;
  text-decoration: none;
}

.commits-ref:hover {
  border-color: var(--ink);
}

.commits-ref code {
  color: var(--ink-faint);
  font-family: inherit;
}

.commits-breadcrumb {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 0.45rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0.04em;
  line-height: 1.5;
  text-transform: uppercase;
}

.commits-breadcrumb a {
  color: var(--ink);
  text-decoration: none;
  border-block-end: 1px solid transparent;
}

.commits-breadcrumb a:hover {
  border-block-end-color: var(--ink);
}

.commits-header {
  padding-block-end: clamp(1.4rem, 3vw, 2.2rem);
  border-block-end: 1px solid var(--line-strong);
}

.commits-title {
  margin-block-start: 0.5rem;
  font-family: var(--font-display);
  font-size: clamp(2.1rem, 5vw, 3.6rem);
  font-weight: 600;
  letter-spacing: -0.012em;
  line-height: 1.12;
  overflow-wrap: anywhere;
}

.commits-summary {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 0.45rem;
  margin-block-start: 0.55rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.64rem;
  letter-spacing: 0.05em;
  line-height: 1.6;
  text-transform: uppercase;
}

.commits-summary a {
  color: var(--ink);
  text-decoration: none;
  border-block-end: 1px solid transparent;
}

.commits-summary a:hover {
  border-block-end-color: var(--ink);
}

.commits-summary code {
  color: var(--ink);
  font-family: inherit;
  overflow-wrap: anywhere;
  text-transform: none;
}

.commits-kind {
  color: var(--accent);
}

.commits-panel {
  margin-block-start: clamp(1.5rem, 3vw, 2.2rem);
  border: 1px solid var(--ink);
  background: var(--paper-2);
}

.commits-panel-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 1rem;
  padding: 0.75rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line-strong);
}

.commits-panel-title {
  font-family: var(--font-data);
  font-size: 0.6rem;
  font-weight: 600;
  letter-spacing: 0.08em;
  line-height: 1.5;
  text-transform: uppercase;
}

.commits-count {
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.62rem;
  line-height: 1.5;
}

.commits-row {
  display: grid;
  grid-template-columns: minmax(12ch, auto) auto minmax(0, 1fr);
  align-items: baseline;
  gap: 0.85rem;
  padding: 0.8rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line);
}

.commits-row:last-child {
  border-block-end: 0;
}

.commits-row--target {
  background: var(--paper);
  box-shadow: inset 3px 0 0 var(--accent);
}

.commits-hash {
  font-family: var(--font-data);
  font-size: 0.72rem;
  line-height: 1.6;
}

.commits-hash code {
  font-family: inherit;
}

.commits-target {
  padding: 0.05rem 0.4rem;
  border: 1px solid var(--ink);
  color: var(--ink);
  font-family: var(--font-data);
  font-size: 0.5rem;
  letter-spacing: 0.06em;
  line-height: 1.5;
  text-transform: uppercase;
}

.commits-time {
  grid-column: 3;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.62rem;
  line-height: 1.6;
  text-align: end;
}

.commits-empty {
  padding: 1.15rem clamp(1rem, 2vw, 1.35rem) 1.35rem;
  color: var(--ink-faint);
  font-size: 0.82rem;
  line-height: 1.85;
}

.commits-capped {
  padding: 0.7rem clamp(1rem, 2vw, 1.35rem) 0.85rem;
  border-block-start: 1px solid var(--line);
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.62rem;
  line-height: 1.7;
}

.commits-back {
  display: inline-block;
  margin-block-start: clamp(1.4rem, 3vw, 2rem);
  color: var(--ink-soft);
  font-family: var(--font-data);
  font-size: 0.66rem;
  line-height: 1.6;
  text-decoration: none;
}

.commits-back:hover {
  color: var(--accent);
}

@media (max-width: 620px) {
  .commits-row {
    grid-template-columns: minmax(0, 1fr) auto;
  }

  .commits-target {
    justify-self: start;
  }

  .commits-time {
    grid-column: 1 / -1;
    text-align: start;
  }
}
</style>
