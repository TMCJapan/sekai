<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { RouterLink, useRoute } from "vue-router";
import { ApiError } from "../../api";
import type { OrganizationMember, RepositorySummary } from "../../api-types";
import { useAuth } from "../../auth";
import { useFollowToggle } from "../../follow-toggle";
import { useI18n } from "../../i18n";
import { initialOf } from "../../initials";
import {
  getOrganization,
  listOrganizationMembers,
  setOrganizationFollow,
} from "../../organizations";
import { formatBytes, listRepositories } from "../../repos";
import { routeParam } from "../../route-params";

type PageState = "loading" | "ready" | "not-found" | "error";

const { t } = useI18n();
const { user, ready } = useAuth();
const route = useRoute();

const requestedName = computed(() => routeParam(route.params.org));
const name = ref("");
const avatarUrl = ref<string | null>(null);
const state = ref<PageState>("loading");
const repositories = ref<RepositorySummary[]>([]);
const members = ref<OrganizationMember[]>([]);
const followerCount = ref(0);
const following = ref(false);
const {
  pending: followPending,
  error: followError,
  toggle: toggleFollowState,
  reset: resetFollow,
} = useFollowToggle();

let generation = 0;

const initial = computed(() => initialOf(name.value));

async function toggleFollow(): Promise<void> {
  if (state.value !== "ready") {
    return;
  }
  await toggleFollowState({
    request: () => setOrganizationFollow(name.value, !following.value),
    onSuccess: (next) => {
      following.value = next.following;
      followerCount.value = next.followerCount;
    },
    errorMessage: () => t.value.organization.followError,
  });
}

async function load(): Promise<void> {
  const current = ++generation;
  const requested = requestedName.value;
  name.value = requested;
  avatarUrl.value = null;
  repositories.value = [];
  members.value = [];
  followerCount.value = 0;
  following.value = false;
  resetFollow();

  if (!requested) {
    state.value = "not-found";
    return;
  }

  state.value = "loading";
  try {
    const [organization, repositoryList, memberList] = await Promise.all([
      getOrganization(requested),
      listRepositories(requested),
      listOrganizationMembers(requested),
    ]);
    if (current !== generation) {
      return;
    }
    name.value = organization.name;
    avatarUrl.value = organization.avatarUrl;
    followerCount.value = organization.followerCount;
    following.value = organization.following;
    repositories.value = repositoryList;
    members.value = memberList;
    state.value = "ready";
  } catch (error) {
    if (current !== generation) {
      return;
    }
    state.value =
      error instanceof ApiError && error.status === 404 ? "not-found" : "error";
  }
}

watch(requestedName, () => void load(), { immediate: true });
</script>

