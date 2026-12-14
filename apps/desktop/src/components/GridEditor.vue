<script setup>
import { computed, reactive, ref } from "vue";
import { CELL_W, ROW_H, MAX_BOARD_DIM, clamp } from "../catalog";
import { t } from "../i18n";
import TileCell from "./TileCell.vue";

const props = defineProps({
  board: { type: Object, required: true },
  touch: { type: Boolean, default: false },
  zoom: { type: Number, default: 1 },
  scale: { type: Number, default: 1 },
  typeMeta: { type: Object, default: () => ({}) },
  customValues: { type: Object, default: () => ({}) },
  boardNames: { type: Object, default: () => ({}) },
  selectedIds: { type: Object, default: () => new Set() },
});
const emit = defineEmits([
  "tile-open", "tile-moved", "tile-add", "tile-exec", "tile-slider",
  "ctx-tile", "ctx-empty", "select-tile", "select-tiles", "clear-selection",
  "tiles-bulk-moved", "move-refused", "tile-gesture",
]);

const activeTiles = reactive(new Set());
const drag = ref(null);
const gridEl = ref(null);
const rubberBand = reactive({ active: false, startX: 0, startY: 0, curX: 0, curY: 0 });

const cell = computed(() => CELL_W * props.zoom);
const row = computed(() => ROW_H * props.zoom);
const screenCell = computed(() => cell.value * props.scale);
const screenRow = computed(() => row.value * props.scale);
const overlaps = (ax, ay, aw, ah, b) => !(ax + aw <= b.x || ax >= b.x + b.w || ay + ah <= b.y || ay >= b.y + b.h);

const rubberBandStyle = computed(() => ({
  left: `${Math.min(rubberBand.startX, rubberBand.curX)}px`,
  top: `${Math.min(rubberBand.startY, rubberBand.curY)}px`,
  width: `${Math.abs(rubberBand.curX - rubberBand.startX)}px`,
  height: `${Math.abs(rubberBand.curY - rubberBand.startY)}px`,
}));

const sizerStyle = computed(() => ({ width: `${props.board.width * screenCell.value}px`, height: `${props.board.height * screenRow.value}px` }));
const gridStyle = computed(() => ({
  transform: props.scale === 1 ? undefined : `scale(${props.scale})`,
  width: `${props.board.width * cell.value}px`,
  height: `${props.board.height * row.value}px`,
  backgroundImage: props.board.image ? `url(${props.board.image})` : "none",
  backgroundSize: "cover",
}));

const baseStyles = computed(() => new Map(
  props.board.buttons.map((tl) => [tl, {
    left: `${clamp(tl.x, 0, Math.max(0, props.board.width - tl.w)) * cell.value}px`,
    top: `${clamp(tl.y, 0, Math.max(0, props.board.height - tl.h)) * row.value}px`,
    width: `${clamp(tl.w, 1, props.board.width) * cell.value}px`,
    height: `${clamp(tl.h, 1, props.board.height) * row.value}px`,
    zIndex: 1,
  }]),
));

function tileStyle(tile) {
  const d = drag.value, base = baseStyles.value.get(tile);
  if (!d) return base;
  const isTarget = d.tile.id === tile.id;
  if (!isTarget && !(d.isGroupDrag && props.selectedIds.has(tile.id))) return base;
  const x = d.mode === "move" ? tile.x + d.cx : tile.x;
  const y = d.mode === "move" ? tile.y + d.cy : tile.y;
  const w = d.mode === "resize" && isTarget ? Math.max(1, tile.w + d.cw) : tile.w;
  const h = d.mode === "resize" && isTarget ? Math.max(1, tile.h + d.ch) : tile.h;
  return {
    ...base,
    left: `${(d.isGroupDrag ? x : clamp(x, 0, Math.max(0, props.board.width - w))) * cell.value}px`,
    top: `${(d.isGroupDrag ? y : clamp(y, 0, Math.max(0, props.board.height - h))) * row.value}px`,
    width: `${clamp(w, 1, props.board.width) * cell.value}px`,
    height: `${clamp(h, 1, props.board.height) * row.value}px`,
    zIndex: 10,
  };
}

