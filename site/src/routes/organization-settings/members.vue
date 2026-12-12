<script setup lang="ts">
import { computed, ref } from "vue";
import { RouterLink } from "vue-router";
import { ApiError } from "../../api";
import {
  ORGANIZATION_ERROR,
  type OrganizationDetail,
  type OrganizationMemberCandidate,
  type OrganizationSettingsMember,
} from "../../api-types";
import { useAuth } from "../../auth";
import { useI18n } from "../../i18n";
import {
  addOrganizationMember,
  removeOrganizationMember,
  searchOrganizationMemberCandidates,
} from "../../organizations";

const { organization, members } = defineProps<{
  organization: OrganizationDetail;
  members: OrganizationSettingsMember[];
}>();
const emit = defineEmits<{ changed: [] }>();

const { t } = useI18n();
const { user } = useAuth();

const searchQuery = ref("");
const searchState = ref<"idle" | "loading" | "ready" | "error">("idle");
const candidates = ref<OrganizationMemberCandidate[]>([]);
const addingId = ref<string | null>(null);
const removingId = ref<string | null>(null);
const confirmingId = ref<string | null>(null);
const actionError = ref<string | null>(null);
const notice = ref<string | null>(null);

const currentUserId = computed(() => user.value?.id ?? null);

function initial(value: string): string {
  const trimmed = value.trim();
  return trimmed ? trimmed.slice(0, 1).toUpperCase() : "?";
}

function errorMessage(error: unknown): string {
  const messages = t.value.organizationSettings.members.errors;
  if (!(error instanceof ApiError)) {
    return messages.unknown;
  }
  switch (error.code) {
    case ORGANIZATION_ERROR.notMember:
      return messages.notMember;
    case ORGANIZATION_ERROR.userNotFound:
      return messages.userNotFound;
    case ORGANIZATION_ERROR.alreadyMember:
      return messages.alreadyMember;
    case ORGANIZATION_ERROR.memberNotFound:
      return messages.memberNotFound;
    case ORGANIZATION_ERROR.lastMember:
      return messages.lastMember;
    case ORGANIZATION_ERROR.invalidQuery:
      return messages.invalidQuery;
    case ORGANIZATION_ERROR.invalidUserId:
      return messages.invalidUserId;
    case ORGANIZATION_ERROR.storage:
      return messages.storage;
    case ORGANIZATION_ERROR.unauthorized:
      return messages.unauthorized;
    default:
      return messages.unknown;
  }
}

async function search(): Promise<void> {
  const query = searchQuery.value.trim();
  actionError.value = null;
  notice.value = null;
  confirmingId.value = null;

  if (!query) {
    candidates.value = [];
    searchState.value = "idle";
    return;
  }

  searchState.value = "loading";
  try {
    candidates.value = await searchOrganizationMemberCandidates(
      organization.name,
      query,
    );
    searchState.value = "ready";
  } catch (error) {
    actionError.value = errorMessage(error);
    searchState.value = "error";
  }
}

async function add(candidate: OrganizationMemberCandidate): Promise<void> {
  if (addingId.value) {
    return;
  }
  addingId.value = candidate.userId;
  actionError.value = null;
  notice.value = null;
  try {
    const member = await addOrganizationMember(
      organization.name,
      candidate.userId,
    );
    candidates.value = candidates.value.filter(
      (entry) => entry.userId !== candidate.userId,
    );
    if (candidates.value.length === 0) {
      searchState.value = "idle";
    }
    notice.value = t.value.organizationSettings.members.added(
      member.displayName,
    );
    emit("changed");
  } catch (error) {
    actionError.value = errorMessage(error);
    if (
      error instanceof ApiError &&
      error.code === ORGANIZATION_ERROR.alreadyMember
    ) {
      candidates.value = candidates.value.filter(
        (entry) => entry.userId !== candidate.userId,
      );
      if (candidates.value.length === 0) {
        searchState.value = "idle";
      }
      emit("changed");
    }
  } finally {
    addingId.value = null;
  }
}

async function remove(member: OrganizationSettingsMember): Promise<void> {
  if (removingId.value) {
    return;
  }
  removingId.value = member.userId;
  actionError.value = null;
  notice.value = null;
  try {
    await removeOrganizationMember(organization.name, member.userId);
    confirmingId.value = null;
    notice.value = t.value.organizationSettings.members.removed(
      member.displayName,
    );
    emit("changed");
  } catch (error) {
    actionError.value = errorMessage(error);
    if (
      error instanceof ApiError &&
      (error.code === ORGANIZATION_ERROR.lastMember ||
        error.code === ORGANIZATION_ERROR.memberNotFound)
    ) {
      confirmingId.value = null;
      emit("changed");
    }
  } finally {
    removingId.value = null;
  }
}
</script>

