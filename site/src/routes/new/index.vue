<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { RouterLink, useRouter } from "vue-router";
import { REPO_ERROR, type RepositoryRecord } from "../../api-types";
import { ApiError } from "../../api";
import { useAuth } from "../../auth";
import { useI18n } from "../../i18n";
import {
  REPO_DESCRIPTION_MAX_BYTES,
  REPO_NAME_MAX_BYTES,
  createRepository,
  repoNameIssue,
  utf8Length,
} from "../../repos";

const { t } = useI18n();
const { user, ready } = useAuth();
const router = useRouter();

const organization = ref("");
const name = ref("");
const description = ref("");
const submitting = ref(false);
const result = ref<RepositoryRecord | null>(null);
const formError = ref<string | null>(null);
const fieldErrors = ref<{
  organization: string | null;
  name: string | null;
  description: string | null;
}>({ organization: null, name: null, description: null });

const address = computed(() => {
  const org = organization.value.trim();
  const repo = name.value.trim();
  return org && repo ? `${org}/${repo}` : "";
});

const descriptionBytes = computed(() => utf8Length(description.value));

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
  switch (repoNameIssue(value)) {
    case "empty":
      return t.value.newRepo.errors.required;
    case "too-long":
      return t.value.newRepo.errors.tooLong(REPO_NAME_MAX_BYTES);
    case "invalid":
    case "traversal":
      return t.value.newRepo.errors.invalidName;
    default:
      return null;
  }
}

function submitErrorMessage(error: unknown): string {
  const messages = t.value.newRepo.errors;
  if (!(error instanceof ApiError)) {
    return messages.unknown;
  }
  switch (error.code) {
    case REPO_ERROR.invalidName:
      return messages.invalidName;
    case REPO_ERROR.invalidDescription:
      return messages.invalidDescription;
    case REPO_ERROR.badRequest:
      return messages.invalidRequest;
    case REPO_ERROR.storage:
      return messages.storage;
    default:
      return messages.unknown;
  }
}

function reset(): void {
  result.value = null;
  formError.value = null;
  fieldErrors.value = { organization: null, name: null, description: null };
  organization.value = "";
  name.value = "";
  description.value = "";
}

