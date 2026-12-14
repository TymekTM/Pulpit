<script setup>
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { t } from "../i18n";
import { vmSupported } from "../api";

const props = defineProps({
  modelValue: { type: [String, Number], default: "" },
  groups: { type: Array, default: () => [] },
});
const emit = defineEmits(["update:modelValue"]);
const uid = `ap-${Math.random().toString(36).slice(2, 8)}`;

const allItems = computed(() => props.groups.flatMap((g) => g.items));
const current = computed(() => allItems.value.find((it) => it.value === props.modelValue) || null);
const currentLabel = computed(() => (current.value ? current.value.label : props.modelValue === "" ? "" : String(props.modelValue)));

function markVmUnavailable(groups) {
  if (vmSupported.value) return groups;
  const reason = t("Voicemeeter is not available on this system");
  return groups.map((g) => ({ ...g, items: g.items.map((it) => (String(it.value || "").startsWith("vm-") && !it.unavailable ? { ...it, unavailable: reason } : it)) }));
}

const withCustom = computed(() => {
  const base = markVmUnavailable(props.groups);
  return current.value || props.modelValue === ""
    ? base
    : [...base, { header: t("Custom"), items: [{ value: props.modelValue, label: t("{value} (custom)", { value: String(props.modelValue) }) }] }];
});

const recentValues = ref((() => { try { const a = JSON.parse(localStorage.getItem("pulpit_recent_actions") || "[]"); return Array.isArray(a) ? a : []; } catch { return []; } })());
function recordRecentAction(val) {
  try {
    recentValues.value = [val, ...recentValues.value.filter((v) => v !== val)].slice(0, 5);
    localStorage.setItem("pulpit_recent_actions", JSON.stringify(recentValues.value));
  } catch {}
}

const recentGroup = computed(() => {
  if (!recentValues.value.length) return null;
  const all = withCustom.value.flatMap((g) => g.items);
  const items = [];
  for (const v of recentValues.value) {
    const it = all.find((e) => e.value === v);
    if (it && !items.some((x) => x.value === it.value)) items.push(it);
  }
  return items.length ? { header: t("Recently used"), items } : null;
});

const query = ref("");
const visibleGroups = computed(() => {
  const q = query.value.trim().toLowerCase();
  const src = recentGroup.value ? [recentGroup.value, ...withCustom.value] : withCustom.value;
  return src
    .map((g) => ({
      header: g.header,
      items: g.items.filter((it) => !q || g.header.toLowerCase().includes(q) || it.label.toLowerCase().includes(q) || String(it.value).toLowerCase().includes(q)),
    }))
    .filter((g) => g.items.length);
});
const flat = computed(() => visibleGroups.value.flatMap((g) => g.items));

const open = ref(false), hlIdx = ref(0);
const root = ref(null), trigger = ref(null), search = ref(null), listEl = ref(null);
const scrollHl = () => nextTick(() => listEl.value?.querySelector(".item.hl")?.scrollIntoView({ block: "nearest" }));
watch(query, () => { hlIdx.value = 0; });
watch(hlIdx, scrollHl);

function moveHl(delta) {
  const n = flat.value.length;
  for (let i = 0; i < n; i++) {
    const next = (hlIdx.value + delta * (i + 1) + n * 2) % n;
    if (!flat.value[next].unavailable) { hlIdx.value = next; return; }
  }
}

function openPop() {
  open.value = true;
  query.value = "";
  const cur = flat.value.findIndex((it) => it.value === props.modelValue);
  hlIdx.value = cur >= 0 ? cur : 0;
  nextTick(() => { search.value?.focus(); scrollHl(); });
}
function closePop(refocus = true) {
  if (!open.value) return;
  open.value = false;
  if (refocus) trigger.value?.focus();
}
function pick(it) {
  if (it.unavailable) return;
  if (it.value !== "") recordRecentAction(it.value);
  emit("update:modelValue", it.value);
  closePop();
}

const onDocClick = (e) => { if (open.value && root.value && !root.value.contains(e.target)) closePop(false); };
const onDocKeydown = (e) => { if (open.value && e.key === "Escape") closePop(); };
onMounted(() => { document.addEventListener("click", onDocClick); document.addEventListener("keydown", onDocKeydown); });
onBeforeUnmount(() => { document.removeEventListener("click", onDocClick); document.removeEventListener("keydown", onDocKeydown); });

function onTriggerKeydown(e) { if (!open.value && (e.key === "ArrowDown" || e.key === "ArrowUp")) { e.preventDefault(); openPop(); } }
function onSearchKeydown(e) {
  if (e.key === "ArrowDown") { e.preventDefault(); moveHl(1); }
  else if (e.key === "ArrowUp") { e.preventDefault(); moveHl(-1); }
  else if (e.key === "Home") { e.preventDefault(); hlIdx.value = 0; }
  else if (e.key === "End") { e.preventDefault(); hlIdx.value = Math.max(0, flat.value.length - 1); }
  else if (e.key === "Enter") { e.preventDefault(); const it = flat.value[hlIdx.value]; if (it && !it.unavailable) pick(it); }
  else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); if (query.value) query.value = ""; else closePop(); }
  else if (e.key === "Tab") open.value = false;
}
</script>