<template>
  <section class="settings-panel" aria-labelledby="org-members-title">
    <div class="settings-panel-head">
      <div class="settings-title-row">
        <h2 id="org-members-title" class="settings-panel-title">
          {{ t.organizationSettings.members.title }}
        </h2>
        <span class="settings-count">
          {{ t.organizationSettings.members.count(members.length) }}
        </span>
      </div>
      <p class="settings-panel-lead">
        {{ t.organizationSettings.members.lead }}
      </p>
    </div>

    <p v-if="notice" class="auth-alert auth-alert--ok" role="status">
      {{ notice }}
    </p>
    <p v-if="actionError" class="auth-alert" role="alert">
      {{ actionError }}
    </p>

    <div class="settings-card auth-card">
      <p class="auth-card-label">
        {{ t.organizationSettings.members.addTitle }}
      </p>
      <p class="auth-card-text">
        {{ t.organizationSettings.members.addBody }}
      </p>

      <form class="member-search" @submit.prevent="search">
        <label class="form-field-label" for="member-search">
          {{ t.organizationSettings.members.searchLabel }}
        </label>
        <div class="member-search-row">
          <input
            id="member-search"
            v-model="searchQuery"
            class="form-input"
            type="search"
            autocomplete="off"
            autocapitalize="none"
            spellcheck="false"
            :placeholder="t.organizationSettings.members.searchPlaceholder"
          />
          <button
            class="btn btn--solid member-search-submit"
            type="submit"
            :disabled="searchState === 'loading'"
          >
            {{
              searchState === "loading"
                ? t.organizationSettings.members.searching
                : t.organizationSettings.members.searchAction
            }}
          </button>
        </div>
        <p class="form-hint">
          {{ t.organizationSettings.members.searchHint }}
        </p>
      </form>

      <ul
        v-if="searchState === 'ready' && candidates.length > 0"
        class="candidate-list"
      >
        <li
          v-for="candidate in candidates"
          :key="candidate.userId"
          class="candidate-row"
        >
          <img
            v-if="candidate.avatarUrl"
            class="member-avatar"
            :src="candidate.avatarUrl"
            alt=""
            width="34"
            height="34"
            loading="lazy"
            referrerpolicy="no-referrer"
          />
          <span
            v-else
            class="member-avatar member-avatar--fallback"
            aria-hidden="true"
          >
            {{ initial(candidate.displayName) }}
          </span>
          <div class="candidate-body">
            <p class="member-name">{{ candidate.displayName }}</p>
            <p v-if="candidate.username" class="candidate-handle">
              @{{ candidate.username }}
            </p>
          </div>
          <button
            class="member-action"
            type="button"
            :disabled="addingId !== null"
            @click="add(candidate)"
          >
            {{
              addingId === candidate.userId
                ? t.organizationSettings.members.adding
                : t.organizationSettings.members.addAction
            }}
          </button>
        </li>
      </ul>
      <p
        v-else-if="searchState === 'ready'"
        class="settings-empty"
        role="status"
      >
        {{ t.organizationSettings.members.searchEmpty }}
      </p>
    </div>

    <ul class="member-list">
      <li v-for="member in members" :key="member.userId" class="member-row">
        <img
          v-if="member.avatarUrl"
          class="member-avatar"
          :src="member.avatarUrl"
          alt=""
          width="38"
          height="38"
          loading="lazy"
          referrerpolicy="no-referrer"
        />
        <span
          v-else
          class="member-avatar member-avatar--fallback"
          aria-hidden="true"
        >
          {{ initial(member.displayName) }}
        </span>
        <div class="member-body">
          <p class="member-name">
            <RouterLink
              class="member-name-link"
              :to="{ name: 'user', params: { id: member.userId } }"
            >
              {{ member.displayName }}
            </RouterLink>
            <span v-if="member.userId === currentUserId" class="member-you">
              {{ t.organizationSettings.members.you }}
            </span>
          </p>
        </div>

        <div class="member-actions">
          <template v-if="confirmingId === member.userId">
            <span class="member-confirm">
              {{
                t.organizationSettings.members.removeConfirm(member.displayName)
              }}
            </span>
            <button
              class="member-action member-action--danger"
              type="button"
              :disabled="removingId !== null"
              @click="remove(member)"
            >
              {{
                removingId === member.userId
                  ? t.organizationSettings.members.removing
                  : t.organizationSettings.members.removeAction
              }}
            </button>
            <button
              class="member-action"
              type="button"
              :disabled="removingId !== null"
              @click="confirmingId = null"
            >
              {{ t.organizationSettings.members.cancel }}
            </button>
          </template>
          <span v-else-if="members.length <= 1" class="member-locked">
            {{ t.organizationSettings.members.lastMember }}
          </span>
          <button
            v-else
            class="member-action"
            type="button"
            @click="confirmingId = member.userId"
          >
            {{ t.organizationSettings.members.remove }}
          </button>
        </div>
      </li>
    </ul>
    <p v-if="members.length === 0" class="settings-empty">
      {{ t.organizationSettings.members.empty }}
    </p>
  </section>
