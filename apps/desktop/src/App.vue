<script setup>
import { computed, onMounted, onUnmounted, reactive, ref, watch } from "vue";
import { listen } from "@tauri-apps/api/event";
import { save, open } from "@tauri-apps/plugin-dialog";
import { ask, confirmState } from "./confirm";
import { api } from "./api";
import { t } from "./i18n";
import { CATALOG, CELL_W, ROW_H, clamp } from "./catalog";
import GridEditor from "./components/GridEditor.vue";
import EditTileModal from "./components/EditTileModal.vue";
import BoardModal from "./components/BoardModal.vue";
import SettingsOverlay from "./components/SettingsOverlay.vue";
import OperatorAskModal from "./components/OperatorAskModal.vue";
import ConfirmDialog from "./components/ConfirmDialog.vue";
import SeasonAmbient from "./components/season/SeasonAmbient.vue";
import SeasonBurst from "./components/season/SeasonBurst.vue";
import { applySeason, season, seasonOn } from "./season.js";
import { adoptLegacyPet } from "./tamagotchi";
import {
  Ellipsis, Eraser, FileDown, FileUp, Minus, PanelLeft, PanelLeftClose,
  Pencil, Play, Plus, Redo2, Scan, Settings, Trash2, Undo2, Wifi, WifiOff, X,
} from "lucide-vue-next";
import { uiIcon } from "./uiIcons";
import {
  createEditorHistory, tileCreateCommand, tileEditCommand, tileDeleteCommand, tileMoveCommand,
  boardCreateCommand, boardCreateFromSnapshotCommand, boardEditCommand, boardDeleteCommand,
  boardClearCommand, tileBulkMoveCommand, tileBulkDeleteCommand, tileBulkCreateCommand, tileBulkEditCommand,
} from "./editorHistory";

const boards = ref([]);
const currentId = ref(null);
const status = ref({ dbOk: false, port: 0, clients: 0, version: "" });
const touchMode = ref(false);
const touchBoardId = ref(null);
const knownInputs = ref([]);
const audioDevices = ref([]);
const history = createEditorHistory(100);
const canUndo = ref(false);
const canRedo = ref(false);
const selectedTileIds = ref(new Set());
const bulkColorModal = ref(null);
const targetBoardModal = ref(null);
const customValues = reactive({});
const settingsOpen = ref(false);
const settingsPage = ref(null);
const contextMenu = ref(null);
const flash = ref(null);
const tileClipboard = ref(null);
const zoomMode = ref("fit");
const manualZoom = ref(1);
const canvasEl = ref(null);
const seasonBurst = ref(null);
const canvasSize = reactive({ w: 0, h: 0 });
const sidebarVisible = ref(true);
const kebabOpen = ref(false);
const editingTile = ref(null);
const createFlow = ref(null);
const boardModal = ref(null);
const dragBoardId = ref(null);
const dropIndex = ref(null);
const dragSlotH = ref(0);

const updateHistoryFlags = () => { canUndo.value = history.canUndo(); canRedo.value = history.canRedo(); };
const pushHistory = (cmd) => { history.push(cmd); updateHistoryFlags(); };

let flashTimer = null;
function flashError(message, error) {
  if (error) console.error(message, error);
  flash.value = error ? `${message}: ${error}` : message;
  clearTimeout(flashTimer);
  flashTimer = setTimeout(() => (flash.value = null), 6000);
}

async function runHistory(dir) {
  if (!(dir === "undo" ? history.canUndo() : history.canRedo())) return;
  try {
    await history[dir](api);
    await loadBoards();
    updateHistoryFlags();
  } catch (e) {
    flashError(t(dir === "undo" ? "Undo failed" : "Redo failed"), e);
  }
}

const overlaps = (ax, ay, aw, ah, b) => !(ax + aw <= b.x || ax >= b.x + b.w || ay + ah <= b.y || ay >= b.y + b.h);

function fitsAt(board, tiles, dx, dy, others = board.buttons) {
  return tiles.every((tl) => {
    const nx = tl.x + dx, ny = tl.y + dy;
    return nx >= 0 && ny >= 0 && nx + tl.w <= board.width && ny + tl.h <= board.height && !others.some((o) => overlaps(nx, ny, tl.w, tl.h, o));
  });
}

function findGroupOffset(board, tiles, preferred = null) {
  if (preferred && fitsAt(board, tiles, preferred[0], preferred[1])) return preferred;
  const minX = Math.min(...tiles.map((tl) => tl.x)), minY = Math.min(...tiles.map((tl) => tl.y));
  const groupW = Math.max(...tiles.map((tl) => tl.x + tl.w)) - minX;
  const groupH = Math.max(...tiles.map((tl) => tl.y + tl.h)) - minY;
  for (let y = 0; y <= Math.max(0, board.height - groupH); y++) {
    for (let x = 0; x <= Math.max(0, board.width - groupW); x++) {
      const dx = x - minX, dy = y - minY;
      if (tiles.every((tl) => !board.buttons.some((o) => overlaps(tl.x + dx, tl.y + dy, tl.w, tl.h, o)))) return [dx, dy];
    }
  }
  return preferred || [0, 0];
}

async function cloneTiles(board, tiles, offsetX, offsetY) {
  const created = [];
  for (const tl of tiles) {
    const w = Math.max(1, tl.w || 1), h = Math.max(1, tl.h || 1);
    const x = clamp(tl.x + offsetX, 0, Math.max(0, board.width - w));
    const y = clamp(tl.y + offsetY, 0, Math.max(0, board.height - h));
    const id = await api.createButton(board.id, tl.type || "key", tl.mode || "button", x, y);
    const snapshot = { ...tl, id, board_id: board.id, x, y, w, h };
    await api.updateButton(snapshot);
    created.push({ id, snapshot });
  }
  return created;
}

function openTargetBoardModal(mode, tiles) {
  const others = boards.value.filter((b) => b.id !== currentId.value);
  if (!others.length) { flashError(t("No other boards to choose from")); return; }
  targetBoardModal.value = { mode, tiles: tiles.map((tl) => ({ ...tl })), targetBoardId: others[0].id };
}

async function executeTransferToBoard() {
  if (!targetBoardModal.value) return;
  const target = boards.value.find((b) => b.id === targetBoardModal.value.targetBoardId);
  if (!target) return;
  const { tiles, mode } = targetBoardModal.value;
  const [ox, oy] = findGroupOffset(target, tiles);
  try {
    if (mode === "move") {
      const moves = [];
      for (const tl of tiles) {
        const tx = clamp(tl.x + ox, 0, Math.max(0, target.width - tl.w));
        const ty = clamp(tl.y + oy, 0, Math.max(0, target.height - tl.h));
        await api.moveButton(tl.id, target.id, tx, ty, tl.w, tl.h);
        moves.push({ id: tl.id, boardId: tl.board_id, prevBoardId: tl.board_id, nextBoardId: target.id, prevGeom: { x: tl.x, y: tl.y, w: tl.w, h: tl.h }, nextGeom: { x: tx, y: ty, w: tl.w, h: tl.h } });
      }
      pushHistory(tileBulkMoveCommand({ moves }));
      selectedTileIds.value = new Set();
    } else {
      const createdTiles = await cloneTiles(target, tiles, ox, oy);
      pushHistory(tileBulkCreateCommand({ createdTiles, boardId: target.id }));
    }
    targetBoardModal.value = null;
    await loadBoards();
  } catch (e) {
    flashError(t(mode === "move" ? "Moving tiles failed" : "Copying tiles failed"), e);
    await loadBoards();
  }
}

