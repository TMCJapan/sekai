<script setup lang="ts">
import { useI18n } from "../i18n";

const { t } = useI18n();

const vizeUrl = "https://vizejs.dev";
</script>

<template>
  <footer class="site-footer">
    <div class="wrap">
      <div class="footer-grid">
        <div class="footer-brand">
          <div class="brand-row">
            <svg class="brand-mark" viewBox="0 0 24 24" aria-hidden="true">
              <rect x="1" y="1" width="10" height="10" class="mark-blue" />
              <rect x="13" y="1" width="10" height="10" class="mark-cyan" />
              <rect x="1" y="13" width="10" height="10" class="mark-purple" />
              <rect x="13" y="13" width="10" height="10" class="mark-pink" />
            </svg>
            <span class="brand-name">sekai</span>
          </div>
          <p class="footer-tagline">{{ t.footer.tagline }}</p>
        </div>

        <nav class="footer-links" aria-labelledby="footer-docs">
          <p id="footer-docs" class="footer-heading">
            {{ t.footer.docsHeading }}
          </p>
          <ul>
            <li v-for="link in t.footer.docs" :key="link.href">
              <a :href="link.href" target="_blank" rel="noreferrer">
                {{ link.label }}
              </a>
            </li>
          </ul>
        </nav>

        <nav class="footer-links" aria-labelledby="footer-project">
          <p id="footer-project" class="footer-heading">
            {{ t.footer.projectHeading }}
          </p>
          <ul>
            <li v-for="link in t.footer.project" :key="link.href">
              <a :href="link.href" target="_blank" rel="noreferrer">
                {{ link.label }}
              </a>
            </li>
          </ul>
        </nav>
      </div>

      <div class="footer-bottom">
        <p>{{ t.footer.copyright }}</p>
        <p class="built">
          {{ t.footer.built }}
          <span aria-hidden="true">/</span>
          <a :href="vizeUrl" target="_blank" rel="noreferrer">vizejs.dev</a>
        </p>
      </div>
    </div>
  </footer>
</template>

<style scoped>
.site-footer {
  padding-block: clamp(3rem, 6vw, 4.5rem) 2rem;
  border-block-start: 1px solid var(--line);
  background: var(--paper);
}

.footer-grid {
  display: grid;
  grid-template-columns: minmax(0, 1.6fr) minmax(0, 0.7fr) minmax(0, 0.7fr);
  gap: clamp(2rem, 6vw, 5rem);
}

.brand-row {
  display: flex;
  align-items: center;
  gap: 0.6rem;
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

.footer-tagline {
  margin-block-start: 0.9rem;
  color: var(--ink-soft);
  font-size: 0.88rem;
  line-height: 1.8;
}

.footer-heading {
  margin-block-end: 0.85rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.56rem;
  letter-spacing: 0.04em;
  line-height: 1.5;
}

.footer-links ul {
  display: flex;
  flex-direction: column;
  gap: 0.3rem;
}

.footer-links a {
  color: var(--ink-soft);
  font-size: 0.82rem;
  line-height: 1.7;
  text-decoration: none;
  transition: color 160ms ease;
}

.footer-links a:hover {
  color: var(--ink);
  text-decoration: underline;
  text-underline-offset: 3px;
}

.footer-bottom {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  justify-content: space-between;
  gap: 0.75rem 1.5rem;
  margin-block-start: clamp(2.5rem, 5vw, 4rem);
  padding-block-start: 1.2rem;
  border-block-start: 1px solid var(--line);
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.58rem;
  line-height: 1.6;
}

.built {
  display: flex;
  flex-wrap: wrap;
  gap: 0.3rem;
}

.built a {
  color: var(--ink-soft);
  text-decoration: none;
  border-bottom: 1px solid var(--line);
}

.built a:hover {
  color: var(--ink);
  border-color: var(--ink);
}

@media (max-width: 720px) {
  .footer-grid {
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    gap: 2rem;
  }

  .footer-brand {
    grid-column: 1 / -1;
  }
}

@media (max-width: 420px) {
  .footer-grid {
    grid-template-columns: minmax(0, 1fr);
  }

  .footer-bottom {
    flex-direction: column;
    align-items: flex-start;
  }
}
</style>
