<script setup>
import { computed, onUnmounted, ref, watch, watchEffect } from "vue";
import { stateActive, vmStateKey, vmSliderReset, parsePlanWindows, statusProgressAt, mmss, tileIconScale, clamp } from "../catalog";
import { resolveStatusArt, payloadReceivedAt, windowVisible } from "../statusMedia";
import { t } from "../i18n";
import ToolTile from "./tiles/ToolTile.vue";
import PetTile from "./tiles/PetTile.vue";

const props = defineProps({
  tile: { type: Object, required: true },
  touch: { type: Boolean, default: false },
  typeMeta: { type: Object, default: () => ({}) },
  customValues: { type: Object, default: () => ({}) },
  boardNames: { type: Object, default: () => ({}) },
  active: { type: Boolean, default: false },
  dragging: { type: Boolean, default: false },
  selected: { type: Boolean, default: false },
});
const emit = defineEmits(["open", "ctx", "down", "resize", "tap", "slider", "gesture"]);

const parseJson = (s) => { try { return JSON.parse(s || "{}") || {}; } catch { return {}; } };
const meta = computed(() => props.typeMeta?.[props.tile.type] || {});
const cmd = computed(() => parseJson(props.tile.command));
const optsObj = computed(() => { const o = parseJson(props.tile.options); return o && typeof o === "object" && !Array.isArray(o) ? o : {}; });
const isTool = computed(() => String(props.tile.type || "").startsWith("tool-"));
const isPet = computed(() => props.tile.type === "pet");

const toolState = ref(null);
const petState = ref(null);
watchEffect(() => {
  if (!isTool.value) { toolState.value = null; return; }
  const v = props.customValues[`tool-${props.tile.id}`];
  if (v && typeof v === "object") toolState.value = v;
});
watchEffect(() => {
  if (!isPet.value) { petState.value = null; return; }
  const v = props.customValues["pet"];
  if (v && typeof v === "object") petState.value = v;
});

const activeState = computed(() => {
  const s = stateActive(props.tile, cmd.value, props.customValues, props.typeMeta);
  return s !== null ? s : props.active;
});
const pick = (a, b) => (activeState.value ? props.tile[b] || props.tile[a] : props.tile[a]);

const VOL_ICONS = { play: "play", prev: "fast-backward", next: "fast-forward", vol_up: "volume-up", vol_down: "volume-down", vol_mute: "volume-off" };
const tileIcon = computed(() => (props.tile.type === "vol" && VOL_ICONS[props.tile.command]) || pick("icon", "icon2") || meta.value.icon || "");
const iconSize = computed(() => { const k = tileIconScale(props.tile.w, props.tile.h); return k === 1 ? undefined : `${Math.round(30 * k)}px`; });

const liveVal = computed(() => props.customValues[props.tile.command || props.tile.type]);
const customValueLabel = computed(() => (liveVal.value == null || typeof liveVal.value === "object" ? "" : String(liveVal.value)));
const graphData = computed(() => (props.tile.mode === "graph" && liveVal.value?.values?.length ? liveVal.value : null));
const hourExpanded = ref(false);
// Full scale of a bounded graph; without one the graph has to fit its own samples.
const graphMax = computed(() => { const g = graphData.value, m = Number(g?.max); return m > 0 ? m : g?.suffix === "%" ? 100 : null; });
const graphScale = computed(() => (graphMax.value && graphData.value.suffix !== "%" ? ` / ${graphMax.value} ${graphData.value.suffix || ""}` : ""));
const graphLast = () => graphData.value.value_label || `${graphData.value.values.at(-1) ?? ""}${graphScale.value ? "" : graphData.value.suffix || ""}`;

const statusData = computed(() => (props.tile.mode === "status" && liveVal.value?.rows?.length ? liveVal.value : null));
const statusCompact = computed(() => {
  const d = statusData.value;
  return d?.compact?.length && (props.tile.h <= 1 || d.rows.length > props.tile.h * 4) ? d.compact : [];
});

const planWant = computed(() => parsePlanWindows(props.tile.options));
const planWindowHidden = (l) => typeof l === "string" && ((l.endsWith(" 5h") && !planWant.value.five) || (l.endsWith(" week") && !planWant.value.week));
const statusRows = computed(() => (statusData.value ? statusData.value.rows.filter((r) => !planWindowHidden(r.label)) : []));
const laneProvider = (l) => { const f = String(l || "").split(" ")[0].toLowerCase(); return f === "glm" ? "zcode" : f; };
const statusGlyph = (r) => ((statusData.value?.row_style ?? "name") === "logo" && r.state !== "header" ? providerSvg(r.provider || laneProvider(r.label)) : null);

