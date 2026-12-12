<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { RouterLink, useRoute } from "vue-router";
import { ApiError } from "../../api";
import type { RepositoryStargazer } from "../../api-types";
import { useI18n } from "../../i18n";
import { listRepositoryStargazers } from "../../repos";

type PageState = "loading" | "ready" | "not-found" | "error";

const { t } = useI18n();
const route = useRoute();

function param(value: unknown): string {
  return typeof value === "string" ? value : "";
}

const requestedOrganization = computed(() => param(route.params.org));
const requestedName = computed(() => param(route.params.repo));
const organization = ref("");
const name = ref("");
const stargazers = ref<RepositoryStargazer[]>([]);
const state = ref<PageState>("loading");

let generation = 0;

function stargazerInitial(stargazer: RepositoryStargazer): string {
  const value = stargazer.displayName.trim();
  return value ? value.slice(0, 1).toUpperCase() : "?";
}

async function load(): Promise<void> {
  const current = ++generation;
  const requestedOrg = requestedOrganization.value;
  const requestedRepo = requestedName.value;
  organization.value = requestedOrg;
  name.value = requestedRepo;
  stargazers.value = [];

  if (!requestedOrg || !requestedRepo) {
    state.value = "not-found";
    return;
  }

  state.value = "loading";
  try {
    const people = await listRepositoryStargazers(requestedOrg, requestedRepo);
    if (current !== generation) {
      return;
    }
    stargazers.value = people;
    state.value = "ready";
  } catch (error) {
    if (current !== generation) {
      return;
    }
    state.value =
      error instanceof ApiError && error.status === 404 ? "not-found" : "error";
  }
}

watch([requestedOrganization, requestedName], () => void load(), {
  immediate: true,
});
</script>

<template>
  <section class="stargazers-page">
    <div class="wrap">
      <div v-if="state === 'loading'" class="stargazers-loading" role="status">
        <p class="auth-loading">{{ t.repositoryStargazers.loading }}</p>
      </div>

      <div v-else-if="state === 'not-found'" class="stargazers-state auth-card">
        <p class="auth-card-label">
          {{ t.repositoryStargazers.notFoundLabel }}
        </p>
        <h1 class="auth-card-title">
          {{ t.repositoryStargazers.notFoundTitle }}
        </h1>
        <p class="auth-card-text">
          {{ t.repositoryStargazers.notFoundBody(organization, name) }}
        </p>
        <RouterLink class="btn btn--solid auth-action" to="/">
          {{ t.repositoryStargazers.backHome }}
        </RouterLink>
      </div>

      <div
        v-else-if="state === 'error'"
        class="stargazers-state auth-card"
        role="alert"
      >
        <p class="auth-card-label">{{ t.repositoryStargazers.errorLabel }}</p>
        <h1 class="auth-card-title">
          {{ t.repositoryStargazers.errorTitle }}
        </h1>
        <p class="auth-card-text">{{ t.repositoryStargazers.errorBody }}</p>
        <button class="btn btn--solid auth-action" type="button" @click="load">
          {{ t.repositoryStargazers.retry }}
        </button>
      </div>

      <template v-else>
        <nav
          class="stargazers-breadcrumb"
          :aria-label="t.repositoryStargazers.breadcrumb"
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
          <span aria-current="page">
            {{ t.repositoryStargazers.eyebrow }}
          </span>
        </nav>

        <header class="stargazers-header">
          <div class="stargazers-heading">
            <p class="auth-eyebrow">{{ t.repositoryStargazers.eyebrow }}</p>
            <h1 class="stargazers-title">
              {{ t.repositoryStargazers.heading }}
            </h1>
            <p class="stargazers-summary">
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
                t.repositoryStargazers.summary(stargazers.length)
              }}</span>
            </p>
          </div>
        </header>

        <section
          class="stargazers-panel"
          aria-labelledby="stargazers-list-title"
        >
          <div class="stargazers-panel-head">
            <h2 id="stargazers-list-title" class="stargazers-panel-title">
              {{ t.repositoryStargazers.listTitle }}
            </h2>
            <span class="stargazers-count">{{ stargazers.length }}</span>
          </div>
          <p v-if="stargazers.length === 0" class="stargazers-empty">
            {{ t.repositoryStargazers.empty }}
          </p>
          <ul v-else class="stargazers-list">
            <li
              v-for="stargazer in stargazers"
              :key="stargazer.userId"
              class="stargazers-row"
            >
              <img
                v-if="stargazer.avatarUrl"
                class="stargazers-avatar"
                :src="stargazer.avatarUrl"
                alt=""
                width="34"
                height="34"
                loading="lazy"
                referrerpolicy="no-referrer"
              />
              <span
                v-else
                class="stargazers-avatar stargazers-avatar--fallback"
                aria-hidden="true"
              >
                {{ stargazerInitial(stargazer) }}
              </span>
              <RouterLink
                class="stargazers-name stargazers-name-link"
                :to="{ name: 'user', params: { id: stargazer.userId } }"
              >
                {{ stargazer.displayName }}
              </RouterLink>
            </li>
          </ul>
        </section>

        <RouterLink
          class="stargazers-back"
          :to="{
            name: 'repository',
            params: { org: organization, repo: name },
          }"
        >
          ← {{ t.repositoryStargazers.viewRepository }}
        </RouterLink>
      </template>
    </div>
  </section>
