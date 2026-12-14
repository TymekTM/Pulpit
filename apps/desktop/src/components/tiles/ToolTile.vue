<script setup>
import { computed, onBeforeUnmount, ref, watchEffect } from "vue";
import { api } from "../../api";
import { i18n, t } from "../../i18n";
import { windowVisible } from "../../statusMedia";

const props = defineProps({
  tile: { type: Object, required: true },
  cmd: { type: Object, default: () => ({}) },
  state: { type: Object, default: null },
  touch: { type: Boolean, default: false },
  titleColor: { type: String, default: "#ffffff" },
});
const emit = defineEmits(["tap"]);

const kind = computed(() => String(props.tile.type || ""));
const nowTick = ref(Date.now());

function elapsedTotalMs(state, now = nowTick.value) {
  if (!state) return 0;
  return Number(state.elapsedMs || 0) + (state.running ? Math.max(0, now - Number(state.startedAtMs || 0)) : 0);
}

function nextTickDelay(now) {
  if (kind.value === "tool-clock") return 1000 - (now % 1000) + 8;
  const val = kind.value === "tool-timer" ? Math.max(0, Number(props.state?.durationMs || 0) - elapsedTotalMs(props.state, now)) : elapsedTotalMs(props.state, now);
  const phase = val % 1000;
  return (kind.value === "tool-timer" ? phase || 1000 : 1000 - phase) + 8;
}

watchEffect((onCleanup) => {
  if ((kind.value !== "tool-clock" && props.state?.running !== true) || !windowVisible.value) return;
  nowTick.value = Date.now();
  let id = null;
  const schedule = () => {
    const now = Date.now();
    if (kind.value === "tool-timer" && Number(props.state?.durationMs || 0) - elapsedTotalMs(props.state, now) <= 0) return;
    id = setTimeout(() => { nowTick.value = Date.now(); schedule(); }, nextTickDelay(now));
  };
  schedule();
  onCleanup(() => clearTimeout(id));
});

function parseDuration(raw) {
  const parts = String(raw ?? "").split(":").map((p) => p.trim());
  if (!parts[0]) return 300000;
  const n = parts.map(Number);
  if (n.some((x) => !Number.isFinite(x) || x < 0)) return 300000;
  const s = n.length === 3 ? n[0] * 3600 + n[1] * 60 + n[2] : n.length === 2 ? n[0] * 60 + n[1] : n[0];
  return Math.round(s * 1000);
}

const timerRemainingMs = computed(() => (!props.state ? parseDuration(props.cmd.duration) : props.state.finished ? 0 : Math.max(0, Number(props.state.durationMs || 0) - elapsedTotalMs(props.state))));
const timerFinished = computed(() => Boolean(props.state && (props.state.finished === true || (props.state.running === true && timerRemainingMs.value <= 0))));
const stopwatchElapsedMs = computed(() => elapsedTotalMs(props.state));
const counterCount = computed(() => (props.state && Number.isFinite(Number(props.state.count)) ? Number(props.state.count) : Number(props.cmd.start_value ?? 0) || 0));

const clockSeconds = computed(() => props.cmd.seconds === "yes");
const clockShowDate = computed(() => props.cmd.date === "yes");
const clockLocale = computed(() => i18n.global.locale.value);
const clockZone = computed(() => {
  const tz = String(props.cmd.timezone || "").trim();
  if (!tz) return null;
  try { new Intl.DateTimeFormat("pl", { timeZone: tz }); return tz; } catch { return null; }
});

const timerStatus = computed(() => t(timerFinished.value ? "FINISHED!" : props.state?.running ? "Running" : Number(props.state?.elapsedMs || 0) > 0 ? "Paused" : "Ready"));
const stopwatchStatus = computed(() => (props.state?.running ? t("Running") : stopwatchElapsedMs.value > 0 ? t("Paused") : "00:00"));
const counterLabel = computed(() => String(props.cmd.label || "").trim() || props.tile.title || t("Counter"));

