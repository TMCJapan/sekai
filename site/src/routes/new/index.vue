<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";
import {
  REPO_ERROR,
  type OrganizationSummary,
  type RepositoryRecord,
} from "../../api-types";
import { ApiError } from "../../api";
import { useAuth } from "../../auth";
import { useI18n } from "../../i18n";
import { listOrganizations } from "../../organizations";
import {
  ORGANIZATION_NAME_MIN_CHARS,
  REPO_DESCRIPTION_MAX_BYTES,
  REPO_NAME_MAX_BYTES,
  createRepository,
  organizationNameIssue,
  repoNameIssue,
  utf8Length,
} from "../../repos";

const { t } = useI18n();
const { user, ready } = useAuth();
const route = useRoute();
const router = useRouter();

const organization = ref("");
const name = ref("");
const description = ref("");
const submitting = ref(false);
const result = ref<RepositoryRecord | null>(null);
const formError = ref<string | null>(null);
const organizations = ref<OrganizationSummary[]>([]);
const organizationsState = ref<"idle" | "loading" | "ready" | "error">("idle");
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

async function loadOrganizations(): Promise<void> {
  organizationsState.value = "loading";
  try {
    const list = await listOrganizations();
    organizations.value = list;
    const requested =
      typeof route.query.organization === "string"
        ? route.query.organization
        : "";
    const current = organization.value.trim();
    const selected = list.find(
      (entry) => entry.name === requested || entry.name === current,
    );
    organization.value = selected?.name ?? list[0]?.name ?? "";
    organizationsState.value = "ready";
  } catch (error) {
    if (error instanceof ApiError && error.status === 401) {
      void router.replace({ name: "login" });
      return;
    }
    organizationsState.value = "error";
  }
}

watch(
  [ready, user],
  ([isReady, current]) => {
    if (!isReady) {
      return;
    }
    if (!current) {
      if (!redirecting) {
        redirecting = true;
        void router.replace({ name: "login" });
      }
      return;
    }
    void loadOrganizations();
  },
  { immediate: true },
);

function organizationMessage(value: string): string | null {
  switch (organizationNameIssue(value)) {
    case "empty":
      return t.value.newRepo.errors.required;
    case "too-short":
      return t.value.newRepo.errors.organizationTooShort(
        ORGANIZATION_NAME_MIN_CHARS,
      );
    case "too-long":
      return t.value.newRepo.errors.tooLong(REPO_NAME_MAX_BYTES);
    case "invalid":
    case "traversal":
      return t.value.newRepo.errors.invalidName;
    default:
      return null;
  }
}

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
    case REPO_ERROR.notOrganizationMember:
      return messages.notOrganizationMember;
    case REPO_ERROR.organizationNotFound:
      return messages.organizationNotFound;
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
  name.value = "";
  description.value = "";
}

