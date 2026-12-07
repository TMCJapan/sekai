<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "../../i18n";

const { t } = useI18n();

const BACKUPS = 5;
const WORLD_MB = 20 * 1024;
const DELTA_MB = 1;
const SCALE_MB = WORLD_MB * BACKUPS;
const FULL_GB = (WORLD_MB * BACKUPS) / 1024;

function widthFor(mb: number): string {
  return `${(mb / SCALE_MB) * 100}%`;
}

const baseWidth = widthFor(WORLD_MB);

const axisTicks = Array.from({ length: BACKUPS + 1 }, (_, index) => {
  const gb = (WORLD_MB / 1024) * index;
  return {
    left: `${(index / BACKUPS) * 100}%`,
    label: index === BACKUPS ? `${gb}GB` : `${gb}`,
  };
});

const rows = computed(() => {
  const diagram = t.value.thesis.diagram;
  const base = () => ({
    kind: "base",
    width: baseWidth,
    value: `${WORLD_MB / 1024}GB`,
  });
  const delta = () => ({
    kind: "delta",
    width: widthFor(DELTA_MB),
    value: null,
  });

  return [
    {
      key: "full",
      label: diagram.fullLabel,
      detail: diagram.fullDetail,
      total: `${FULL_GB}GB`,
      segments: Array.from({ length: BACKUPS }, base),
    },
    {
      key: "sekai",
      label: diagram.sekaiLabel,
      detail: diagram.sekaiDetail,
      total: null,
      segments: [base(), ...Array.from({ length: BACKUPS - 1 }, delta)],
    },
  ];
});

const description = computed(() =>
  t.value.thesis.diagram.description(FULL_GB, BACKUPS),
);
</script>

<template>
  <section class="thesis on-dark" aria-labelledby="thesis-title">
    <div class="wrap">
      <div class="thesis-head">
        <h2 id="thesis-title">
          <span
            v-for="(line, index) in t.thesis.headingLines"
            :key="line"
            class="thesis-line"
            :class="{
              'thesis-line--last': index === t.thesis.headingLines.length - 1,
            }"
          >
            {{ line }}
          </span>
        </h2>
        <p class="thesis-body">{{ t.thesis.body }}</p>
      </div>

      <figure
        class="storage"
        role="img"
        :aria-label="description"
        :style="{ '--base-width': baseWidth }"
      >
        <div class="storage-head">
          <span class="storage-mark" aria-hidden="true"></span>
          <span>{{ t.thesis.diagram.caption }}</span>
        </div>

        <div class="storage-chart">
          <div v-for="row in rows" :key="row.key" class="storage-row">
            <div class="storage-meta">
              <b>{{ row.label }}</b>
              <span>{{ row.detail }}</span>
            </div>

            <div class="storage-track">
              <div class="storage-bar">
                <span
                  v-for="(segment, index) in row.segments"
                  :key="index"
                  class="storage-seg"
                  :class="`storage-seg--${segment.kind}`"
                  :style="{ width: segment.width }"
                >
                  <em v-if="segment.value">{{ segment.value }}</em>
                </span>
              </div>
            </div>

            <div v-if="row.total" class="storage-total">
              <span>{{ t.thesis.diagram.total }}</span>
              <b>{{ row.total }}</b>
            </div>
          </div>

          <div class="storage-axis" aria-hidden="true">
            <span class="storage-gutter"></span>
            <div class="storage-scale">
              <span
                v-for="tick in axisTicks"
                :key="tick.left"
                class="storage-tick"
                :style="{ left: tick.left }"
              >
                <i></i>
                {{ tick.label }}
              </span>
            </div>
            <span class="storage-gutter"></span>
          </div>
        </div>
      </figure>
    </div>
  </section>
</template>

<style scoped>
.thesis {
  position: relative;
  padding-block: clamp(4.5rem, 9vw, 7.5rem);
  background-color: var(--ink);
  background-image:
    linear-gradient(rgba(255, 255, 255, 0.045) 1px, transparent 1px),
    linear-gradient(90deg, rgba(255, 255, 255, 0.045) 1px, transparent 1px);
  background-size: 48px 48px;
}

.thesis-head {
  display: grid;
  grid-template-columns: minmax(0, 1.05fr) minmax(0, 0.95fr);
  gap: clamp(2.5rem, 6vw, 6rem);
  align-items: end;
}

h2 {
  font-family: var(--font-display);
  font-size: clamp(2.2rem, 4.5vw, 3.4rem);
  font-weight: 600;
  letter-spacing: -0.005em;
  line-height: 1.4;
}

