<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { RouterLink, RouterView, useRoute, useRouter } from "vue-router";
import { ApiError } from "../../api";
import type {
  OrganizationDetail,
  OrganizationSettingsMember,
} from "../../api-types";
import { useAuth } from "../../auth";
import { useI18n } from "../../i18n";
import { initialOf } from "../../initials";
import {
  getOrganization,
  getOrganizationMemberSettings,
} from "../../organizations";
import { routeParam } from "../../route-params";

type PageState = "loading" | "ready" | "not-found" | "forbidden" | "error";

const { t } = useI18n();
const { user, ready } = useAuth();
const route = useRoute();
const router = useRouter();

const requestedName = computed(() => routeParam(route.params.org));
const organization = ref<OrganizationDetail | null>(null);
const members = ref<OrganizationSettingsMember[]>([]);
const state = ref<PageState>("loading");
const refreshError = ref<string | null>(null);

let generation = 0;
let redirecting = false;

const name = computed(() => organization.value?.name ?? requestedName.value);
const initial = computed(() => initialOf(name.value));
const isMembersTab = computed(
  () => route.name === "organization-settings-members",
);

function redirectToLogin(): void {
  if (redirecting) {
    return;
  }
  redirecting = true;
  void router.replace({ name: "login" });
}

async function load(): Promise<void> {
  const current = ++generation;
  const requested = requestedName.value;
  organization.value = null;
  members.value = [];
  refreshError.value = null;

  if (!requested) {
    state.value = "not-found";
    return;
  }

  state.value = "loading";
  try {
    const [detail, settings] = await Promise.all([
      getOrganization(requested),
      getOrganizationMemberSettings(requested),
    ]);
    if (current !== generation) {
      return;
    }
    organization.value = detail;
    members.value = settings;
    state.value = "ready";
  } catch (error) {
    if (current !== generation) {
      return;
    }
    if (error instanceof ApiError && error.status === 401) {
      redirectToLogin();
      return;
    }
    if (error instanceof ApiError && error.status === 404) {
      state.value = "not-found";
      return;
    }
    if (error instanceof ApiError && error.status === 403) {
      state.value = "forbidden";
      return;
    }
    state.value = "error";
  }
}

function updateOrganization(updated: OrganizationDetail): void {
  organization.value = updated;
}

async function reloadMembers(): Promise<void> {
  const current = generation;
  refreshError.value = null;
  try {
    const settings = await getOrganizationMemberSettings(name.value);
    if (current !== generation) {
      return;
    }
    members.value = settings;
  } catch (error) {
    if (current !== generation) {
      return;
    }
    if (error instanceof ApiError && error.status === 401) {
      redirectToLogin();
      return;
    }
    if (error instanceof ApiError && error.status === 403) {
      state.value = "forbidden";
      return;
    }
    if (error instanceof ApiError && error.status === 404) {
      state.value = "not-found";
      return;
    }
    refreshError.value = t.value.organizationSettings.members.errors.unknown;
  }
}