watch(currentId, () => { selectedTileIds.value = new Set(); });

function onSelectTile({ tile, additive }) {
  const next = new Set(additive ? selectedTileIds.value : []);
  if (additive && next.has(tile.id)) next.delete(tile.id); else next.add(tile.id);
  selectedTileIds.value = next;
}
function onSelectTiles({ ids, additive }) {
  const next = additive ? new Set(selectedTileIds.value) : new Set();
  ids.forEach((id) => next.add(id));
  selectedTileIds.value = next;
}

async function onTilesBulkMoved(moves) {
  try {
    for (const m of moves) await api.moveButton(m.tile.id, m.tile.board_id, m.nextGeom.x, m.nextGeom.y, m.nextGeom.w, m.nextGeom.h);
    pushHistory(tileBulkMoveCommand({ moves: moves.map((m) => ({ id: m.tile.id, boardId: m.tile.board_id, prevGeom: m.prevGeom, nextGeom: m.nextGeom })) }));
    await loadBoards();
  } catch (e) {
    flashError(t("Moving the tile group failed"), e);
    await loadBoards();
  }
}

const getSelectedTiles = () => currentBoard.value?.buttons.filter((b) => selectedTileIds.value.has(b.id)) || [];

async function deleteSelectedTiles() {
  const list = getSelectedTiles();
  if (!list.length) return;
  const ok = await ask(
    list.length === 1 ? t(`Delete tile "{name}"?`, { name: list[0].title || list[0].type }) : t(`Delete {count} selected tiles?`, { count: list.length }),
    { title: t("Delete tiles"), okLabel: t("Delete"), cancelLabel: t("Cancel"), kind: "warning" },
  );
  if (!ok) return;
  try {
    for (const tl of list) await api.deleteButton(tl.id, tl.board_id);
    pushHistory(tileBulkDeleteCommand({ tiles: list }));
    selectedTileIds.value = new Set();
    await loadBoards();
  } catch (e) {
    flashError(t("Deleting tiles failed"), e);
    await loadBoards();
  }
}

function copySelectedTiles() {
  const list = getSelectedTiles();
  if (list.length) tileClipboard.value = list.map((tl) => ({ ...tl }));
}

async function duplicateOrPaste(tiles, preferred, errMsg) {
  const board = currentBoard.value;
  if (!board || !tiles.length) return;
  const [ox, oy] = findGroupOffset(board, tiles, preferred);
  try {
    const createdTiles = await cloneTiles(board, tiles, ox, oy);
    pushHistory(tileBulkCreateCommand({ createdTiles, boardId: board.id }));
    selectedTileIds.value = new Set(createdTiles.map((c) => c.id));
    await loadBoards();
  } catch (e) {
    flashError(t(errMsg), e);
    await loadBoards();
  }
}

const duplicateTiles = (tiles) => duplicateOrPaste(tiles, [1, 1], "Duplicating tiles failed");
const pasteClipboardTiles = () => {
  if (!tileClipboard.value) return;
  const tiles = Array.isArray(tileClipboard.value) ? tileClipboard.value : [tileClipboard.value];
  return duplicateOrPaste(tiles, null, "Pasting tiles failed");
};

async function pasteTile(snapshot, pos) {
  const board = currentBoard.value;
  if (!board) return;
  try {
    const [created] = await cloneTiles(board, [{ ...snapshot, x: pos.x, y: pos.y }], 0, 0);
    pushHistory(tileCreateCommand({ tileSnapshot: created.snapshot, boardId: board.id }));
    await loadBoards();
  } catch (e) {
    flashError(t("Pasting the tile failed"), e);
  }
}

async function nudgeSelection(dx, dy) {
  const board = currentBoard.value;
  const sel = getSelectedTiles();
  if (!board || !sel.length) return;
  const others = board.buttons.filter((b) => !selectedTileIds.value.has(b.id));
  if (!fitsAt(board, sel, dx, dy, others)) {
    flashError(t("Cannot move: tiles would leave the grid or overlap others"));
    return;
  }
  await onTilesBulkMoved(sel.map((tl) => ({ tile: tl, prevGeom: { x: tl.x, y: tl.y, w: tl.w, h: tl.h }, nextGeom: { x: tl.x + dx, y: tl.y + dy, w: tl.w, h: tl.h } })));
}

async function applyBulkColor(color) {
  const list = getSelectedTiles();
  if (!list.length) return;
  try {
    const edits = [];
    for (const tl of list) {
      const next = { ...tl, color };
      await api.updateButton(next);
      edits.push({ id: tl.id, prevSnapshot: { ...tl }, nextSnapshot: next });
    }
    pushHistory(tileBulkEditCommand({ edits }));
    bulkColorModal.value = null;
    await loadBoards();
  } catch (e) {
    flashError(t("Changing tile colors failed"), e);
    await loadBoards();
  }
}

let hidden = document.hidden;
let pendingStatus = {};
const jsonEqual = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const GRAPH_SAMPLES = 60;
const isGraphSample = (s) => typeof s === "number" || (typeof s === "string" && s.trim() !== "" && Number.isFinite(Number(s)));

function onStatusUpdate(payload) {
  const data = payload?.data;
  if (!data || typeof data !== "object") return;
  if (hidden) { pendingStatus[payload.app] = { ...pendingStatus[payload.app], ...data }; return; }
  applyStatusUpdate(payload);
}

function onWindowBlur() {
  document.documentElement.classList.add("window-inactive");
}

function onWindowFocus() {
  document.documentElement.classList.toggle("window-inactive", document.hidden);
}

function onVisibilityChange() {
  hidden = document.hidden;
  if (hidden) {
    document.documentElement.classList.add("window-inactive");
    return;
  }
  if (typeof document.hasFocus !== "function" || document.hasFocus()) {
    document.documentElement.classList.remove("window-inactive");
  }
  const buffered = pendingStatus;
  pendingStatus = {};
  for (const [app, data] of Object.entries(buffered)) applyStatusUpdate({ app, data });
  // Re-sync the pet snapshot on restore: transitions emitted while hidden were dropped by the backend.
  api.getPet().then((s) => { if (s) customValues.pet = s; }).catch(() => {});
}

