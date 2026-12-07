<script setup lang="ts">
import { repoUrl } from "../../content";
import { useI18n } from "../../i18n";
import CopyLine from "./CopyLine.vue";

const { t } = useI18n();

const releasesUrl = `${repoUrl}/releases`;
const guideJaUrl = "https://tmcjapan.github.io/sekai/ja/";
const guideEnUrl = "https://tmcjapan.github.io/sekai/en/";
</script>

<template>
  <section id="install" class="section install" aria-labelledby="install-title">
    <div class="wrap">
      <div class="install-panel on-dark">
        <div class="install-lead">
          <h2 id="install-title">{{ t.install.heading }}</h2>
          <p class="install-intro">{{ t.install.intro }}</p>

          <div class="install-cargo">
            <p class="panel-label">{{ t.install.cargoLabel }}</p>
            <CopyLine :command="t.install.cargo" wrap />
          </div>

          <div class="releases">
            <div>
              <p class="panel-label">{{ t.install.releasesLabel }}</p>
              <p class="releases-body">{{ t.install.releasesBody }}</p>
            </div>
            <a
              class="releases-link"
              :href="releasesUrl"
              target="_blank"
              rel="noreferrer"
            >
              {{ t.install.releasesCta }}
              <svg viewBox="0 0 12 12" aria-hidden="true">
                <path d="M3 9 9 3M4.2 3H9v4.8" />
              </svg>
            </a>
          </div>
        </div>

        <div class="install-quickstart">
          <p class="panel-label">{{ t.install.quickstartLabel }}</p>
          <ol class="quick-list">
            <li v-for="(command, index) in t.install.quickstart" :key="command">
              <span class="quick-index">{{
                String(index + 1).padStart(2, "0")
              }}</span>
              <CopyLine :command="command" compact />
            </li>
          </ol>

          <p class="caution">
            <span class="caution-mark" aria-hidden="true">!</span>
            {{ t.install.caution }}
          </p>

          <div class="guide-links">
            <a :href="guideJaUrl" target="_blank" rel="noreferrer">
              {{ t.install.guideJa }}
            </a>
            <span aria-hidden="true">/</span>
            <a :href="guideEnUrl" target="_blank" rel="noreferrer">
              {{ t.install.guideEn }}
            </a>
          </div>
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.install {
  background: var(--paper);
}

.install-panel {
  position: relative;
  display: grid;
  grid-template-columns: minmax(0, 1.03fr) minmax(0, 0.97fr);
  gap: clamp(2.5rem, 6vw, 5rem);
  padding: clamp(1.6rem, 4vw, 3.3rem);
  border: 1px solid var(--ink);
  background-color: var(--ink);
  background-image:
    linear-gradient(rgba(255, 255, 255, 0.045) 1px, transparent 1px),
    linear-gradient(90deg, rgba(255, 255, 255, 0.045) 1px, transparent 1px);
  background-size: 48px 48px;
}

h2 {
  font-family: var(--font-display);
  font-size: clamp(2.4rem, 4.6vw, 3.8rem);
  font-weight: 600;
  letter-spacing: -0.012em;
  line-height: 1.22;
}

.install-intro {
  max-width: 28rem;
  margin-block-start: 1rem;
  color: var(--ink-soft);
  font-size: 0.94rem;
  line-height: 1.95;
}

.panel-label {
  margin-block-end: 0.5rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.55rem;
  letter-spacing: 0.04em;
  line-height: 1.5;
}

.install-cargo {
  margin-block-start: clamp(1.8rem, 4vw, 2.8rem);
}

.releases {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: 1.5rem;
  margin-block-start: 1.6rem;
  padding-block-start: 1.25rem;
  border-block-start: 1px solid var(--line);
}

.releases-body {
  max-width: 24rem;
  color: var(--ink-soft);
  font-size: 0.8rem;
  line-height: 1.8;
}

.releases-link {
  display: inline-flex;
  flex: none;
  align-items: center;
  gap: 0.35rem;
  padding-block-end: 1px;
  border-bottom: 1px solid var(--line-strong);
  color: var(--paper);
  font-size: 0.75rem;
  font-weight: 500;
  text-decoration: none;
  transition: border-color 160ms ease;
}

.releases-link:hover {
  border-color: var(--accent);
}

.releases-link svg {
  width: 10px;
  height: 10px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.4;
  stroke-linecap: square;
}

.install-quickstart {
  padding-inline-start: clamp(0rem, 3vw, 2.5rem);
  border-inline-start: 1px solid var(--line);
}

.quick-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.quick-list li {
  display: grid;
  grid-template-columns: 20px minmax(0, 1fr);
  align-items: center;
  gap: 0.4rem;
}

.quick-index {
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.54rem;
  line-height: 1;
}

.caution {
  display: flex;
  align-items: flex-start;
  gap: 0.6rem;
  margin-block-start: 1.6rem;
  padding: 10px 12px;
  border-inline-start: 2px solid var(--warning);
  background: color-mix(in srgb, var(--warning) 12%, transparent);
  color: var(--ink-soft);
  font-size: 0.74rem;
  line-height: 1.8;
}

.caution-mark {
  display: inline-flex;
  flex: none;
  align-items: center;
  justify-content: center;
  width: 15px;
  height: 15px;
  margin-block-start: 0.22rem;
  border: 1px solid var(--warning);
  color: var(--warning);
  font-family: var(--font-data);
  font-size: 0.55rem;
  line-height: 1;
}

.guide-links {
  display: flex;
  flex-wrap: wrap;
  gap: 0.35rem 0.7rem;
  margin-block-start: 1.8rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.62rem;
  line-height: 1.6;
}

.guide-links a {
  color: var(--paper);
  text-decoration: none;
  border-bottom: 1px solid var(--line);
  padding-bottom: 1px;
  transition: border-color 160ms ease;
}

.guide-links a:hover {
  border-color: var(--accent);
}

@media (max-width: 900px) {
  .install-panel {
    grid-template-columns: minmax(0, 1fr);
  }

  .install-quickstart {
    padding-block-start: 2rem;
    padding-inline-start: 0;
    border-block-start: 1px solid var(--line);
    border-inline-start: 0;
  }
}

@media (max-width: 520px) {
  .releases {
    flex-direction: column;
    align-items: flex-start;
  }

  .quick-list li {
    grid-template-columns: 16px minmax(0, 1fr);
  }
}
</style>