const emptyCells = computed(() => {
  const w = Number(props.board.width), h = Number(props.board.height);
  if (!Number.isInteger(w) || !Number.isInteger(h) || w < 1 || h < 1 || w > MAX_BOARD_DIM || h > MAX_BOARD_DIM) return [];
  const occ = new Set();
  for (const tl of props.board.buttons) {
    const tw = clamp(Number(tl.w) || 1, 1, w), th = clamp(Number(tl.h) || 1, 1, h);
    for (let dy = 0; dy < th && tl.y + dy < h; dy++)
      for (let dx = 0; dx < tw && tl.x + dx < w; dx++)
        if (tl.x + dx >= 0 && tl.y + dy >= 0) occ.add(`${tl.x + dx},${tl.y + dy}`);
  }
  const cells = [];
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) if (!occ.has(`${x},${y}`)) cells.push({ x, y });
  return cells;
});

function bindWindowDrag(onMove, onUp) {
  const finish = (e) => {
    window.removeEventListener("pointermove", onMove);
    window.removeEventListener("pointerup", finish);
    window.removeEventListener("pointercancel", finish);
    onUp(e);
  };
  window.addEventListener("pointermove", onMove);
  window.addEventListener("pointerup", finish);
  window.addEventListener("pointercancel", finish);
}

function startDrag(tile, mode, event) {
  if (props.touch || event.button !== 0) return;
  event.preventDefault();
  if (mode === "move") {
    if (event.ctrlKey || event.shiftKey) emit("select-tile", { tile, additive: true });
    else if (!props.selectedIds.has(tile.id)) emit("select-tile", { tile, additive: false });
  }
  const isGroupDrag = mode === "move" && props.selectedIds.has(tile.id) && props.selectedIds.size > 1;
  drag.value = { tile, mode, isGroupDrag, startX: event.clientX, startY: event.clientY, cellW: screenCell.value, cellH: screenRow.value, cx: 0, cy: 0, cw: 0, ch: 0 };
  bindWindowDrag(
    (e) => {
      const d = drag.value;
      if (!d) return;
      d.cx = d.cw = Math.round((e.clientX - d.startX) / d.cellW);
      d.cy = d.ch = Math.round((e.clientY - d.startY) / d.cellH);
    },
    () => {
      const d = drag.value;
      drag.value = null;
      if (!d) return;
      if (d.mode === "move" && d.isGroupDrag) {
        if (!d.cx && !d.cy) { if (!event.ctrlKey && !event.shiftKey) emit("select-tile", { tile, additive: false }); return; }
        const sel = props.board.buttons.filter((b) => props.selectedIds.has(b.id));
        const unsel = props.board.buttons.filter((b) => !props.selectedIds.has(b.id));
        for (const tl of sel) {
          const nx = tl.x + d.cx, ny = tl.y + d.cy;
          if (nx < 0 || ny < 0 || nx + tl.w > props.board.width || ny + tl.h > props.board.height) { emit("move-refused", t("Cannot move: tiles would leave the grid")); return; }
          if (unsel.some((u) => overlaps(nx, ny, tl.w, tl.h, u))) { emit("move-refused", t("Cannot move: tiles would overlap other tiles")); return; }
        }
        emit("tiles-bulk-moved", sel.map((tl) => ({ tile: tl, prevGeom: { x: tl.x, y: tl.y, w: tl.w, h: tl.h }, nextGeom: { x: tl.x + d.cx, y: tl.y + d.cy, w: tl.w, h: tl.h } })));
      } else if (d.mode === "move") {
        const x = clamp(tile.x + d.cx, 0, Math.max(0, props.board.width - tile.w));
        const y = clamp(tile.y + d.cy, 0, Math.max(0, props.board.height - tile.h));
        if (x === tile.x && y === tile.y) return;
        if (props.board.buttons.some((u) => u.id !== tile.id && overlaps(x, y, tile.w, tile.h, u))) { emit("move-refused", t("Cannot move: tiles would overlap other tiles")); return; }
        emit("tile-moved", tile, x, y, tile.w, tile.h);
      } else {
        const w = clamp(tile.w + d.cw, 1, Math.max(1, props.board.width - tile.x));
        const h = clamp(tile.h + d.ch, 1, Math.max(1, props.board.height - tile.y));
        if (w === tile.w && h === tile.h) return;
        if (props.board.buttons.some((u) => u.id !== tile.id && overlaps(tile.x, tile.y, w, h, u))) { emit("move-refused", t("Cannot resize: tile would overlap another tile")); return; }
        emit("tile-moved", tile, tile.x, tile.y, w, h);
      }
    },
  );
}

