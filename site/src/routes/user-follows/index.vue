<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { RouterLink, useRoute } from "vue-router";
import { ApiError } from "../../api";
import type {
  FollowUser,
  OrganizationSummary,
  UserProfile,
} from "../../api-types";
import { useI18n } from "../../i18n";
import { initialOf } from "../../initials";
import { routeParam } from "../../route-params";
import {
  getUser,
  listUserFollowers,
  listUserFollowing,
  listUserFollowingOrganizations,
} from "../../users";

type PageState = "loading" | "ready" | "not-found" | "error";
type ListState = "loading" | "ready" | "not-found" | "error";
type FollowTab = "following" | "followers" | "organizations";

const { t } = useI18n();
const route = useRoute();

const requestedId = computed(() => routeParam(route.params.id));
const activeTab = computed<FollowTab>(() => {
  if (route.name === "user-followers") {
    return "followers";
  }
  if (route.name === "user-following-organizations") {
    return "organizations";
  }
  return "following";
});
const isFollowers = computed(() => activeTab.value === "followers");
const isOrganizations = computed(() => activeTab.value === "organizations");
const profile = ref<UserProfile | null>(null);
const people = ref<FollowUser[]>([]);
const organizations = ref<OrganizationSummary[]>([]);
const state = ref<PageState>("loading");
const listState = ref<ListState>("loading");

let profileGeneration = 0;
let listGeneration = 0;

const heading = computed(() => {
  if (activeTab.value === "followers") {
    return t.value.userFollows.followersHeading;
  }
  if (activeTab.value === "organizations") {
    return t.value.userFollows.organizationsHeading;
  }
  return t.value.userFollows.followingHeading;
});

const listTitle = computed(() => {
  if (activeTab.value === "followers") {
    return t.value.userFollows.followersListTitle;
  }
  if (activeTab.value === "organizations") {
    return t.value.userFollows.followingOrganizationsListTitle;
  }
  return t.value.userFollows.followingListTitle;
});

const emptyMessage = computed(() => {
  if (activeTab.value === "followers") {
    return t.value.userFollows.followersEmpty;
  }
  if (activeTab.value === "organizations") {
    return t.value.userFollows.followingOrganizationsEmpty;
  }
  return t.value.userFollows.followingEmpty;
});

const listCount = computed(() => {
  if (listState.value === "ready") {
    return isOrganizations.value
      ? organizations.value.length
      : people.value.length;
  }
  if (!profile.value) {
    return 0;
  }
  if (activeTab.value === "followers") {
    return profile.value.followerCount;
  }
  if (activeTab.value === "organizations") {
    return profile.value.followingOrganizationCount;
  }
  return profile.value.followingCount;
});

async function loadProfile(): Promise<void> {
  const current = ++profileGeneration;
  const requested = requestedId.value;
  profile.value = null;

  if (!requested) {
    state.value = "not-found";
    return;
  }

  state.value = "loading";
  try {
    const loaded = await getUser(requested);
    if (current !== profileGeneration) {
      return;
    }
    profile.value = loaded;
    state.value = "ready";
  } catch (error) {
    if (current !== profileGeneration) {
      return;
    }
    state.value =
      error instanceof ApiError && error.status === 404 ? "not-found" : "error";
  }
}

async function loadList(): Promise<void> {
  const current = ++listGeneration;
  const requested = requestedId.value;
  const tab = activeTab.value;
  people.value = [];
  organizations.value = [];

  if (!requested) {
    listState.value = "ready";
    return;
  }

  listState.value = "loading";
  try {
    if (tab === "organizations") {
      const loaded = await listUserFollowingOrganizations(requested);
      if (current !== listGeneration) {
        return;
      }
      organizations.value = loaded;
    } else {
      const loaded = await (tab === "followers"
        ? listUserFollowers(requested)
        : listUserFollowing(requested));
      if (current !== listGeneration) {
        return;
      }
      people.value = loaded;
    }
    listState.value = "ready";
  } catch (error) {
    if (current !== listGeneration) {
      return;
    }
    listState.value =
      error instanceof ApiError && error.status === 404 ? "not-found" : "error";
  }
}

function load(): void {
  void loadProfile();
  void loadList();
}

watch(requestedId, () => void loadProfile(), { immediate: true });
watch([requestedId, activeTab], () => void loadList(), { immediate: true });
</script>

