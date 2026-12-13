<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { RouterLink, useRoute } from "vue-router";
import { ApiError } from "../../api";
import type { UserProfile } from "../../api-types";
import { useAuth } from "../../auth";
import { useI18n } from "../../i18n";
import { getUser } from "../../users";

type PageState = "loading" | "ready" | "not-found" | "error";

const { t, locale } = useI18n();
const { user } = useAuth();
const route = useRoute();

const requestedId = computed(() => {
  const value = route.params.id;
  return typeof value === "string" ? value : "";
});
const profile = ref<UserProfile | null>(null);
const state = ref<PageState>("loading");

let generation = 0;

const dateFormat = computed(
  () =>
    new Intl.DateTimeFormat(locale.value === "ja" ? "ja-JP" : "en-US", {
      dateStyle: "medium",
    }),
);

const initial = computed(() => {
  const value = profile.value?.displayName.trim() ?? "";
  return value ? value.slice(0, 1).toUpperCase() : "?";
});

const joined = computed(() =>
  profile.value
    ? dateFormat.value.format(new Date(profile.value.createdAt))
    : "",
);

const isSelf = computed(
  () => profile.value !== null && profile.value.id === user.value?.id,
);

function organizationInitial(name: string): string {
  const value = name.trim();
  return value ? value.slice(0, 1).toUpperCase() : "?";
}

async function load(): Promise<void> {
  const current = ++generation;
  const requested = requestedId.value;
  profile.value = null;

  if (!requested) {
    state.value = "not-found";
    return;
  }

  state.value = "loading";
  try {
    const loaded = await getUser(requested);
    if (current !== generation) {
      return;
    }
    profile.value = loaded;
    state.value = "ready";
  } catch (error) {
    if (current !== generation) {
      return;
    }
    state.value =
      error instanceof ApiError && error.status === 404 ? "not-found" : "error";
  }
}

watch(requestedId, () => void load(), { immediate: true });
</script>

