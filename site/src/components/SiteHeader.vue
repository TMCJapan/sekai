<script setup lang="ts">
import { repoUrl } from "../content";
import { useI18n } from "../i18n";

const { t, locale, setLocale } = useI18n();
</script>

<template>
  <a class="skip-link" href="#main">{{ t.ui.skipToContent }}</a>
  <header class="site-header">
    <div class="wrap header-inner">
      <a class="brand" href="#top" aria-label="sekai">
        <svg class="brand-mark" viewBox="0 0 24 24" aria-hidden="true">
          <rect x="1" y="1" width="10" height="10" class="mark-blue" />
          <rect x="13" y="1" width="10" height="10" class="mark-cyan" />
          <rect x="1" y="13" width="10" height="10" class="mark-purple" />
          <rect x="13" y="13" width="10" height="10" class="mark-pink" />
        </svg>
        <span class="brand-name">sekai</span>
      </a>

      <nav class="site-nav" :aria-label="t.ui.primaryNav">
        <a href="#feature">{{ t.nav.feature }}</a>
        <a href="#install">{{ t.nav.install }}</a>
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

  .brand-name {
    font-size: 1.35rem;
  }
}
</style>