async function submit(): Promise<void> {
  formError.value = null;

  const org = organization.value.trim();
  const repo = name.value.trim();
  const desc = description.value;

  fieldErrors.value = {
    organization: organizationMessage(org),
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
    if (
      error instanceof ApiError &&
      (error.code === REPO_ERROR.notOrganizationMember ||
        error.code === REPO_ERROR.organizationNotFound)
    ) {
      void loadOrganizations();
    }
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
          <RouterLink
            class="btn btn--solid auth-action"
            :to="{
              name: 'repository',
              params: { org: result.organization, repo: result.name },
            }"
          >
            {{ t.newRepo.viewRepository }}
          </RouterLink>
          <button
            class="btn btn--ghost auth-action"
            type="button"
            @click="reset"
          >
            {{ t.newRepo.createAnother }}
          </button>
          <RouterLink class="btn btn--ghost auth-action" to="/account">
            {{ t.newRepo.viewAccount }}
          </RouterLink>
        </div>

        <div v-else-if="!user" class="auth-card">
          <p class="auth-loading">{{ t.newRepo.signInFirst }}</p>
        </div>

        <div v-else-if="organizationsState === 'loading'" class="auth-card">
          <p class="auth-loading">{{ t.newRepo.organizationsLoading }}</p>
        </div>

        <div v-else-if="organizationsState === 'error'" class="auth-card">
          <p class="auth-alert" role="alert">
            {{ t.newRepo.organizationsError }}
          </p>
          <button
            class="btn btn--ghost auth-action"
            type="button"
            @click="loadOrganizations"
          >
            {{ t.newRepo.retry }}
          </button>
        </div>

        <div v-else-if="organizations.length === 0" class="auth-card">
          <p class="auth-card-label">{{ t.newRepo.formLabel }}</p>
          <h2 class="auth-card-title">{{ t.newRepo.formHeading }}</h2>
          <p class="auth-card-text">{{ t.newRepo.noOrganizations }}</p>
          <RouterLink
            class="btn btn--solid auth-action"
            to="/organizations/new"
          >
            {{ t.newRepo.createOrganization }}
          </RouterLink>
          <RouterLink class="btn btn--ghost auth-action" to="/account">
            {{ t.newRepo.viewAccount }}
          </RouterLink>
        </div>

        <form
          v-else-if="user"
          class="auth-card"
          novalidate
          @submit.prevent="submit"
        >
          <p class="auth-card-label">{{ t.newRepo.formLabel }}</p>
          <h2 class="auth-card-title">{{ t.newRepo.formHeading }}</h2>
          <p class="auth-card-text">{{ t.newRepo.formBody }}</p>

          <p v-if="formError" class="auth-alert form-alert" role="alert">
            {{ formError }}
          </p>

          <div class="form-field">
            <label class="form-field-label" for="repo-organization">
              {{ t.newRepo.organization }}
            </label>
            <select
              id="repo-organization"
              v-model="organization"
              class="form-input"
              :aria-invalid="fieldErrors.organization ? 'true' : 'false'"
              :aria-describedby="
                fieldErrors.organization
                  ? 'repo-organization-hint repo-organization-error'
                  : 'repo-organization-hint'
              "
            >
              <option value="" disabled>
                {{ t.newRepo.organizationPlaceholder }}
              </option>
              <option
                v-for="entry in organizations"
                :key="entry.name"
                :value="entry.name"
              >
                {{ entry.name }}
              </option>
            </select>
            <p id="repo-organization-hint" class="form-hint">
              {{ t.newRepo.organizationHint }}
            </p>
            <p
              v-if="fieldErrors.organization"
              id="repo-organization-error"
              class="form-error"
              role="alert"
            >
              {{ fieldErrors.organization }}
            </p>
          </div>

          <div class="form-field">
            <label class="form-field-label" for="repo-name">
              {{ t.newRepo.name }}
            </label>
            <input
              id="repo-name"
              v-model="name"
              class="form-input"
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
            <p id="repo-name-hint" class="form-hint">
              {{ t.newRepo.nameHint }}
            </p>
            <p
              v-if="fieldErrors.name"
              id="repo-name-error"
              class="form-error"
              role="alert"
            >
              {{ fieldErrors.name }}
            </p>
          </div>

          <div class="form-field">
            <label class="form-field-label" for="repo-description">
              {{ t.newRepo.description }}
              <span class="form-optional">{{
                t.newRepo.descriptionOptional
              }}</span>
            </label>
            <textarea
              id="repo-description"
              v-model="description"
              class="form-input form-textarea"
              rows="3"
              :aria-invalid="fieldErrors.description ? 'true' : 'false'"
              :aria-describedby="
                fieldErrors.description
                  ? 'repo-description-hint repo-description-error'
                  : 'repo-description-hint'
              "
            ></textarea>
            <div class="form-field-foot">
              <p id="repo-description-hint" class="form-hint">
                {{ t.newRepo.descriptionHint }}
              </p>
              <span
                class="form-count"
                :class="{
                  'form-count--over':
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
              class="form-error"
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
      </div>
    </div>
  </section>
</template>

<style scoped>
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
