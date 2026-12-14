<script setup>
import { computed, onBeforeUnmount } from "vue";
import { api } from "../../api";
import TamagotchiSprite from "../TamagotchiSprite.vue";

const props = defineProps({
  tile: { type: Object, required: true },
  state: { type: Object, default: null },
  touch: { type: Boolean, default: false },
});
const emit = defineEmits(["tap"]);

const view = computed(() => {
  const s = props.state && typeof props.state === "object" ? props.state : null;
  return { species: s?.species || "blob", stage: s?.stage || "egg", mood: s?.mood || "neutral", activity: s?.activity || "idle", poos: Number(s?.poos) || 0 };
});
const dead = computed(() => view.value.stage === "dead");
const stats = computed(() => {
  const s = props.state || {};
  return ["food", "fun", "rest", "clean"].map((key) => ({ key, value: Number.isFinite(+s[key]) ? Math.round(+s[key]) : 100 }));
});

let pressTimer = null, tapTimer = null, downY = 0, consumed = false;
const clearPending = () => { clearTimeout(pressTimer); clearTimeout(tapTimer); pressTimer = tapTimer = null; };
onBeforeUnmount(clearPending);
const runGesture = (name) => api.execButtonGesture(props.tile.id, name).catch((e) => console.warn("pet gesture failed", e));

function onPointerDown(e) {
  if (!props.touch) return;
  consumed = false; downY = e.clientY;
  pressTimer = setTimeout(() => { pressTimer = null; consumed = true; runGesture("long-press"); }, 500);
}
function onPointerUp(e) {
  if (!props.touch) return;
  clearTimeout(pressTimer); pressTimer = null;
  if (consumed || Math.abs(e.clientY - downY) > 8) return;
  if (tapTimer) { clearTimeout(tapTimer); tapTimer = null; consumed = true; runGesture("double-tap"); return; }
  tapTimer = setTimeout(() => { tapTimer = null; emit("tap"); }, 300);
}
</script>

<template>
  <div class="pet-tile" :class="{ dead }" @pointerdown="onPointerDown" @pointerup="onPointerUp">
    <div class="pet-screen" aria-hidden="true">
      <TamagotchiSprite v-bind="view" />
      <span v-if="dead" class="pet-rip">R.I.P.</span>
    </div>
    <div v-if="!dead" class="pet-bars">
      <span v-for="st in stats" :key="st.key" class="pet-bar" :title="st.key">
        <i class="fill" :class="{ low: st.value < 20 }" :style="{ width: Math.max(0, Math.min(100, st.value)) + '%' }"></i>
      </span>
    </div>
  </div>
</template>

<style scoped>
.pet-tile { position: absolute; inset: 0; display: flex; flex-direction: column; align-items: center; justify-content: flex-end; gap: 4px; padding: 8% 10% 6%; overflow: hidden; }
.pet-screen { position: relative; flex: 1; width: 78%; min-height: 0; display: flex; align-items: flex-end; justify-content: center; }
.pet-screen :deep(.tam-sprite) { width: 100%; }
.pet-rip { position: absolute; top: 6%; left: 50%; transform: translateX(-50%); font-size: clamp(10px, 16cqw, 18px); letter-spacing: 0.12em; color: rgba(255, 255, 255, 0.75); text-shadow: 0 1px 2px rgba(0, 0, 0, 0.4); }
.pet-bars { display: grid; grid-template-columns: repeat(4, 1fr); gap: 6%; width: 100%; }
.pet-bar { height: 7%; min-height: 4px; border-radius: 999px; background: rgba(0, 0, 0, 0.28); overflow: hidden; }
.pet-bar .fill { display: block; height: 100%; border-radius: 999px; background: #1abc9c; }
.pet-bar .fill.low { background: #f1c40f; }
</style>