const statusSummary = computed(() => {
  const d = statusData.value;
  if (!d || d.hide_summary) return "";
  const pct = statusRows.value.filter((r) => r.percent != null);
  if (!pct.length) return d.summary || "";
  const worst = pct.reduce((a, b) => (b.percent > a.percent ? b : a));
  return `${worst.label} ${Math.round(worst.percent)}%`;
});
const statusMini = computed(() => (statusData.value && props.tile.w <= 1 && props.tile.h <= 1 ? statusRows.value.filter((r) => r.percent != null) : []));

const statusArtUrl = ref(null);
const statusImage = computed(() => statusData.value?.image);
const progressPlaying = computed(() => statusData.value?.progress?.playing === true);
watchEffect((onCleanup) => {
  let live = true;
  onCleanup(() => { live = false; });
  resolveStatusArt(statusImage.value, (url) => { if (live) statusArtUrl.value = url; });
});

const nowTick = ref(Date.now());
watchEffect((onCleanup) => {
  if (!progressPlaying.value || !windowVisible.value) return;
  nowTick.value = Date.now();
  const id = setInterval(() => { nowTick.value = Date.now(); }, 1000);
  onCleanup(() => clearInterval(id));
});

const progressView = computed(() => {
  const d = statusData.value, p = d?.progress;
  if (!p) return null;
  const at = statusProgressAt(p, payloadReceivedAt(d), nowTick.value);
  if (at == null) return null;
  const dur = Number(p.duration_ms);
  return { percent: clamp((at / dur) * 100, 0, 100), label: `${mmss(at)} / ${mmss(dur)}` };
});

const statusProvider = computed(() => String(statusData.value?.provider || "").trim().toLowerCase() || null);
const statusCornerGlyph = computed(() => (statusProvider.value ? providerSvg(statusProvider.value) : ""));

const mediaView = computed(() => {
  if ((!statusArtUrl.value && !progressView.value) || !statusRows.value.length) return null;
  const rows = statusRows.value;
  const byLabel = (n) => rows.find((r) => String(r.label || "").toLowerCase() === n);
  const track = byLabel("track");
  return {
    title: track?.value || "",
    artist: byLabel("artist")?.value || "",
    album: byLabel("album")?.value || "",
    rest: rows.filter((r) => {
      const l = String(r.label || "").toLowerCase();
      return r !== track && !["track", "artist", "album"].includes(l) && !(statusProvider.value === "spotify" && l === "app");
    }),
  };
});

const PROVIDER_GLYPHS = {
  zcode: "M12.606 1.806l-1.677 2.388c-0.258 0.374-0.697 0.606-1.161 0.606h-9.162V1.794C0.594 1.806 12.606 1.806 12.606 1.806zM24 1.806L9.6 22.206 0 22.206 14.4 1.806zM11.394 22.206l1.69-2.4c0.258-0.374 0.697-0.606 1.161-0.606h9.149v3.006H11.394z",
  claude: "m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z",
  codex: "M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.0729zm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0 .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944zm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783 2.7582a.7712.7712 0 0 0 .7806 0l5.8428-3.3685v2.3324a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464zM2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .3879.6765l5.8144 3.3543-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.872zm16.5963 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7818a.7759.7759 0 0 0-.7854 0L9.409 9.2297V6.8974a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757-3.4537l-.142.0805L8.704 5.459a.7948.7948 0 0 0-.3927.6813zm1.0976-2.3654l2.602-1.4998 2.6069 1.4998v2.9994l-2.5974 1.4997-2.6067-1.4997Z",
  opencode: "M22 24H2V0h20zM17 4.8H7v14.4h10z",
  spotify: "M12 0C5.4 0 0 5.4 0 12s5.4 12 12 12 12-5.4 12-12S18.66 0 12 0zm5.521 17.34c-.24.359-.66.48-1.021.24-2.82-1.74-6.36-2.101-10.561-1.141-.418.122-.779-.179-.899-.539-.12-.421.18-.78.54-.9 4.56-1.021 8.52-.6 11.64 1.32.42.18.479.659.301 1.02zm1.44-3.3c-.301.42-.841.6-1.262.3-3.239-1.98-8.159-2.58-11.939-1.38-.479.12-1.02-.12-1.14-.6-.12-.48.12-1.021.6-1.141C9.6 9.9 15 10.561 18.72 12.84c.361.181.54.78.241 1.2zm.12-3.36C15.24 8.4 8.82 8.16 5.16 9.301c-.6.179-1.2-.181-1.38-.721-.18-.601.18-1.2.72-1.381 4.26-1.26 11.28-1.02 15.721 1.621.539.3.719 1.02.42 1.56-.299.421-1.02.599-1.559.3z",
  antigravity: "M0.0 21.11 1.62 19.49 3.25 16.78 4.69 12.81 6.68 5.41 8.12 2.35 9.38 0.9 10.83 0.18 12.63 0.0 14.26 0.54 15.34 1.44 16.96 4.15 20.21 15.16 21.65 18.23 23.1 19.85 23.1 20.21 24.0 20.93 24.0 22.02 22.38 22.2 21.11 21.11 20.75 21.11 18.77 18.95 15.7 13.71 14.8 12.81 13.35 12.09 10.83 12.09 9.38 12.81 7.76 14.62 5.23 19.13 2.71 21.65 1.8 22.2 0.54 22.38 0.0 22.02Z",
};
const providerSvg = (p) => (PROVIDER_GLYPHS[p] ? `<svg viewBox="0 0 24 24" width="15" height="15" fill="currentColor" aria-hidden="true"><path d="${PROVIDER_GLYPHS[p]}"/></svg>` : "");

