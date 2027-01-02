<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";
import { ApiError } from "../../api";
import type { AdminUser } from "../../api-types";
import { ADMIN_USERS_PAGE_SIZE, listAdminUsers } from "../../admin";
import { useAuth } from "../../auth";
import { formatDate } from "../../date";
import { useI18n } from "../../i18n";
import { initialOf } from "../../initials";

type PageState = "loading" | "ready" | "forbidden" | "error";

const { t, locale } = useI18n();
const { user, ready, refresh } = useAuth();
const route = useRoute();
const router = useRouter();

const users = ref<AdminUser[]>([]);
const total = ref(0);
const nextOffset = ref(0);
const state = ref<PageState>("loading");
const loadingMore = ref(false);
const loadMoreFailed = ref(false);

let generation = 0;
let redirecting = false;

const hasMore = computed(() => users.value.length < total.value);
const loadedCount = computed(() =>
  hasMore.value ? `${users.value.length} / ${total.value}` : `${total.value}`,
);

function redirectToLogin(): void {
  if (redirecting) {
    return;
  }
  redirecting = true;
  void router.replace({
    name: "login",
    query: { next: route.fullPath },
  });
}

async function handleAuthError(error: unknown): Promise<boolean> {
  if (error instanceof ApiError && error.status === 401) {
    await refresh();
    redirectToLogin();
    return true;
  }
  return false;
}

async function handleError(error: unknown): Promise<void> {
  if (await handleAuthError(error)) {
    return;
  }
  if (error instanceof ApiError && error.status === 403) {
    state.value = "forbidden";
    return;
  }
  state.value = "error";
}

async function load(): Promise<void> {
  const current = ++generation;
  users.value = [];
  total.value = 0;
  nextOffset.value = 0;
  loadingMore.value = false;
  loadMoreFailed.value = false;
  state.value = "loading";
  try {
    const page = await listAdminUsers(0, ADMIN_USERS_PAGE_SIZE);
    if (current !== generation) {
      return;
    }
    users.value = page.users;
    total.value = page.total ?? page.users.length;
    nextOffset.value = page.offset + page.users.length;
    state.value = "ready";
  } catch (error) {
    if (current !== generation) {
      return;
    }
    await handleError(error);
  }
}

async function loadMore(): Promise<void> {
  if (loadingMore.value || !hasMore.value) {
    return;
  }
  const current = generation;
  loadingMore.value = true;
  loadMoreFailed.value = false;
  try {
    const page = await listAdminUsers(
      nextOffset.value,
      ADMIN_USERS_PAGE_SIZE,
    );
    if (current !== generation) {
      return;
    }
    const known = new Set(users.value.map((account) => account.id));
    const fresh = page.users.filter((account) => !known.has(account.id));
    users.value = [...users.value, ...fresh];
    nextOffset.value = page.offset + page.users.length;
    if (page.total !== undefined) {
      total.value = page.total;
    }
    if (fresh.length === 0) {
      total.value = users.value.length;
    }
  } catch (error) {
    if (current !== generation) {
      return;
    }
    if (await handleAuthError(error)) {
      return;
    }
    loadMoreFailed.value = true;
  } finally {
    if (current === generation) {
      loadingMore.value = false;
    }
  }
}

watch(
  [ready, () => user.value?.id],
  ([isReady, userId]) => {
    if (!isReady) {
      return;
    }
    if (!userId) {
      redirectToLogin();
      return;
    }
    redirecting = false;
    void load();
  },
  { immediate: true },
);
</script>

<template>
  <section class="admin-page">
    <div class="wrap">
      <div v-if="state === 'loading'" class="admin-state" role="status">
        <p class="auth-loading">{{ t.admin.loading }}</p>
      </div>

      <div v-else-if="state === 'forbidden'" class="admin-state auth-card">
        <p class="auth-card-label">{{ t.admin.forbiddenLabel }}</p>
        <h1 class="auth-card-title">{{ t.admin.forbiddenTitle }}</h1>
        <p class="auth-card-text">{{ t.admin.forbiddenBody }}</p>
        <RouterLink class="btn btn--solid auth-action" to="/account">
          {{ t.admin.backToAccount }}
        </RouterLink>
      </div>

      <div
        v-else-if="state === 'error'"
        class="admin-state auth-card"
        role="alert"
      >
        <p class="auth-card-label">{{ t.admin.errorLabel }}</p>
        <h1 class="auth-card-title">{{ t.admin.errorTitle }}</h1>
        <p class="auth-card-text">{{ t.admin.errorBody }}</p>
        <button class="btn btn--solid auth-action" type="button" @click="load">
          {{ t.admin.retry }}
        </button>
      </div>

      <template v-else>
        <header class="admin-header">
          <div>
            <p class="auth-eyebrow">{{ t.admin.eyebrow }}</p>
            <h1 class="admin-heading">{{ t.admin.heading }}</h1>
            <p class="admin-lead">{{ t.admin.lead }}</p>
          </div>
          <span class="admin-count">{{ t.admin.count(total) }}</span>
        </header>

        <section class="admin-panel" aria-labelledby="admin-accounts-title">
          <div class="admin-panel-head">
            <h2 id="admin-accounts-title" class="admin-panel-title">
              {{ t.admin.accountsTitle }}
            </h2>
            <span class="admin-count">{{ loadedCount }}</span>
          </div>

          <p v-if="users.length === 0" class="admin-empty">
            {{ t.admin.empty }}
          </p>
          <ul v-else class="admin-list">
            <li v-for="account in users" :key="account.id" class="admin-row">
              <img
                v-if="account.avatarUrl"
                class="admin-avatar"
                :src="account.avatarUrl"
                alt=""
                width="38"
                height="38"
                loading="lazy"
                referrerpolicy="no-referrer"
              />
              <span
                v-else
                class="admin-avatar admin-avatar--fallback"
                aria-hidden="true"
              >
                {{ initialOf(account.displayName) }}
              </span>

              <div class="admin-body">
                <p class="admin-name">
                  <RouterLink
                    class="admin-name-link"
                    :to="{ name: 'user', params: { id: account.id } }"
                  >
                    {{ account.displayName }}
                  </RouterLink>
                </p>
                <p class="admin-meta">
                  {{ t.admin.memberSince(formatDate(account.createdAt, locale)) }}
                  <span aria-hidden="true">/</span>
                  <code>{{ account.id }}</code>
                </p>
              </div>

              <div
                class="admin-roles"
                role="group"
                :aria-label="t.admin.rolesLabel"
              >
                <span
                  v-for="role in account.roles"
                  :key="role"
                  class="admin-role"
                >
                  {{ role }}
                </span>
                <span
                  v-if="account.roles.length === 0"
                  class="admin-role admin-role--none"
                >
                  {{ t.admin.noRoles }}
                </span>
              </div>
            </li>
          </ul>

          <div v-if="hasMore" class="admin-more">
            <p v-if="loadMoreFailed" class="auth-alert" role="alert">
              {{ t.admin.loadMoreError }}
            </p>
            <button
              class="btn btn--ghost admin-more-button"
              type="button"
              :disabled="loadingMore"
              @click="loadMore"
            >
              {{ loadingMore ? t.admin.loadingMore : t.admin.loadMore }}
            </button>
          </div>
        </section>
      </template>
    </div>
  </section>
