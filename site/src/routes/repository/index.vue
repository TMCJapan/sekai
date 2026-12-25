<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { RouterLink, useRoute } from "vue-router";
import { ApiError } from "../../api";
import type { RepositoryDimensionSize } from "../../api-types";
import { useFollowToggle } from "../../follow-toggle";
import { useI18n } from "../../i18n";
import { formatBytes, getRepository, setRepositoryStar } from "../../repos";
import { routeParam } from "../../route-params";

type PageState = "loading" | "ready" | "not-found" | "error";

const { t } = useI18n();
const route = useRoute();

const requestedOrganization = computed(() => routeParam(route.params.org));
const requestedName = computed(() => routeParam(route.params.repo));
const organization = ref("");
const name = ref("");
const description = ref<string | null>(null);
const starCount = ref(0);
const starred = ref(false);
const dimensions = ref<RepositoryDimensionSize[]>([]);
const {
  pending: starPending,
  error: starError,
  toggle: toggleStarState,
  reset: resetStar,
} = useFollowToggle();
const state = ref<PageState>("loading");

const sortedDimensions = computed(() =>
  [...dimensions.value].sort(
    (left, right) =>
      right.bytes - left.bytes || left.dimension.localeCompare(right.dimension),
  ),
);
const totalBytes = computed(() =>
  dimensions.value.reduce((total, dimension) => total + dimension.bytes, 0),
);

let generation = 0;

async function load(): Promise<void> {
  const current = ++generation;
  const requestedOrg = requestedOrganization.value;
  const requestedRepo = requestedName.value;
  organization.value = requestedOrg;
  name.value = requestedRepo;
  description.value = null;
  starCount.value = 0;
  starred.value = false;
  dimensions.value = [];
  resetStar();

  if (!requestedOrg || !requestedRepo) {
    state.value = "not-found";
    return;
  }

  state.value = "loading";
  try {
    const repository = await getRepository(requestedOrg, requestedRepo);
    if (current !== generation) {
      return;
    }
    organization.value = repository.organization;
    name.value = repository.name;
    description.value = repository.description;
    starCount.value = repository.starCount;
    starred.value = repository.starred;
    dimensions.value = repository.dimensions ?? [];
    state.value = "ready";
  } catch (error) {
    if (current !== generation) {
      return;
    }
    state.value =
      error instanceof ApiError && error.status === 404 ? "not-found" : "error";
  }
}

async function toggleStar(): Promise<void> {
  const target = !starred.value;
  await toggleStarState({
    request: () => setRepositoryStar(organization.value, name.value, target),
    onSuccess: (next) => {
      starred.value = next.starred;
      starCount.value = next.starCount;
    },
    errorMessage: () => t.value.repository.starError,
  });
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
          <button
            class="repo-star"
            :class="{ 'repo-star--on': starred }"
            type="button"
            :aria-pressed="starred"
            :aria-label="t.repository.starLabel(starred, starCount)"
            :disabled="starPending"
            @click="toggleStar"
          >
            <svg class="repo-star-icon" viewBox="0 0 16 16" aria-hidden="true">
              <path
                d="M8 1.6l1.9 3.9 4.3.6-3.1 3 .7 4.3L8 11.4l-3.8 2 .7-4.3-3.1-3 4.3-.6z"
              />
            </svg>
            <span>{{
              starred ? t.repository.starred : t.repository.star
            }}</span>
            <span class="repo-star-count">{{ starCount }}</span>
          </button>
        </header>
        <p v-if="starError" class="repo-star-error" role="alert">
          {{ starError }}
        </p>

        <div class="repo-grid">
          <div class="repo-column">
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

            <section class="repo-panel" aria-labelledby="repo-storage-title">
              <div class="repo-panel-head">
                <h2 id="repo-storage-title" class="repo-panel-title">
                  {{ t.repository.storage }}
                </h2>
                <span v-if="dimensions.length" class="repo-storage-total">
                  {{ formatBytes(totalBytes) }}
                </span>
              </div>
              <p
                v-if="dimensions.length === 0"
                class="repo-description repo-description--empty"
              >
                {{ t.repository.noStorage }}
              </p>
              <dl v-else class="repo-meta">
                <div
                  v-for="dimension in sortedDimensions"
                  :key="dimension.dimension"
                >
                  <dt>
                    {{ t.repository.dimensionName(dimension.dimension) }}
                  </dt>
                  <dd>{{ formatBytes(dimension.bytes) }}</dd>
                </div>
              </dl>
            </section>
          </div>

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
              <div>
                <dt>{{ t.repository.stargazers }}</dt>
                <dd>
                  <RouterLink
                    :to="{
                      name: 'repository-stargazers',
                      params: { org: organization, repo: name },
                    }"
                  >
                    {{ starCount }}
                  </RouterLink>
                </dd>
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
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: clamp(1rem, 3vw, 2rem);
  padding-block-end: clamp(1.4rem, 3vw, 2.2rem);
  border-block-end: 1px solid var(--line-strong);
}

.repo-heading {
  min-width: 0;
}

.repo-star {
  display: inline-flex;
  flex: none;
  align-items: center;
  gap: 0.45rem;
  min-height: 42px;
  padding: 0.55rem 0.9rem;
  border: 1px solid var(--line-strong);
  background: var(--paper);
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0.04em;
  line-height: 1.4;
  text-transform: uppercase;
  cursor: pointer;
  transition:
    background-color 160ms ease,
    border-color 160ms ease,
    color 160ms ease;
}

.repo-star:hover:not(:disabled) {
  border-color: var(--ink);
}

.repo-star:disabled {
  cursor: progress;
  opacity: 0.7;
}

.repo-star--on {
  border-color: var(--ink);
  background: var(--ink);
  color: var(--paper);
}

.repo-star--on:hover:not(:disabled) {
  border-color: #333333;
  background: #333333;
}

.repo-star-icon {
  width: 14px;
  height: 14px;
  fill: none;
  stroke: currentColor;
  stroke-linecap: round;
  stroke-linejoin: round;
  stroke-width: 1.4;
}

.repo-star--on .repo-star-icon {
  fill: currentColor;
}

.repo-star-count {
  min-width: 1.5rem;
  padding-inline-start: 0.45rem;
  border-inline-start: 1px solid var(--line-strong);
  color: var(--ink-faint);
  text-align: end;
}

.repo-star--on .repo-star-count {
  border-inline-start-color: currentColor;
  color: inherit;
}

.repo-star-error {
  margin-block-start: 0.7rem;
  color: var(--accent-pink);
  font-size: 0.74rem;
  line-height: 1.7;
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

.repo-column {
  display: grid;
  align-content: start;
  gap: clamp(1.2rem, 2.5vw, 2rem);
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

.repo-storage-total {
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0.04em;
  line-height: 1.5;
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

@media (max-width: 620px) {
  .repo-header {
    align-items: flex-start;
    flex-wrap: wrap;
  }
}
</style>
