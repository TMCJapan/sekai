<script setup lang="ts">
import { computed, ref } from "vue";
import { RouterLink } from "vue-router";
import { ApiError } from "../../api";
import {
  ORGANIZATION_ERROR,
  type OrganizationDetail,
  type OrganizationSettingsMember,
} from "../../api-types";
import { useI18n } from "../../i18n";
import {
  ORGANIZATION_AVATAR_MAX_BYTES,
  isSupportedOrganizationAvatarType,
  removeOrganizationAvatar,
  updateOrganizationAvatar,
} from "../../organizations";

const { organization, members } = defineProps<{
  organization: OrganizationDetail;
  members: OrganizationSettingsMember[];
}>();
const emit = defineEmits<{ updated: [organization: OrganizationDetail] }>();

const { t } = useI18n();

const fileInput = ref<HTMLInputElement | null>(null);
const uploading = ref(false);
const removing = ref(false);
const actionError = ref<string | null>(null);
const notice = ref<string | null>(null);

const initial = computed(() => {
  const value = organization.name.trim();
  return value ? value.slice(0, 1).toUpperCase() : "?";
});
const busy = computed(() => uploading.value || removing.value);

function errorMessage(error: unknown): string {
  const messages = t.value.organizationSettings.general.avatar.errors;
  if (!(error instanceof ApiError)) {
    return messages.unknown;
  }
  switch (error.code) {
    case ORGANIZATION_ERROR.avatarTooLarge:
      return messages.tooLarge;
    case ORGANIZATION_ERROR.unsupportedAvatarType:
      return messages.unsupported;
    case ORGANIZATION_ERROR.invalidAvatar:
      return messages.invalid;
    case ORGANIZATION_ERROR.notMember:
      return messages.notMember;
    case ORGANIZATION_ERROR.unauthorized:
      return messages.unauthorized;
    case ORGANIZATION_ERROR.storage:
      return messages.storage;
    default:
      return messages.unknown;
  }
}

function chooseAvatar(): void {
  fileInput.value?.click();
}

async function onAvatarSelected(event: Event): Promise<void> {
  const input = event.target as HTMLInputElement;
  const file = input.files?.[0] ?? null;
  input.value = "";
  if (!file) {
    return;
  }
  actionError.value = null;
  notice.value = null;
  const messages = t.value.organizationSettings.general.avatar.errors;
  if (file.size === 0) {
    actionError.value = messages.required;
    return;
  }
  if (file.size > ORGANIZATION_AVATAR_MAX_BYTES) {
    actionError.value = messages.tooLarge;
    return;
  }
  if (!isSupportedOrganizationAvatarType(file.type)) {
    actionError.value = messages.unsupported;
    return;
  }
  uploading.value = true;
  try {
    const updated = await updateOrganizationAvatar(organization.name, file);
    emit("updated", updated);
    notice.value = t.value.organizationSettings.general.avatar.saved;
  } catch (error) {
    actionError.value = errorMessage(error);
  } finally {
    uploading.value = false;
  }
}

async function removeAvatar(): Promise<void> {
  if (busy.value) {
    return;
  }
  removing.value = true;
  actionError.value = null;
  notice.value = null;
  try {
    const updated = await removeOrganizationAvatar(organization.name);
    emit("updated", updated);
    notice.value = t.value.organizationSettings.general.avatar.removed;
  } catch (error) {
    actionError.value = errorMessage(error);
  } finally {
    removing.value = false;
  }
}
</script>