</template>

<style scoped>
.admin-page {
  padding-block: clamp(2.6rem, 6vw, 5rem) clamp(4rem, 8vw, 7rem);
  background: var(--paper);
}

.admin-state {
  max-width: 640px;
}

.admin-header {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: 1.5rem;
  padding-block-end: clamp(1.4rem, 3vw, 2.2rem);
  border-block-end: 1px solid var(--line-strong);
}

.admin-heading {
  margin-block-start: 0.5rem;
  font-family: var(--font-display);
  font-size: clamp(1.9rem, 4.5vw, 3.1rem);
  font-weight: 600;
  letter-spacing: -0.012em;
  line-height: 1.12;
}

.admin-lead {
  max-width: 36rem;
  margin-block-start: 0.65rem;
  color: var(--ink-soft);
  font-size: 0.84rem;
  line-height: 1.9;
}

.admin-count {
  flex: none;
  padding: 0.1rem 0.45rem;
  border: 1px solid var(--line-strong);
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.58rem;
  line-height: 1.5;
  text-transform: uppercase;
}

.admin-panel {
  margin-block-start: clamp(1.5rem, 3vw, 2.2rem);
  border: 1px solid var(--ink);
  background: var(--paper-2);
}

.admin-panel-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 1rem;
  padding: 0.75rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line-strong);
}

.admin-panel-title {
  font-family: var(--font-data);
  font-size: 0.6rem;
  font-weight: 600;
  letter-spacing: 0.08em;
  line-height: 1.5;
  text-transform: uppercase;
}

.admin-row {
  display: flex;
  align-items: center;
  gap: 0.75rem;
  padding: 0.8rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line);
}

.admin-row:last-child {
  border-block-end: 0;
}

.admin-avatar {
  flex: none;
  width: 38px;
  height: 38px;
  border: 1px solid var(--line-strong);
  border-radius: 50%;
  background: var(--paper-3);
  object-fit: cover;
}

.admin-avatar--fallback {
  display: flex;
  align-items: center;
  justify-content: center;
  border-color: var(--ink);
  background: var(--ink);
  color: var(--paper);
  font-family: var(--font-display);
  font-size: 0.78rem;
  font-weight: 600;
}

.admin-body {
  min-width: 0;
}

.admin-name {
  font-size: 0.84rem;
  font-weight: 600;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.admin-name-link {
  color: inherit;
  text-decoration: none;
}

.admin-name-link:hover {
  color: var(--accent);
}

.admin-meta {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 0.35rem;
  margin-block-start: 0.15rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.58rem;
  line-height: 1.6;
}

.admin-meta code {
  color: var(--ink-soft);
  font-family: var(--font-data);
  font-size: 0.58rem;
  overflow-wrap: anywhere;
}

.admin-roles {
  display: flex;
  flex: none;
  flex-wrap: wrap;
  justify-content: flex-end;
  gap: 0.35rem;
  margin-inline-start: auto;
}

.admin-role {
  padding: 0.12rem 0.4rem;
  border: 1px solid var(--moss);
  color: var(--moss);
  font-family: var(--font-data);
  font-size: 0.54rem;
  letter-spacing: 0.04em;
  line-height: 1.5;
  text-transform: uppercase;
}

.admin-role--none {
  border-color: var(--line-strong);
  color: var(--ink-faint);
}

.admin-empty {
  padding: 1rem 1.35rem;
  color: var(--ink-faint);
  font-size: 0.78rem;
  line-height: 1.8;
}

.admin-more {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 0.75rem;
  padding: 0.9rem 1.35rem;
  border-block-start: 1px solid var(--line-strong);
}

.admin-more .auth-alert {
  width: 100%;
  margin-block-end: 0;
}

.admin-more-button {
  min-height: 36px;
  padding: 0.4rem 0.9rem;
  font-size: 0.72rem;
}

@media (max-width: 640px) {
  .admin-header {
    align-items: flex-start;
    flex-direction: column;
  }

  .admin-row {
    align-items: flex-start;
    flex-wrap: wrap;
  }

  .admin-roles {
    width: 100%;
    justify-content: flex-start;
    margin-inline-start: 3rem;
  }
}
</style>