<template>
  <section class="org-page">
    <div class="wrap">
      <div v-if="state === 'loading'" class="org-loading" role="status">
        <p class="auth-loading">{{ t.organization.loading }}</p>
      </div>

      <div v-else-if="state === 'not-found'" class="org-state auth-card">
        <p class="auth-card-label">{{ t.organization.notFoundLabel }}</p>
        <h1 class="auth-card-title">{{ t.organization.notFoundTitle }}</h1>
        <p class="auth-card-text">{{ t.organization.notFoundBody(name) }}</p>
        <RouterLink class="btn btn--solid auth-action" to="/">
          {{ t.organization.backHome }}
        </RouterLink>
      </div>

      <div
        v-else-if="state === 'error'"
        class="org-state auth-card"
        role="alert"
      >
        <p class="auth-card-label">{{ t.organization.errorLabel }}</p>
        <h1 class="auth-card-title">{{ t.organization.errorTitle }}</h1>
        <p class="auth-card-text">{{ t.organization.errorBody }}</p>
        <button class="btn btn--solid auth-action" type="button" @click="load">
          {{ t.organization.retry }}
        </button>
      </div>

      <template v-else>
        <header class="org-header">
          <div
            class="org-mark"
            :class="{ 'org-mark--image': avatarUrl }"
            aria-hidden="true"
          >
            <img
              v-if="avatarUrl"
              :src="avatarUrl"
              alt=""
              width="88"
              height="88"
            />
            <template v-else>{{ initial }}</template>
          </div>
          <div class="org-heading">
            <p class="auth-eyebrow">{{ t.organization.eyebrow }}</p>
            <h1 class="org-name">{{ name }}</h1>
            <p class="org-summary">
              {{ t.organization.summary(repositories.length, members.length) }}
            </p>
            <p class="org-stats">
              <RouterLink
                class="org-stat-link"
                :to="{
                  name: 'organization-followers',
                  params: { org: name },
                }"
              >
                {{ t.organization.followersCount(followerCount) }}
              </RouterLink>
            </p>
          </div>
          <div class="org-actions">
            <RouterLink
              v-if="user"
              class="org-settings-link"
              :to="{
                name: 'organization-settings',
                params: { org: name },
              }"
            >
              {{ t.organization.settings }}
            </RouterLink>
            <button
              v-if="ready"
              class="org-follow"
              :class="{ 'org-follow--on': following }"
              type="button"
              :aria-pressed="following"
              :aria-label="t.organization.followLabel(following, name)"
              :disabled="followPending"
              @click="toggleFollow"
            >
              <svg
                class="org-follow-icon"
                viewBox="0 0 16 16"
                aria-hidden="true"
              >
                <path v-if="following" d="M3.5 8.5l3 3 6-7" />
                <path v-else d="M8 3v10M3 8h10" />
              </svg>
              <span>{{
                following ? t.organization.following : t.organization.follow
              }}</span>
            </button>
          </div>
        </header>
        <p v-if="followError" class="org-follow-error" role="alert">
          {{ followError }}
        </p>

        <div class="org-grid">
          <section class="org-panel" aria-labelledby="org-repos-title">
            <div class="org-panel-head">
              <h2 id="org-repos-title" class="org-panel-title">
                {{ t.organization.repositories }}
              </h2>
              <span class="org-count">{{ repositories.length }}</span>
            </div>
            <p v-if="repositories.length === 0" class="org-empty">
              {{ t.organization.noRepositories }}
            </p>
            <ul v-else class="repo-list">
              <li
                v-for="repo in repositories"
                :key="repo.name"
                class="repo-row"
              >
                <RouterLink
                  class="repo-link"
                  :to="{
                    name: 'repository',
                    params: { org: name, repo: repo.name },
                  }"
                >
                  <span class="repo-mark" aria-hidden="true"></span>
                  <div class="repo-body">
                    <p class="repo-name">{{ repo.name }}</p>
                    <p
                      class="repo-description"
                      :class="{ 'repo-description--empty': !repo.description }"
                    >
                      {{ repo.description || t.organization.noDescription }}
                    </p>
                  </div>
                  <span
                    v-if="repo.sizeBytes !== undefined"
                    class="repo-size"
                    role="img"
                    :title="t.repository.storage"
                    :aria-label="
                      `${t.repository.storage}: ${formatBytes(repo.sizeBytes)}`
                    "
                  >
                    {{ formatBytes(repo.sizeBytes) }}
                  </span>
                </RouterLink>
              </li>
            </ul>
          </section>

          <aside class="org-panel" aria-labelledby="org-members-title">
            <div class="org-panel-head">
              <h2 id="org-members-title" class="org-panel-title">
                {{ t.organization.members }}
              </h2>
              <span class="org-count">{{ members.length }}</span>
            </div>
            <p v-if="members.length === 0" class="org-empty">
              {{ t.organization.noMembers }}
            </p>
            <ul v-else class="member-list">
              <li
                v-for="member in members"
                :key="member.userId"
                class="member-row"
              >
                <img
                  v-if="member.avatarUrl"
                  class="member-avatar"
                  :src="member.avatarUrl"
                  alt=""
                  width="34"
                  height="34"
                  loading="lazy"
                  referrerpolicy="no-referrer"
                />
                <span
                  v-else
                  class="member-avatar member-avatar--fallback"
                  aria-hidden="true"
                >
                  {{ initialOf(member.displayName) }}
                </span>
                <RouterLink
                  class="member-name member-name-link"
                  :to="{ name: 'user', params: { id: member.userId } }"
                >
                  {{ member.displayName }}
                </RouterLink>
                <span class="member-role">{{ t.organization.member }}</span>
              </li>
            </ul>
          </aside>
        </div>
      </template>
    </div>
  </section>
