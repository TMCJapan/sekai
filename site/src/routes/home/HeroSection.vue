<script setup lang="ts">
import { repoUrl } from "../../content";
import { useI18n } from "../../i18n";
import WorldMap from "./WorldMap.vue";

const { t } = useI18n();
</script>

<template>
  <section id="top" class="hero">
    <div class="wrap hero-inner">
      <div class="hero-copy">
        <h1>
          <span class="title-line">{{ t.hero.titleLine }}</span>
        </h1>
        <p class="hero-lead">{{ t.hero.lead }}</p>
        <div class="hero-actions">
          <a class="btn btn--solid" href="#install">{{ t.hero.primaryCta }}</a>
          <a
            class="btn btn--ghost"
            :href="repoUrl"
            target="_blank"
            rel="noreferrer"
          >
            {{ t.hero.secondaryCta }}
            <svg viewBox="0 0 12 12" aria-hidden="true">
              <path d="M3 9 9 3M4.2 3H9v4.8" />
            </svg>
          </a>
        </div>
        <p class="hero-note">
          <span class="note-mark" aria-hidden="true"></span>
          {{ t.hero.note }}
        </p>
      </div>

      <WorldMap class="hero-plate" />
    </div>
  </section>
</template>

<style scoped>
.hero {
  position: relative;
  display: flex;
  align-items: center;
  min-height: calc(100svh - var(--header-height));
  overflow: clip;
  padding-block: clamp(3rem, 6vw, 5rem);
}

.hero::before {
  content: "";
  position: absolute;
  inset: 0;
  pointer-events: none;
  opacity: 0.55;
  background-image: radial-gradient(
    circle at center,
    rgba(0, 0, 0, 0.14) 1px,
    transparent 1.2px
  );
  background-size: 26px 26px;
  -webkit-mask-image: linear-gradient(to bottom, #000 0%, transparent 72%);
  mask-image: linear-gradient(to bottom, #000 0%, transparent 72%);
}

.hero-inner {
  position: relative;
  display: grid;
  grid-template-columns: minmax(0, 1.15fr) minmax(330px, 0.85fr);
  gap: clamp(2.5rem, 4.5vw, 4rem);
  align-items: center;
}

.hero-copy {
  min-width: 0;
}

h1 {
  font-family: var(--font-display);
  font-size: clamp(3.2rem, 6.6vw, 5.2rem);
  font-weight: 600;
  line-height: 1.08;
  letter-spacing: -0.01em;
}

.title-line {
  display: block;
  animation: rise 700ms cubic-bezier(0.2, 0.7, 0.2, 1) both;
}

.title-line--second {
  padding-inline-start: clamp(0.5rem, 1.6vw, 1.4rem);
  animation-delay: 80ms;
}

.hero-lead {
  max-width: 36rem;
  margin-block-start: clamp(1.6rem, 3vw, 2.3rem);
  color: var(--ink-soft);
  font-size: clamp(0.94rem, 1.1vw, 1.02rem);
  line-height: 2;
  animation: rise 700ms cubic-bezier(0.2, 0.7, 0.2, 1) 150ms both;
}

.hero-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 0.7rem;
  margin-block-start: 2rem;
  animation: rise 700ms cubic-bezier(0.2, 0.7, 0.2, 1) 220ms both;
}

.hero-actions svg {
  width: 12px;
  height: 12px;
  margin-inline-start: 0.15rem;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.4;
  stroke-linecap: square;
}

.hero-note {
  display: flex;
  align-items: center;
  gap: 0.55rem;
  margin-block-start: 1.5rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.64rem;
  letter-spacing: 0.03em;
  line-height: 1.6;
  animation: rise 700ms cubic-bezier(0.2, 0.7, 0.2, 1) 280ms both;
}

.note-mark {
  flex: none;
  width: 6px;
  height: 6px;
  background: var(--accent);
}

.hero-plate {
  animation: rise 800ms cubic-bezier(0.2, 0.7, 0.2, 1) 120ms both;
}

@keyframes rise {
  from {
    opacity: 0;
    translate: 0 18px;
  }
  to {
    opacity: 1;
    translate: 0 0;
  }
}

@media (max-width: 980px) {
  .hero-inner {
    grid-template-columns: minmax(0, 1fr);
  }

  .hero-copy {
    max-width: 42rem;
  }

  .hero-plate {
    width: min(100%, 560px);
    margin-inline: auto;
  }
}

@media (max-width: 480px) {
  h1 {
    font-size: clamp(2.75rem, 12vw, 3.4rem);
  }

  .hero-lead {
    line-height: 1.9;
  }
}
</style>
