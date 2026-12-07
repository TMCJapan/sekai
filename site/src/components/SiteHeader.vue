<script setup lang="ts">
import { computed } from "vue";
import { RouterLink } from "vue-router";
import { useAuth } from "../auth";
import { repoUrl } from "../content";
import { useI18n } from "../i18n";

const { t, locale, setLocale } = useI18n();
const { user, ready } = useAuth();

const initial = computed(() => {
  const name = user.value?.displayName.trim() ?? "";
  return name ? name.slice(0, 1).toUpperCase() : "?";
});
</script>

<template>
  <a class="skip-link" href="#main">{{ t.ui.skipToContent }}</a>
  <header class="site-header">
    <div class="wrap header-inner">
      <RouterLink
        class="brand"
        :to="{ path: '/', hash: '#top' }"
        aria-label="sekai"
      >
        <svg class="brand-mark" viewBox="0 0 24 24" aria-hidden="true">
          <rect x="1" y="1" width="10" height="10" class="mark-blue" />
          <rect x="13" y="1" width="10" height="10" class="mark-cyan" />
          <rect x="1" y="13" width="10" height="10" class="mark-purple" />
          <rect x="13" y="13" width="10" height="10" class="mark-pink" />
        </svg>
        <span class="brand-name">sekai</span>
      </RouterLink>

      <nav class="site-nav" :aria-label="t.ui.primaryNav">
        <RouterLink :to="{ path: '/', hash: '#feature' }">
          {{ t.nav.feature }}
        </RouterLink>
        <RouterLink :to="{ path: '/', hash: '#install' }">
          {{ t.nav.install }}
        </RouterLink>
        <a class="nav-github" :href="repoUrl" target="_blank" rel="noreferrer">
          {{ t.nav.github }}
          <svg viewBox="0 0 12 12" aria-hidden="true">
            <path d="M3 9 9 3M4.2 3H9v4.8" />
          </svg>
        </a>
      </nav>

      <div class="locale-switch" role="group" :aria-label="t.ui.language">
        <button
          type="button"
          :aria-pressed="locale === 'ja'"
          :class="{ active: locale === 'ja' }"
          @click="setLocale('ja')"
        >
          JA
        </button>
        <span aria-hidden="true">/</span>
        <button
          type="button"
          :aria-pressed="locale === 'en'"
          :class="{ active: locale === 'en' }"
          @click="setLocale('en')"
        >
          EN
        </button>
      </div>

      <div class="header-auth">
        <RouterLink v-if="user" class="account-link" to="/account">
          <img
            v-if="user.avatarUrl"
            class="account-avatar"
            :src="user.avatarUrl"
            alt=""
            width="24"
            height="24"
            referrerpolicy="no-referrer"
          />
          <span
            v-else
            class="account-avatar account-avatar--fallback"
            aria-hidden="true"
          >
            {{ initial }}
          </span>
          <span class="account-name">{{ user.displayName }}</span>
        </RouterLink>
        <RouterLink v-else class="login-link" to="/login" :aria-busy="!ready">
          {{ t.auth.login }}
        </RouterLink>
      </div>
    </div>
  </header>
</template>

<style scoped>
.site-header {
  position: sticky;
  inset-block-start: 0;
  z-index: 20;
  background: var(--paper);
  border-bottom: 1px solid var(--line);
}

.header-inner {
  display: flex;
  align-items: center;
  gap: 2.2rem;
  min-height: var(--header-height);
}

.brand {
  display: inline-flex;
  align-items: center;
  gap: 0.6rem;
  padding-block: 0.4rem;
  color: var(--ink);
  text-decoration: none;
}

.brand-mark {
  width: 20px;
  height: 20px;
}

.mark-blue {
  fill: var(--accent);
}

.mark-cyan {
  fill: #00dfd8;
}

.mark-purple {
  fill: var(--accent-purple);
}

.mark-pink {
  fill: var(--accent-pink);
}

.brand-name {
  font-family: var(--font-display);
  font-size: 1.55rem;
  font-weight: 700;
  letter-spacing: 0.02em;
  line-height: 1;
}

.site-nav {
  display: flex;
  align-items: center;
  gap: clamp(1rem, 2.2vw, 1.8rem);
  margin-inline-start: auto;
  font-size: 0.82rem;
  font-weight: 500;
}

.site-nav a {
  padding-block: 0.5rem;
  color: var(--ink-soft);
  text-decoration: none;
  transition: color 160ms ease;
}

.site-nav a:hover {
  color: var(--ink);
}

.nav-github {
  display: inline-flex;
  align-items: center;
  gap: 0.35rem;
  color: var(--ink) !important;
  font-weight: 700;
}

.nav-github svg {
  width: 11px;
  height: 11px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.4;
  stroke-linecap: square;
}

.header-auth {
  display: flex;
  align-items: center;
  flex: none;
}

.login-link {
  display: inline-flex;
  align-items: center;
  min-height: 32px;
  padding: 0.35rem 0.7rem;
  border: 1px solid var(--line-strong);
  color: var(--ink);
  font-family: var(--font-data);
  font-size: 0.68rem;
  letter-spacing: 0.04em;
  line-height: 1.2;
  text-decoration: none;
  transition:
    background-color 160ms ease,
    border-color 160ms ease,
    color 160ms ease;
}

.login-link:hover {
  border-color: var(--ink);
  background: var(--ink);
  color: var(--paper);
}

.account-link {
  display: inline-flex;
  align-items: center;
  gap: 0.45rem;
  padding-block: 0.3rem;
  color: var(--ink);
  font-size: 0.75rem;
  font-weight: 600;
  line-height: 1.2;
  text-decoration: none;
}

.account-link:hover .account-name {
  text-decoration: underline;
  text-underline-offset: 3px;
}

.account-avatar {
  flex: none;
  width: 24px;
  height: 24px;
  border: 1px solid var(--line-strong);
  border-radius: 50%;
  background: var(--paper-3);
  object-fit: cover;
}

.account-avatar--fallback {
  display: flex;
  align-items: center;
  justify-content: center;
  border-color: var(--moss);
  background: var(--moss);
  color: var(--paper);
  font-family: var(--font-display);
  font-size: 0.65rem;
}

.account-name {
  max-width: 8rem;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.locale-switch {
  display: flex;
  align-items: baseline;
  gap: 0.25rem;
  font-family: var(--font-data);
  font-size: 0.68rem;
  line-height: 1;
  color: var(--ink-faint);
}

.locale-switch button {
  padding: 0.5rem 0.25rem;
  border: 0;
  background: transparent;
  font-family: inherit;
  font-size: inherit;
  letter-spacing: 0.06em;
  color: var(--ink-faint);
  cursor: pointer;
}

.locale-switch button:hover {
  color: var(--ink);
}

.locale-switch button.active {
  color: var(--ink);
  font-weight: 500;
  text-decoration: underline;
  text-underline-offset: 4px;
}

@media (max-width: 760px) {
  .site-nav a:not(.nav-github) {
    display: none;
  }

  .site-nav {
    margin-inline-start: auto;
  }

  .header-inner {
    gap: 1rem;
  }

  .account-name {
    display: none;
  }

  .brand-name {
    font-size: 1.35rem;
  }
}
</style>