<template>
  <div ref="root" class="ap">
    <button ref="trigger" class="trigger" aria-haspopup="listbox" :aria-expanded="open" :aria-controls="uid" @click="open ? closePop() : openPop()" @keydown="onTriggerKeydown">
      <span class="chip" :style="{ background: current?.color || '#7f8c8d' }"><i class="fas" :class="'fa-' + (current?.icon || 'cog')"></i></span>
      <span class="tval">{{ currentLabel ? t(currentLabel) : currentLabel }}</span>
      <i class="fas fa-chevron-down caret" :class="{ up: open }"></i>
    </button>
    <Transition name="pop">
      <div v-if="open" class="pop">
        <div class="search-row">
          <i class="fas fa-search"></i>
          <input ref="search" v-model="query" type="text" :placeholder="t('Search actions…')" role="combobox" :aria-expanded="true" :aria-controls="uid" :aria-activedescendant="`${uid}-opt-${hlIdx}`" @keydown="onSearchKeydown" />
        </div>
        <div :id="uid" ref="listEl" class="list" role="listbox" :aria-label="t('Actions')">
          <template v-for="g in visibleGroups" :key="g.header">
            <div class="ghead">{{ t(g.header) }}</div>
            <div
              v-for="it in g.items"
              :key="`${g.header}-${it.value}`"
              :id="`${uid}-opt-${flat.indexOf(it)}`"
              class="item"
              role="option"
              :aria-selected="it.value === modelValue"
              :aria-disabled="Boolean(it.unavailable)"
              :class="{ sel: it.value === modelValue, hl: flat[hlIdx] === it, unavailable: Boolean(it.unavailable) }"
              :title="it.unavailable || ''"
              @click="pick(it)"
              @mouseenter="!it.unavailable && (hlIdx = flat.indexOf(it))"
            >
              <span class="chip" :style="{ background: it.color || '#7f8c8d' }"><i class="fas" :class="'fa-' + (it.icon || 'puzzle-piece')"></i></span>
              <span class="ilabel">{{ it.label ? t(it.label) : it.label }}</span>
              <span v-if="it.unavailable" class="unavail-tag" :title="it.unavailable"><i class="fas fa-lock"></i></span>
              <i v-else-if="it.value === modelValue" class="fas fa-check selcheck"></i>
            </div>
          </template>
          <div v-if="!flat.length" class="empty">{{ t('No actions match “{q}”', { q: query.trim() }) }}</div>
        </div>
      </div>
    </Transition>
  </div>
</template>

<style scoped>
.ap { position: relative; }
.trigger { margin-top: 5px; width: 100%; display: flex; align-items: center; gap: 9px; padding: 6px 12px; background: var(--well); border: 1px solid var(--line); border-radius: var(--r-control); font-size: 14px; text-align: left; transition: border-color 120ms ease-out; }
.trigger:hover { border-color: var(--lift); }
.tval { flex: 1; min-width: 0; font-weight: 500; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.caret { flex: none; font-size: 12px; color: var(--modal-muted); transition: transform 140ms cubic-bezier(0.2, 0, 0, 1); }
.caret.up { transform: rotate(180deg); }
.chip { width: 22px; height: 22px; border-radius: 5px; display: grid; place-items: center; flex: none; color: #ffffff; font-size: 11px; }
.pop { position: absolute; left: 0; right: 0; top: calc(100% + 5px); z-index: 31; background: var(--tile-2); border: 1px solid rgba(255, 255, 255, 0.06); border-radius: 10px; box-shadow: var(--shadow-pop); padding: 5px; }
.search-row { display: flex; align-items: center; gap: 8px; padding: 3px 7px 8px; border-bottom: 1px solid var(--modal-line); margin-bottom: 4px; transition: border-color 120ms ease-out; }
.search-row:focus-within { border-bottom-color: var(--accent); }
.search-row i { font-size: 12px; color: var(--modal-muted); flex: none; }
.search-row input { flex: 1; min-width: 0; border: none; background: transparent; padding: 4px 0; font-size: 13.5px; }
.search-row input:focus, .search-row input:focus-visible { outline: none; border: none; box-shadow: none; }
.list { max-height: 272px; overflow-y: auto; padding-bottom: 2px; }
.ghead { font-size: 11px; font-weight: 500; text-transform: uppercase; letter-spacing: 0.8px; color: var(--modal-muted); padding: 9px 8px 4px; }
.item { display: flex; align-items: center; gap: 9px; padding: 6px 8px; border-radius: 7px; font-size: 13.5px; cursor: pointer; user-select: none; transition: background 100ms ease-out; }
.item.unavailable { opacity: 0.45; cursor: not-allowed; filter: grayscale(0.5); }
.item.unavailable:hover, .item.unavailable.hl { background: transparent; }
.unavail-tag { font-size: 11px; color: var(--modal-muted); flex: none; }
.item.hl { background: var(--lift); }
.item.sel { background: var(--accent-soft); font-weight: 500; }
.item.hl.sel { background: rgba(26, 188, 156, 0.22); }
.ilabel { flex: 1; min-width: 0; }
.selcheck { flex: none; font-size: 12px; color: var(--accent); }
.empty { padding: 16px 10px; font-size: 13px; color: var(--modal-muted); text-align: center; }
.pop-enter-active { transition: opacity 130ms ease-out, transform 130ms cubic-bezier(0.2, 0, 0, 1); }
.pop-leave-active { transition: opacity 90ms ease-out; }
.pop-enter-from { opacity: 0; transform: translateY(-4px); }
.pop-leave-to { opacity: 0; }
</style>