// Bounded graphs plot 0..max on a fixed time axis pinned to the right edge, so
// the line scrolls and its height means the same thing on every sample.
const GAUGE_SLOTS = 60;
function gaugePoints(values, max, close) {
  const shown = values.slice(-GAUGE_SLOTS).map(Number), top = Math.max(max, ...shown);
  const x = (i) => (100 - ((shown.length - 1 - i) / (GAUGE_SLOTS - 1)) * 100).toFixed(1);
  const pts = shown.map((v, i) => `${x(i)},${(98 - clamp(v / top, 0, 1) * 96).toFixed(1)}`).join(" ");
  return close ? `${x(0)},100 ${pts} 100,100` : pts;
}
const graphPoints = (close) => (graphMax.value ? gaugePoints(graphData.value.values, graphMax.value, close) : sparkPoints(graphData.value.values, close));

function sparkPoints(values, close) {
  const min = Math.min(...values), span = Math.max(...values) - min || 1;
  const pts = values.map((v, i) => `${(values.length === 1 ? 50 : (i / (values.length - 1)) * 100).toFixed(1)},${(95 - ((v - min) / span) * 90).toFixed(1)}`).join(" ");
  return close ? `0,100 ${pts} 100,100` : pts;
}

const boardTileTitle = computed(() => {
  if (props.tile.type === "user-volume" || props.tile.type === "user-mute") {
    const uid = String(cmd.value.user_id ?? "").trim();
    const live = uid && props.customValues[`user-volume-label_${uid}`];
    return (typeof live === "string" && live) || props.tile.title || "";
  }
  return props.tile.title || (props.tile.type === "board" ? props.boardNames?.[cmd.value.id] || "" : "");
});

const tileAriaLabel = computed(() =>
  props.tile.title ||
  (props.tile.type === "board" && props.boardNames?.[cmd.value.id]) ||
  (meta.value.label ? t(meta.value.label) : String(props.tile.type).replace(/-/g, " ")),
);

const declaredGestures = computed(() => {
  const names = new Set();
  if (Array.isArray(optsObj.value.gestures)) optsObj.value.gestures.forEach((g) => { if (typeof g === "string") names.add(g); });
  Object.keys(optsObj.value.gesture_actions || {}).forEach((g) => names.add(g));
  return names;
});

let gestureArmed = false, touchState = null, longPressTimer = null, singleTapTimer = null, lastTapTime = 0;
const clearGestureTimers = () => { clearTimeout(longPressTimer); clearTimeout(singleTapTimer); };
onUnmounted(clearGestureTimers);

function onTilePointerDown(e) {
  emit("down", e);
  gestureArmed = false;
  if (!props.touch || props.tile.mode === "slider" || !declaredGestures.value.size) return;
  gestureArmed = true;
  touchState = { startX: e.clientX, startY: e.clientY, startTime: Date.now(), moved: false };
  if (declaredGestures.value.has("long-press")) {
    longPressTimer = setTimeout(() => {
      if (touchState && !touchState.moved) { touchState = null; emit("gesture", { tile: props.tile, gesture: "long-press" }); }
    }, 450);
  }
}