function onTileTap(tile) {
  if (!props.touch || tile.mode === "slider") return;
  if (tile.mode === "toggle") activeTiles.has(tile.id) ? activeTiles.delete(tile.id) : activeTiles.add(tile.id);
  emit("tile-exec", tile);
}

const ARROW_DIRS = { ArrowUp: [0, -1], ArrowDown: [0, 1], ArrowLeft: [-1, 0], ArrowRight: [1, 0] };
function onGridKeydown(event) {
  const dir = ARROW_DIRS[event.key];
  if (props.selectedIds.size || !dir || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
  const slot = event.target.closest?.(".tile-slot");
  const current = slot && props.board.buttons.find((tl) => tl.id !== null && String(tl.id) === slot.dataset.tileId);
  if (!current) return;
  const [dx, dy] = dir, cx = current.x + current.w / 2, cy = current.y + current.h / 2;
  let best = null, bestScore = Infinity;
  for (const tl of props.board.buttons) {
    if (tl.id === null || tl.id === current.id) continue;
    const tx = tl.x + tl.w / 2 - cx, ty = tl.y + tl.h / 2 - cy;
    if ((dx && tx * dx <= 0) || (dy && ty * dy <= 0)) continue;
    const score = (dx ? Math.abs(tx) : Math.abs(ty)) + (dx ? Math.abs(ty) : Math.abs(tx)) * 2;
    if (score < bestScore) { bestScore = score; best = tl; }
  }
  if (!best) return;
  event.preventDefault();
  gridEl.value?.querySelector(`[data-tile-id="${best.id}"] .tile`)?.focus();
}

function onTileContext(tile, event) {
  if (props.touch) { emit("tile-open", tile); return; }
  if (!props.selectedIds.has(tile.id)) emit("select-tile", { tile, additive: false });
  emit("ctx-tile", tile, event);
}

function emptyCellAtEvent(event) {
  if (props.touch || event.target !== event.currentTarget) return null;
  const rect = event.currentTarget.getBoundingClientRect();
  const x = clamp(Math.floor((event.clientX - rect.left) / screenCell.value), 0, props.board.width - 1);
  const y = clamp(Math.floor((event.clientY - rect.top) / screenRow.value), 0, props.board.height - 1);
  return props.board.buttons.some((tl) => x >= tl.x && x < tl.x + tl.w && y >= tl.y && y < tl.y + tl.h) ? null : { x, y };
}
function onGridClick(e) { const pos = emptyCellAtEvent(e); if (pos) emit("tile-add", pos); }
function onGridContext(e) { const pos = emptyCellAtEvent(e); if (pos) emit("ctx-empty", pos, e); }

function onGridPointerDown(event) {
  if (props.touch || event.button !== 0 || event.target.closest(".tile")) return;
  const rect = gridEl.value?.getBoundingClientRect();
  if (!rect) return;
  const sx = (event.clientX - rect.left) / props.scale, sy = (event.clientY - rect.top) / props.scale;
  Object.assign(rubberBand, { startX: sx, startY: sy, curX: sx, curY: sy, active: false });
  bindWindowDrag(
    (e) => {
      rubberBand.curX = (e.clientX - rect.left) / props.scale;
      rubberBand.curY = (e.clientY - rect.top) / props.scale;
      if (Math.hypot(rubberBand.curX - rubberBand.startX, rubberBand.curY - rubberBand.startY) > 6) rubberBand.active = true;
    },
    (e) => {
      if (rubberBand.active) {
        const minX = Math.min(rubberBand.startX, rubberBand.curX), maxX = Math.max(rubberBand.startX, rubberBand.curX);
        const minY = Math.min(rubberBand.startY, rubberBand.curY), maxY = Math.max(rubberBand.startY, rubberBand.curY);
        const ids = props.board.buttons
          .filter((tl) => tl.id !== null && !((tl.x + tl.w) * cell.value < minX || tl.x * cell.value > maxX || (tl.y + tl.h) * row.value < minY || tl.y * row.value > maxY))
          .map((tl) => tl.id);
        emit("select-tiles", { ids, additive: e.ctrlKey || e.shiftKey });
        rubberBand.active = false;
      } else if (!e.ctrlKey && !e.shiftKey) {
        emit("clear-selection");
      }
    },
  );
}
</script>

<template>
  <div class="board-scroll">
    <div class="board-sizer" :style="sizerStyle">
      <div ref="gridEl" class="board-grid" :class="{ touch }" :style="gridStyle" @pointerdown="onGridPointerDown" @click="onGridClick" @contextmenu.prevent="onGridContext" @keydown="onGridKeydown">
        <div v-if="rubberBand.active" class="rubber-band" :style="rubberBandStyle"></div>
        <template v-if="!touch">
          <div
            v-for="c in emptyCells"
            :key="`empty-${c.x}-${c.y}`"
            class="tile-slot"
            :style="{ left: `${c.x * cell}px`, top: `${c.y * row}px`, width: `${cell}px`, height: `${row}px` }"
            @click.stop="$emit('tile-add', { x: c.x, y: c.y })"
            @contextmenu.prevent.stop="!touch && $emit('ctx-empty', { x: c.x, y: c.y }, $event)"
          ><div class="empty-cell"></div></div>
        </template>
        <TileCell
          v-for="tile in board.buttons"
          :key="tile.id ?? `fill-${tile.x}-${tile.y}`"
          class="tile-slot"
          :style="tileStyle(tile)"
          :data-tile-id="tile.id"
          :tile="tile"
          :touch="touch"
          :type-meta="typeMeta"
          :custom-values="customValues"
          :board-names="boardNames"
          :selected="selectedIds.has(tile.id)"
          :active="activeTiles.has(tile.id)"
          :dragging="Boolean(drag && (drag.tile.id === tile.id || (drag.isGroupDrag && selectedIds.has(tile.id))))"
          @open="$emit('tile-open', tile)"
          @ctx="onTileContext(tile, $event)"
          @down="startDrag(tile, 'move', $event)"
          @tap="onTileTap(tile)"
          @gesture="$emit('tile-gesture', $event)"
          @slider="(value) => $emit('tile-slider', tile, value)"
          @resize="startDrag(tile, 'resize', $event)"
        />
      </div>
    </div>
  </div>
</template>

<style scoped>
.board-scroll { position: absolute; inset: 0; overflow: auto; display: flex; padding: 20px; }
.board-sizer { position: relative; flex: none; margin: auto; }
.board-grid { position: relative; display: block; background-size: cover; transform-origin: 0 0; }
.rubber-band { position: absolute; border: 1.5px solid var(--accent, #1abc9c); background: rgba(26, 188, 156, 0.16); border-radius: 4px; pointer-events: none; z-index: 40; }
.tile-slot { position: absolute; padding: 5px; }
.tile-slot:has(> .empty-cell) { cursor: pointer; }
.touch .tile-slot { cursor: default; }
.empty-cell { position: relative; width: 100%; height: 100%; border-radius: 8px; background: rgba(0, 0, 0, 0.06); border: 1px dashed rgba(255, 255, 255, 0.11); transition: background 120ms ease-out, border-color 120ms ease-out; }
.empty-cell::before, .empty-cell::after { content: ""; position: absolute; left: 50%; top: 50%; width: 18px; height: 2px; border-radius: 1px; background: rgba(255, 255, 255, 0.85); transform: translate(-50%, -50%); opacity: 0; transition: opacity 120ms ease-out; }
.empty-cell::after { transform: translate(-50%, -50%) rotate(90deg); }
.tile-slot:hover > .empty-cell { background: rgba(0, 0, 0, 0.16); border-color: rgba(255, 255, 255, 0.4); }
.tile-slot:hover > .empty-cell::before, .tile-slot:hover > .empty-cell::after { opacity: 1; }
</style>