<template>
  <section class="user-page">
    <div class="wrap">
      <div v-if="state === 'loading'" class="user-loading" role="status">
        <p class="auth-loading">{{ t.user.loading }}</p>
      </div>

      <div v-else-if="state === 'not-found'" class="user-state auth-card">
        <p class="auth-card-label">{{ t.user.notFoundLabel }}</p>
        <h1 class="auth-card-title">{{ t.user.notFoundTitle }}</h1>
        <p class="auth-card-text">{{ t.user.notFoundBody(requestedId) }}</p>
        <RouterLink class="btn btn--solid auth-action" to="/">
          {{ t.user.backHome }}
        </RouterLink>
      </div>

      <div
        v-else-if="state === 'error'"
        class="user-state auth-card"
        role="alert"
      >
        <p class="auth-card-label">{{ t.user.errorLabel }}</p>
        <h1 class="auth-card-title">{{ t.user.errorTitle }}</h1>
        <p class="auth-card-text">{{ t.user.errorBody }}</p>
        <button class="btn btn--solid auth-action" type="button" @click="load">
          {{ t.user.retry }}
        </button>
      </div>

      <template v-else-if="profile">
        <header class="user-header">
          <div class="user-avatar-frame" aria-hidden="true">
            <img
              v-if="profile.avatarUrl"
              class="user-avatar"
              :src="profile.avatarUrl"
              alt=""
              width="104"
              height="104"
              referrerpolicy="no-referrer"
            />
            <span v-else class="user-avatar user-avatar--fallback">
              {{ initial }}
            </span>
          </div>

          <div class="user-heading">
            <p class="auth-eyebrow">{{ t.user.eyebrow }}</p>
            <h1 class="user-name">{{ profile.displayName }}</h1>
            <p class="user-summary">{{ t.user.memberSince(joined) }}</p>
            <p class="user-id">
              <span>{{ t.user.accountId }}</span>
              <code>{{ profile.id }}</code>
            </p>
          </div>

          <RouterLink v-if="isSelf" class="user-account-link" to="/account">
            {{ t.user.accountSettings }}
          </RouterLink>
        </header>

        <div class="user-grid">
          <section
            class="user-panel"
            aria-labelledby="user-organizations-title"
          >
            <div class="user-panel-head">
              <h2 id="user-organizations-title" class="user-panel-title">
                {{ t.user.organizations }}
              </h2>
              <span class="user-count">{{ profile.organizations.length }}</span>
            </div>
            <p v-if="profile.organizations.length === 0" class="user-empty">
              {{ t.user.noOrganizations }}
            </p>
            <ul v-else class="user-list">
              <li
                v-for="(organization, index) in profile.organizations"
                :key="organization.name"
                class="user-row"
              >
                <RouterLink
                  class="user-row-link"
                  :to="{
                    name: 'organization',
                    params: { org: organization.name },
                  }"
                >
                  <span
                    class="user-org-mark"
                    :class="`user-org-mark--${index % 4}`"
                    aria-hidden="true"
                  >
                    {{ organizationInitial(organization.name) }}
                  </span>
                  <span class="user-row-title">{{ organization.name }}</span>
                  <span class="user-row-arrow" aria-hidden="true">→</span>
                </RouterLink>
              </li>
            </ul>
          </section>

          <section class="user-panel" aria-labelledby="user-stars-title">
            <div class="user-panel-head">
              <h2 id="user-stars-title" class="user-panel-title">
                {{ t.user.starredRepositories }}
              </h2>
              <span class="user-count">
                {{ profile.starredRepositories.length }}
              </span>
            </div>
            <p
              v-if="profile.starredRepositories.length === 0"
              class="user-empty"
            >
              {{ t.user.noStarredRepositories }}
            </p>
            <ul v-else class="user-list">
              <li
                v-for="repository in profile.starredRepositories"
                :key="`${repository.organization}/${repository.name}`"
                class="user-row"
              >
                <RouterLink
                  class="user-row-link user-row-link--stacked"
                  :to="{
                    name: 'repository',
                    params: {
                      org: repository.organization,
                      repo: repository.name,
                    },
                  }"
                >
                  <span class="user-star-mark" aria-hidden="true">★</span>
                  <span class="user-row-body">
                    <span class="user-row-title">
                      <span class="user-row-org">
                        {{ repository.organization }}/
                      </span>
                      {{ repository.name }}
                    </span>
                    <span
                      class="user-row-description"
                      :class="{
                        'user-row-description--empty':
                          !repository.description,
                      }"
                    >
                      {{ repository.description || t.user.noDescription }}
                    </span>
                  </span>
                </RouterLink>
              </li>
            </ul>
          </section>
        </div>
      </template>
    </div>
  </section>
</template>

<style scoped>
.user-page {
  --redstone: var(--accent-purple);
  padding-block: clamp(3rem, 7vw, 6.5rem) clamp(4rem, 8vw, 7rem);
  background: var(--paper);
}

.user-loading {
  display: grid;
  min-height: 34vh;
  place-items: center;
}

.user-state {
  max-width: 640px;
}

.user-header {
  display: flex;
  align-items: center;
  gap: clamp(1.2rem, 3vw, 2rem);
  padding-block-end: clamp(1.5rem, 3vw, 2.2rem);
  border-block-end: 1px solid var(--line-strong);
}

.user-avatar-frame {
  position: relative;
  flex: none;
}

.user-avatar-frame::after {
  position: absolute;
  inset-block-start: 0;
  inset-inline-end: 0;
  width: 14px;
  height: 14px;
  background: var(--accent-purple);
  content: "";
}

.user-avatar {
  display: flex;
  width: clamp(78px, 11vw, 104px);
  height: clamp(78px, 11vw, 104px);
  align-items: center;
  justify-content: center;
  border: 1px solid var(--ink);
  border-radius: 50%;
  background: var(--paper-3);
  object-fit: cover;
}

.user-avatar--fallback {
  background: var(--ink);
  color: var(--paper);
  font-family: var(--font-display);
  font-size: clamp(1.8rem, 4vw, 2.6rem);
  font-weight: 600;
  line-height: 1;
}

.user-heading {
  min-width: 0;
}

.user-name {
  margin-block-start: 0.5rem;
  font-family: var(--font-display);
  font-size: clamp(2.1rem, 5vw, 3.6rem);
  font-weight: 600;
  letter-spacing: -0.012em;
  line-height: 1.12;
  overflow-wrap: anywhere;
}