</template>

<style scoped>
.settings-panel {
  margin-block-start: clamp(1.5rem, 3vw, 2.2rem);
}

.settings-panel-head {
  max-width: 44rem;
}

.settings-title-row {
  display: flex;
  align-items: baseline;
  gap: 0.8rem;
}

.settings-panel-title {
  font-family: var(--font-display);
  font-size: clamp(1.35rem, 2.5vw, 1.75rem);
  font-weight: 600;
  line-height: 1.3;
}

.settings-panel-lead {
  margin-block-start: 0.45rem;
  color: var(--ink-soft);
  font-size: 0.84rem;
  line-height: 1.9;
}

.settings-card {
  margin-block-start: 1rem;
}

.settings-count {
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0.05em;
  line-height: 1.5;
  text-transform: uppercase;
}

.member-search {
  margin-block-start: 1.2rem;
}

.member-search-row {
  display: flex;
  gap: 0.6rem;
  margin-block-start: 0.4rem;
}

.member-search-row .form-input {
  min-width: 0;
}

.member-search-submit {
  flex: none;
  min-height: 44px;
}

.candidate-list {
  margin-block-start: 1rem;
  border-block-start: 1px solid var(--line);
}

.candidate-row {
  display: flex;
  align-items: center;
  gap: 0.7rem;
  padding-block: 0.7rem;
  border-block-end: 1px solid var(--line);
}

.candidate-body {
  min-width: 0;
}

.candidate-handle {
  margin-block-start: 0.1rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.62rem;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.member-list {
  margin-block-start: 1rem;
  border: 1px solid var(--ink);
  background: var(--paper-2);
}

.member-row {
  display: flex;
  align-items: center;
  gap: 0.75rem;
  padding: 0.8rem clamp(0.9rem, 2vw, 1.2rem);
  border-block-end: 1px solid var(--line);
}

.member-row:last-child {
  border-block-end: 0;
}

.member-avatar {
  flex: none;
  width: 38px;
  height: 38px;
  border: 1px solid var(--line-strong);
  border-radius: 50%;
  background: var(--paper-3);
  object-fit: cover;
}

.candidate-row .member-avatar {
  width: 34px;
  height: 34px;
}

.member-avatar--fallback {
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

.member-body {
  min-width: 0;
}

.member-name {
  font-size: 0.84rem;
  font-weight: 600;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.member-name-link {
  color: inherit;
  text-decoration: none;
}

.member-name-link:hover {
  color: var(--accent);
}

.member-you {
  display: inline-block;
  margin-inline-start: 0.35rem;
  padding: 0.02rem 0.3rem;
  border: 1px solid var(--line-strong);
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.5rem;
  letter-spacing: 0.05em;
  line-height: 1.4;
  text-transform: uppercase;
  vertical-align: 0.1em;
}

.member-actions {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  justify-content: flex-end;
  gap: 0.4rem;
  margin-inline-start: auto;
}

.member-confirm {
  color: var(--ink-soft);
  font-size: 0.68rem;
  line-height: 1.5;
}

.member-locked {
  max-width: 12rem;
  color: var(--ink-faint);
  font-size: 0.62rem;
  line-height: 1.5;
}

.member-action {
  padding: 0.3rem 0.55rem;
  border: 1px solid var(--line-strong);
  border-radius: 2px;
  background: transparent;
  font-family: var(--font-data);
  font-size: 0.58rem;
  letter-spacing: 0.04em;
  line-height: 1.4;
  text-transform: uppercase;
  cursor: pointer;
  transition:
    background-color 160ms ease,
    border-color 160ms ease,
    color 160ms ease;
}

.member-action:hover {
  border-color: var(--ink);
  background: var(--ink);
  color: var(--paper);
}

.member-action--danger {
  border-color: var(--redstone);
  color: var(--redstone);
}

.member-action--danger:hover {
  background: var(--redstone);
  color: var(--paper);
}

.member-action:disabled {
  opacity: 0.55;
  cursor: default;
}

.settings-empty {
  padding: 0.9rem 1rem;
  color: var(--ink-faint);
  font-size: 0.76rem;
  line-height: 1.8;
}

@media (max-width: 640px) {
  .member-row {
    align-items: flex-start;
    flex-wrap: wrap;
  }

  .member-actions {
    width: 100%;
    justify-content: flex-start;
    margin-inline-start: 3rem;
  }

  .member-confirm {
    flex-basis: 100%;
  }

  .member-search-row {
    flex-direction: column;
  }
}
</style>
