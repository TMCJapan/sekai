<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";
import type { AuthErrorCode } from "../../api-types";
import { ApiError, authStartUrl } from "../../api";
import { useAuth } from "../../auth";
import { useI18n } from "../../i18n";
import DiscordMark from "../../components/DiscordMark.vue";
import GitHubMark from "../../components/GitHubMark.vue";

const { t } = useI18n();
const { user, ready, unavailable, logout, approveDevice } = useAuth();
const route = useRoute();
const router = useRouter();

const userCode = ref<string | null>(null);
const codeInput = ref("");
const approving = ref(false);
const approved = ref(false);
const signingOut = ref(false);
const errorCode = ref<string | null>(null);

onMounted(() => {
  const raw = route.query.user_code;
  if (typeof raw !== "string" || !raw) {
    return;
  }
  const code = normalizeCode(raw);
  if (code) {
    userCode.value = code;
  } else {
    codeInput.value = raw;
    errorCode.value = "invalid_code";
  }
});

/** Uppercase and re-insert the dash; null when the shape is not 8 consonants. */
function normalizeCode(raw: string): string | null {
  const letters = raw.trim().toUpperCase().replace(/[\s-]/g, "");
  if (!/^[BCDFGHJKLMNPQRSTVWXZ]{8}$/.test(letters)) {
    return null;
  }
  return `${letters.slice(0, 4)}-${letters.slice(4)}`;
}

function submitCode(): void {
  errorCode.value = null;
  const code = normalizeCode(codeInput.value);
  if (!code) {
    errorCode.value = "invalid_code";
    return;
  }
  userCode.value = code;
  void router.replace({ query: { ...route.query, user_code: code } });
}

// The OAuth callback returns here after sign-in, keeping the code.
const nextPath = computed(() =>
  userCode.value
    ? `/device?user_code=${encodeURIComponent(userCode.value)}`
    : "/device",
);
const discordStartUrl = computed(() =>
  authStartUrl("discord", undefined, nextPath.value),
);
const githubStartUrl = computed(() =>
  authStartUrl("github", undefined, nextPath.value),
);

const errorMessage = computed(() => {
  if (!errorCode.value) {
    return null;
  }
  if (errorCode.value === "invalid_code") {
    return t.value.device.entryInvalid;
  }
  const messages = t.value.auth.errors;
  return messages[errorCode.value as AuthErrorCode] ?? messages.unknown;
});

async function approve(): Promise<void> {
  if (!userCode.value) {
    return;
  }
  approving.value = true;
  errorCode.value = null;
  try {
    await approveDevice(userCode.value);
    approved.value = true;
  } catch (error) {
    errorCode.value =
      error instanceof ApiError && error.code ? error.code : "unknown";
  } finally {
    approving.value = false;
  }
}

async function switchAccount(): Promise<void> {
  signingOut.value = true;
  errorCode.value = null;
  try {
    await logout();
    approved.value = false;
  } catch {
    errorCode.value = "unknown";
  } finally {
    signingOut.value = false;
  }
}
</script>

<template>
  <section class="auth-page" aria-labelledby="device-title">
    <div class="wrap auth-layout">
      <div class="auth-intro">
        <p class="auth-eyebrow">{{ t.auth.eyebrow }} / 03</p>
        <h1 id="device-title">{{ t.device.heading }}</h1>
        <p class="auth-lead">{{ t.device.lead }}</p>
      </div>

      <div class="auth-column">
        <p v-if="unavailable && !user" class="auth-alert" role="status">
          {{ t.auth.unavailable }}
        </p>
        <p v-if="errorMessage" class="auth-alert" role="alert">
          {{ errorMessage }}
        </p>

        <form v-if="!userCode" class="auth-card" @submit.prevent="submitCode">
          <p class="auth-card-label">{{ t.device.codeLabel }}</p>
          <h2 class="auth-card-title">{{ t.device.entryHeading }}</h2>
          <p class="auth-card-text">{{ t.device.entryBody }}</p>
          <input
            v-model="codeInput"
            class="device-code-input"
            type="text"
            :placeholder="t.device.entryPlaceholder"
            :aria-label="t.device.codeLabel"
            autocomplete="off"
            autocapitalize="characters"
            spellcheck="false"
            maxlength="9"
          />
          <button class="btn btn--solid auth-action" type="submit">
            {{ t.device.entryAction }}
          </button>
        </form>

        <div v-else-if="!ready" class="auth-card">
          <p class="auth-loading">{{ t.account.loading }}</p>
        </div>

        <div v-else-if="!user" class="auth-card">
          <p class="auth-card-label">{{ t.device.codeLabel }}</p>
          <p class="device-code">{{ userCode }}</p>
          <h2 class="auth-card-title">{{ t.device.signInHeading }}</h2>
          <p class="auth-card-text">{{ t.device.signInBody }}</p>
          <a class="btn btn--solid provider-button" :href="discordStartUrl">
            <DiscordMark />
            <span>{{ t.auth.discord }}</span>
          </a>
          <a class="btn btn--solid provider-button" :href="githubStartUrl">
            <GitHubMark />
            <span>{{ t.auth.github }}</span>
          </a>
        </div>

        <div v-else-if="approved" class="auth-card">
          <p class="auth-card-label">{{ t.device.codeLabel }}</p>
          <p class="device-code">{{ userCode }}</p>
          <h2 class="auth-card-title">{{ t.device.approvedHeading }}</h2>
          <p class="auth-card-text">{{ t.device.approvedBody }}</p>
          <RouterLink class="btn btn--ghost auth-action" to="/account">
            {{ t.auth.openAccount }}
          </RouterLink>
        </div>

        <div v-else class="auth-card">
          <p class="auth-card-label">{{ t.device.codeLabel }}</p>
          <p class="device-code">{{ userCode }}</p>
          <h2 class="auth-card-title">{{ t.device.approveHeading }}</h2>
          <p class="auth-card-text">{{ t.device.approveBody }}</p>
          <p class="auth-card-text">{{ t.device.approveWarning }}</p>
          <button
            class="btn btn--solid auth-action"
            type="button"
            :disabled="approving"
            @click="approve"
          >
            {{ approving ? t.device.approving : t.device.approve }}
          </button>
          <button
            class="btn btn--ghost auth-action"
            type="button"
            :disabled="signingOut"
            @click="switchAccount"
          >
            {{ signingOut ? t.account.revoking : t.device.switchAccount }}
          </button>
        </div>
      </div>
    </div>
  </section>
</template>
