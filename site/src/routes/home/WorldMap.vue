<script setup lang="ts">
import { computed, ref } from "vue";
import {
  commits,
  chunkDigest,
  mapAt,
  terrainColor,
  WORLD_SIZE,
} from "../../world";
import { useI18n } from "../../i18n";

const { t } = useI18n();

const selected = ref(commits.length - 1);
const hovered = ref<number | null>(null);

const maps = commits.map((_, commitIndex) => {
  const map = mapAt(commitIndex);
  return map.map((terrain, cellIndex) => ({
    terrain,
    color: terrainColor(
      terrain,
      cellIndex % WORLD_SIZE,
      Math.floor(cellIndex / WORLD_SIZE),
    ),
  }));
});

const selectedMap = computed(
  () => maps[selected.value] ?? maps[maps.length - 1],
);

const changed = computed(() => {
  const changes = commits[selected.value]?.changes ?? [];
  return new Set(changes.map((cell) => cell.z * WORLD_SIZE + cell.x));
});

const changedCount = computed(
  () => commits[selected.value]?.changes.length ?? 0,
);
const reusedCount = computed(
  () => WORLD_SIZE * WORLD_SIZE - changedCount.value,
);

const hoveredCell = computed(() => {
  if (hovered.value === null) {
    return null;
  }
  const cell = selectedMap.value?.[hovered.value];
  if (!cell) {
    return null;
  }
  const x = hovered.value % WORLD_SIZE;
  const z = Math.floor(hovered.value / WORLD_SIZE);
  return {
    x,
    z,
    digest: chunkDigest(cell.terrain),
    changed: changed.value.has(hovered.value),
  };
});

const summary = computed(() =>
  t.value.hero.plate.summary(changedCount.value, reusedCount.value),
);

function formatNumber(value: number): string {
  return value.toLocaleString("en-US");
}

function inspectAt(event: Event): void {
  const target = event.target;
  if (!(target instanceof HTMLElement)) {
    return;
  }
  const cell = target.closest<HTMLElement>("[data-chunk]");
  const raw = cell?.dataset.chunk;
  if (raw === undefined) {
    return;
  }
  const index = Number(raw);
  if (Number.isInteger(index)) {
    hovered.value = index;
  }
}

function onPointerMove(event: PointerEvent): void {
  if (event.pointerType !== "touch") {
    inspectAt(event);
  }
}
</script>

<template>
  <figure class="world-plate">
    <div class="plate-head">
      <div>
        <p class="plate-title">{{ t.hero.plate.title }}</p>
        <p class="plate-file">{{ t.hero.plate.file }}</p>
      </div>
      <span class="plate-demo">{{ t.hero.plate.demo }}</span>
    </div>

    <div class="map-frame">
      <div
        class="map-grid"
        aria-hidden="true"
        @pointermove="onPointerMove"
        @pointerleave="hovered = null"
        @click="inspectAt"
      >
        <span
          v-for="(cell, index) in selectedMap"
          :key="index"
          class="map-cell"
          :class="{ 'is-changed': changed.has(index) }"
          :style="{ backgroundColor: cell.color }"
          :data-chunk="index"
        ></span>
      </div>
      <span class="plate-vertical" aria-hidden="true">
        {{ t.hero.plate.vertical }}
      </span>
    </div>

    <div class="plate-readout">
      <template v-if="hoveredCell">
        <span class="readout-coord">
          {{ t.hero.plate.title }} {{ hoveredCell.x }}, {{ hoveredCell.z }}
        </span>
        <span class="readout-hash">#{{ hoveredCell.digest }}</span>
        <span
          class="readout-tag"
          :class="{ 'is-changed': hoveredCell.changed }"
        >
          {{
            hoveredCell.changed ? t.hero.plate.changedTag : t.hero.plate.sharedTag
          }}
        </span>
      </template>
      <span v-else class="readout-idle">{{ t.hero.plate.idle }}</span>
    </div>

    <div class="plate-legend">
      <span class="legend-item">
        <i class="swatch swatch--new" aria-hidden="true"></i>
        {{ t.hero.plate.changedTag }}
      </span>
      <span class="legend-item">
        <i class="swatch swatch--shared" aria-hidden="true"></i>
        {{ t.hero.plate.sharedTag }}
      </span>
      <span class="legend-count" aria-live="polite" aria-atomic="true">
        {{ formatNumber(changedCount) }} {{ t.hero.plate.newLabel }} /
        {{ formatNumber(reusedCount) }} {{ t.hero.plate.reusedLabel }}
      </span>
    </div>

    <div class="plate-commits">
      <p class="commits-label">{{ t.hero.plate.commitPickerLabel }}</p>
      <ol class="commit-list">
        <li v-for="(commit, index) in commits" :key="commit.hash">
          <button
            type="button"
            :aria-pressed="selected === index"
            :class="{ selected: selected === index }"
            @click="selected = index"
          >
            <span class="commit-top">
              <span class="commit-hash">{{ commit.hash }}</span>
              <span v-if="index === commits.length - 1" class="commit-head">
                {{ t.hero.plate.head }}
              </span>
            </span>
            <span class="commit-name">{{ t.hero.commits[index] }}</span>
            <span class="commit-time">{{ commit.time }}</span>
          </button>
        </li>
      </ol>
    </div>

    <figcaption class="sr-only">{{ summary }}</figcaption>
  </figure>