function onTilePointerMove(e) {
  if (touchState && Math.hypot(e.clientX - touchState.startX, e.clientY - touchState.startY) > 10) {
    touchState.moved = true;
    clearTimeout(longPressTimer);
  }
}

function onTilePointerUp(e) {
  if (!touchState) return;
  clearTimeout(longPressTimer);
  const { moved, startX, startY, startTime } = touchState;
  const dx = e.clientX - startX, dy = e.clientY - startY, dt = Date.now() - startTime;
  touchState = null;
  if (dt < 400 && Math.abs(dx) > 35 && Math.abs(dx) > Math.abs(dy) * 1.5) {
    const g = dx < 0 ? "swipe-left" : "swipe-right";
    if (declaredGestures.value.has(g)) emit("gesture", { tile: props.tile, gesture: g });
    return;
  }
  if (!moved && dt < 300) {
    const now = Date.now();
    if (declaredGestures.value.has("double-tap")) {
      if (lastTapTime && now - lastTapTime < 300) {
        clearTimeout(singleTapTimer); lastTapTime = 0;
        emit("gesture", { tile: props.tile, gesture: "double-tap" });
        return;
      }
      lastTapTime = now;
      singleTapTimer = setTimeout(() => { lastTapTime = 0; onTap(); }, 260);
      return;
    }
    lastTapTime = 0;
    onTap();
  }
}

function onTilePointerCancel() { clearGestureTimers(); touchState = null; lastTapTime = 0; }
function onTileClick() { if (!gestureArmed) onTap(); }
function onTap() {
  if (props.tile.type === "ai-tokens-hour" && graphData.value?.rows?.length) { hourExpanded.value = !hourExpanded.value; return; }
  emit("tap");
}

const sliderVal = ref(null);
let draggingSlider = false;
let liveAtRelease = null;
let lastTapAt = -Infinity;

function sliderResetValue() {
  const v = Number(optsObj.value.slider_default);
  if (Number.isFinite(v) && v >= 0 && v <= 1) return v;
  const ty = props.tile.type;
  if (ty === "vm-slider-strip" || ty === "vm-slider-bus") return vmSliderReset(cmd.value);
  return ty === "spotify-volume" || ty === "user-volume" ? 0.5 : null;
}

function sliderKey() {
  const ty = props.tile.type;
  if (ty === "speaker-volume") return "speaker-volume";
  if (ty === "spotify-volume") return "spotify-volume-level";
  if (ty === "obs-audio-slider") { const d = cmd.value.device || cmd.value.source; return d ? `obs-audio-slider_${d}` : null; }
  if (ty === "user-volume") { const u = String(cmd.value.user_id ?? "").trim(); return u ? `user-volume_${u}` : null; }
  if (ty === "vm-slider-strip" || ty === "vm-slider-bus") return vmStateKey(ty, cmd.value);
  return null;
}

const liveSliderVal = computed(() => {
  const k = sliderKey();
  const live = k ? Number(props.customValues[k]) : NaN;
  return Number.isFinite(live) ? clamp(live, 0, 1) : null;
});

watch(liveSliderVal, (next) => {
  if (!draggingSlider && sliderVal.value != null && next != null && next !== liveAtRelease) {
    sliderVal.value = null;
  }
});

function sliderValue() {
  if (sliderVal.value != null) return sliderVal.value;
  return liveSliderVal.value ?? 0.5;
}

function startSlider(event) {
  draggingSlider = true;
  const rect = event.currentTarget.getBoundingClientRect();
  try { event.currentTarget.setPointerCapture(event.pointerId); } catch {}
  const setVal = (e) => { sliderVal.value = clamp(1 - (e.clientY - rect.top) / rect.height, 0, 1); };
  let lastSent = 0;
  const startY = event.clientY;
  const send = (force = false) => {
    const now = performance.now();
    if (!force && now - lastSent < 150) return;
    lastSent = now;
    emit("slider", sliderVal.value ?? 0.5);
  };
  const reset = sliderResetValue();
  if (reset != null && performance.now() - lastTapAt < 350) sliderVal.value = reset;
  else setVal(event);
  send(true);
  const onMove = (e) => { setVal(e); send(); };
  const onUp = (e) => {
    for (const ev of ["pointermove", "pointerup", "pointercancel"]) window.removeEventListener(ev, ev === "pointermove" ? onMove : onUp);
    send(true);
    draggingSlider = false;
    liveAtRelease = liveSliderVal.value;
    lastTapAt = Math.abs(e.clientY - startY) < 6 ? performance.now() : -Infinity;
  };
  window.addEventListener("pointermove", onMove);
  window.addEventListener("pointerup", onUp);
  window.addEventListener("pointercancel", onUp);
}