</template>

<style scoped>
.org-page {
  --redstone: var(--accent-pink);
  padding-block: clamp(3rem, 7vw, 6.5rem) clamp(4rem, 8vw, 7rem);
  background: var(--paper);
}

.org-loading {
  display: grid;
  min-height: 34vh;
  place-items: center;
}

.org-state {
  max-width: 640px;
}

.org-header {
  display: flex;
  align-items: center;
  gap: clamp(1.1rem, 2.4vw, 1.7rem);
  padding-block-end: clamp(1.4rem, 3vw, 2.2rem);
  border-block-end: 1px solid var(--line-strong);
}

.org-mark {
  position: relative;
  display: grid;
  flex: none;
  width: clamp(64px, 9vw, 88px);
  aspect-ratio: 1;
  place-items: center;
  background: var(--ink);
  color: var(--paper);
  font-family: var(--font-display);
  font-size: clamp(1.7rem, 3.2vw, 2.4rem);
  font-weight: 600;
  line-height: 1;
}

.org-mark::after {
  position: absolute;
  inset-block-start: 0;
  inset-inline-end: 0;
  width: 12px;
  height: 12px;
  background: var(--accent-pink);
  content: "";
}

.org-mark--image {
  overflow: hidden;
  background: var(--paper-3);
}

.org-mark--image img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.org-heading {
  min-width: 0;
}

.org-stats {
  display: flex;
  flex-wrap: wrap;
  gap: 0.25rem 1.1rem;
  margin-block-start: 0.55rem;
  font-family: var(--font-data);
  font-size: 0.7rem;
  line-height: 1.6;
}

.org-stat-link {
  color: var(--ink-soft);
  text-decoration: none;
  border-block-end: 1px solid transparent;
  transition:
    border-color 160ms ease,
    color 160ms ease;
}

.org-stat-link:hover {
  border-block-end-color: var(--accent);
  color: var(--accent);
}

.org-actions {
  display: flex;
  flex: none;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.7rem;
  margin-inline-start: auto;
}

.org-settings-link {
  flex: none;
  padding-block: 0.4rem;
  border-block-end: 1px solid var(--line-strong);
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0.04em;
  line-height: 1.4;
  text-decoration: none;
  text-transform: uppercase;
}

.org-settings-link:hover {
  border-color: var(--ink);
}

.org-follow {
  display: inline-flex;
  flex: none;
  align-items: center;
  gap: 0.45rem;
  min-height: 42px;
  padding: 0.55rem 0.9rem;
  border: 1px solid var(--line-strong);
  background: var(--paper);
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0.04em;
  line-height: 1.4;
  text-transform: uppercase;
  cursor: pointer;
  transition:
    background-color 160ms ease,
    border-color 160ms ease,
    color 160ms ease;
}

.org-follow:hover:not(:disabled) {
  border-color: var(--ink);
}

.org-follow:disabled {
  cursor: progress;
  opacity: 0.7;
}

.org-follow--on {
  border-color: var(--ink);
  background: var(--ink);
  color: var(--paper);
}

.org-follow--on:hover:not(:disabled) {
  border-color: #333333;
  background: #333333;
}

.org-follow-icon {
  width: 14px;
  height: 14px;
  fill: none;
  stroke: currentColor;
  stroke-linecap: round;
  stroke-linejoin: round;
  stroke-width: 1.4;
}

.org-follow-error {
  margin-block-start: 0.7rem;
  color: var(--accent-pink);
  font-size: 0.74rem;
  line-height: 1.7;
}

.org-name {
  margin-block-start: 0.5rem;
  font-family: var(--font-display);
  font-size: clamp(2.1rem, 5vw, 3.6rem);
  font-weight: 600;
  letter-spacing: -0.012em;
  line-height: 1.12;
  overflow-wrap: anywhere;
}

.org-summary {
  margin-block-start: 0.55rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.64rem;
  letter-spacing: 0.05em;
  line-height: 1.6;
  text-transform: uppercase;
}