</template>

<style scoped>
.world-plate {
  position: relative;
  margin: 0;
  border: 1px solid var(--line-strong);
  background: var(--paper);
  box-shadow:
    0 1px 2px rgba(0, 0, 0, 0.04),
    0 12px 32px -8px rgba(0, 0, 0, 0.12);
}

.plate-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 1rem;
  padding: 13px 15px 11px;
  border-bottom: 1px solid var(--line);
}

.plate-title {
  font-family: var(--font-data);
  font-size: 0.74rem;
  font-weight: 500;
  letter-spacing: 0.05em;
  line-height: 1.3;
}

.plate-file {
  margin-block-start: 2px;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.56rem;
  letter-spacing: 0.02em;
  line-height: 1.4;
}

.plate-demo {
  flex: none;
  padding: 2px 6px;
  border: 1px solid var(--line-strong);
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.52rem;
  letter-spacing: 0.08em;
  line-height: 1.4;
}

.map-frame {
  position: relative;
  padding: 12px;
}

.map-grid {
  display: grid;
  grid-template-columns: repeat(32, minmax(0, 1fr));
  gap: 1px;
  padding: 1px;
  aspect-ratio: 1;
  background: rgba(0, 0, 0, 0.12);
}

.map-cell {
  position: relative;
  display: block;
  aspect-ratio: 1;
  transition: background-color 420ms ease;
}

.map-cell:hover {
  z-index: 3;
  outline: 2px solid var(--ink);
  outline-offset: -2px;
  filter: brightness(1.08);
}

.map-cell.is-changed::after {
  content: "";
  position: absolute;
  inset: 0;
  border: 2px solid var(--accent);
  background: color-mix(in srgb, var(--accent) 18%, transparent);
  box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.55);
  pointer-events: none;
}

.plate-vertical {
  position: absolute;
  top: 50%;
  right: -1.55rem;
  translate: 0 -50%;
  color: var(--ink-faint);
  font-family: var(--font-display);
  font-size: 0.68rem;
  letter-spacing: 0.3em;
  line-height: 1;
  white-space: nowrap;
  writing-mode: vertical-rl;
}

.plate-readout {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.25rem 0.7rem;
  min-height: 42px;
  padding: 9px 15px;
  border-top: 1px solid var(--line);
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.6rem;
  line-height: 1.5;
}

.readout-coord {
  color: var(--ink);
}

.readout-hash {
  color: var(--ink-soft);
}

.readout-tag {
  margin-inline-start: auto;
  padding: 1px 6px;
  border: 1px solid var(--line);
  font-size: 0.52rem;
  letter-spacing: 0.02em;
}

.readout-tag.is-changed {
  border-color: var(--accent);
  color: var(--accent);
}

.readout-idle {
  opacity: 0.9;
}

.plate-legend {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.3rem 0.95rem;
  padding: 0 15px 12px;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.55rem;
  line-height: 1.5;
}

.legend-item {
  display: inline-flex;
  align-items: center;
  gap: 0.38rem;
}

.swatch {
  flex: none;
  width: 8px;
  height: 8px;
}

.swatch--new {
  border: 2px solid var(--accent);
}

.swatch--shared {
  background: #a3a3a3;
}

.legend-count {
  margin-inline-start: auto;
  color: var(--ink-soft);
}

.plate-commits {
  padding: 11px 15px 14px;
  border-top: 1px solid var(--line);
}

.commits-label {
  margin-block-end: 7px;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.55rem;
  letter-spacing: 0.03em;
  line-height: 1.4;
}

.commit-list {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 6px;
}

.commit-list button {
  display: flex;
  flex-direction: column;
  gap: 3px;
  width: 100%;
  min-height: 66px;
  padding: 7px 8px;
  border: 1px solid var(--line);
  background: transparent;
  text-align: start;
  cursor: pointer;
  transition:
    background-color 170ms ease,
    border-color 170ms ease,
    color 170ms ease;
}

.commit-list button:hover {
  border-color: var(--line-strong);
}

.commit-list button.selected {
  background: var(--ink);
  border-color: var(--ink);
  color: var(--paper);
}

.commit-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 4px;
}

.commit-hash {
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.56rem;
  line-height: 1.3;
}

.selected .commit-hash {
  color: var(--accent-on-dark);
}

.commit-head {
  padding: 1px 3px;
  border: 1px solid var(--line-strong);
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.44rem;
  letter-spacing: 0.05em;
  line-height: 1.3;
}

.selected .commit-head {
  border-color: rgba(255, 255, 255, 0.45);
  color: var(--accent-on-dark);
}

.commit-name {
  font-size: 0.68rem;
  font-weight: 700;
  line-height: 1.35;
}

.commit-time {
  margin-block-start: auto;
  color: var(--ink-faint);
  font-family: var(--font-data);
  font-size: 0.52rem;
  line-height: 1.3;
}

.selected .commit-time {
  color: rgba(255, 255, 255, 0.62);
}

@media (max-width: 1180px) {
  .plate-vertical {
    display: none;
  }
}

@media (max-width: 420px) {
  .commit-list button {
    min-height: 60px;
    padding-inline: 6px;
  }

  .commit-name {
    font-size: 0.62rem;
  }

  .legend-count {
    margin-inline-start: 0;
  }
}
</style>
