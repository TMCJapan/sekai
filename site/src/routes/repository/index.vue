<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { RouterLink, useRoute } from "vue-router";
import { ApiError } from "../../api";
import { useI18n } from "../../i18n";
import { findRepository } from "../../repos";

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
const description = ref<string | null>(null);
const state = ref<PageState>("loading");

let generation = 0;

async function load(): Promise<void> {
  const current = ++generation;
  const requestedOrg = requestedOrganization.value;
  const requestedRepo = requestedName.value;
  organization.value = requestedOrg;
  name.value = requestedRepo;
  description.value = null;

  if (!requestedOrg || !requestedRepo) {
    state.value = "not-found";
    return;
  }

  state.value = "loading";
  try {
    const repository = await findRepository(requestedOrg, requestedRepo);
    if (current !== generation) {
      return;
    }
    if (!repository) {
      state.value = "not-found";
      return;
    }
    organization.value = repository.organization;
    name.value = repository.name;
    description.value = repository.description;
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
  <section class="repo-page">
    <div class="wrap">
      <div v-if="state === 'loading'" class="repo-loading" role="status">
        <p class="auth-loading">{{ t.repository.loading }}</p>
      </div>

      <div v-else-if="state === 'not-found'" class="repo-state auth-card">
        <p class="auth-card-label">{{ t.repository.notFoundLabel }}</p>
        <h1 class="auth-card-title">{{ t.repository.notFoundTitle }}</h1>
        <p class="auth-card-text">
          {{ t.repository.notFoundBody(organization, name) }}
        </p>
        <RouterLink class="btn btn--solid auth-action" to="/">
          {{ t.repository.backHome }}
        </RouterLink>
      </div>

      <div
        v-else-if="state === 'error'"
        class="repo-state auth-card"
        role="alert"
      >
        <p class="auth-card-label">{{ t.repository.errorLabel }}</p>
        <h1 class="auth-card-title">{{ t.repository.errorTitle }}</h1>
        <p class="auth-card-text">{{ t.repository.errorBody }}</p>
        <button class="btn btn--solid auth-action" type="button" @click="load">
          {{ t.repository.retry }}
        </button>
      </div>

      <template v-else>
        <nav class="repo-breadcrumb" :aria-label="t.repository.breadcrumb">
          <RouterLink
            :to="{ name: 'organization', params: { org: organization } }"
          >
            {{ organization }}
          </RouterLink>
          <span aria-hidden="true">/</span>
          <span aria-current="page">{{ name }}</span>
        </nav>

        <header class="repo-header">
          <div class="repo-heading">
            <p class="auth-eyebrow">{{ t.repository.eyebrow }}</p>
            <h1 class="repo-title">{{ name }}</h1>
            <p class="repo-summary">{{ t.repository.summary }}</p>
          </div>
        </header>

        <div class="repo-grid">
          <section class="repo-panel" aria-labelledby="repo-about-title">
            <div class="repo-panel-head">
              <h2 id="repo-about-title" class="repo-panel-title">
                {{ t.repository.about }}
              </h2>
            </div>
            <p
              class="repo-description"
              :class="{ 'repo-description--empty': !description }"
            >
              {{ description || t.repository.noDescription }}
            </p>
          </section>

          <aside class="repo-panel" aria-labelledby="repo-details-title">
            <div class="repo-panel-head">
              <h2 id="repo-details-title" class="repo-panel-title">
                {{ t.repository.details }}
              </h2>
            </div>
            <dl class="repo-meta">
              <div>
                <dt>{{ t.repository.organization }}</dt>
                <dd>
                  <RouterLink
                    :to="{
                      name: 'organization',
                      params: { org: organization },
                    }"
                  >
                    {{ organization }}
                  </RouterLink>
                </dd>
              </div>
              <div>
                <dt>{{ t.repository.address }}</dt>
                <dd><code>{{ organization }}/{{ name }}</code></dd>
              </div>
            </dl>
          </aside>
        </div>

        <RouterLink
          class="repo-back"
          :to="{ name: 'organization', params: { org: organization } }"
        >
          ← {{ t.repository.viewOrganization }}
        </RouterLink>
      </template>
    </div>
  </section>
</template>

<style scoped>
.repo-page {
  --redstone: var(--accent);
  padding-block: clamp(3rem, 7vw, 6.5rem) clamp(4rem, 8vw, 7rem);
  background: var(--paper);
}

.repo-loading {
  display: grid;
  min-height: 34vh;
  place-items: center;
}

.repo-state {
  max-width: 640px;
}

.repo-breadcrumb {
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

.repo-breadcrumb a {
  color: var(--ink);
  text-decoration: none;
  border-block-end: 1px solid transparent;
}

.repo-breadcrumb a:hover {
  border-block-end-color: var(--ink);
}

.repo-header {
  padding-block-end: clamp(1.4rem, 3vw, 2.2rem);
  border-block-end: 1px solid var(--line-strong);
}

.repo-title {
  margin-block-start: 0.5rem;
  font-family: var(--font-display);
  font-size: clamp(2.1rem, 5vw, 3.6rem);
  font-weight: 600;
  letter-spacing: -0.012em;
  line-height: 1.12;
  overflow-wrap: anywhere;
}

.repo-summary {
  margin-block-start: 0.55rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.64rem;
  letter-spacing: 0.05em;
  line-height: 1.6;
  text-transform: uppercase;
}

.repo-grid {
  display: grid;
  grid-template-columns: minmax(0, 1.7fr) minmax(260px, 0.9fr);
  align-items: start;
  gap: clamp(1.2rem, 2.5vw, 2rem);
  margin-block-start: clamp(1.5rem, 3vw, 2.2rem);
}

.repo-panel {
  border: 1px solid var(--ink);
  background: var(--paper-2);
}

.repo-panel-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 1rem;
  padding: 0.75rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line-strong);
}

.repo-panel-title {
  font-family: var(--font-data);
  font-size: 0.6rem;
  font-weight: 600;
  letter-spacing: 0.08em;
  line-height: 1.5;
  text-transform: uppercase;
}

.repo-description {
  padding: 1.15rem clamp(1rem, 2vw, 1.35rem) 1.35rem;
  color: var(--ink-soft);
  font-size: 0.82rem;
  line-height: 1.85;
  overflow-wrap: anywhere;
  white-space: pre-wrap;
}

.repo-description--empty {
  color: var(--ink-faint);
}

.repo-meta > div {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 1rem;
  padding: 0.65rem clamp(1rem, 2vw, 1.35rem);
  border-block-end: 1px solid var(--line);
}

.repo-meta > div:last-child {
  border-block-end: 0;
}

.repo-meta dt {
  flex: none;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.55rem;
  letter-spacing: 0.05em;
  line-height: 1.6;
  text-transform: uppercase;
}

.repo-meta dd {
  min-width: 0;
  font-family: var(--font-data);
  font-size: 0.68rem;
  line-height: 1.6;
  overflow-wrap: anywhere;
  text-align: end;
}

.repo-meta a {
  color: var(--ink);
  text-decoration: underline;
  text-underline-offset: 3px;
}

.repo-meta a:hover {
  color: var(--accent);
}

.repo-meta code {
  font-family: inherit;
}

.repo-back {
  display: inline-block;
  margin-block-start: clamp(1.4rem, 3vw, 2rem);
  color: var(--ink-soft);
  font-family: var(--font-data);
  font-size: 0.66rem;
  line-height: 1.6;
  text-decoration: none;
}

.repo-back:hover {
  color: var(--accent);
}

@media (max-width: 860px) {
  .repo-grid {
    grid-template-columns: minmax(0, 1fr);
  }
}
</style>