function applyStatusUpdate(payload) {
  const data = payload?.data;
  if (!data || typeof data !== "object") return;
  if (payload.app !== "APP_CUSTOM_VALUE" && payload.app !== "THIRD_PARTY_APP") return;
  for (const [key, value] of Object.entries(data)) {
    if (typeof value !== "object" || value === null) {
      customValues[key] = value;
    } else if (isGraphSample(value.value)) {
      const prev = customValues[key];
      if (prev && Array.isArray(prev.values) && jsonEqual({ ...value, value: null, values: [] }, { ...prev, value: null, values: [] })) {
        prev.value = value.value;
        prev.values.push(value.value);
        if (prev.values.length > GRAPH_SAMPLES) prev.values.shift();
      } else {
        customValues[key] = { ...value, values: [...(prev?.values ?? []), value.value].slice(-GRAPH_SAMPLES) };
      }
    } else if (!jsonEqual(value, customValues[key])) {
      customValues[key] = value;
    }
  }
}

const typeMeta = computed(() => {
  const map = {};
  const put = (e) => { map[e.value] = { label: e.label || e.value, icon: e.icon || "", color: e.color || "", mode: e.mode || "" }; };
  CATALOG.forEach((e) => { if (e.value) put(e); });
  knownInputs.value.forEach(put);
  return map;
});

function openContextMenu(event, items) {
  contextMenu.value = { x: Math.min(event.clientX, window.innerWidth - 216), y: Math.min(event.clientY, window.innerHeight - 44 - items.length * 38), items };
}
const copyTile = (tile) => { tileClipboard.value = { ...tile }; };
const closeContextMenu = () => { contextMenu.value = null; };
const runContextItem = (item) => { closeContextMenu(); item.run(); };

function tileContextMenu(tile, event) {
  if (selectedTileIds.value.size > 1 && selectedTileIds.value.has(tile.id)) {
    const count = selectedTileIds.value.size;
    const sel = getSelectedTiles();
    openContextMenu(event, [
      { label: t(`Copy ({count} tiles)`, { count }), icon: "copy", run: copySelectedTiles },
      { label: t(`Duplicate ({count} tiles)`, { count }), icon: "clone", run: () => duplicateTiles(sel) },
      { label: t("Move to board..."), icon: "arrows-alt", run: () => openTargetBoardModal("move", sel) },
      { label: t("Copy to board..."), icon: "copy", run: () => openTargetBoardModal("copy", sel) },
      { label: t("Change color..."), icon: "palette", run: () => (bulkColorModal.value = { color: tile.color || "#ef4836" }) },
      { label: t(`Delete ({count} tiles)`, { count }), icon: "trash", danger: true, run: deleteSelectedTiles },
    ]);
    return;
  }
  openContextMenu(event, [
    { label: t("Edit tile"), icon: "pen", run: () => (editingTile.value = tile) },
    { label: t("Run now"), icon: "play", run: () => runTileNow(tile.id) },
    { label: t("Copy"), icon: "copy", run: () => (tileClipboard.value = { ...tile }) },
    { label: t("Duplicate"), icon: "clone", run: () => duplicateTiles([tile]) },
    { label: t("Move to board..."), icon: "arrows-alt", run: () => openTargetBoardModal("move", [tile]) },
    { label: t("Copy to board..."), icon: "copy", run: () => openTargetBoardModal("copy", [tile]) },
    { label: t("Delete"), icon: "trash", danger: true, run: () => tileDeleted(tile) },
  ]);
}

function emptyContextMenu(pos, event) {
  openContextMenu(event, [
    { label: t("New button here"), icon: "plus", run: () => (createFlow.value = { ...pos, boardId: currentId.value }) },
    ...(tileClipboard.value ? [{
      label: t("Paste button here"), icon: "paste",
      run: () => {
        const tiles = Array.isArray(tileClipboard.value) ? tileClipboard.value : [tileClipboard.value];
        if (tiles.length === 1) pasteTile(tiles[0], pos); else pasteClipboardTiles();
      },
    }] : []),
  ]);
}

async function confirmClearBoard(board) {
  if (!board) return;
  if (!(await ask(t(`Clear every tile from "{name}"?`, { name: board.name }), { title: t("Clear board"), okLabel: t("Clear"), kind: "warning" }))) return;
  const tilesSnapshot = (board.buttons || []).map((b) => ({ ...b }));
  try {
    await api.clearBoard(board.id);
    pushHistory(boardClearCommand({ boardId: board.id, tilesSnapshot }));
  } catch (e) { flashError(t("Clearing the board failed"), e); return; }
  await loadBoards();
}

async function confirmDeleteBoard(board) {
  if (!board) return;
  if (!(await ask(t(`Delete board "{name}"?`, { name: board.name }), { title: t("Delete board"), okLabel: t("Delete"), kind: "warning" }))) return;
  const boardSnapshot = { ...board, buttons: (board.buttons || []).map((b) => ({ ...b })) };
  try {
    await api.deleteBoard(board.id);
    pushHistory(boardDeleteCommand({ boardSnapshot }));
  } catch (e) { flashError(t("Deleting the board failed"), e); return; }
  await loadBoards();
}

function boardContextMenu(board, event) {
  openContextMenu(event, [
    { label: t("Edit board"), icon: "pen", run: () => (boardModal.value = { mode: "edit", board }) },
    { label: t("Set current"), icon: "check", run: () => (currentId.value = board.id) },
    { label: t("Clear tiles"), icon: "eraser", run: () => confirmClearBoard(board) },
    { label: t("Delete board"), icon: "trash", danger: true, run: () => confirmDeleteBoard(board) },
  ]);
}

watch(() => customValues.season, (v) => { if (v !== undefined) applySeason(v); });
function onCanvasPointer(e) {
  if (touchMode.value && seasonOn.value && e.target?.closest?.(".tile")) seasonBurst.value?.burst(e.clientX, e.clientY);
}

const canvasObserver = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(([e]) => { canvasSize.w = e.contentRect.width; canvasSize.h = e.contentRect.height; });
watch(canvasEl, (el, old) => { if (old) canvasObserver?.unobserve(old); if (el) canvasObserver?.observe(el); });

function fitScale(board, padX, padY) {
  if (!board || !canvasSize.w || !canvasSize.h) return 1;
  return clamp(Math.floor(Math.min((canvasSize.w - padX) / (board.width * CELL_W), (canvasSize.h - padY) / (board.height * ROW_H)) * 100) / 100, 0.5, 1.5);
}

const currentBoard = computed(() => boards.value.find((b) => b.id === currentId.value) || null);
const boardBg = computed(() => currentBoard.value?.background || "#437072");
const zoom = computed(() => (zoomMode.value === "fit" ? fitScale(currentBoard.value, 88, 120) : manualZoom.value));
const touchBoard = computed(() => boards.value.find((b) => b.id === touchBoardId.value) || currentBoard.value);
const touchScale = computed(() => fitScale(touchBoard.value, 48, 48));
const boardNames = computed(() => Object.fromEntries(boards.value.map((b) => [b.id, b.name || t("Untitled")])));