<template>
  <section class="follows-page">
    <div class="wrap">
      <div v-if="state === 'loading'" class="follows-loading" role="status">
        <p class="auth-loading">{{ t.userFollows.loading }}</p>
      </div>

      <div v-else-if="state === 'not-found'" class="follows-state auth-card">
        <p class="auth-card-label">{{ t.userFollows.notFoundLabel }}</p>
        <h1 class="auth-card-title">{{ t.userFollows.notFoundTitle }}</h1>
        <p class="auth-card-text">
          {{ t.userFollows.notFoundBody(requestedId) }}
        </p>
        <RouterLink class="btn btn--solid auth-action" to="/">
          {{ t.userFollows.backHome }}
        </RouterLink>
      </div>

      <div
        v-else-if="state === 'error'"
        class="follows-state auth-card"
        role="alert"
      >
        <p class="auth-card-label">{{ t.userFollows.errorLabel }}</p>
        <h1 class="auth-card-title">{{ t.userFollows.errorTitle }}</h1>
        <p class="auth-card-text">{{ t.userFollows.errorBody }}</p>
        <button class="btn btn--solid auth-action" type="button" @click="load">
          {{ t.userFollows.retry }}
        </button>
      </div>

      <template v-else-if="profile">
        <nav class="follows-breadcrumb" :aria-label="t.userFollows.breadcrumb">
          <RouterLink :to="{ name: 'user', params: { id: profile.id } }">
            {{ profile.displayName }}
          </RouterLink>
          <span aria-hidden="true">/</span>
          <span aria-current="page">{{ heading }}</span>
        </nav>

        <header class="follows-header">
          <div class="follows-heading">
            <p class="auth-eyebrow">{{ t.userFollows.eyebrow }}</p>
            <h1 class="follows-title">{{ heading }}</h1>
            <p class="follows-summary">
              <RouterLink :to="{ name: 'user', params: { id: profile.id } }">
                {{ profile.displayName }}
              </RouterLink>
              <span aria-hidden="true">·</span>
              <span v-if="isFollowers">
                {{ t.user.followersCount(profile.followerCount) }}
              </span>
              <span v-else-if="isOrganizations">
                {{
                  t.user.followingOrganizationsCount(
                    profile.followingOrganizationCount,
                  )
                }}
              </span>
              <span v-else>
                {{ t.user.followingCount(profile.followingCount) }}
              </span>
            </p>
          </div>
        </header>

        <nav class="follows-tabs" :aria-label="t.userFollows.tabsLabel">
          <RouterLink
            class="follows-tab"
            :class="{ 'is-active': activeTab === 'following' }"
            :aria-current="activeTab === 'following' ? 'page' : undefined"
            :to="{ name: 'user-following', params: { id: profile.id } }"
          >
            {{ t.user.followingCount(profile.followingCount) }}
          </RouterLink>
          <RouterLink
            class="follows-tab"
            :class="{ 'is-active': isFollowers }"
            :aria-current="isFollowers ? 'page' : undefined"
            :to="{ name: 'user-followers', params: { id: profile.id } }"
          >
            {{ t.user.followersCount(profile.followerCount) }}
          </RouterLink>
          <RouterLink
            class="follows-tab"
            :class="{ 'is-active': isOrganizations }"
            :aria-current="isOrganizations ? 'page' : undefined"
            :to="{
              name: 'user-following-organizations',
              params: { id: profile.id },
            }"
          >
            {{
              t.user.followingOrganizationsCount(
                profile.followingOrganizationCount,
              )
            }}
          </RouterLink>
        </nav>

        <section class="follows-panel" :aria-label="listTitle">
          <div class="follows-panel-head">
            <h2 class="follows-panel-title">{{ listTitle }}</h2>
            <span class="follows-count">{{ listCount }}</span>
          </div>
          <div
            v-if="listState === 'loading'"
            class="follows-panel-status"
            role="status"
          >
            <p class="auth-loading">{{ t.userFollows.loading }}</p>
          </div>
          <p v-else-if="listState === 'not-found'" class="follows-empty">
            {{ t.userFollows.listNotFound }}
          </p>
          <div
            v-else-if="listState === 'error'"
            class="follows-panel-error"
            role="alert"
          >
            <p>{{ t.userFollows.listError }}</p>
            <button class="follows-retry" type="button" @click="loadList">
              {{ t.userFollows.retry }}
            </button>
          </div>
          <template v-else-if="isOrganizations">
            <p v-if="organizations.length === 0" class="follows-empty">
              {{ emptyMessage }}
            </p>
            <ul v-else class="follows-list">
              <li
                v-for="organization in organizations"
                :key="organization.name"
                class="follows-row"
              >
                <span class="follows-org-mark" aria-hidden="true">
                  {{ initialOf(organization.name) }}
                </span>
                <RouterLink
                  class="follows-name follows-name-link"
                  :to="{
                    name: 'organization',
                    params: { org: organization.name },
                  }"
                >
                  {{ organization.name }}
                </RouterLink>
              </li>
            </ul>
          </template>
          <p v-else-if="people.length === 0" class="follows-empty">
            {{ emptyMessage }}
          </p>
          <ul v-else class="follows-list">
            <li
              v-for="person in people"
              :key="person.userId"
              class="follows-row"
            >
              <img
                v-if="person.avatarUrl"
                class="follows-avatar"
                :src="person.avatarUrl"
                alt=""
                width="34"
                height="34"
                loading="lazy"
                referrerpolicy="no-referrer"
              />
              <span
                v-else
                class="follows-avatar follows-avatar--fallback"
                aria-hidden="true"
              >
                {{ initialOf(person.displayName) }}
              </span>
              <RouterLink
                class="follows-name follows-name-link"
                :to="{ name: 'user', params: { id: person.userId } }"
              >
                {{ person.displayName }}
              </RouterLink>
            </li>
          </ul>
        </section>

        <RouterLink
          class="follows-back"
          :to="{ name: 'user', params: { id: profile.id } }"
        >
          ← {{ t.userFollows.viewProfile }}
        </RouterLink>
      </template>
    </div>
  </section>
