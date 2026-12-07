<script setup lang="ts">
import { repoUrl } from "../../content";
import { useI18n } from "../../i18n";

const { t } = useI18n();
</script>

<template>
  <section id="feature" class="section feature" aria-labelledby="feature-title">
    <div class="wrap">
      <div class="feature-grid">
        <aside class="feature-aside">
          <h2 id="feature-title">{{ t.feature.heading }}</h2>
          <p class="feature-intro">{{ t.feature.intro }}</p>
          <a
            class="text-link feature-link"
            :href="`${repoUrl}/blob/main/ARCHITECTURE.md`"
            target="_blank"
            rel="noreferrer"
          >
            {{ t.feature.link }}
            <svg viewBox="0 0 12 12" aria-hidden="true">
              <path d="M3 9 9 3M4.2 3H9v4.8" />
            </svg>
          </a>
        </aside>

        <div class="feature-list">
          <article
            v-for="(item, index) in t.feature.items"
            :key="item.title"
            class="feature-item"
            :class="`tone-${index}`"
          >
            <span class="item-mark" aria-hidden="true"></span>
            <div class="item-copy">
              <h3>{{ item.title }}</h3>
              <p class="item-body">{{ item.body }}</p>
              <p class="item-detail">{{ item.detail }}</p>
            </div>
          </article>
        </div>
      </div>

      <p class="feature-foot">
        <span class="foot-mark" aria-hidden="true"></span>
        {{ t.feature.footnote }}
      </p>
    </div>
  </section>
</template>

<style scoped>
.feature {
  background: var(--paper-2);
}

.feature-grid {
  display: grid;
  grid-template-columns: minmax(0, 0.8fr) minmax(0, 1.2fr);
  gap: clamp(3rem, 7vw, 7rem);
  align-items: start;
}

.feature-aside {
  position: sticky;
  inset-block-start: 118px;
}

h2 {
  font-family: var(--font-display);
  font-size: clamp(2.2rem, 4.4vw, 3.5rem);
  font-weight: 600;
  letter-spacing: -0.01em;
  line-height: 1.25;
}

.feature-intro {
  max-width: 24rem;
  margin-block-start: 1.5rem;
  color: var(--ink-soft);
  font-size: 0.94rem;
  line-height: 1.95;
}

.feature-link {
  display: inline-flex;
  align-items: center;
  gap: 0.35rem;
  margin-block-start: 1.6rem;
  font-size: 0.8rem;
  font-weight: 500;
}

.feature-link svg {
  width: 10px;
  height: 10px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.4;
  stroke-linecap: square;
}

.feature-list {
  border-block-start: 1px solid var(--line-strong);
}

.feature-item {
  --item-tone: var(--accent);
  display: grid;
  grid-template-columns: 22px minmax(0, 1fr);
  gap: 0.8rem;
  padding-block: 2rem;
  border-block-end: 1px solid var(--line);
}

.feature-item.tone-1 {
  --item-tone: var(--accent-purple);
}

.feature-item.tone-2 {
  --item-tone: var(--accent-pink);
}

.item-mark {
  width: 8px;
  height: 8px;
  margin-block-start: 0.65rem;
  background: var(--item-tone);
}

.item-copy {
  min-width: 0;
}

h3 {
  font-family: var(--font-display);
  font-size: clamp(1.25rem, 1.8vw, 1.5rem);
  font-weight: 600;
  letter-spacing: -0.005em;
  line-height: 1.5;
}

.item-body {
  max-width: 35rem;
  margin-block-start: 0.7rem;
  color: var(--ink-soft);
  font-size: 0.93rem;
  line-height: 1.95;
}

.item-detail {
  display: inline-block;
  max-width: 100%;
  margin-block-start: 1rem;
  padding: 0.28rem 0.65rem;
  border-inline-start: 2px solid var(--item-tone);
  background: var(--paper);
  color: var(--ink-soft);
  font-family: var(--font-data);
  font-size: 0.64rem;
  line-height: 1.6;
  overflow-wrap: anywhere;
}

.feature-foot {
  display: flex;
  align-items: flex-start;
  gap: 0.55rem;
  margin-block-start: clamp(2.5rem, 5vw, 4rem);
  padding-block-start: 1.2rem;
  border-block-start: 1px solid var(--line);
  color: var(--ink-faint);
  font-size: 0.76rem;
  line-height: 1.7;
}

.foot-mark {
  flex: none;
  width: 6px;
  height: 6px;
  margin-block-start: 0.55rem;
  background: var(--paper-3);
  box-shadow: inset 0 0 0 1px var(--line-strong);
}

@media (max-width: 860px) {
  .feature-grid {
    grid-template-columns: minmax(0, 1fr);
    gap: 2.5rem;
  }

  .feature-aside {
    position: static;
  }

  .feature-intro {
    max-width: 36rem;
  }
}

@media (max-width: 480px) {
  .feature-item {
    grid-template-columns: 16px minmax(0, 1fr);
    gap: 0.6rem;
  }
}
</style>