async function loadCore() {
  status.value = await api.serverStatus();
  knownInputs.value = await api.listKnownInputs();
  audioDevices.value = await api.listAudioDevices().catch(() => []);
}

async function loadBoards() {
  if (status.value.dbOk) {
    boards.value = await api.listBoards();
    if (!boards.value.some((b) => b.id === currentId.value)) currentId.value = boards.value[0]?.id ?? null;
  }
  if (!boards.value.some((b) => b.id === touchBoardId.value)) touchBoardId.value = currentId.value;
}

const load = async () => { await loadCore(); await loadBoards(); };
const openSettings = (page) => { settingsPage.value = page; settingsOpen.value = true; };

function boardDragStart(board, e) {
  dragBoardId.value = board.id;
  dragSlotH.value = e.currentTarget.getBoundingClientRect().height;
  e.dataTransfer.effectAllowed = "move";
  e.dataTransfer.setData("text/plain", board.name || "");
}
const boardDragEnd = () => { dragBoardId.value = null; dropIndex.value = null; dragSlotH.value = 0; };
function boardDragOver(e) {
  if (dragBoardId.value === null || !dragSlotH.value) return;
  const rect = e.currentTarget.getBoundingClientRect();
  const inner = e.clientY - rect.top - parseFloat(getComputedStyle(e.currentTarget).paddingTop);
  dropIndex.value = clamp(Math.round(inner / dragSlotH.value), 0, boards.value.length);
}
function boardShift(i) {
  if (dragBoardId.value === null || dropIndex.value === null) return null;
  const from = boards.value.findIndex((b) => b.id === dragBoardId.value);
  if (from < 0 || i === from) return null;
  if (dropIndex.value > from + 1 && i > from && i < dropIndex.value) return { transform: `translateY(${-dragSlotH.value}px)` };
  if (dropIndex.value < from && i >= dropIndex.value && i < from) return { transform: `translateY(${dragSlotH.value}px)` };
  return null;
}
async function boardDrop() {
  const target = dropIndex.value;
  const from = boards.value.findIndex((b) => b.id === dragBoardId.value);
  boardDragEnd();
  if (from < 0 || target === null || boards.value.length < 2) return;
  const next = boards.value.slice();
  const [moved] = next.splice(from, 1);
  const at = target > from ? target - 1 : target;
  if (at === from) return;
  next.splice(at, 0, moved);
  boards.value = next;
  try { await api.reorderBoards(next.map((b) => b.id)); }
  catch (e) { flashError(t("Reordering boards failed"), e); loadBoards(); }
}

async function tileCreated(form) {
  const board = boards.value.find((b) => b.id === (form.board_id ?? currentId.value));
  if (!board) return;
  try {
    const id = await api.createButton(board.id, form.type, form.mode || "button", form.x, form.y);
    const full = { ...form, id, board_id: board.id, w: form.w || 1, h: form.h || 1 };
    await api.updateButton(full);
    pushHistory(tileCreateCommand({ tileSnapshot: full, boardId: board.id }));
    createFlow.value = null;
    await loadBoards();
  } catch (e) { flashError(t("Creating the tile failed"), e); }
}

const tileSlider = (tile, v) => api.execSlider(tile.id, v).catch((e) => flashError(t("Slider change failed"), e));
const runTileNow = (id) => api.execButton(id).catch((e) => flashError(t("Running the tile failed"), e));
const onTileGesture = ({ tile, gesture }) => api.execButtonGesture(tile.id, gesture).catch((e) => flashError(t(`Gesture "{gesture}" failed`, { gesture }), e));

async function tileMoved(tile, x, y, w, h) {
  const prevGeom = { x: tile.x, y: tile.y, w: tile.w, h: tile.h };
  try {
    await api.moveButton(tile.id, tile.board_id, x, y, w, h);
    pushHistory(tileMoveCommand({ id: tile.id, boardId: tile.board_id, prevGeom, nextGeom: { x, y, w, h } }));
    Object.assign(tile, { x, y, w, h });
  } catch (e) { flashError(t("Moving the tile failed"), e); await loadBoards(); }
}

async function tileEdited(button) {
  const prev = boards.value.flatMap((b) => b.buttons).find((b) => b.id === button.id);
  try { await api.updateButton(button); }
  catch (e) { flashError(t("Saving the tile failed"), e); return; }
  if (prev) pushHistory(tileEditCommand({ prevSnapshot: { ...prev }, nextSnapshot: { ...button } }));
  editingTile.value = null;
  await loadBoards();
}

async function tileDeleted(tile) {
  if (!(await ask(t(`Delete tile "{name}"?`, { name: tile.title || tile.type }), { title: t("Delete tile"), okLabel: t("Delete"), kind: "warning" }))) return;
  try {
    await api.deleteButton(tile.id, tile.board_id);
    pushHistory(tileDeleteCommand({ tileSnapshot: { ...tile } }));
  } catch (e) { flashError(t("Deleting the tile failed"), e); return; }
  editingTile.value = null;
  await loadBoards();
}

async function doExport() {
  kebabOpen.value = false;
  if (!boards.value.length) return;
  const path = await save({ filters: [{ name: t("Board JSON"), extensions: ["boardjson"] }] });
  if (path) api.exportBoards(boards.value.map((b) => b.id), path).catch((e) => flashError(t("Exporting boards failed"), e));
}

async function doImport() {
  kebabOpen.value = false;
  const path = await open({ multiple: false, filters: [{ name: t("Board JSON"), extensions: ["boardjson"] }] });
  if (!path) return;
  try {
    await api.importBoards(path);
    history.clear(); updateHistoryFlags();
    await loadBoards();
  } catch (e) { flashError(t("Importing boards failed"), e); }
}

const toggleTouch = () => { touchBoardId.value = touchMode.value ? touchBoardId.value : currentId.value; touchMode.value = !touchMode.value; };
const bumpZoom = (dir) => { manualZoom.value = clamp(Math.round((zoom.value + dir * 0.1) * 10) / 10, 0.5, 1.5); zoomMode.value = "manual"; };
const resetZoom = () => { manualZoom.value = 1; zoomMode.value = "manual"; };

let unlisteners = [];
onMounted(async () => {
  adoptLegacyPet().catch(() => false).then(() => api.getPet()).then((s) => { if (s && customValues.pet === undefined) customValues.pet = s; }).catch(() => {});
  unlisteners.push(
    await listen("toggle-touch-mode", toggleTouch),
    await listen("change-board", (e) => { touchBoardId.value = e.payload; if (!touchMode.value) currentId.value = e.payload; }),
    await listen("app-status-update", (e) => onStatusUpdate(e.payload)),
  );
  window.addEventListener("mousedown", onGlobalMousedown, true);
  window.addEventListener("keydown", onKeydown, true);
  window.addEventListener("blur", onWindowBlur);
  window.addEventListener("focus", onWindowFocus);
  document.addEventListener("visibilitychange", onVisibilityChange);
  document.documentElement.classList.toggle("window-inactive", document.hidden);
  load().catch((e) => console.error("initial load failed", e)).finally(() => {
    api.takePendingTouchToggle().then((p) => { if (p) toggleTouch(); }).catch(() => {});
  });
});
onUnmounted(() => {
  window.removeEventListener("mousedown", onGlobalMousedown, true);
  window.removeEventListener("keydown", onKeydown, true);
  window.removeEventListener("blur", onWindowBlur);
  window.removeEventListener("focus", onWindowFocus);
  document.removeEventListener("visibilitychange", onVisibilityChange);
  document.documentElement.classList.remove("window-inactive");
  unlisteners.forEach((f) => f());
  canvasObserver?.disconnect();
});

