<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";
import type { AuthErrorCode } from "../../api-types";
import { authStartUrl } from "../../api";
import { useAuth } from "../../auth";
import { useI18n } from "../../i18n";
import DiscordMark from "../../components/DiscordMark.vue";
import GitHubMark from "../../components/GitHubMark.vue";

const { t } = useI18n();
const { user, identities, unavailable, logout } = useAuth();
const route = useRoute();
const router = useRouter();
const nextPath = computed(() => {
  const value = route.query.next;
  return typeof value === "string" ? value : undefined;
});
const discordStartUrl = computed(() =>
  authStartUrl("discord", undefined, nextPath.value),
);
const githubStartUrl = computed(() =>
  authStartUrl("github", undefined, nextPath.value),
);

const errorCode = ref<string | null>(null);
const linked = ref(false);
const signingOut = ref(false);

onMounted(() => {
  const code = route.query.error;
  errorCode.value = typeof code === "string" ? code : null;
  linked.value = "linked" in route.query;

  if ("error" in route.query || "linked" in route.query) {
    const query = { ...route.query };
    delete query.error;
    delete query.linked;
    void router.replace({ query });
  }
});

const errorMessage = computed(() => {
  if (!errorCode.value) {
    return null;
  }
  const messages = t.value.auth.errors;
  return messages[errorCode.value as AuthErrorCode] ?? messages.unknown;
});

const primaryIdentity = computed(() => identities.value[0] ?? null);

const initial = computed(() => {
  const name = user.value?.displayName.trim() ?? "";
  return name ? name.slice(0, 1).toUpperCase() : "?";
});

async function signOut(): Promise<void> {
  signingOut.value = true;
  errorCode.value = null;
  try {
    await logout();
    linked.value = false;
  } catch {
    errorCode.value = "unknown";
  } finally {
    signingOut.value = false;
  }
}
</script>

<template>
  <section class="auth-page" aria-labelledby="auth-title">
    <div class="wrap auth-layout">
      <div class="auth-intro">
        <p class="auth-eyebrow">{{ t.auth.eyebrow }} / 01</p>
        <h1 id="auth-title">{{ t.auth.loginHeading }}</h1>
        <p class="auth-lead">{{ t.auth.loginLead }}</p>

        <ul class="auth-facts">
          <li v-for="(fact, index) in t.auth.facts" :key="fact.title">
            <span class="auth-fact-index">{{
              String(index + 1).padStart(2, "0")
            }}</span>
            <div>
              <h2 class="auth-fact-title">{{ fact.title }}</h2>
              <p class="auth-fact-body">{{ fact.body }}</p>
            </div>
          </li>
        </ul>
      </div>

      <div class="auth-column">
        <p v-if="unavailable && !user" class="auth-alert" role="status">
          {{ t.auth.unavailable }}
        </p>
        <p v-if="errorMessage" class="auth-alert" role="alert">
          {{ errorMessage }}
        </p>
        <p v-if="linked" class="auth-alert auth-alert--ok" role="status">
          {{ t.auth.linked }}
        </p>

        <div v-if="user" class="auth-card">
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

          <p class="auth-card-text">{{ t.auth.signedInBody }}</p>
          <RouterLink class="btn btn--solid auth-action" to="/account">
            {{ t.auth.openAccount }}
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

        <div v-else class="auth-card">
          <p class="auth-card-label">{{ t.auth.cardLabel }}</p>
          <h2 class="auth-card-title">{{ t.auth.cardHeading }}</h2>
          <p class="auth-card-text">{{ t.auth.cardBody }}</p>

          <a class="btn btn--solid provider-button" :href="discordStartUrl">
            <DiscordMark />
            <span>{{ t.auth.discord }}</span>
          </a>
          <a class="btn btn--solid provider-button" :href="githubStartUrl">
            <GitHubMark />
            <span>{{ t.auth.github }}</span>
          </a>

          <p class="auth-pending">{{ t.auth.pending }}</p>
          <p class="auth-privacy">{{ t.auth.privacy }}</p>
        </div>
      </div>
    </div>
  </section>
</template>