const KEY_STEPS = { ArrowUp: 0.05, ArrowDown: -0.05, ArrowRight: 0.05, ArrowLeft: -0.05 };
function onTileKeydown(event) {
  if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
  if (event.key === "Enter" || event.key === " ") {
    if (event.repeat) return;
    event.preventDefault();
    if (props.touch) onTap(); else emit("open");
    return;
  }
  const step = KEY_STEPS[event.key];
  if (!props.touch || props.tile.mode !== "slider" || step === undefined) return;
  event.preventDefault();
  event.stopPropagation();
  liveAtRelease = liveSliderVal.value;
  sliderVal.value = clamp(sliderValue() + step, 0, 1);
  emit("slider", sliderVal.value);
}
</script>

<template>
  <div>
    <div
      v-if="tile.id !== null"
      class="tile"
      :class="{ dragging, selected, editing: !touch }"
      :style="{ background: pick('color', 'color2') || meta.color || '#2c3e50', borderColor: pick('border_color', 'border_color2') || 'transparent', borderRadius: pick('shape', 'shape2') === 1 ? '50%' : '8px' }"
      role="button"
      tabindex="0"
      :aria-label="tileAriaLabel"
      :aria-pressed="tile.mode === 'toggle' ? activeState : undefined"
      @dblclick="!touch && emit('open')"
      @contextmenu.prevent="emit('ctx', $event)"
      @pointerdown="onTilePointerDown"
      @pointermove="onTilePointerMove"
      @pointerup="onTilePointerUp"
      @pointercancel="onTilePointerCancel"
      @click.stop="onTileClick"
      @keydown="onTileKeydown"
    >
      <img v-if="(activeState && tile.img2) || tile.img" class="tile-img" :src="(activeState && tile.img2) || tile.img" alt="" />
      <ToolTile v-if="isTool" :tile="tile" :cmd="cmd" :state="toolState" :touch="touch" :title-color="pick('title_color', 'title_color2') || '#ffffff'" @tap="onTap" />
      <PetTile v-if="isPet" :tile="tile" :state="petState" :touch="touch" @tap="onTap" />
      <i
        v-if="tileIcon && !isTool && !isPet && !graphData && !(tile.mode === 'status' && statusData) && !(tile.mode === 'custom-value' && !tile.title && customValueLabel)"
        class="tile-icon"
        :class="'fas fa-' + tileIcon"
        :style="{ color: pick('icon_color', 'icon_color2') || '#ffffff', fontSize: iconSize }"
      ></i>
      <span v-if="tile.mode === 'custom-value' && !tile.title && customValueLabel" class="tile-value">{{ customValueLabel }}</span>

      <template v-if="graphData">
        <div class="tile-graph-head" :style="{ color: pick('title_color', 'title_color2') || '#ffffff' }">
          <b v-if="tile.title || graphData.title">{{ tile.title || graphData.title }}</b>
          <span class="tile-graph-val">{{ graphLast() }}<small v-if="graphScale">{{ graphScale }}</small></span>
        </div>
        <div v-if="hourExpanded && graphData.rows?.length" class="tile-status tile-hour-rows">
          <div v-for="(row, i) in graphData.rows" :key="i" class="status-row">
            <span v-if="row.provider" class="provider-glyph" v-html="providerSvg(row.provider)"></span>
            <span class="status-label">{{ row.label }}</span>
            <span v-if="row.value" class="status-val">{{ row.value }}</span>
          </div>
        </div>
        <svg v-else class="tile-spark" :class="{ gauge: graphMax }" :style="{ color: pick('title_color', 'title_color2') || '#ffffff' }" viewBox="0 0 100 100" preserveAspectRatio="none">
          <polygon :points="graphPoints(true)" fill="currentColor" fill-opacity="0.3" />
          <polyline :points="graphPoints(false)" fill="none" stroke="currentColor" stroke-opacity="0.95" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" vector-effect="non-scaling-stroke" />
        </svg>
      </template>

      <div v-if="statusData" class="tile-status" :class="{ 'is-compact': statusCompact.length, 'is-mini': statusMini.length, 'has-art': !!statusArtUrl, 'art-beside': !!statusArtUrl && tile.w > tile.h }">
        <template v-if="statusCompact.length">
          <div v-for="(c, i) in statusCompact" :key="i" class="compact-provider" :class="'s-' + (c.state || 'working')">
            <span class="provider-glyph" v-html="providerSvg(c.provider)"></span>
            <span class="compact-under"><span class="status-dot"></span><span class="compact-count">{{ c.count }}</span></span>
          </div>
        </template>
        <template v-else-if="statusMini.length">
          <div v-for="(row, i) in statusMini" :key="i" class="mini-usage" :class="'s-' + row.state" :title="row.label">
            <span class="mini-glyph" v-html="providerSvg(laneProvider(row.label))"></span>
            <span class="mini-bar"><i :style="{ width: clamp(row.percent, 0, 100) + '%' }"></i></span>
            <span class="mini-val">{{ Math.round(row.percent) }}%</span>
          </div>
        </template>
        <template v-else>
          <img v-if="statusArtUrl" class="status-art" :src="statusArtUrl" alt="" />
          <div class="status-body" :class="{ 'media-body': !!mediaView }">
            <template v-if="mediaView">
              <span class="media-title" :style="{ '-webkit-line-clamp': tile.h >= 2 ? 2 : 1 }">{{ mediaView.title }}</span>
              <span v-if="mediaView.artist" class="media-sub">{{ mediaView.artist }}</span>
              <template v-if="tile.w >= 2 && tile.h >= 2">
                <span v-if="mediaView.album" class="media-sub dim">{{ mediaView.album }}</span>
                <span v-for="(row, i) in mediaView.rest" :key="i" class="media-sub dim">{{ row.label ? row.label + ': ' : '' }}{{ row.value }}</span>
              </template>
            </template>
            <template v-else>
              <div v-for="(row, i) in statusRows" :key="i" class="status-row" :class="['s-' + (row.state || 'off'), { 'is-header': row.state === 'header' }]">
                <span v-if="row.state !== 'header'" class="status-dot"></span>
                <span v-if="statusGlyph(row)" class="provider-glyph" v-html="statusGlyph(row)"></span>
                <span v-else-if="row.label" class="status-label">{{ row.label }}</span>
                <span v-if="row.value" class="status-val">{{ row.value }}</span>
                <span v-if="row.percent != null" class="status-bar"><i :style="{ width: clamp(row.percent, 0, 100) + '%' }"></i></span>
              </div>
              <div v-if="statusSummary" class="status-summary">{{ statusSummary }}</div>
            </template>
            <div v-if="progressView" class="status-progress">
              <span class="status-progress-track"><i :style="{ width: progressView.percent + '%' }"></i></span>
              <span v-if="tile.w >= 2" class="status-progress-time">{{ progressView.label }}</span>
            </div>
          </div>
          <span v-if="statusArtUrl && statusCornerGlyph" class="status-corner-glyph" v-html="statusCornerGlyph"></span>
        </template>
      </div>

      <span
        v-if="boardTileTitle && !isTool && !isPet && !graphData"
        class="tile-title"
        :class="`pos-${pick('title_position', 'title_position2') ?? 0}`"
        :style="{ color: pick('title_color', 'title_color2') || '#ffffff', background: pick('title_box_color', 'title_box_color2') || 'transparent' }"
      >{{ boardTileTitle }}</span>
      <span v-if="tile.mode === 'slider' && !touch" class="tile-badge"><i class="fas fa-sliders-h"></i></span>
      <template v-if="touch && tile.mode === 'slider'">
        <div class="slider-fill" :style="{ height: sliderValue() * 100 + '%' }"></div>
        <div class="slider-thumb" :style="{ top: (1 - sliderValue()) * 100 + '%' }"></div>
        <div class="slider-capture" @pointerdown.stop.prevent="startSlider($event)"></div>
      </template>
      <span v-if="!touch" class="resize-handle" @pointerdown.stop="emit('resize', $event)"></span>
    </div>
  </div>