function onBoardModalSaved(info) {
  boardModal.value = null;
  if (info) {
    const map = {
      create: () => boardCreateCommand({ boardId: info.id, name: info.name, background: info.background, width: info.width, height: info.height }),
      edit: () => boardEditCommand({ prevSnapshot: info.prev, nextSnapshot: info.next }),
      clear: () => boardClearCommand({ boardId: info.boardId, tilesSnapshot: info.buttons }),
      delete: () => boardDeleteCommand({ boardSnapshot: info.board }),
      template: () => boardCreateFromSnapshotCommand({ boardSnapshot: info.board }),
    };
    if (map[info.mode]) pushHistory(map[info.mode]());
  }
  const opened = info?.mode === "template" ? info.board.id : null;
  load().then(() => { if (opened != null && boards.value.some((b) => b.id === opened)) currentId.value = opened; });
}

const onGlobalMousedown = (e) => { if (!e.target.closest?.(".ctx-menu")) closeContextMenu(); };

const ARROWS = { ArrowUp: [0, -1], ArrowDown: [0, 1], ArrowLeft: [-1, 0], ArrowRight: [1, 0] };
function onKeydown(e) {
  if (confirmState.open) return;
  if (e.key === "Escape") {
    closeContextMenu();
    if (selectedTileIds.value.size) { selectedTileIds.value = new Set(); e.preventDefault(); return; }
  }
  const tgt = e.target;
  if ((tgt && (["INPUT", "TEXTAREA", "SELECT"].includes(tgt.tagName) || tgt.isContentEditable)) || editingTile.value || createFlow.value || boardModal.value || settingsOpen.value || targetBoardModal.value) return;
  if ((e.ctrlKey || e.metaKey) && !e.altKey) {
    const k = e.key.toLowerCase();
    if (k === "z") { e.preventDefault(); runHistory(e.shiftKey ? "redo" : "undo"); }
    else if (k === "y") { e.preventDefault(); runHistory("redo"); }
    else if (k === "c" && selectedTileIds.value.size) { e.preventDefault(); copySelectedTiles(); }
    else if (k === "v" && tileClipboard.value) { e.preventDefault(); pasteClipboardTiles(); }
    else if (k === "d" && selectedTileIds.value.size) { e.preventDefault(); const sel = getSelectedTiles(); if (sel.length) duplicateTiles(sel); }
  } else if (!e.ctrlKey && !e.metaKey && !e.altKey && selectedTileIds.value.size) {
    if (e.key === "Delete" || e.key === "Backspace") { e.preventDefault(); deleteSelectedTiles(); }
    else if (ARROWS[e.key]) { e.preventDefault(); nudgeSelection(...ARROWS[e.key]); }
  }
}

const tileModalProps = computed(() => ({
  boards: boards.value, boardBackground: boardBg.value, knownInputs: knownInputs.value,
  audioDevices: audioDevices.value,
}));
</script>

