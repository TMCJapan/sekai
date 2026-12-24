<script setup lang="ts">
import { ref, watch } from "vue";
import { RouterLink, useRouter } from "vue-router";
import { ORGANIZATION_ERROR, type OrganizationRecord } from "../../api-types";
import { ApiError } from "../../api";
import { useAuth } from "../../auth";
import { useI18n } from "../../i18n";
import { createOrganization } from "../../organizations";
import {
  ORGANIZATION_NAME_MIN_CHARS,
  REPO_NAME_MAX_BYTES,
  organizationNameIssue,
} from "../../repos";

const { t } = useI18n();
const { user, ready } = useAuth();
const router = useRouter();

const name = ref("");
const submitting = ref(false);
const result = ref<OrganizationRecord | null>(null);
const formError = ref<string | null>(null);
const fieldError = ref<string | null>(null);

let redirecting = false;

watch(
  [ready, user],
  ([isReady, current]) => {
    if (isReady && !current && !redirecting) {
      redirecting = true;
      void router.replace({ name: "login" });
    }
  },
  { immediate: true },
);

function nameMessage(value: string): string | null {
  switch (organizationNameIssue(value)) {
    case "empty":
      return t.value.newOrg.errors.required;
    case "too-short":
      return t.value.newOrg.errors.tooShort(ORGANIZATION_NAME_MIN_CHARS);
    case "too-long":
      return t.value.newOrg.errors.tooLong(REPO_NAME_MAX_BYTES);
    case "invalid":
    case "traversal":
      return t.value.newOrg.errors.invalidName;
    default:
      return null;
  }
}

function submitErrorMessage(error: unknown): string {
  const messages = t.value.newOrg.errors;
  if (!(error instanceof ApiError)) {
    return messages.unknown;
  }
  switch (error.code) {
    case ORGANIZATION_ERROR.invalidName:
      return messages.invalidName;
    case ORGANIZATION_ERROR.exists:
      return messages.exists;
    case ORGANIZATION_ERROR.badRequest:
      return messages.invalidRequest;
    case ORGANIZATION_ERROR.unauthorized:
      return messages.unauthorized;
    case ORGANIZATION_ERROR.storage:
      return messages.storage;
    default:
      return messages.unknown;
  }
}

function reset(): void {
  result.value = null;
  formError.value = null;
  fieldError.value = null;
  name.value = "";
}

async function submit(): Promise<void> {
  formError.value = null;
  const organization = name.value.trim();

  fieldError.value = nameMessage(organization);
  if (fieldError.value) {
    return;
  }

  submitting.value = true;
  try {
    result.value = await createOrganization({ name: organization });
  } catch (error) {
    if (error instanceof ApiError && error.status === 401) {
      void router.replace({ name: "login" });
      return;
    }
    formError.value = submitErrorMessage(error);
  } finally {
    submitting.value = false;
  }
}
</script>

<template>
  <section class="auth-page" aria-labelledby="new-org-title">
    <div class="wrap auth-layout">
      <div class="auth-intro">
        <p class="auth-eyebrow">{{ t.newOrg.eyebrow }} / 04</p>
        <h1 id="new-org-title">{{ t.newOrg.heading }}</h1>
        <p class="auth-lead">{{ t.newOrg.lead }}</p>

        <ul class="auth-facts">
          <li v-for="(fact, index) in t.newOrg.facts" :key="fact.title">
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
        <p v-if="!ready" class="auth-loading">{{ t.newOrg.loading }}</p>

        <div v-else-if="result" class="auth-card" role="status">
          <p class="auth-card-label">organization</p>
          <h2 class="auth-card-title">{{ t.newOrg.createdTitle }}</h2>
          <p class="org-result-name">{{ result.name }}</p>
          <p class="auth-card-text">{{ t.newOrg.createdBody }}</p>
          <RouterLink
            class="btn btn--solid auth-action"
            :to="{ name: 'new-repo', query: { organization: result.name } }"
          >
            {{ t.newOrg.createRepo }}
          </RouterLink>
          <button
            class="btn btn--ghost auth-action"
            type="button"
            @click="reset"
          >
            {{ t.newOrg.createAnother }}
          </button>
          <RouterLink class="btn btn--ghost auth-action" to="/account">
            {{ t.newOrg.viewAccount }}
          </RouterLink>
        </div>

        <form
          v-else-if="user"
          class="auth-card"
          novalidate
          @submit.prevent="submit"
        >
          <p class="auth-card-label">{{ t.newOrg.formLabel }}</p>
          <h2 class="auth-card-title">{{ t.newOrg.formHeading }}</h2>
          <p class="auth-card-text">{{ t.newOrg.formBody }}</p>

          <p v-if="formError" class="auth-alert form-alert" role="alert">
            {{ formError }}
          </p>

          <div class="form-field">
            <label class="form-field-label" for="organization-name">
              {{ t.newOrg.name }}
            </label>
            <input
              id="organization-name"
              v-model="name"
              class="form-input"
              type="text"
              autocomplete="off"
              autocapitalize="none"
              spellcheck="false"
              :aria-invalid="fieldError ? 'true' : 'false'"
              :aria-describedby="
                fieldError
                  ? 'organization-name-hint organization-name-error'
                  : 'organization-name-hint'
              "
            />
            <p id="organization-name-hint" class="form-hint">
              {{ t.newOrg.nameHint }}
            </p>
            <p
              v-if="fieldError"
              id="organization-name-error"
              class="form-error"
              role="alert"
            >
              {{ fieldError }}
            </p>
          </div>

          <button
            class="btn btn--solid auth-action"
            type="submit"
            :disabled="submitting"
          >
            {{ submitting ? t.newOrg.submitting : t.newOrg.submit }}
          </button>
        </form>

        <p v-else class="auth-loading">{{ t.newOrg.signInFirst }}</p>
      </div>
    </div>
  </section>
</template>

<style scoped>
.org-result-name {
  margin-block-start: 1rem;
  padding: 0.7rem 0.8rem;
  border: 1px solid var(--ink);
  background: var(--paper);
  font-family: var(--font-data);
  font-size: 0.94rem;
  font-weight: 600;
  line-height: 1.6;
  overflow-wrap: anywhere;
}
</style>