watch(
  [requestedName, ready, () => user.value?.id],
  ([, isReady, userId]) => {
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
  <section class="org-settings">
    <div class="wrap">
      <div
        v-if="state === 'loading'"
        class="org-settings-loading"
        role="status"
      >
        <p class="auth-loading">{{ t.organizationSettings.loading }}</p>
      </div>

      <div v-else-if="state === 'not-found'" class="org-state auth-card">
        <p class="auth-card-label">
          {{ t.organizationSettings.notFoundLabel }}
        </p>
        <h1 class="auth-card-title">
          {{ t.organizationSettings.notFoundTitle }}
        </h1>
        <p class="auth-card-text">
          {{ t.organizationSettings.notFoundBody(name) }}
        </p>
        <RouterLink class="btn btn--solid auth-action" to="/">
          {{ t.organization.backHome }}
        </RouterLink>
      </div>

      <div v-else-if="state === 'forbidden'" class="org-state auth-card">
        <p class="auth-card-label">
          {{ t.organizationSettings.forbiddenLabel }}
        </p>
        <h1 class="auth-card-title">
          {{ t.organizationSettings.forbiddenTitle }}
        </h1>
        <p class="auth-card-text">
          {{ t.organizationSettings.forbiddenBody(name) }}
        </p>
        <RouterLink
          class="btn btn--solid auth-action"
          :to="{ name: 'organization', params: { org: name } }"
        >
          {{ t.organizationSettings.backToOrganization }}
        </RouterLink>
      </div>

      <div
        v-else-if="state === 'error'"
        class="org-state auth-card"
        role="alert"
      >
        <p class="auth-card-label">{{ t.organizationSettings.errorLabel }}</p>
        <h1 class="auth-card-title">
          {{ t.organizationSettings.errorTitle }}
        </h1>
        <p class="auth-card-text">{{ t.organizationSettings.errorBody }}</p>
        <button class="btn btn--solid auth-action" type="button" @click="load">
          {{ t.organizationSettings.retry }}
        </button>
      </div>

      <template v-else-if="organization">
        <header class="org-settings-header">
          <div
            class="org-mark"
            :class="{ 'org-mark--image': organization.avatarUrl }"
            aria-hidden="true"
          >
            <img
              v-if="organization.avatarUrl"
              :src="organization.avatarUrl"
              alt=""
              width="82"
              height="82"
            />
            <template v-else>{{ initial }}</template>
          </div>
          <div class="org-settings-heading">
            <p class="auth-eyebrow">
              {{ t.organizationSettings.eyebrow }}
            </p>
            <h1 class="org-settings-name">{{ organization.name }}</h1>
            <p class="org-summary">
              {{ t.organizationSettings.summary(members.length) }}
            </p>
          </div>
          <RouterLink
            class="org-settings-public"
            :to="{ name: 'organization', params: { org: organization.name } }"
          >
            {{ t.organizationSettings.backToOrganization }}
          </RouterLink>
        </header>

        <nav
          class="settings-tabs"
          :aria-label="t.organizationSettings.tabsLabel"
        >
          <RouterLink
            class="settings-tab"
            :class="{ 'is-active': !isMembersTab }"
            :to="{
              name: 'organization-settings',
              params: { org: organization.name },
            }"
          >
            {{ t.organizationSettings.generalTab }}
          </RouterLink>
          <RouterLink
            class="settings-tab"
            :class="{ 'is-active': isMembersTab }"
            :to="{
              name: 'organization-settings-members',
              params: { org: organization.name },
            }"
          >
            {{ t.organizationSettings.membersTab }}
            <span class="settings-tab-count">{{ members.length }}</span>
          </RouterLink>
        </nav>

        <p v-if="refreshError" class="auth-alert" role="alert">
          {{ refreshError }}
        </p>

        <RouterView v-slot="{ Component }">
          <component
            :is="Component"
            :organization="organization"
            :members="members"
            @changed="reloadMembers"
            @updated="updateOrganization"
          />
        </RouterView>
      </template>
    </div>
  </section>
</template>

<style scoped>
.org-settings {
  --redstone: var(--accent-pink);
  padding-block: clamp(2.6rem, 6vw, 5rem) clamp(4rem, 8vw, 7rem);
  background: var(--paper);
}

.org-settings-loading {
  display: grid;
  min-height: 34vh;
  place-items: center;
}

.org-state {
  max-width: 640px;
}

.org-settings-header {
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
  width: clamp(60px, 8vw, 82px);
  aspect-ratio: 1;
  place-items: center;
  background: var(--ink);
  color: var(--paper);
  font-family: var(--font-display);
  font-size: clamp(1.6rem, 3vw, 2.2rem);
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

.org-settings-heading {
  min-width: 0;
}

.org-settings-name {
  margin-block-start: 0.5rem;
  font-family: var(--font-display);
  font-size: clamp(1.9rem, 4.5vw, 3.1rem);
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

.org-settings-public {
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

.org-settings-public:hover {
  border-color: var(--ink);
}

.settings-tabs {
  display: flex;
  gap: 0.2rem;
  margin-block-start: 1.4rem;
  border-block-end: 1px solid var(--line-strong);
}

.settings-tab {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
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

.settings-tab:hover {
  color: var(--ink);
}

.settings-tab.is-active {
  border-block-end-color: var(--ink);
  color: var(--ink);
  font-weight: 600;
}

.settings-tab-count {
  min-width: 1.35rem;
  padding: 0.05rem 0.3rem;
  border: 1px solid var(--line-strong);
  color: var(--ink-faint);
  font-size: 0.52rem;
  text-align: center;
}

@media (max-width: 600px) {
  .org-settings-header {
    align-items: flex-start;
    flex-wrap: wrap;
  }

  .org-settings-public {
    margin-inline-start: 0;
  }

  .settings-tab {
    padding-inline: 0.7rem;
  }
}
</style>