<template>
  <div class="app" :class="{ 'is-touch': touchMode }" @contextmenu.prevent>
    <aside v-if="!touchMode && sidebarVisible" class="sidebar">
      <div class="brand">
        <svg class="brand-mark" aria-hidden="true" viewBox="52 48 152 160">
          <path fill="#1abc9c" d="M66 48H96A14 14 0 0 1 110 62V194A14 14 0 0 1 96 208H66A14 14 0 0 1 52 194V62A14 14 0 0 1 66 48Z" />
          <path fill="#1abc9c" fill-rule="evenodd" d="M138 48H156A48 48 0 0 1 156 144H138A14 14 0 0 1 124 130V62A14 14 0 0 1 138 48ZM124 79H156A17 17 0 0 1 156 113H124Z" />
          <path fill="#2c353e" d="M138 158H190A14 14 0 0 1 204 172V194A14 14 0 0 1 190 208H138A14 14 0 0 1 124 194V172A14 14 0 0 1 138 158Z" />
        </svg>
        <span class="brand-name">Pulpit</span>
        <span class="brand-ver tnum">{{ status.version || "" }}</span>
      </div>

      <div class="side-head"><span class="side-caption">{{ t("Boards") }}</span></div>

      <div class="boards" @dragover.prevent="boardDragOver" @drop.prevent="boardDrop">
        <button
          v-for="(b, i) in boards"
          :key="b.id"
          class="board-entry"
          :class="{ active: b.id === currentId, 'drag-src': b.id === dragBoardId }"
          :style="boardShift(i)"
          draggable="true"
          @click="currentId = b.id"
          @contextmenu.prevent="boardContextMenu(b, $event)"
          @dragstart="boardDragStart(b, $event)"
          @dragend="boardDragEnd"
        >
          <span class="board-swatch" :style="{ background: b.background || 'var(--canvas)', backgroundImage: b.image ? `url(${b.image})` : undefined }"></span>
          <span class="board-name">{{ b.name || t("Untitled") }}</span>
          <span class="board-meta tnum">{{ b.width }}×{{ b.height }}</span>
        </button>
        <button class="side-add" :disabled="!status.dbOk" @click="boardModal = { mode: 'create' }">
          <Plus :size="15" :stroke-width="2.2" />{{ t("New board") }}
        </button>
      </div>

      <div class="side-foot">
        <button class="server-card" :class="{ bad: !status.dbOk }" :title="t('Settings and tablet pairing')" @click="openSettings('tablets')">
          <span class="server-icon">
            <component :is="status.dbOk ? Wifi : WifiOff" :size="16" />
            <span v-if="!status.dbOk" class="rail-alert"></span>
          </span>
          <span class="server-text">
            <span class="server-line"><span :class="['dot', status.dbOk ? 'ok' : 'bad']"></span>{{ status.dbOk ? t("Server running") : t("Database unavailable") }}</span>
            <span class="server-sub tnum">{{ t("Port {port}", { port: status.port }) }} · {{ t("Clients: {count}", { count: status.clients }) }}</span>
          </span>
        </button>
        <button class="side-settings" :title="t('Settings')" @click="openSettings(null)"><Settings :size="17" /><span>{{ t("Settings") }}</span></button>
      </div>
    </aside>

    <main class="main" :style="{ '--board-bg': boardBg }">
      <div v-if="!status.dbOk" class="banner">{{ t("Database is locked or missing. Close the original Deckboard app and restart the editor.") }}</div>
      <Transition name="pop"><div v-if="flash" class="flash" role="status">{{ flash }}</div></Transition>

      <header v-if="!touchMode" class="topbar" @contextmenu.prevent="currentBoard && boardContextMenu(currentBoard, $event)">
        <button class="icon-btn" :class="{ on: sidebarVisible }" :title="t('Toggle board list')" @click="sidebarVisible = !sidebarVisible">
          <component :is="sidebarVisible ? PanelLeftClose : PanelLeft" :size="18" />
        </button>
        <div class="title-block">
          <span class="board-title">{{ currentBoard?.name || "" }}</span>
          <span v-if="currentBoard" class="board-chip tnum">
            {{ currentBoard.width }}×{{ currentBoard.height }}<span class="chip-sep"></span>
            {{ t("{count} tile | {count} tiles", { count: currentBoard.buttons.length }, currentBoard.buttons.length) }}
          </span>
        </div>

        <template v-if="status.dbOk">
          <div class="seg">
            <button class="icon-btn" :disabled="!canUndo" :title="t('Undo (Ctrl+Z)')" @click="runHistory('undo')"><Undo2 :size="17" /></button>
            <button class="icon-btn" :disabled="!canRedo" :title="t('Redo (Ctrl+Y / Ctrl+Shift+Z)')" @click="runHistory('redo')"><Redo2 :size="17" /></button>
          </div>
          <div class="seg zoom">
            <button class="icon-btn" :title="t('Zoom out')" @click="bumpZoom(-1)"><Minus :size="16" /></button>
            <button class="zoom-value tnum" :title="t('Reset zoom')" @click="resetZoom">{{ Math.round(zoom * 100) }}%</button>
            <button class="icon-btn" :title="t('Zoom in')" @click="bumpZoom(1)"><Plus :size="16" /></button>
            <button class="icon-btn fit-btn" :class="{ on: zoomMode === 'fit' }" :title="t('Fit to window')" @click="zoomMode = 'fit'"><Scan :size="16" /></button>
          </div>
          <span class="bar-sep" aria-hidden="true"></span>
          <button class="touch-btn rail-btn" :title="t('Touch mode')" :disabled="!currentBoard" @click="toggleTouch">
            <Play :size="15" fill="currentColor" /><span>{{ t("Touch mode") }}</span>
          </button>
          <div class="kebab-anchor">
            <button class="icon-btn kebab" :class="{ on: kebabOpen }" :title="t('Board menu')" @click="kebabOpen = !kebabOpen"><Ellipsis :size="18" /></button>
            <Transition name="pop">
              <div v-if="kebabOpen" class="kebab-menu">
                <button class="menu-item" :disabled="!currentBoard" @click="kebabOpen = false; boardModal = { mode: 'edit', board: currentBoard }"><Pencil :size="15" /> {{ t("Edit board") }}</button>
                <button class="menu-item" :disabled="!boards.length" @click="doExport"><FileUp :size="15" /> {{ t("Export boards") }}</button>
                <button class="menu-item" :disabled="!status.dbOk" @click="doImport"><FileDown :size="15" /> {{ t("Import boards") }}</button>
                <div class="menu-sep"></div>
                <button class="menu-item" :disabled="!currentBoard" @click="kebabOpen = false; confirmClearBoard(currentBoard)"><Eraser :size="15" /> {{ t("Clear tiles") }}</button>
                <button class="menu-item danger" :disabled="!currentBoard" @click="kebabOpen = false; confirmDeleteBoard(currentBoard)"><Trash2 :size="15" /> {{ t("Delete board") }}</button>
              </div>
            </Transition>
          </div>
        </template>
      </header>

      <div v-if="status.dbOk" ref="canvasEl" class="canvas" @pointerdown.capture="onCanvasPointer">
        <SeasonAmbient v-if="seasonOn" class="canvas-snow" :class="{ over: touchMode }" :season="season" :count="touchMode ? 26 : 36" />
        <GridEditor
          v-if="currentBoard && !touchMode"
          :board="currentBoard" :scale="zoom" :type-meta="typeMeta" :custom-values="customValues" :board-names="boardNames" :selected-ids="selectedTileIds"
          @tile-open="editingTile = $event" @tile-moved="tileMoved" @tile-add="createFlow = { ...$event, boardId: currentId }"
          @ctx-tile="tileContextMenu" @ctx-empty="emptyContextMenu" @select-tile="onSelectTile" @select-tiles="onSelectTiles"
          @clear-selection="selectedTileIds = new Set()" @tiles-bulk-moved="onTilesBulkMoved" @move-refused="flashError"
        />
        <GridEditor
          v-if="touchBoardId && touchMode"
          :board="touchBoard" :scale="touchScale" touch :type-meta="typeMeta" :custom-values="customValues" :board-names="boardNames"
          @tile-exec="runTileNow($event.id)" @tile-gesture="onTileGesture" @tile-slider="tileSlider" @tile-open="editingTile = $event"
        />
        <div v-if="currentBoard && !touchMode && !currentBoard.buttons.length" class="canvas-hint">
          <div class="hint-title">{{ t("Empty board") }}</div>
          <div class="hint-line">{{ t("Click an empty cell to add the first tile") }}</div>
        </div>
        <div v-if="!touchMode" class="canvas-overlay hints">
          <span>{{ t("Double-click to edit") }}</span><span class="hint-dot"></span>
          <span>{{ t("Drag to move") }}</span><span class="hint-dot"></span>
          <span><kbd>Ctrl</kbd><kbd>Z</kbd> {{ t("Undo") }}</span>
        </div>
        <button v-else class="touch-exit" :title="t('Exit touch mode')" @click="toggleTouch"><X :size="18" /></button>
      </div>
    </main>

    <SeasonBurst v-if="seasonOn" ref="seasonBurst" :season="season" />
    <div v-if="kebabOpen" class="click-away" @click="kebabOpen = false"></div>

    <Transition name="modal">
      <EditTileModal v-if="editingTile" key="edit" :button="editingTile" v-bind="tileModalProps" @save="tileEdited" @delete="tileDeleted" @close="editingTile = null" />
      <EditTileModal v-else-if="createFlow" key="create" :create="createFlow" v-bind="tileModalProps" @create="tileCreated" @close="createFlow = null" />
    </Transition>
    <Transition name="modal"><BoardModal v-if="boardModal" :mode="boardModal.mode" :board="boardModal.board" @close="boardModal = null" @saved="onBoardModalSaved" /></Transition>
    <Transition name="modal"><SettingsOverlay v-if="settingsOpen" :initial-page="settingsPage" :status="status" :custom-values="customValues" @close="settingsOpen = false" /></Transition>

    <div v-if="contextMenu" class="ctx-overlay" @click="closeContextMenu" @contextmenu.prevent="closeContextMenu"></div>
    <Transition name="pop">
      <div v-if="contextMenu" class="ctx-menu" :style="{ left: contextMenu.x + 'px', top: contextMenu.y + 'px' }">
        <button v-for="item in contextMenu.items" :key="item.label" class="menu-item" :class="{ danger: item.danger }" @click="runContextItem(item)">
          <component :is="uiIcon(item.icon)" v-if="item.icon" :size="15" />{{ item.label }}
        </button>
      </div>
    </Transition>

    <Transition name="modal">
      <div v-if="bulkColorModal" class="overlay" @click.self="bulkColorModal = null">
        <div class="modal mini-modal">
          <div class="modal-head">{{ t("Change the color of the selected tiles") }}</div>
          <div class="modal-body">
            <label class="field">
              {{ t("Pick a color") }}
              <div class="color-picker-row">
                <input v-model="bulkColorModal.color" type="color" class="color-picker-input" />
                <input v-model="bulkColorModal.color" class="hex" placeholder="#rrggbb" />
              </div>
            </label>
          </div>
          <div class="modal-actions">
            <button class="btn-text" @click="bulkColorModal = null">{{ t("Cancel") }}</button>
            <button class="btn-text accent" @click="applyBulkColor(bulkColorModal.color)">{{ t("Apply") }}</button>
          </div>
        </div>
      </div>
    </Transition>

    <Transition name="modal">
      <div v-if="targetBoardModal" class="overlay" @click.self="targetBoardModal = null">
        <div class="modal mini-modal">
          <div class="modal-head">{{ targetBoardModal.mode === 'move' ? t("Move to board") : t("Copy to board") }}</div>
          <div class="modal-body">
            <label class="field">
              {{ t("Choose the target board") }}
              <select v-model="targetBoardModal.targetBoardId" class="board-target-select">
                <option v-for="b in boards.filter((b) => b.id !== currentId)" :key="b.id" :value="b.id">{{ b.name || t("Untitled") }} ({{ b.width }}x{{ b.height }})</option>
              </select>
            </label>
          </div>
          <div class="modal-actions">
            <button class="btn-text" @click="targetBoardModal = null">{{ t("Cancel") }}</button>
            <button class="btn-text accent" @click="executeTransferToBoard">{{ targetBoardModal.mode === 'move' ? t("Move") : t("Copy") }}</button>
          </div>
        </div>
      </div>
    </Transition>

    <OperatorAskModal />
    <ConfirmDialog />
  </div>