.org-grid {
  display: grid;
  grid-template-columns: minmax(0, 1.7fr) minmax(260px, 0.9fr);
  align-items: start;
  gap: clamp(1.2rem, 2.5vw, 2rem);
  margin-block-start: clamp(1.5rem, 3vw, 2.2rem);
}

.org-panel {
  border: 1px solid var(--ink);
  background: var(--paper-2);
}

.org-panel-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 1rem;
  padding: 0.75rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line-strong);
}

.org-panel-title {
  font-family: var(--font-data);
  font-size: 0.6rem;
  font-weight: 600;
  letter-spacing: 0.08em;
  line-height: 1.5;
  text-transform: uppercase;
}

.org-count {
  min-width: 1.5rem;
  padding: 0.1rem 0.4rem;
  border: 1px solid var(--line-strong);
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.55rem;
  line-height: 1.5;
  text-align: center;
}

.repo-row {
  border-block-end: 1px solid var(--line);
}

.repo-link {
  display: flex;
  align-items: flex-start;
  gap: 0.85rem;
  padding: 0.95rem clamp(1rem, 2vw, 1.35rem);
  color: inherit;
  text-decoration: none;
  transition: background-color 160ms ease;
}

.repo-link:hover {
  background: var(--paper-3);
}

.repo-link:hover .repo-name {
  color: var(--accent);
}

.repo-row:last-child,
.member-row:last-child {
  border-block-end: 0;
}

.member-row {
  display: flex;
  align-items: center;
  gap: 0.7rem;
  padding: 0.7rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line);
}

.repo-mark {
  flex: none;
  width: 10px;
  height: 10px;
  margin-block-start: 0.48rem;
}

.repo-row:nth-child(4n + 1) .repo-mark {
  background: var(--accent);
}

.repo-row:nth-child(4n + 2) .repo-mark {
  background: #00dfd8;
}

.repo-row:nth-child(4n + 3) .repo-mark {
  background: var(--accent-purple);
}

.repo-row:nth-child(4n + 4) .repo-mark {
  background: var(--accent-pink);
}

.repo-body {
  min-width: 0;
}

.repo-name {
  font-family: var(--font-data);
  font-size: 0.92rem;
  font-weight: 600;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.repo-description {
  margin-block-start: 0.25rem;
  color: var(--ink-soft);
  font-size: 0.78rem;
  line-height: 1.75;
  overflow-wrap: anywhere;
  white-space: pre-wrap;
}

.repo-description--empty {
  color: var(--ink-faint);
}

.repo-size {
  flex: none;
  align-self: center;
  margin-inline-start: auto;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0.04em;
  line-height: 1.5;
  white-space: nowrap;
}

.member-avatar {
  flex: none;
  width: 34px;
  height: 34px;
  border: 1px solid var(--line-strong);
  border-radius: 50%;
  background: var(--paper-3);
  object-fit: cover;
}

.member-avatar--fallback {
  display: flex;
  align-items: center;
  justify-content: center;
  border-color: var(--ink);
  background: var(--ink);
  color: var(--paper);
  font-family: var(--font-display);
  font-size: 0.75rem;
  font-weight: 600;
}

.member-name {
  min-width: 0;
  font-size: 0.8rem;
  font-weight: 600;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.member-name-link {
  color: inherit;
  text-decoration: none;
}

.member-name-link:hover {
  color: var(--accent);
}

.member-role {
  flex: none;
  margin-inline-start: auto;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.52rem;
  letter-spacing: 0.05em;
  line-height: 1.5;
  text-transform: uppercase;
}

.org-empty {
  padding: 1.3rem clamp(1rem, 2vw, 1.35rem);
  color: var(--ink-faint);
  font-size: 0.78rem;
  line-height: 1.8;
}

@media (max-width: 860px) {
  .org-grid {
    grid-template-columns: minmax(0, 1fr);
  }
}

@media (max-width: 520px) {
  .org-header {
    align-items: flex-start;
    flex-wrap: wrap;
  }

  .org-mark {
    width: 56px;
  }

  .org-actions {
    margin-inline-start: 0;
  }

  .member-role {
    display: none;
  }
}
</style>
