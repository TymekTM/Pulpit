<script>
const MODIFIER_CODES = new Set(["ControlLeft", "ControlRight", "AltLeft", "AltRight", "ShiftLeft", "ShiftRight", "MetaLeft", "MetaRight"]);

export function comboFromEvent(e) {
  if (!e.code || MODIFIER_CODES.has(e.code)) return null;
  let key = e.code;
  if (/^Key[A-Z]$/.test(key)) key = key.slice(3);
  else if (/^Digit[0-9]$/.test(key)) key = key.slice(5);
  const mods = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", e.metaKey && "Super"].filter(Boolean);
  return [...mods, key].join("+");
}

export function comboAllowed(combo) {
  const parts = combo.split("+"), key = parts.at(-1);
  return /^F([1-9]|1[0-9]|2[0-4])$/.test(key) || parts.some((p) => p === "Ctrl" || p === "Alt" || p === "Super");
}
</script>

<script setup>
import { nextTick, onMounted, ref } from "vue";
import { api } from "../../api";
import { setUiLang, t, uiLang } from "../../i18n";
import { SEASON_MODES, season, seasonMode, setSeasonMode } from "../../season.js";

const autostart = ref(false), autostartBusy = ref(false), autostartError = ref("");
const startMinimized = ref(false), startMinimizedBusy = ref(false), startMinimizedError = ref("");
const hotkey = ref("Ctrl+Alt+D"), capturing = ref(false), hotkeyBusy = ref(false), hotkeyError = ref(""), captureBtn = ref(null);
const langError = ref(""), seasonBusy = ref(false), seasonError = ref("");

const SEASON_LABELS = { auto: "Auto (calendar)", off: "Never", christmas: "Christmas time", halloween: "Halloween", easter: "Easter", valentines: "Valentine's Day" };

async function toggleFlag(valRef, busyRef, errRef, saveFn, fallback) {
  busyRef.value = true; errRef.value = "";
  const next = !valRef.value;
  valRef.value = next;
  try { await saveFn(next); }
  catch (e) { valRef.value = !next; errRef.value = e ? String(e) : t(fallback); }
  finally { busyRef.value = false; }
}
const toggleAutostart = () => toggleFlag(autostart, autostartBusy, autostartError, api.setAutostart, "Could not save the autostart setting.");
const toggleStartMinimized = () => toggleFlag(startMinimized, startMinimizedBusy, startMinimizedError, api.setStartMinimized, "Could not save the start option.");

async function onSeasonChange(e) {
  seasonBusy.value = true; seasonError.value = "";
  try { await setSeasonMode(e.target.value); }
  catch (err) { e.target.value = seasonMode.value; seasonError.value = err ? String(err) : t("Could not save the seasonal theme."); }
  finally { seasonBusy.value = false; }
}

async function onLangChange(e) {
  langError.value = "";
  try { await setUiLang(e.target.value); }
  catch (err) { langError.value = err ? String(err) : t("Could not save the language."); }
}

async function startCapture() { hotkeyError.value = ""; capturing.value = true; await nextTick(); captureBtn.value?.focus(); }
async function saveHotkey(combo) {
  hotkeyBusy.value = true; hotkeyError.value = "";
  try { await api.setHotkey(combo); hotkey.value = combo; capturing.value = false; }
  catch (err) { hotkeyError.value = err ? String(err) : t("This shortcut is taken or not allowed - pick another combination."); }
  finally { hotkeyBusy.value = false; }
}
async function onCaptureKey(e) {
  if (e.key === "Tab") { capturing.value = false; return; }
  e.preventDefault(); e.stopPropagation();
  if (e.key === "Escape" && !e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey) { capturing.value = false; return; }
  const combo = comboFromEvent(e);
  if (!combo) return;
  if (!comboAllowed(combo)) { hotkeyError.value = t("Add Ctrl or Alt - a bare key would block typing in every app."); return; }
  await saveHotkey(combo);
}

onMounted(async () => {
  try {
    const s = await api.getSettings();
    if (s?.hotkey) hotkey.value = s.hotkey;
    startMinimized.value = Boolean(s?.start_minimized);
  } catch {}
  autostart.value = Boolean(await api.getAutostart().catch(() => false));
});
</script>

