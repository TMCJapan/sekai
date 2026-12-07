<script setup lang="ts">
import { onBeforeUnmount, ref } from "vue";
import { useI18n } from "../../i18n";

const props = withDefaults(
  defineProps<{
    command: string;
    compact?: boolean;
    wrap?: boolean;
  }>(),
  { compact: false, wrap: false },
);

const { t } = useI18n();
const copied = ref(false);
let reset: number | undefined;

async function writeClipboard(text: string): Promise<void> {
  if (navigator.clipboard?.writeText) {
    await navigator.clipboard.writeText(text);
    return;
  }

  const area = document.createElement("textarea");
  area.value = text;
  area.setAttribute("readonly", "");
  area.style.position = "fixed";
  area.style.opacity = "0";
  document.body.appendChild(area);
  area.select();
  const copied = document.execCommand("copy");
  area.remove();
  if (!copied) {
    throw new Error("clipboard copy failed");
  }
}

async function copy(): Promise<void> {
  try {
    await writeClipboard(props.command);
    copied.value = true;
    window.clearTimeout(reset);
    reset = window.setTimeout(() => {
      copied.value = false;
    }, 1600);
  } catch {
    copied.value = false;
  }
}

onBeforeUnmount(() => {
  window.clearTimeout(reset);
});
</script>

<template>
  <div
    class="copy-line"
    :class="{ 'copy-line--compact': compact, 'copy-line--wrap': wrap }"
  >
    <code>
      <span class="prompt" aria-hidden="true">$</span>
      <span class="cmd">{{ command }}</span>
    </code>
    <button
      type="button"
      :aria-label="`${copied ? t.ui.copied : t.ui.copy}: ${command}`"
      @click="copy"
    >
      <span aria-live="polite">{{ copied ? t.ui.copied : t.ui.copy }}</span>
    </button>
  </div>
</template>

<style scoped>
.copy-line {
  display: flex;
  align-items: stretch;
  min-width: 0;
  border: 1px solid color-mix(in srgb, currentColor 22%, transparent);
  background: color-mix(in srgb, currentColor 4%, transparent);
  border-radius: 2px;
}

.copy-line code {
  display: flex;
  flex: 1;
  align-items: baseline;
  gap: 0.6rem;
  min-width: 0;
  padding: 0.68rem 0.85rem;
  overflow-x: auto;
  font-family: var(--font-data);
  font-size: 0.76rem;
  line-height: 1.5;
  white-space: nowrap;
  scrollbar-width: thin;
}

.prompt {
  flex: none;
  color: var(--cmd-prompt, var(--accent));
  user-select: none;
}

.cmd {
  min-width: 0;
}

.copy-line button {
  flex: none;
  min-width: 72px;
  padding: 0 0.8rem;
  border: 0;
  border-left: 1px solid color-mix(in srgb, currentColor 18%, transparent);
  background: transparent;
  font-family: var(--font-data);
  font-size: 0.62rem;
  letter-spacing: 0.04em;
  cursor: pointer;
  transition: background-color 160ms ease;
}

.copy-line button:hover {
  background: color-mix(in srgb, currentColor 10%, transparent);
}

.copy-line--compact code {
  padding-block: 0.5rem;
  font-size: 0.72rem;
}

.copy-line--wrap code {
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

@media (max-width: 520px) {
  .copy-line code {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: 0.7rem;
  }

  .copy-line button {
    min-width: 60px;
    padding-inline: 0.55rem;
    font-size: 0.58rem;
  }
}
</style>