async function submit(): Promise<void> {
  formError.value = null;

  const org = organization.value.trim();
  const repo = name.value.trim();
  const desc = description.value;

  fieldErrors.value = {
    organization: nameMessage(org),
    name: nameMessage(repo),
    description:
      descriptionBytes.value > REPO_DESCRIPTION_MAX_BYTES
        ? t.value.newRepo.errors.descriptionTooLong(REPO_DESCRIPTION_MAX_BYTES)
        : null,
  };
  if (Object.values(fieldErrors.value).some(Boolean)) {
    return;
  }

  submitting.value = true;
  try {
    result.value = await createRepository({
      organization: org,
      name: repo,
      description: desc.trim() ? desc : undefined,
    });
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
  <section class="auth-page" aria-labelledby="new-repo-title">
    <div class="wrap auth-layout">
      <div class="auth-intro">
        <p class="auth-eyebrow">{{ t.newRepo.eyebrow }} / 03</p>
        <h1 id="new-repo-title">{{ t.newRepo.heading }}</h1>
        <p class="auth-lead">{{ t.newRepo.lead }}</p>

        <ul class="auth-facts">
          <li v-for="(fact, index) in t.newRepo.facts" :key="fact.title">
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
        <p v-if="!ready" class="auth-loading">{{ t.newRepo.loading }}</p>

        <div v-else-if="result" class="auth-card" role="status">
          <p class="auth-card-label">repository</p>
          <h2 class="auth-card-title">
            {{
              result.created ? t.newRepo.createdTitle : t.newRepo.existingTitle
            }}
          </h2>
          <p class="repo-result-address">
            {{ result.organization }}/{{ result.name }}
          </p>
          <p class="auth-card-text">
            {{
              result.created ? t.newRepo.createdBody : t.newRepo.existingBody
            }}
          </p>
          <p v-if="result.description" class="repo-result-description">
            {{ result.description }}
          </p>
          <RouterLink class="btn btn--ghost auth-action" to="/account">
            {{ t.newRepo.viewAccount }}
          </RouterLink>
          <button
            class="btn btn--solid auth-action"
            type="button"
            @click="reset"
          >
            {{ t.newRepo.createAnother }}
          </button>
        </div>

        <form
          v-else-if="user"
          class="auth-card repo-form"
          novalidate
          @submit.prevent="submit"
        >
          <p class="auth-card-label">{{ t.newRepo.formLabel }}</p>
          <h2 class="auth-card-title">{{ t.newRepo.formHeading }}</h2>
          <p class="auth-card-text">{{ t.newRepo.formBody }}</p>

          <p v-if="formError" class="auth-alert repo-form-error" role="alert">
            {{ formError }}
          </p>

          <div class="repo-field">
            <label class="repo-field-label" for="repo-organization">
              {{ t.newRepo.organization }}
            </label>
            <input
              id="repo-organization"
              v-model="organization"
              class="repo-input"
              type="text"
              autocomplete="off"
              autocapitalize="none"
              spellcheck="false"
              :aria-invalid="fieldErrors.organization ? 'true' : 'false'"
              :aria-describedby="
                fieldErrors.organization
                  ? 'repo-organization-hint repo-organization-error'
                  : 'repo-organization-hint'
              "
            />
            <p id="repo-organization-hint" class="repo-hint">
              {{ t.newRepo.organizationHint }}
            </p>
            <p
              v-if="fieldErrors.organization"
              id="repo-organization-error"
              class="repo-error"
              role="alert"
            >
              {{ fieldErrors.organization }}
            </p>
          </div>

          <div class="repo-field">
            <label class="repo-field-label" for="repo-name">
              {{ t.newRepo.name }}
            </label>
            <input
              id="repo-name"
              v-model="name"
              class="repo-input"
              type="text"
              autocomplete="off"
              autocapitalize="none"
              spellcheck="false"
              :aria-invalid="fieldErrors.name ? 'true' : 'false'"
              :aria-describedby="
                fieldErrors.name
                  ? 'repo-name-hint repo-name-error'
                  : 'repo-name-hint'
              "
            />
            <p id="repo-name-hint" class="repo-hint">
              {{ t.newRepo.nameHint }}
            </p>
            <p
              v-if="fieldErrors.name"
              id="repo-name-error"
              class="repo-error"
              role="alert"
            >
              {{ fieldErrors.name }}
            </p>
          </div>

          <div class="repo-field">
            <label class="repo-field-label" for="repo-description">
              {{ t.newRepo.description }}
              <span class="repo-optional">{{
                t.newRepo.descriptionOptional
              }}</span>
            </label>
            <textarea
              id="repo-description"
              v-model="description"
              class="repo-input repo-textarea"
              rows="3"
              :aria-invalid="fieldErrors.description ? 'true' : 'false'"
              :aria-describedby="
                fieldErrors.description
                  ? 'repo-description-hint repo-description-error'
                  : 'repo-description-hint'
              "
            ></textarea>
            <div class="repo-field-foot">
              <p id="repo-description-hint" class="repo-hint">
                {{ t.newRepo.descriptionHint }}
              </p>
              <span
                class="repo-count"
                :class="{
                  'repo-count--over':
                    descriptionBytes > REPO_DESCRIPTION_MAX_BYTES,
                }"
              >
                {{
                  t.newRepo.descriptionCount(descriptionBytes, REPO_DESCRIPTION_MAX_BYTES)
                }}
              </span>
            </div>
            <p
              v-if="fieldErrors.description"
              id="repo-description-error"
              class="repo-error"
              role="alert"
            >
              {{ fieldErrors.description }}
            </p>
          </div>

          <div class="repo-preview">
            <span class="repo-preview-label">{{ t.newRepo.previewLabel }}</span>
            <code :class="{ 'repo-preview-empty': !address }">
              {{ address || t.newRepo.previewEmpty }}
            </code>
          </div>

          <button
            class="btn btn--solid auth-action"
            type="submit"
            :disabled="submitting"
          >
            {{ submitting ? t.newRepo.submitting : t.newRepo.submit }}
          </button>
        </form>

        <p v-else class="auth-loading">{{ t.newRepo.signInFirst }}</p>
      </div>
    </div>
  </section>
</template>

<style scoped>
.repo-form-error {
  margin-block-start: 1.2rem;
  margin-block-end: 0;
}

.repo-field {
  margin-block-start: 1.15rem;
}

.repo-field-label {
  display: flex;
  align-items: baseline;
  gap: 0.45rem;
  color: var(--ink);
  font-family: var(--font-data);
  font-size: 0.68rem;
  font-weight: 600;
  letter-spacing: 0.04em;
  line-height: 1.5;
  text-transform: uppercase;
}

.repo-optional {
  color: var(--ink-faint);
  font-size: 0.56rem;
  font-weight: 400;
  letter-spacing: 0.06em;
}

.repo-input {
  display: block;
  width: 100%;
  min-height: 46px;
  margin-block-start: 0.35rem;
  padding: 0.6rem 0.7rem;
  border: 1px solid var(--line-strong);
  border-radius: 2px;
  background: var(--paper);
  color: var(--ink);
  font-family: var(--font-data);
  font-size: 0.85rem;
  line-height: 1.5;
  transition:
    border-color 160ms ease,
    background-color 160ms ease;
}

.repo-input:hover {
  border-color: var(--ink-faint);
}

.repo-input:focus-visible {
  border-color: var(--ink);
  outline-offset: 1px;
}

.repo-input[aria-invalid="true"] {
  border-color: var(--redstone, #a53a2c);
}

.repo-textarea {
  min-height: 96px;
  resize: vertical;
}

.repo-hint {
  margin-block-start: 0.35rem;
  color: var(--ink-faint);
  font-size: 0.68rem;
  line-height: 1.7;
}

.repo-error {
  margin-block-start: 0.35rem;
  color: var(--redstone, #a53a2c);
  font-size: 0.72rem;
  line-height: 1.7;
}

.repo-field-foot {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  justify-content: space-between;
  gap: 0.25rem 0.8rem;
}

.repo-count {
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.58rem;
  line-height: 1.7;
}

.repo-count--over {
  color: var(--redstone, #a53a2c);
  font-weight: 600;
}

.repo-preview {
  margin-block-start: 1.3rem;
  padding-block-start: 0.9rem;
  border-block-start: 1px dashed var(--line-strong);
}

.repo-preview-label {
  display: block;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.55rem;
  letter-spacing: 0.06em;
  line-height: 1.5;
  text-transform: uppercase;
}

.repo-preview code {
  display: block;
  margin-block-start: 0.25rem;
  font-family: var(--font-data);
  font-size: 0.9rem;
  font-weight: 600;
  line-height: 1.6;
  overflow-wrap: anywhere;
}

.repo-preview-empty {
  color: var(--ink-faint);
  font-weight: 400 !important;
}

.repo-form button:disabled {
  opacity: 0.6;
  cursor: progress;
}

.repo-result-address {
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

.repo-result-description {
  margin-block-start: 0.9rem;
  padding-block-start: 0.8rem;
  border-block-start: 1px solid var(--line);
  color: var(--ink-soft);
  font-size: 0.8rem;
  line-height: 1.8;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
</style>