<template>
  <section class="settings-panel" aria-labelledby="org-general-title">
    <div class="settings-panel-head">
      <h2 id="org-general-title" class="settings-panel-title">
        {{ t.organizationSettings.general.title }}
      </h2>
      <p class="settings-panel-lead">
        {{ t.organizationSettings.general.lead }}
      </p>
    </div>

    <div class="settings-card auth-card">
      <div class="avatar-editor">
        <div
          class="org-avatar"
          :class="{ 'org-avatar--fallback': !organization.avatarUrl }"
          aria-hidden="true"
        >
          <img
            v-if="organization.avatarUrl"
            :src="organization.avatarUrl"
            alt=""
            width="84"
            height="84"
          />
          <span v-else>{{ initial }}</span>
        </div>
        <div class="avatar-controls">
          <p class="auth-card-label">
            {{ t.organizationSettings.general.avatar.label }}
          </p>
          <p class="form-hint">
            {{ t.organizationSettings.general.avatar.hint }}
          </p>
          <div class="settings-actions avatar-actions">
            <input
              id="organization-avatar"
              ref="fileInput"
              class="sr-only"
              type="file"
              accept="image/png,image/jpeg,image/gif,image/webp"
              :disabled="busy"
              @change="onAvatarSelected"
            />
            <button
              class="btn btn--solid"
              type="button"
              :disabled="busy"
              @click="chooseAvatar"
            >
              {{
                uploading
                  ? t.organizationSettings.general.avatar.uploading
                  : t.organizationSettings.general.avatar.choose
              }}
            </button>
            <button
              v-if="organization.avatarUrl"
              class="btn btn--ghost"
              type="button"
              :disabled="busy"
              @click="removeAvatar"
            >
              {{
                removing
                  ? t.organizationSettings.general.avatar.removing
                  : t.organizationSettings.general.avatar.remove
              }}
            </button>
          </div>
          <p
            v-if="notice"
            class="auth-alert avatar-alert auth-alert--ok"
            role="status"
          >
            {{ notice }}
          </p>
          <p v-if="actionError" class="auth-alert avatar-alert" role="alert">
            {{ actionError }}
          </p>
        </div>
      </div>

      <div class="avatar-divider"></div>

      <p class="auth-card-label">
        {{ t.organizationSettings.general.nameLabel }}
      </p>
      <p class="settings-name">{{ organization.name }}</p>
      <p class="form-hint">{{ t.organizationSettings.general.nameHint }}</p>

      <div class="settings-actions">
        <RouterLink
          class="btn btn--ghost"
          :to="{ name: 'organization', params: { org: organization.name } }"
        >
          {{ t.organizationSettings.general.publicPage }}
        </RouterLink>
        <RouterLink
          class="btn btn--solid"
          :to="{
            name: 'new-repo',
            query: { organization: organization.name },
          }"
        >
          {{ t.organizationSettings.general.createRepository }}
        </RouterLink>
      </div>
    </div>

    <div class="settings-card auth-card">
      <div class="settings-row">
        <span class="auth-card-label">
          {{ t.organizationSettings.membersTab }}
        </span>
        <span class="settings-count">
          {{ t.organizationSettings.general.memberCount(members.length) }}
        </span>
      </div>
      <p class="settings-note">
        {{ t.organizationSettings.general.manageNote }}
      </p>
    </div>
  </section>
</template>

<style scoped>
.settings-panel {
  margin-block-start: clamp(1.5rem, 3vw, 2.2rem);
}

.settings-panel-head {
  max-width: 44rem;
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

.avatar-editor {
  display: flex;
  align-items: flex-start;
  gap: 1rem;
}

.org-avatar {
  position: relative;
  display: flex;
  flex: none;
  width: 84px;
  height: 84px;
  align-items: center;
  justify-content: center;
  border: 1px solid var(--ink);
  background: var(--paper-3);
  overflow: hidden;
}

.org-avatar::after {
  position: absolute;
  inset-block-start: 0;
  inset-inline-end: 0;
  width: 10px;
  height: 10px;
  background: var(--accent-pink);
  content: "";
}

.org-avatar img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.org-avatar--fallback {
  background: var(--ink);
  color: var(--paper);
  font-family: var(--font-display);
  font-size: 1.8rem;
  font-weight: 600;
  line-height: 1;
}

.avatar-controls {
  min-width: 0;
  flex: 1;
}

.avatar-actions {
  margin-block-start: 0.75rem;
}

.avatar-alert {
  margin-block: 0.8rem 0;
}

.avatar-divider {
  margin-block: 1.35rem 1.1rem;
  border-block-start: 1px solid var(--line);
}

.settings-name {
  margin-block-start: 0.55rem;
  padding: 0.65rem 0.8rem;
  border: 1px solid var(--ink);
  background: var(--paper);
  font-family: var(--font-data);
  font-size: 0.92rem;
  font-weight: 600;
  line-height: 1.6;
  overflow-wrap: anywhere;
}

.settings-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 0.6rem;
  margin-block-start: 1.2rem;
}

.settings-row {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 1rem;
}

.settings-count {
  font-family: var(--font-data);
  font-size: 0.78rem;
  font-weight: 600;
  line-height: 1.5;
}

.settings-note {
  margin-block-start: 0.7rem;
  padding-block-start: 0.7rem;
  border-block-start: 1px solid var(--line);
  color: var(--ink-faint);
  font-size: 0.76rem;
  line-height: 1.8;
}

@media (max-width: 560px) {
  .avatar-editor {
    flex-wrap: wrap;
  }
}
</style>
