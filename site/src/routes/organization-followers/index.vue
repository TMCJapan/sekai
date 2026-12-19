<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { RouterLink, useRoute } from "vue-router";
import { ApiError } from "../../api";
import type { OrganizationFollower } from "../../api-types";
import { useI18n } from "../../i18n";
import { initialOf } from "../../initials";
import { listOrganizationFollowers } from "../../organizations";
import { routeParam } from "../../route-params";

type PageState = "loading" | "ready" | "not-found" | "error";

const { t } = useI18n();
const route = useRoute();

const requestedName = computed(() => routeParam(route.params.org));
const name = ref("");
const followers = ref<OrganizationFollower[]>([]);
const state = ref<PageState>("loading");

let generation = 0;

async function load(): Promise<void> {
  const current = ++generation;
  const requested = requestedName.value;
  name.value = requested;
  followers.value = [];

  if (!requested) {
    state.value = "not-found";
    return;
  }

  state.value = "loading";
  try {
    const loaded = await listOrganizationFollowers(requested);
    if (current !== generation) {
      return;
    }
    followers.value = loaded;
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
  <section class="followers-page">
    <div class="wrap">
      <div v-if="state === 'loading'" class="followers-loading" role="status">
        <p class="auth-loading">{{ t.organizationFollowers.loading }}</p>
      </div>

      <div v-else-if="state === 'not-found'" class="followers-state auth-card">
        <p class="auth-card-label">
          {{ t.organizationFollowers.notFoundLabel }}
        </p>
        <h1 class="auth-card-title">
          {{ t.organizationFollowers.notFoundTitle }}
        </h1>
        <p class="auth-card-text">
          {{ t.organizationFollowers.notFoundBody(name) }}
        </p>
        <RouterLink class="btn btn--solid auth-action" to="/">
          {{ t.organizationFollowers.backHome }}
        </RouterLink>
      </div>

      <div
        v-else-if="state === 'error'"
        class="followers-state auth-card"
        role="alert"
      >
        <p class="auth-card-label">{{ t.organizationFollowers.errorLabel }}</p>
        <h1 class="auth-card-title">
          {{ t.organizationFollowers.errorTitle }}
        </h1>
        <p class="auth-card-text">
          {{ t.organizationFollowers.errorBody }}
        </p>
        <button class="btn btn--solid auth-action" type="button" @click="load">
          {{ t.organizationFollowers.retry }}
        </button>
      </div>

      <template v-else>
        <nav
          class="followers-breadcrumb"
          :aria-label="t.organizationFollowers.breadcrumb"
        >
          <RouterLink :to="{ name: 'organization', params: { org: name } }">
            {{ name }}
          </RouterLink>
          <span aria-hidden="true">/</span>
          <span aria-current="page">
            {{ t.organizationFollowers.eyebrow }}
          </span>
        </nav>

        <header class="followers-header">
          <div class="followers-heading">
            <p class="auth-eyebrow">{{ t.organizationFollowers.eyebrow }}</p>
            <h1 class="followers-title">
              {{ t.organizationFollowers.heading }}
            </h1>
            <p class="followers-summary">
              <RouterLink
                :to="{ name: 'organization', params: { org: name } }"
              >
                {{ name }}
              </RouterLink>
              <span aria-hidden="true">·</span>
              <span>{{
                t.organizationFollowers.summary(followers.length)
              }}</span>
            </p>
          </div>
        </header>

        <section
          class="followers-panel"
          aria-labelledby="followers-list-title"
        >
          <div class="followers-panel-head">
            <h2 id="followers-list-title" class="followers-panel-title">
              {{ t.organizationFollowers.listTitle }}
            </h2>
            <span class="followers-count">{{ followers.length }}</span>
          </div>
          <p v-if="followers.length === 0" class="followers-empty">
            {{ t.organizationFollowers.empty }}
          </p>
          <ul v-else class="followers-list">
            <li
              v-for="follower in followers"
              :key="follower.userId"
              class="followers-row"
            >
              <img
                v-if="follower.avatarUrl"
                class="followers-avatar"
                :src="follower.avatarUrl"
                alt=""
                width="34"
                height="34"
                loading="lazy"
                referrerpolicy="no-referrer"
              />
              <span
                v-else
                class="followers-avatar followers-avatar--fallback"
                aria-hidden="true"
              >
                {{ initialOf(follower.displayName) }}
              </span>
              <RouterLink
                class="followers-name followers-name-link"
                :to="{ name: 'user', params: { id: follower.userId } }"
              >
                {{ follower.displayName }}
              </RouterLink>
            </li>
          </ul>
        </section>

        <RouterLink
          class="followers-back"
          :to="{ name: 'organization', params: { org: name } }"
        >
          ← {{ t.organizationFollowers.viewOrganization }}
        </RouterLink>
      </template>
    </div>
  </section>
</template>

<style scoped>
.followers-page {
  --redstone: var(--accent-pink);
  padding-block: clamp(3rem, 7vw, 6.5rem) clamp(4rem, 8vw, 7rem);
  background: var(--paper);
}

.followers-loading {
  display: grid;
  min-height: 34vh;
  place-items: center;
}

.followers-state {
  max-width: 640px;
}

.followers-breadcrumb {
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

.followers-breadcrumb a {
  color: var(--ink);
  text-decoration: none;
  border-block-end: 1px solid transparent;
}

.followers-breadcrumb a:hover {
  border-block-end-color: var(--ink);
}

.followers-header {
  padding-block-end: clamp(1.4rem, 3vw, 2.2rem);
  border-block-end: 1px solid var(--line-strong);
}

.followers-heading {
  min-width: 0;
}

.followers-title {
  margin-block-start: 0.5rem;
  font-family: var(--font-display);
  font-size: clamp(2.1rem, 5vw, 3.6rem);
  font-weight: 600;
  letter-spacing: -0.012em;
  line-height: 1.12;
  overflow-wrap: anywhere;
}

.followers-summary {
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

.followers-summary a {
  color: var(--ink);
  text-decoration: none;
  border-block-end: 1px solid transparent;
}

.followers-summary a:hover {
  border-block-end-color: var(--ink);
}

.followers-panel {
  max-width: 760px;
  margin-block-start: clamp(1.5rem, 3vw, 2.2rem);
  border: 1px solid var(--ink);
  background: var(--paper-2);
}

.followers-panel-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 1rem;
  padding: 0.75rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line-strong);
}

.followers-panel-title {
  font-family: var(--font-data);
  font-size: 0.6rem;
  font-weight: 600;
  letter-spacing: 0.08em;
  line-height: 1.5;
  text-transform: uppercase;
}

.followers-count {
  min-width: 1.5rem;
  padding: 0.1rem 0.4rem;
  border: 1px solid var(--line-strong);
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.55rem;
  line-height: 1.5;
  text-align: center;
}

.followers-row {
  display: flex;
  align-items: center;
  gap: 0.7rem;
  padding: 0.7rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line);
}

.followers-row:last-child {
  border-block-end: 0;
}

.followers-avatar {
  flex: none;
  width: 34px;
  height: 34px;
  border: 1px solid var(--line-strong);
  border-radius: 50%;
  background: var(--paper-3);
  object-fit: cover;
}

.followers-avatar--fallback {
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

.followers-name {
  min-width: 0;
  font-size: 0.8rem;
  font-weight: 600;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.followers-name-link {
  color: inherit;
  text-decoration: none;
}

.followers-name-link:hover {
  color: var(--accent);
}

.followers-empty {
  padding: 1.3rem clamp(1rem, 2vw, 1.35rem);
  color: var(--ink-faint);
  font-size: 0.78rem;
  line-height: 1.8;
}

.followers-back {
  display: inline-block;
  margin-block-start: clamp(1.4rem, 3vw, 2rem);
  color: var(--ink-soft);
  font-family: var(--font-data);
  font-size: 0.66rem;
  line-height: 1.6;
  text-decoration: none;
}

.followers-back:hover {
  color: var(--accent);
}
</style>