.thesis-line {
  display: block;
}

.thesis-line--last {
  padding-inline-start: 0.4em;
}

.thesis-body {
  max-width: 32rem;
  color: var(--ink-soft);
  font-size: 0.98rem;
  line-height: 2;
}

.storage {
  margin-block-start: clamp(3rem, 6vw, 5rem);
  padding-block-start: clamp(1.6rem, 3vw, 2.4rem);
  border-top: 1px solid var(--line);
}

.storage-head {
  display: flex;
  align-items: center;
  gap: 0.55rem;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0.04em;
  line-height: 1.5;
}

.storage-mark {
  flex: none;
  width: 6px;
  height: 6px;
  background: var(--accent);
}

.storage-chart {
  --meta-width: clamp(132px, 17vw, 184px);
  --total-width: 4.2rem;
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
  margin-block-start: clamp(1.2rem, 2.5vw, 1.8rem);
}

.storage-row,
.storage-axis {
  display: grid;
  grid-template-columns: var(--meta-width) minmax(0, 1fr) var(--total-width);
  align-items: center;
  gap: clamp(1rem, 2.4vw, 2rem);
}

.storage-meta {
  display: flex;
  flex-direction: column;
  gap: 0.15rem;
  min-width: 0;
}

.storage-meta b {
  color: var(--paper);
  font-size: 0.84rem;
  font-weight: 600;
  letter-spacing: 0.01em;
  line-height: 1.5;
}

.storage-meta span {
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.6rem;
  letter-spacing: 0.02em;
  line-height: 1.5;
  white-space: nowrap;
}

.storage-track {
  position: relative;
  min-width: 0;
  height: 38px;
  background-image: repeating-linear-gradient(
    to right,
    var(--line) 0 1px,
    transparent 1px var(--base-width)
  );
}

.storage-bar {
  display: flex;
  height: 100%;
}

.storage-seg {
  display: flex;
  flex: none;
  align-items: center;
  justify-content: center;
  min-width: 0;
  overflow: hidden;
  font-family: var(--font-data);
  font-size: 0.63rem;
  letter-spacing: 0.04em;
  line-height: 1;
}

.storage-seg + .storage-seg {
  border-inline-start: 1px solid var(--ink);
}

.storage-seg--base {
  background: #d4d4d4;
  color: var(--ink);
}

.storage-seg--delta {
  min-width: 5px;
  background: var(--accent);
}

.storage-seg em {
  font-style: normal;
  opacity: 0.88;
}

.storage-total {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  font-family: var(--font-data);
  line-height: 1.2;
}

.storage-total span {
  color: var(--ink-faint);
  font-size: 0.56rem;
  letter-spacing: 0.05em;
}

.storage-total b {
  color: var(--paper);
  font-size: clamp(0.95rem, 1.4vw, 1.1rem);
  font-weight: 500;
  letter-spacing: 0.01em;
}

.storage-axis {
  align-items: start;
}

.storage-scale {
  position: relative;
  height: 1.35rem;
}

.storage-tick {
  position: absolute;
  inset-block-start: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 0.2rem;
  translate: -50% 0;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.56rem;
  letter-spacing: 0.03em;
  line-height: 1;
  white-space: nowrap;
}

.storage-tick:first-child {
  align-items: flex-start;
  translate: 0 0;
}

.storage-tick:last-child {
  align-items: flex-end;
  translate: -100% 0;
}

.storage-tick i {
  width: 1px;
  height: 4px;
  background: var(--line-strong);
}

@media (max-width: 900px) {
  .thesis-head {
    grid-template-columns: minmax(0, 1fr);
    gap: 1.5rem;
  }

  .storage-chart {
    --meta-width: 148px;
  }
}

@media (max-width: 680px) {
  .storage-chart {
    gap: 1rem;
  }

  .storage-row {
    grid-template-columns: minmax(0, 1fr) auto;
    gap: 0.45rem 1rem;
    align-items: end;
  }

  .storage-meta {
    grid-column: 1;
    grid-row: 1;
    flex-direction: row;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 0.1rem 0.6rem;
  }

  .storage-track {
    grid-column: 1 / -1;
    grid-row: 2;
  }

  .storage-total {
    grid-column: 2;
    grid-row: 1;
    flex-direction: row;
    align-items: baseline;
    gap: 0.35rem;
  }

  .storage-axis {
    grid-template-columns: minmax(0, 1fr);
    gap: 0;
    margin-block-start: 0.2rem;
  }

  .storage-gutter {
    display: none;
  }
}
</style>
