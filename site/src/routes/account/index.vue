<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";
import type { AuthErrorCode, AuthSessionSummary } from "../../api-types";
import { ApiError, AUTH_PROVIDERS, authStartUrl } from "../../api";
import { useAuth } from "../../auth";
import { useI18n } from "../../i18n";
import { initialOf } from "../../initials";
import DiscordMark from "../../components/DiscordMark.vue";
import GitHubMark from "../../components/GitHubMark.vue";

const { t, locale } = useI18n();
const {
  user,
  identities,
  roles,
  ready,
  unavailable,
  refresh,
  logout,
  loadSessions,
  revokeSession,
} = useAuth();
const route = useRoute();
const router = useRouter();

const discordStartUrl = authStartUrl("discord");
const githubStartUrl = authStartUrl("github");
const sessions = ref<AuthSessionSummary[]>([]);
const sessionsState = ref<"idle" | "loading" | "ready" | "error">("idle");
const revoking = ref<string | null>(null);
const signingOut = ref(false);
const actionError = ref<string | null>(null);
const notice = ref<string | null>(null);

onMounted(() => {
  if ("linked" in route.query) {
    notice.value = t.value.account.identityLinkedNotice;
  }
  const code = route.query.error;
  if (typeof code === "string") {
    actionError.value =
      t.value.auth.errors[code as AuthErrorCode] ?? t.value.auth.errors.unknown;
  }
  if ("linked" in route.query || "error" in route.query) {
    const query = { ...route.query };
    delete query.linked;
    delete query.error;
    void router.replace({ query });
  }
});

const dateFormat = computed(
  () =>
    new Intl.DateTimeFormat(locale.value === "ja" ? "ja-JP" : "en-US", {
      dateStyle: "medium",
    }),
);

const dateTimeFormat = computed(
  () =>
    new Intl.DateTimeFormat(locale.value === "ja" ? "ja-JP" : "en-US", {
      dateStyle: "medium",
      timeStyle: "short",
    }),
);

const primaryIdentity = computed(() => identities.value[0] ?? null);
const isAdmin = computed(() => roles.value.includes("admin"));

const unlinkedProviders = computed(() =>
  AUTH_PROVIDERS.filter(
    (provider) =>
      !identities.value.some((identity) => identity.provider === provider.id),
  ),
);

const initial = computed(() => initialOf(user.value?.displayName ?? ""));

function formatDate(value: string): string {
  return dateFormat.value.format(new Date(value));
}

function formatDateTime(value: string): string {
  return dateTimeFormat.value.format(new Date(value));
}

function deviceLabel(session: AuthSessionSummary): string {
  const parts = [session.browser, session.os].filter((part): part is string =>
    Boolean(part),
  );
  return parts.length > 0 ? parts.join(" · ") : t.value.account.deviceUnknown;
}

async function refreshSessions(): Promise<void> {
  if (!user.value) {
    sessions.value = [];
    sessionsState.value = "idle";
    return;
  }

  sessionsState.value = "loading";
  try {
    sessions.value = await loadSessions();
    sessionsState.value = "ready";
  } catch (error) {
    if (error instanceof ApiError && error.status === 401) {
      await refresh();
      sessions.value = [];
      sessionsState.value = "idle";
      return;
    }
    sessionsState.value = "error";
  }
}

watch(
  () => user.value?.id,
  () => {
    void refreshSessions();
  },
  { immediate: true },
);

async function revoke(id: string): Promise<void> {
  revoking.value = id;
  actionError.value = null;
  try {
    await revokeSession(id);
    await refresh();
    await refreshSessions();
  } catch {
    actionError.value = t.value.account.revokeError;
  } finally {
    revoking.value = null;
  }
}

async function signOut(): Promise<void> {
  signingOut.value = true;
  actionError.value = null;
  try {
    await logout();
    sessions.value = [];
    sessionsState.value = "idle";
  } catch {
    actionError.value = t.value.account.logoutError;
  } finally {
    signingOut.value = false;
  }
}
</script>