<template>
  <div class="page">
    <header class="page-head"><h2>{{ t("General") }}</h2></header>

    <section class="group">
      <h3 class="group-title">{{ t("Startup") }}</h3>
      <div class="card">
        <div class="row">
          <div class="row-text">
            <span class="row-name">{{ t("Run after sign-in") }}</span>
            <span class="row-note">{{ t("Pulpit starts with Windows, so tablets can connect without opening the editor.") }}</span>
          </div>
          <button class="switch" role="switch" :aria-checked="autostart" :aria-label="t('Run after sign-in')" :disabled="autostartBusy" @click="toggleFlag(autostart, autostartBusy, autostartError, api.setAutostart, 'Could not save the autostart setting.')"><span class="knob"></span></button>
        </div>
        <div class="row">
          <div class="row-text">
            <span class="row-name">{{ t("Start minimized") }}</span>
            <span class="row-note">{{ t("Starts hidden in the tray. Applies from the next launch.") }}</span>
          </div>
          <button class="switch" role="switch" :aria-checked="startMinimized" :aria-label="t('Start minimized')" :disabled="startMinimizedBusy" @click="toggleFlag(startMinimized, startMinimizedBusy, startMinimizedError, api.setStartMinimized, 'Could not save the start option.')"><span class="knob"></span></button>
        </div>
      </div>
      <p v-if="autostartError" class="err">{{ autostartError }}</p>
      <p v-if="startMinimizedError" class="err">{{ startMinimizedError }}</p>
    </section>

    <section class="group">
      <h3 class="group-title">{{ t("Editor") }}</h3>
      <div class="card">
        <div class="row">
          <div class="row-text">
            <span class="row-name">{{ t("Language") }}</span>
            <span class="row-note">{{ t("The language of this window.") }}</span>
          </div>
          <select class="select" :value="uiLang" :aria-label="t('Language')" @change="onLangChange">
            <option value="auto">{{ t("Auto (system)") }}</option>
            <option value="pl">Polski</option>
            <option value="en">English</option>
          </select>
        </div>
        <div class="row">
          <div class="row-text">
            <span class="row-name">{{ t("Touch-mode shortcut") }}</span>
            <span class="row-note">{{ capturing ? t("Press the new key combination. Esc cancels.") : t("Switches the editor into full-screen touch mode from anywhere in Windows.") }}</span>
          </div>
          <div class="row-ctl">
            <button v-if="capturing" ref="captureBtn" class="kbd capturing" :disabled="hotkeyBusy" @keydown="onCaptureKey" @blur="capturing = false">{{ t("Press keys…") }}</button>
            <template v-else>
              <kbd class="kbd">{{ hotkey }}</kbd>
              <button class="act" @click="startCapture">{{ t("Change") }}</button>
            </template>
          </div>
        </div>
      </div>
      <p v-if="hotkeyError" class="err">{{ hotkeyError }}</p>
      <p v-if="langError" class="err">{{ langError }}</p>
    </section>

    <section class="group">
      <h3 class="group-title">{{ t("Appearance") }}</h3>
      <div class="card">
        <div class="row">
          <div class="row-text">
            <span class="row-name">{{ t("Seasonal theme") }}</span>
            <span class="row-note">
              {{ t("Holiday colours and effects here and on connected tablets. Auto follows the calendar: Valentine's Day 10-14 February, Easter from Palm Sunday to Easter Monday, Halloween 25 October - 1 November, Christmas 1 December - 6 January.") }}
              <template v-if="seasonMode === 'auto'">
                {{ season === "off" ? t("Nothing on right now.") : t("On right now: {season}.", { season: t(SEASON_LABELS[season]) }) }}
              </template>
            </span>
          </div>
          <select class="select" :value="seasonMode" :aria-label="t('Seasonal theme')" :disabled="seasonBusy" @change="onSeasonChange">
            <option v-for="m in SEASON_MODES" :key="m" :value="m">{{ t(SEASON_LABELS[m]) }}</option>
          </select>
        </div>
      </div>
      <p v-if="seasonError" class="err">{{ seasonError }}</p>
    </section>
  </div>
</template>