</template>

<style scoped>
.tile {
  position: relative; font-family: var(--tile-font); width: 100%; height: 100%;
  border: 2px solid transparent; border-radius: 8px; overflow: hidden;
  display: flex; align-items: center; justify-content: center; cursor: grab;
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.1), 0 1px 0 rgba(0, 0, 0, 0.2), 0 3px 8px rgba(0, 0, 0, 0.3);
  transition: filter 120ms ease-out, box-shadow 120ms ease-out, transform 120ms ease-out;
}
.tile.selected { outline: 2px solid var(--accent, #1abc9c); outline-offset: 2px; }
.touch .tile:active { transform: scale(0.96); }
.tile:hover { filter: brightness(1.08); box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.1), 0 1px 0 rgba(0, 0, 0, 0.2), 0 6px 14px rgba(0, 0, 0, 0.35); }
.tile.editing:hover:not(.dragging) { transform: scale(1.02); }
.tile:focus-visible { outline: 2px solid rgba(255, 255, 255, 0.95); outline-offset: -4px; }
.tile.dragging { opacity: 0.8; cursor: grabbing; filter: brightness(1.05); box-shadow: 0 10px 26px rgba(0, 0, 0, 0.5); }
.tile-img { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: cover; }
.tile-icon { font-size: 30px; pointer-events: none; text-shadow: 0 1px 3px rgba(0, 0, 0, 0.3); }
.tile-title {
  position: absolute; left: 0; right: 0; padding: 2px 5px; font-size: 11.5px; font-weight: 500;
  text-align: center; white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  pointer-events: none; text-shadow: 0 1px 2px rgba(0, 0, 0, 0.45); line-height: 1.3;
}
.tile-title.pos-0 { bottom: 0; }
.tile-title.pos-1 { top: 50%; bottom: auto; transform: translateY(-50%); font-size: 14px; text-shadow: none; }
.tile-title.pos-2 { top: 0; }
.tile-badge { position: absolute; top: 4px; right: 6px; font-size: 12px; opacity: 0.85; }
.tile-value { font-size: 21px; font-weight: 700; color: #ffffff; text-shadow: 0 1px 3px rgba(0, 0, 0, 0.35); pointer-events: none; }
.tile-graph-head { position: absolute; inset: 4px 6px auto; display: flex; flex-direction: column; align-items: flex-start; gap: 1px; pointer-events: none; }
.tile-graph-head > * { max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.tile-graph-head b { font-size: 11px; font-weight: 500; opacity: 0.85; }
.tile-graph-val { font-size: 21px; font-weight: 700; line-height: 1.1; font-variant-numeric: tabular-nums; }
.tile-graph-val small { font-size: 11px; font-weight: 500; opacity: 0.85; }
.tile-spark { position: absolute; left: 0; right: 0; bottom: 0; width: 100%; height: 50%; pointer-events: none; }
.tile-spark.gauge { background: color-mix(in srgb, currentColor 10%, transparent); }
.tile-status { position: absolute; inset: 0; display: flex; flex-direction: column; justify-content: center; gap: 5px; padding: 6px 9px; pointer-events: none; }
.status-row .provider-glyph svg { width: 17px; height: 17px; }
.status-row { position: relative; display: flex; align-items: center; gap: 7px; min-width: 0; }
.status-dot { width: 8px; height: 8px; border-radius: 50%; flex: none; background: #95a5a6; }
.s-working .status-dot, .s-ok .status-dot { background: #2ecc71; }
.s-working .status-dot { animation: status-pulse 1.6s ease-in-out infinite; }
.s-attention .status-dot, .s-warn .status-dot { background: #f39c12; }
.s-high .status-dot, .s-error .status-dot { background: #e74c3c; }
.status-label { font-size: 11px; font-weight: 600; color: #ffffff; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; text-shadow: 0 1px 2px rgba(0, 0, 0, 0.35); }
.status-val { margin-left: auto; font-size: 10.5px; color: rgba(255, 255, 255, 0.85); white-space: nowrap; }
.s-working .status-val { color: #2ecc71; }
.s-attention .status-val { color: #f39c12; }
.s-done .status-val { color: rgba(255, 255, 255, 0.55); }
.status-row.is-header { margin-top: 3px; }
.status-row.is-header:first-child { margin-top: 0; }
.is-header .status-label { font-size: 9.5px; font-weight: 700; letter-spacing: 0.6px; text-transform: uppercase; color: rgba(255, 255, 255, 0.55); text-shadow: none; }
.status-bar { position: absolute; left: 0; right: 0; bottom: -3px; height: 2px; background: rgba(255, 255, 255, 0.15); border-radius: 1px; }
.status-bar i, .status-progress-track i { display: block; height: 100%; border-radius: 1px; background: rgba(255, 255, 255, 0.75); }
.s-ok .status-bar i { background: #2ecc71; }
.s-warn .status-bar i, .s-attention .status-bar i { background: #f39c12; }
.s-high .status-bar i, .s-error .status-bar i { background: #e74c3c; }
.status-summary { font-size: 10.5px; color: rgba(255, 255, 255, 0.8); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; border-top: 1px solid rgba(255, 255, 255, 0.14); margin-top: 2px; padding-top: 4px; }
.status-art { min-width: 0; min-height: 0; object-fit: contain; }
.tile-status.has-art .status-art { flex: 1 1 0; width: 100%; }
.tile-status.has-art .status-body { flex: 0 0 auto; display: flex; flex-direction: column; gap: 5px; min-width: 0; }
.tile-status:not(.has-art) .status-body { display: contents; }
.tile-status.has-art.art-beside { flex-direction: row; align-items: stretch; }
.tile-status.has-art.art-beside .status-art { flex: 0 0 40%; width: 40%; height: 100%; }
.tile-status.has-art.art-beside .status-body { flex: 1 1 0; justify-content: center; }
.media-body { gap: 4px; }
.media-title { font-size: 12.5px; font-weight: 700; line-height: 1.25; color: #ffffff; text-shadow: 0 1px 2px rgba(0, 0, 0, 0.35); overflow: hidden; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow-wrap: anywhere; }
.media-sub { font-size: 10.5px; color: rgba(255, 255, 255, 0.65); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.media-sub.dim { font-size: 10px; color: rgba(255, 255, 255, 0.45); }
.status-progress { display: flex; align-items: center; gap: 6px; }
.status-progress-track { flex: 1; height: 2px; background: rgba(255, 255, 255, 0.15); border-radius: 1px; overflow: hidden; }
.status-progress-time { font-size: 9.5px; color: rgba(255, 255, 255, 0.7); white-space: nowrap; }
.status-corner-glyph { position: absolute; top: 5px; right: 6px; color: rgba(255, 255, 255, 0.8); pointer-events: none; }
.status-corner-glyph svg { width: 13px; height: 13px; }
.provider-glyph { flex: none; display: flex; align-items: center; color: rgba(255, 255, 255, 0.72); }
.tile-status.is-compact { flex-direction: row; align-items: center; justify-content: center; gap: 20px; }
.compact-provider { display: flex; flex-direction: column; align-items: center; gap: 6px; }
.compact-provider .provider-glyph svg { width: 34px; height: 34px; }
.compact-provider .provider-glyph { color: rgba(255, 255, 255, 0.85); }
.compact-under { display: flex; align-items: center; gap: 5px; }
.compact-count { font-size: 12px; font-weight: 700; color: rgba(255, 255, 255, 0.9); }
.tile-status.is-mini { justify-content: center; gap: 10px; padding: 8px; }
.mini-usage { display: flex; align-items: center; gap: 6px; }
.mini-usage .mini-glyph { display: flex; color: rgba(255, 255, 255, 0.8); }
.mini-usage .mini-glyph svg { width: 12px; height: 12px; }
.mini-bar { flex: 1; height: 8px; background: rgba(26, 188, 156, 0.18); border-radius: 2px; overflow: hidden; }
.mini-bar i { display: block; height: 100%; border-radius: 2px; background: var(--accent); }
.mini-val { min-width: 30px; font-size: 11.5px; font-weight: 700; text-align: right; color: var(--accent); }
.tile-hour-rows { position: static; flex: 1; justify-content: flex-start; overflow: hidden; padding: 0; }
@keyframes status-pulse { 0%, 100% { opacity: 1; } 50% { opacity: 0.35; } }
.slider-fill { position: absolute; left: 0; right: 0; bottom: 0; background: rgba(255, 255, 255, 0.28); pointer-events: none; }
.slider-thumb { position: absolute; left: 0; right: 0; height: 3px; transform: translateY(-50%); background: rgba(255, 255, 255, 0.85); pointer-events: none; }
.slider-capture { position: absolute; inset: 0; cursor: ns-resize; touch-action: none; }
.resize-handle { position: absolute; right: 0; bottom: 0; width: 16px; height: 16px; cursor: nwse-resize; background: linear-gradient(135deg, transparent 50%, rgba(255, 255, 255, 0.55) 50%); opacity: 0; transition: opacity 120ms ease-out; }
.tile:hover .resize-handle { opacity: 1; }
</style>