<template>
  <section class="auth-page" aria-labelledby="account-title">
    <div class="wrap auth-layout">
      <div class="auth-intro">
        <p class="auth-eyebrow">{{ t.account.eyebrow }} / 02</p>
        <h1 id="account-title">{{ t.account.heading }}</h1>
        <p class="auth-lead">
          {{ user ? t.account.lead : t.account.signInFirst }}
        </p>
        <p v-if="!ready" class="auth-loading">{{ t.account.loading }}</p>
      </div>

      <div class="auth-column">
        <p v-if="notice" class="auth-alert auth-alert--ok" role="status">
          {{ notice }}
        </p>
        <p v-if="actionError" class="auth-alert" role="alert">
          {{ actionError }}
        </p>
        <p v-if="unavailable && !user" class="auth-alert" role="status">
          {{ t.auth.unavailable }}
        </p>

        <div v-if="!ready" class="auth-card">
          <p class="auth-loading">{{ t.account.loading }}</p>
        </div>

        <div v-else-if="!user" class="auth-card">
          <p class="auth-card-label">{{ t.auth.cardLabel }}</p>
          <h2 class="auth-card-title">{{ t.auth.cardHeading }}</h2>
          <p class="auth-card-text">{{ t.account.signInFirst }}</p>
          <a class="btn btn--solid provider-button" :href="discordStartUrl">
            <DiscordMark />
            <span>{{ t.auth.discord }}</span>
          </a>
          <a class="btn btn--solid provider-button" :href="githubStartUrl">
            <GitHubMark />
            <span>{{ t.auth.github }}</span>
          </a>
          <p class="auth-pending">{{ t.auth.pending }}</p>
        </div>

        <template v-else>
          <div class="auth-card">
            <p class="auth-card-label">{{ t.account.profileLabel }}</p>
            <div class="auth-profile">
              <img
                v-if="user.avatarUrl"
                class="auth-avatar"
                :src="user.avatarUrl"
                alt=""
                width="54"
                height="54"
                referrerpolicy="no-referrer"
              />
              <span
                v-else
                class="auth-avatar auth-avatar--fallback"
                aria-hidden="true"
              >
                {{ initial }}
              </span>
              <div>
                <h2 class="auth-profile-name">{{ user.displayName }}</h2>
                <p v-if="primaryIdentity?.username" class="auth-profile-handle">
                  @{{ primaryIdentity.username }}
                </p>
              </div>
            </div>

            <dl class="auth-meta">
              <div>
                <dt>{{ t.account.memberSince }}</dt>
                <dd>{{ formatDate(user.createdAt) }}</dd>
              </div>
              <div>
                <dt>{{ t.account.accountId }}</dt>
                <dd>{{ user.id }}</dd>
              </div>
            </dl>

            <RouterLink class="btn btn--solid auth-action" to="/new">
              {{ t.account.createRepo }}
            </RouterLink>

            <RouterLink
              class="btn btn--ghost auth-action"
              to="/organizations/new"
            >
              {{ t.account.createOrganization }}
            </RouterLink>

            <RouterLink
              class="btn btn--ghost auth-action"
              :to="{ name: 'user', params: { id: user.id } }"
            >
              {{ t.account.viewPublicProfile }}
            </RouterLink>

            <RouterLink
              v-if="isAdmin"
              class="btn btn--ghost auth-action"
              to="/admin"
            >
              {{ t.account.openAdmin }}
            </RouterLink>

            <button
              class="btn btn--ghost auth-action"
              type="button"
              :disabled="signingOut"
              @click="signOut"
            >
              {{ signingOut ? t.account.revoking : t.auth.signOut }}
            </button>
          </div>

          <div class="auth-card">
            <div class="auth-section-head">
              <p class="auth-card-label">{{ t.account.identitiesTitle }}</p>
              <p class="auth-section-note">{{ t.account.identitiesLead }}</p>
            </div>
            <ul class="identity-list">
              <li v-for="identity in identities" :key="identity.provider">
                <span class="identity-provider">
                  {{ identity.providerLabel }}
                </span>
                <span class="identity-name">
                  {{ identity.username ?? identity.displayName ?? "—" }}
                </span>
                <span class="identity-date">
                  {{ t.account.identityLinked }}
                  {{ formatDate(identity.linkedAt) }}
                </span>
              </li>
            </ul>
            <div v-if="unlinkedProviders.length > 0" class="identity-actions">
              <a
                v-for="provider in unlinkedProviders"
                :key="provider.id"
                class="btn btn--ghost identity-link"
                :href="authStartUrl(provider.id, 'link')"
              >
                {{ t.account.linkProvider(provider.label) }}
              </a>
            </div>
            <p class="auth-pending">{{ t.account.identitiesPending }}</p>
          </div>

          <div class="auth-card">
            <div class="auth-section-head">
              <p class="auth-card-label">{{ t.account.sessionsTitle }}</p>
              <p class="auth-section-note">{{ t.account.sessionsLead }}</p>
            </div>

            <p v-if="sessionsState === 'loading'" class="auth-loading">
              {{ t.account.loading }}
            </p>
            <div
              v-else-if="sessionsState === 'error'"
              class="auth-alert"
              role="alert"
            >
              {{ t.account.sessionsError }}
              <button
                class="auth-link-button"
                type="button"
                @click="refreshSessions"
              >
                {{ t.account.refresh }}
              </button>
            </div>
            <ul v-else class="session-list">
              <li
                v-for="session in sessions"
                :key="session.id"
                class="session-row"
              >
                <div>
                  <p class="session-device">
                    {{ deviceLabel(session) }}
                    <span v-if="session.current" class="session-current">
                      {{ t.account.current }}
                    </span>
                  </p>
                  <p class="session-meta">
                    {{ t.account.sessionCreated }}
                    {{ formatDateTime(session.createdAt) }}
                    <span aria-hidden="true">/</span>
                    {{ t.account.sessionLastSeen }}
                    {{ formatDateTime(session.lastSeenAt) }}
                  </p>
                </div>
                <button
                  class="session-revoke"
                  type="button"
                  :disabled="revoking === session.id"
                  @click="revoke(session.id)"
                >
                  {{
                    revoking === session.id ? t.account.revoking : t.account.revoke
                  }}
                </button>
              </li>
            </ul>
            <p
              v-if="sessionsState === 'ready' && sessions.length === 0"
              class="auth-loading"
            >
              {{ t.account.noSessions }}
            </p>
          </div>
        </template>
      </div>
    </div>
  </section>
</template>