</template>

<style scoped>
.stargazers-page {
  --redstone: var(--accent);
  padding-block: clamp(3rem, 7vw, 6.5rem) clamp(4rem, 8vw, 7rem);
  background: var(--paper);
}

.stargazers-loading {
  display: grid;
  min-height: 34vh;
  place-items: center;
}

.stargazers-state {
  max-width: 640px;
}

.stargazers-breadcrumb {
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

.stargazers-breadcrumb a {
  color: var(--ink);
  text-decoration: none;
  border-block-end: 1px solid transparent;
}

.stargazers-breadcrumb a:hover {
  border-block-end-color: var(--ink);
}

.stargazers-header {
  padding-block-end: clamp(1.4rem, 3vw, 2.2rem);
  border-block-end: 1px solid var(--line-strong);
}

.stargazers-heading {
  min-width: 0;
}

.stargazers-title {
  margin-block-start: 0.5rem;
  font-family: var(--font-display);
  font-size: clamp(2.1rem, 5vw, 3.6rem);
  font-weight: 600;
  letter-spacing: -0.012em;
  line-height: 1.12;
  overflow-wrap: anywhere;
}

.stargazers-summary {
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

.stargazers-summary a {
  color: var(--ink);
  text-decoration: none;
  border-block-end: 1px solid transparent;
}

.stargazers-summary a:hover {
  border-block-end-color: var(--ink);
}

.stargazers-panel {
  max-width: 760px;
  margin-block-start: clamp(1.5rem, 3vw, 2.2rem);
  border: 1px solid var(--ink);
  background: var(--paper-2);
}

.stargazers-panel-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 1rem;
  padding: 0.75rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line-strong);
}

.stargazers-panel-title {
  font-family: var(--font-data);
  font-size: 0.6rem;
  font-weight: 600;
  letter-spacing: 0.08em;
  line-height: 1.5;
  text-transform: uppercase;
}

.stargazers-count {
  min-width: 1.5rem;
  padding: 0.1rem 0.4rem;
  border: 1px solid var(--line-strong);
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.55rem;
  line-height: 1.5;
  text-align: center;
}

.stargazers-row {
  display: flex;
  align-items: center;
  gap: 0.7rem;
  padding: 0.7rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line);
}

.stargazers-row:last-child {
  border-block-end: 0;
}

.stargazers-avatar {
  flex: none;
  width: 34px;
  height: 34px;
  border: 1px solid var(--line-strong);
  border-radius: 50%;
  background: var(--paper-3);
  object-fit: cover;
}

.stargazers-avatar--fallback {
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

.stargazers-name {
  min-width: 0;
  font-size: 0.8rem;
  font-weight: 600;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.stargazers-name-link {
  color: inherit;
  text-decoration: none;
}

.stargazers-name-link:hover {
  color: var(--accent);
}

.stargazers-empty {
  padding: 1.3rem clamp(1rem, 2vw, 1.35rem);
  color: var(--ink-faint);
  font-size: 0.78rem;
  line-height: 1.8;
}

.stargazers-back {
  display: inline-block;
  margin-block-start: clamp(1.4rem, 3vw, 2rem);
  color: var(--ink-soft);
  font-family: var(--font-data);
  font-size: 0.66rem;
  line-height: 1.6;
  text-decoration: none;
}

.stargazers-back:hover {
  color: var(--accent);
}
</style>