const clockTimeFmt = computed(() => new Intl.DateTimeFormat(clockLocale.value, { hour: "2-digit", minute: "2-digit", hour12: props.cmd.format === "12h", ...(clockSeconds.value ? { second: "2-digit" } : {}), ...(clockZone.value ? { timeZone: clockZone.value } : {}) }));
const clockDateFmt = computed(() => new Intl.DateTimeFormat(clockLocale.value, { weekday: "short", day: "numeric", month: "short", ...(clockZone.value ? { timeZone: clockZone.value } : {}) }));
const clockParts = computed(() => { const now = new Date(nowTick.value); return { time: clockTimeFmt.value.format(now), date: clockShowDate.value ? clockDateFmt.value.format(now) : "" }; });

function mmss(ms) {
  const tot = Math.ceil(Math.max(0, ms) / 1000), pad = (n) => String(n).padStart(2, "0");
  const h = Math.floor(tot / 3600), m = Math.floor((tot % 3600) / 60), s = tot % 60;
  return h > 0 ? `${pad(h)}:${pad(m)}:${pad(s)}` : `${pad(m)}:${pad(s)}`;
}

let pressTimer = null, tapTimer = null, downY = 0, consumed = false;
const clearPending = () => { clearTimeout(pressTimer); clearTimeout(tapTimer); pressTimer = tapTimer = null; };
onBeforeUnmount(clearPending);
const runGesture = (name) => api.execButtonGesture(props.tile.id, name).catch((e) => console.warn("tool gesture failed", e));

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
  <div class="tool-tile" @pointerdown="onPointerDown" @pointerup="onPointerUp" @pointercancel="clearPending" @click.stop @dblclick="touch && $event.stopPropagation()">
    <div v-if="kind === 'tool-clock'" class="tool-clock">
      <span class="tool-time" :class="{ small: clockSeconds }">{{ clockParts.time }}</span>
      <span v-if="clockShowDate" class="tool-sub">{{ clockParts.date }}</span>
    </div>
    <div v-else-if="kind === 'tool-timer'" class="tool-body" :class="{ flashing: timerFinished }">
      <span class="tool-value">{{ mmss(timerRemainingMs) }}</span>
      <span class="tool-sub">{{ tile.title || timerStatus }}</span>
    </div>
    <div v-else-if="kind === 'tool-stopwatch'" class="tool-body">
      <span class="tool-value">{{ mmss(stopwatchElapsedMs) }}</span>
      <span class="tool-sub">{{ tile.title || stopwatchStatus }}</span>
    </div>
    <div v-else-if="kind === 'tool-counter'" class="tool-body">
      <span class="tool-sub">{{ tile.title || counterLabel }}</span>
      <span class="tool-value big">{{ counterCount }}</span>
    </div>
    <button v-if="touch && kind !== 'tool-clock'" class="tool-reset" :title="t('Reset')" @click.stop="runGesture('reset')" @pointerdown.stop @pointerup.stop>
      <i class="fas fa-undo"></i>
    </button>
  </div>
</template>

<style scoped>
.tool-tile { position: absolute; inset: 0; display: flex; align-items: center; justify-content: center; pointer-events: auto; }
.tool-clock, .tool-body { display: flex; flex-direction: column; align-items: center; gap: 3px; padding: 4px; min-width: 0; pointer-events: none; }
.tool-time { font-size: 26px; font-weight: 700; line-height: 1.1; color: v-bind("titleColor"); text-shadow: 0 1px 3px rgba(0, 0, 0, 0.35); white-space: nowrap; }
.tool-time.small { font-size: 20px; }
.tool-value { font-size: 24px; font-weight: 700; line-height: 1.1; color: v-bind("titleColor"); text-shadow: 0 1px 3px rgba(0, 0, 0, 0.35); font-variant-numeric: tabular-nums; }
.tool-value.big { font-size: 32px; }
.tool-sub { font-size: 10.5px; color: v-bind("titleColor"); opacity: 0.75; max-width: 100%; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.tool-body.flashing { animation: tool-flash 800ms ease-in-out 6; background: rgba(255, 255, 255, 0.14); border-radius: 8px; }
@keyframes tool-flash { 0%, 100% { opacity: 1; } 50% { opacity: 0.35; } }
.tool-reset { position: absolute; top: 3px; right: 4px; width: 22px; height: 22px; padding: 0; border: none; border-radius: 50%; background: rgba(0, 0, 0, 0.35); color: rgba(255, 255, 255, 0.85); font-size: 11px; display: flex; align-items: center; justify-content: center; cursor: pointer; }
.tool-reset:active { background: rgba(0, 0, 0, 0.55); }
</style>