</template>

<style scoped>
.follows-page {
  --redstone: var(--accent-purple);
  padding-block: clamp(3rem, 7vw, 6.5rem) clamp(4rem, 8vw, 7rem);
  background: var(--paper);
}

.follows-loading {
  display: grid;
  min-height: 34vh;
  place-items: center;
}

.follows-state {
  max-width: 640px;
}

.follows-breadcrumb {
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

.follows-breadcrumb a {
  color: var(--ink);
  text-decoration: none;
  border-block-end: 1px solid transparent;
}

.follows-breadcrumb a:hover {
  border-block-end-color: var(--ink);
}

.follows-header {
  padding-block-end: clamp(1.4rem, 3vw, 2.2rem);
  border-block-end: 1px solid var(--line-strong);
}

.follows-heading {
  min-width: 0;
}

.follows-title {
  margin-block-start: 0.5rem;
  font-family: var(--font-display);
  font-size: clamp(2.1rem, 5vw, 3.6rem);
  font-weight: 600;
  letter-spacing: -0.012em;
  line-height: 1.12;
  overflow-wrap: anywhere;
}

.follows-summary {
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

.follows-summary a {
  color: var(--ink);
  text-decoration: none;
  border-block-end: 1px solid transparent;
}

.follows-summary a:hover {
  border-block-end-color: var(--ink);
}

.follows-tabs {
  display: flex;
  gap: 0.2rem;
  margin-block-start: 1.4rem;
  border-block-end: 1px solid var(--line-strong);
}

.follows-tab {
  display: inline-flex;
  align-items: center;
  padding: 0.75rem 1rem;
  border-block-end: 2px solid transparent;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.64rem;
  letter-spacing: 0.06em;
  line-height: 1.4;
  text-decoration: none;
  text-transform: uppercase;
  transition:
    border-color 160ms ease,
    color 160ms ease;
}

.follows-tab:hover {
  color: var(--ink);
}

.follows-tab.is-active {
  border-block-end-color: var(--ink);
  color: var(--ink);
  font-weight: 600;
}

.follows-panel {
  max-width: 760px;
  margin-block-start: clamp(1.5rem, 3vw, 2.2rem);
  border: 1px solid var(--ink);
  background: var(--paper-2);
}

.follows-panel-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 1rem;
  padding: 0.75rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line-strong);
}

.follows-panel-title {
  font-family: var(--font-data);
  font-size: 0.6rem;
  font-weight: 600;
  letter-spacing: 0.08em;
  line-height: 1.5;
  text-transform: uppercase;
}

.follows-count {
  min-width: 1.5rem;
  padding: 0.1rem 0.4rem;
  border: 1px solid var(--line-strong);
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.55rem;
  line-height: 1.5;
  text-align: center;
}

.follows-row {
  display: flex;
  align-items: center;
  gap: 0.7rem;
  padding: 0.7rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line);
}

.follows-row:last-child {
  border-block-end: 0;
}

.follows-avatar {
  flex: none;
  width: 34px;
  height: 34px;
  border: 1px solid var(--line-strong);
  border-radius: 50%;
  background: var(--paper-3);
  object-fit: cover;
}

.follows-avatar--fallback {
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

.follows-org-mark {
  display: grid;
  flex: none;
  width: 34px;
  height: 34px;
  place-items: center;
  background: var(--ink);
  color: var(--paper);
  font-family: var(--font-display);
  font-size: 0.85rem;
  font-weight: 600;
  line-height: 1;
}

.follows-name {
  min-width: 0;
  font-size: 0.8rem;
  font-weight: 600;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.follows-name-link {
  color: inherit;
  text-decoration: none;
}

.follows-name-link:hover {
  color: var(--accent);
}

.follows-empty {
  padding: 1.3rem clamp(1rem, 2vw, 1.35rem);
  color: var(--ink-faint);
  font-size: 0.78rem;
  line-height: 1.8;
}

.follows-panel-status {
  display: grid;
  min-height: 10rem;
  place-items: center;
  padding: 1.3rem;
}

.follows-panel-error {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 1rem;
  padding: 1.3rem clamp(1rem, 2vw, 1.35rem);
  color: var(--accent-pink);
  font-size: 0.78rem;
  line-height: 1.8;
}

.follows-retry {
  flex: none;
  padding: 0;
  border: 0;
  border-block-end: 1px solid currentColor;
  background: transparent;
  color: inherit;
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0.04em;
  line-height: 1.4;
  text-transform: uppercase;
  cursor: pointer;
}

.follows-back {
  display: inline-block;
  margin-block-start: clamp(1.4rem, 3vw, 2rem);
  color: var(--ink-soft);
  font-family: var(--font-data);
  font-size: 0.66rem;
  line-height: 1.6;
  text-decoration: none;
}

.follows-back:hover {
  color: var(--accent);
}

@media (max-width: 600px) {
  .follows-tab {
    padding-inline: 0.7rem;
  }
}
</style>