</template>

<style scoped>
.app { display: flex; height: 100%; background: var(--bg); color: var(--ink); }
.sidebar { width: 248px; flex: none; background: var(--ground); border-right: 1px solid var(--line); display: flex; flex-direction: column; z-index: 20; }
.brand { height: 60px; flex: none; display: flex; align-items: center; gap: 10px; padding: 0 18px; }
.brand-mark { width: 25px; height: 26px; flex: none; }
.brand-name { font-size: 16px; font-weight: 650; letter-spacing: -0.2px; }
.brand-ver { margin-left: auto; font-size: 11px; color: var(--ink-3); background: var(--tile); border-radius: 999px; padding: 2px 8px; }
.brand-ver:empty { display: none; }
.side-head { display: flex; align-items: center; gap: 8px; padding: 14px 12px 6px 18px; }
.side-caption { font-size: 11px; font-weight: 600; letter-spacing: 1.2px; text-transform: uppercase; color: var(--ink-3); }
.side-add { display: flex; align-items: center; gap: 10px; margin-top: 6px; padding: 8px 10px; border: 1px dashed var(--lift); border-radius: 9px; font-size: 13px; color: var(--ink-3); transition: background 120ms ease-out, color 120ms ease-out, border-color 120ms ease-out; }
.side-add svg { width: 22px; flex: none; }
.side-add:hover:not(:disabled) { background: var(--accent-soft); border-color: rgba(26, 188, 156, 0.5); color: var(--accent); }
.boards { flex: 1; overflow-y: auto; overflow-x: hidden; display: flex; flex-direction: column; gap: 2px; padding: 2px 10px 12px; }
.board-entry { position: relative; display: flex; align-items: center; gap: 10px; text-align: left; font-size: 13.5px; color: var(--ink-2); padding: 8px 10px; border-radius: 9px; cursor: grab; transition: background 120ms ease-out, color 120ms ease-out, transform 180ms cubic-bezier(0.2, 0.7, 0.3, 1), opacity 180ms ease; }
.board-entry:hover { background: var(--tile); color: var(--ink); }
.board-entry:active { cursor: grabbing; }
.board-entry.active { background: var(--tile-2); color: var(--ink); font-weight: 550; }
.board-entry.active::before { content: ""; position: absolute; left: -10px; top: 9px; bottom: 9px; width: 3px; border-radius: 0 3px 3px 0; background: var(--accent); }
.board-swatch { width: 22px; height: 22px; flex: none; border-radius: 6px; background-size: cover; background-position: center; box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.12); }
.board-name { flex: 1; min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.board-meta { font-size: 11px; font-weight: 400; color: var(--ink-3); }
.board-entry.drag-src { opacity: 0.2; transform: scale(0.96); }
.side-foot { flex: none; display: flex; flex-direction: column; gap: 4px; padding: 10px; border-top: 1px solid var(--line); }
.server-card { display: flex; align-items: center; gap: 11px; text-align: left; padding: 10px; border-radius: 10px; background: var(--tile); transition: background 120ms ease-out; }
.server-card:hover { background: var(--tile-2); }
.server-icon { position: relative; width: 32px; height: 32px; flex: none; border-radius: 8px; display: flex; align-items: center; justify-content: center; background: var(--accent-soft); color: var(--accent); }
.server-card.bad .server-icon { background: var(--danger-soft); color: var(--danger-ink); }
.rail-alert { position: absolute; top: -2px; right: -2px; width: 9px; height: 9px; border-radius: 50%; background: var(--danger); border: 2px solid var(--tile); }
.server-text { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.server-line { display: flex; align-items: center; gap: 6px; font-size: 13px; font-weight: 550; color: var(--ink); }
.server-sub { font-size: 11.5px; color: var(--ink-3); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.dot { width: 7px; height: 7px; border-radius: 50%; flex: none; }
.dot.ok { background: var(--accent); box-shadow: 0 0 0 3px rgba(26, 188, 156, 0.18); }
.dot.bad { background: var(--danger); }
.side-settings { display: flex; align-items: center; gap: 11px; padding: 9px 12px; border-radius: 9px; font-size: 13.5px; color: var(--ink-2); transition: background 120ms ease-out, color 120ms ease-out; }
.side-settings:hover { background: var(--tile); color: var(--ink); }
.main { flex: 1; min-width: 0; display: flex; flex-direction: column; background: var(--bg); position: relative; }
.is-touch .main { background: var(--board-bg); }
.banner, .flash { position: absolute; left: 50%; transform: translateX(-50%); background: var(--danger); color: #fff; border-radius: 10px; padding: 10px 16px; font-size: 13px; line-height: 1.4; box-shadow: 0 6px 20px rgba(0, 0, 0, 0.3); }
.banner { top: 72px; z-index: 25; }
.flash { bottom: 56px; max-width: min(640px, 90%); z-index: 26; pointer-events: none; overflow-wrap: anywhere; }
.topbar { display: flex; align-items: center; gap: 10px; padding: 0 14px 0 12px; height: 60px; flex: none; background: var(--ground); border-bottom: 1px solid var(--line); }
.title-block { flex: 1; min-width: 0; display: flex; align-items: center; gap: 12px; padding-left: 4px; }
.board-title { font-size: 17px; font-weight: 650; letter-spacing: -0.2px; color: var(--ink); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.board-chip { display: inline-flex; align-items: center; gap: 8px; flex: none; font-size: 12px; color: var(--ink-2); background: var(--tile); border-radius: 999px; padding: 4px 10px; white-space: nowrap; }
.chip-sep { width: 3px; height: 3px; border-radius: 50%; background: var(--ink-3); }
.icon-btn { width: 34px; height: 34px; border-radius: 8px; color: var(--ink-2); display: flex; align-items: center; justify-content: center; flex: none; transition: background 120ms ease-out, color 120ms ease-out; }
.icon-btn:hover:not(:disabled) { background: var(--tile-2); color: var(--ink); }
.icon-btn:active:not(:disabled) { transform: scale(0.96); }
.icon-btn.on { color: var(--ink); }
.icon-btn:disabled { opacity: 0.3; cursor: not-allowed; }
.seg { display: flex; align-items: center; gap: 2px; padding: 2px; border-radius: 10px; background: var(--tile); }
.seg .icon-btn { width: 32px; height: 32px; }
.zoom-value { min-width: 48px; height: 32px; border-radius: 8px; font-size: 12.5px; color: var(--ink-2); text-align: center; transition: background 120ms ease-out, color 120ms ease-out; }
.zoom-value:hover { background: var(--tile-2); color: var(--ink); }
.fit-btn.on { color: var(--accent); }
.bar-sep { width: 1px; height: 22px; background: var(--line); margin: 0 4px; flex: none; }
.touch-btn { display: flex; align-items: center; gap: 8px; height: 36px; padding: 0 16px 0 14px; border-radius: 10px; background: var(--accent); color: var(--accent-ink); font-size: 13.5px; font-weight: 600; white-space: nowrap; transition: background 120ms ease-out, transform 120ms ease-out; }
.touch-btn:hover:not(:disabled) { background: #22cfac; }
.touch-btn:active:not(:disabled) { transform: scale(0.97); }
.mini-modal { width: min(360px, 90vw); }
.color-picker-row { display: flex; align-items: center; gap: 8px; margin-top: 6px; }
.color-picker-input { width: 44px; height: 38px; padding: 3px; cursor: pointer; flex: none; }
.board-target-select { width: 100%; margin-top: 6px; font-size: 14px; }
.kebab-anchor { position: relative; }
.kebab-menu, .ctx-menu { background: var(--tile); border: 1px solid rgba(255, 255, 255, 0.06); border-radius: 12px; box-shadow: var(--shadow-pop); padding: 6px; display: flex; flex-direction: column; }
.kebab-menu { position: absolute; right: 0; top: 44px; width: 220px; z-index: 50; }
.menu-item { display: flex; align-items: center; gap: 11px; text-align: left; font-size: 13.5px; color: var(--ink); padding: 8px 10px; border-radius: 8px; transition: background 120ms ease-out; }
.menu-item svg { flex: none; color: var(--ink-2); }
.menu-item:hover:not(:disabled) { background: var(--tile-2); }
.menu-item.danger, .menu-item.danger svg { color: var(--danger-ink); }
.menu-item.danger:hover:not(:disabled) { background: var(--danger-soft); }
.menu-sep { height: 1px; background: var(--line); margin: 5px 4px; }
.canvas { flex: 1; position: relative; min-height: 0; isolation: isolate; background-image: radial-gradient(rgba(255, 255, 255, 0.045) 1px, transparent 1.5px); background-size: 22px 22px; background-position: 11px 11px; }
.is-touch .canvas { background-image: none; }
.canvas-snow { z-index: -1; }
.canvas-snow.over { z-index: 3; opacity: 0.7; }
.canvas :deep(.board-scroll) { padding: 32px 32px 64px; }
.app:not(.is-touch) .canvas :deep(.board-grid) { background-color: var(--board-bg); border-radius: 16px; padding: 0; box-shadow: 0 0 0 1px rgba(255, 255, 255, 0.05), 0 24px 60px rgba(0, 0, 0, 0.45); outline: 10px solid var(--board-bg); }
.is-touch .canvas :deep(.board-scroll) { padding: 20px; }
.canvas-hint { position: absolute; top: 50%; left: 50%; transform: translate(-50%, -50%); text-align: center; color: rgba(255, 255, 255, 0.95); text-shadow: 0 1px 4px rgba(0, 0, 0, 0.35); pointer-events: none; white-space: nowrap; }
.hint-title { font-size: 20px; font-weight: 650; margin-bottom: 6px; }
.hint-line { font-size: 14px; color: rgba(255, 255, 255, 0.8); }
.canvas-overlay { position: absolute; bottom: 16px; display: flex; align-items: center; gap: 10px; color: var(--ink-3); font-size: 12px; z-index: 10; pointer-events: none; }
.canvas-overlay.hints { left: 24px; }
.hint-dot { width: 3px; height: 3px; border-radius: 50%; background: var(--ink-3); opacity: 0.6; }
kbd { font: inherit; font-size: 11px; color: var(--ink-2); background: var(--tile); border: 1px solid var(--line); border-bottom-width: 2px; border-radius: 5px; padding: 0 5px; margin-right: 2px; }
.touch-exit { position: absolute; top: 14px; right: 14px; width: 44px; height: 44px; border-radius: 50%; background: rgba(10, 14, 17, 0.55); backdrop-filter: blur(6px); border: 1px solid rgba(255, 255, 255, 0.12); color: #fff; display: flex; align-items: center; justify-content: center; z-index: 15; transition: background 120ms ease-out, transform 120ms ease-out; }
.touch-exit:hover { background: rgba(10, 14, 17, 0.75); }
.touch-exit:active { transform: scale(0.96); }
.click-away { position: fixed; inset: 0; z-index: 35; }
.ctx-overlay { position: fixed; inset: 0; z-index: 60; }
.ctx-menu { position: fixed; min-width: 210px; z-index: 61; }
.pop-enter-active { transition: opacity 150ms ease-out, transform 150ms cubic-bezier(0.2, 0, 0, 1); }
.pop-leave-active { transition: opacity 100ms ease-out; }
.pop-enter-from { opacity: 0; transform: translateY(-4px); }
.pop-leave-to { opacity: 0; }
</style>
