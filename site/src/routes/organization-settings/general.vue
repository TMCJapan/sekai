<script setup lang="ts">
import { RouterLink } from "vue-router";
import type {
  OrganizationDetail,
  OrganizationSettingsMember,
} from "../../api-types";
import { useI18n } from "../../i18n";

const { organization, members } = defineProps<{
  organization: OrganizationDetail;
  members: OrganizationSettingsMember[];
}>();

const { t } = useI18n();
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
</style>