.user-summary {
  margin-block-start: 0.55rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.64rem;
  letter-spacing: 0.05em;
  line-height: 1.6;
  text-transform: uppercase;
}

.user-id {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 0.45rem;
  margin-block-start: 0.4rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.56rem;
  letter-spacing: 0.04em;
  line-height: 1.6;
  text-transform: uppercase;
}

.user-id code {
  color: var(--ink-soft);
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0;
  overflow-wrap: anywhere;
  text-transform: none;
}

.user-account-link {
  flex: none;
  margin-inline-start: auto;
  padding-block: 0.4rem;
  border-block-end: 1px solid var(--line-strong);
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0.04em;
  line-height: 1.4;
  text-decoration: none;
  text-transform: uppercase;
}

.user-account-link:hover {
  border-color: var(--ink);
}

.user-grid {
  display: grid;
  grid-template-columns: minmax(0, 0.85fr) minmax(0, 1.5fr);
  align-items: start;
  gap: clamp(1.2rem, 2.5vw, 2rem);
  margin-block-start: clamp(1.5rem, 3vw, 2.2rem);
}

.user-panel {
  border: 1px solid var(--ink);
  background: var(--paper-2);
}

.user-panel-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 1rem;
  padding: 0.75rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line-strong);
}

.user-panel-title {
  font-family: var(--font-data);
  font-size: 0.6rem;
  font-weight: 600;
  letter-spacing: 0.08em;
  line-height: 1.5;
  text-transform: uppercase;
}

.user-count {
  min-width: 1.5rem;
  padding: 0.1rem 0.4rem;
  border: 1px solid var(--line-strong);
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.55rem;
  line-height: 1.5;
  text-align: center;
}

.user-row {
  border-block-end: 1px solid var(--line);
}

.user-row:last-child {
  border-block-end: 0;
}

.user-row-link {
  display: flex;
  align-items: center;
  gap: 0.75rem;
  padding: 0.8rem clamp(1rem, 2vw, 1.35rem);
  color: inherit;
  text-decoration: none;
  transition: background-color 160ms ease;
}

.user-row-link:hover {
  background: var(--paper-3);
}

.user-row-link:hover .user-row-title {
  color: var(--accent);
}

.user-row-link--stacked {
  align-items: flex-start;
}

.user-org-mark {
  display: grid;
  flex: none;
  width: 30px;
  height: 30px;
  place-items: center;
  background: var(--ink);
  color: var(--paper);
  font-family: var(--font-display);
  font-size: 0.8rem;
  font-weight: 600;
  line-height: 1;
}

.user-org-mark--1 {
  background: var(--accent);
}

.user-org-mark--2 {
  background: var(--accent-purple);
}

.user-org-mark--3 {
  background: var(--accent-pink);
}

.user-row-title {
  min-width: 0;
  font-family: var(--font-data);
  font-size: 0.84rem;
  font-weight: 600;
  line-height: 1.5;
  overflow-wrap: anywhere;
  transition: color 160ms ease;
}

.user-row-org {
  color: var(--ink-faint);
  font-weight: 400;
}

.user-row-arrow {
  flex: none;
  margin-inline-start: auto;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.72rem;
  line-height: 1;
}

.user-star-mark {
  flex: none;
  margin-block-start: 0.24rem;
  color: var(--accent-purple);
  font-size: 0.8rem;
  line-height: 1.4;
}

.user-row-body {
  display: block;
  min-width: 0;
}

.user-row-description {
  display: block;
  margin-block-start: 0.2rem;
  color: var(--ink-soft);
  font-size: 0.75rem;
  line-height: 1.7;
  overflow-wrap: anywhere;
}

.user-row-description--empty {
  color: var(--ink-faint);
}

.user-empty {
  padding: 1.3rem clamp(1rem, 2vw, 1.35rem);
  color: var(--ink-faint);
  font-size: 0.78rem;
  line-height: 1.8;
}

@media (max-width: 860px) {
  .user-grid {
    grid-template-columns: minmax(0, 1fr);
  }
}

@media (max-width: 520px) {
  .user-header {
    align-items: flex-start;
    flex-wrap: wrap;
  }

  .user-account-link {
    margin-inline-start: 0;
  }
}
</style>
