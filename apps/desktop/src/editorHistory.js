async function restoreTile(api, snap, boardId, remapTileId) {
  const newId = await api.createButton(boardId, snap.type || "key", snap.mode || "button", snap.x ?? 0, snap.y ?? 0);
  if (newId !== snap.id) {
    remapTileId(snap.id, newId);
    snap.id = newId;
  }
  await api.updateButton({ ...snap, id: newId, board_id: boardId });
  return newId;
}

const invert = (cmd, description) => ({
  description,
  remapTileId: cmd.remapTileId,
  remapBoardId: cmd.remapBoardId,
  undo: (api, ctx) => cmd.redo(api, ctx),
  redo: (api, ctx) => cmd.undo(api, ctx),
});

export function createEditorHistory(maxDepth = 100) {
  let undoStack = [], redoStack = [];
  const remap = (fn, oldId, newId) => {
    if (oldId === newId) return;
    for (const e of [...undoStack, ...redoStack]) e[fn]?.(oldId, newId);
  };
  const remapTileId = (o, n) => remap("remapTileId", o, n);
  const remapBoardId = (o, n) => remap("remapBoardId", o, n);
  const step = async (from, to, dir, api, hooks) => {
    if (!from.length) return false;
    const entry = from.pop();
    await entry[dir](api, { remapTileId, remapBoardId, ...hooks });
    to.push(entry);
    return true;
  };
  return {
    canUndo: () => undoStack.length > 0,
    canRedo: () => redoStack.length > 0,
    clear: () => { undoStack = []; redoStack = []; },
    push(entry) {
      if (!entry || typeof entry.undo !== "function" || typeof entry.redo !== "function")
        throw new Error("History entry must implement undo and redo functions");
      undoStack.push(entry);
      if (undoStack.length > maxDepth) undoStack.shift();
      redoStack = [];
    },
    remapTileId,
    remapBoardId,
    undo: (api, hooks = {}) => step(undoStack, redoStack, "undo", api, hooks),
    redo: (api, hooks = {}) => step(redoStack, undoStack, "redo", api, hooks),
    get undoCount() { return undoStack.length; },
    get redoCount() { return redoStack.length; },
  };
}

export function tileBulkDeleteCommand({ tiles }) {
  const items = tiles.map((t) => ({ ...t }));
  return {
    description: `Usuń ${tiles.length} kafli`,
    remapTileId: (o, n) => items.forEach((s) => { if (s.id === o) s.id = n; }),
    remapBoardId: (o, n) => items.forEach((s) => { if (s.board_id === o) s.board_id = n; }),
    async undo(api, { remapTileId }) {
      for (const s of items) await restoreTile(api, s, s.board_id, remapTileId);
    },
    async redo(api) {
      for (const s of items) await api.deleteButton(s.id, s.board_id);
    },
  };
}

export const tileDeleteCommand = ({ tileSnapshot }) => ({
  ...tileBulkDeleteCommand({ tiles: [tileSnapshot] }),
  description: `Usuń kafel: ${tileSnapshot.title || tileSnapshot.type}`,
});

export const tileBulkCreateCommand = ({ createdTiles, boardId }) =>
  invert(
    tileBulkDeleteCommand({ tiles: createdTiles.map((t) => ({ ...t.snapshot, id: t.id, board_id: boardId })) }),
    `Utwórz ${createdTiles.length} kafli`,
  );

export const tileCreateCommand = ({ tileSnapshot, boardId }) =>
  invert(
    tileBulkDeleteCommand({ tiles: [{ ...tileSnapshot, board_id: boardId }] }),
    `Utwórz kafel: ${tileSnapshot.title || tileSnapshot.type}`,
  );

export function tileBulkEditCommand({ edits }) {
  const list = edits.map((e) => ({ id: e.id, prev: { ...e.prevSnapshot }, next: { ...e.nextSnapshot } }));
  return {
    description: `Edytuj ${edits.length} kafli`,
    remapTileId: (o, n) => list.forEach((e) => { if (e.id === o) e.id = e.prev.id = e.next.id = n; }),
    remapBoardId: (o, n) => list.forEach((e) => {
      if (e.prev.board_id === o) e.prev.board_id = n;
      if (e.next.board_id === o) e.next.board_id = n;
    }),
    async undo(api) { for (const e of list) await api.updateButton({ ...e.prev, id: e.id }); },
    async redo(api) { for (const e of list) await api.updateButton({ ...e.next, id: e.id }); },
  };
}

export const tileEditCommand = ({ prevSnapshot, nextSnapshot }) => ({
  ...tileBulkEditCommand({ edits: [{ id: nextSnapshot.id, prevSnapshot, nextSnapshot }] }),
  description: `Edytuj kafel: ${nextSnapshot.title || nextSnapshot.type}`,
});

export function tileBulkMoveCommand({ moves }) {
  const list = moves.map((m) => ({
    ...m, fromBoardId: m.prevBoardId || m.boardId, toBoardId: m.nextBoardId || m.boardId,
  }));
  const apply = async (api, bKey, gKey) => {
    for (const m of list) await api.moveButton(m.id, m[bKey], m[gKey].x, m[gKey].y, m[gKey].w, m[gKey].h);
  };
  return {
    description: "Przesuń wiele kafli",
    remapTileId: (o, n) => list.forEach((m) => { if (m.id === o) m.id = n; }),
    remapBoardId: (o, n) => list.forEach((m) => {
      if (m.fromBoardId === o) m.fromBoardId = n;
      if (m.toBoardId === o) m.toBoardId = n;
    }),
    undo: (api) => apply(api, "fromBoardId", "prevGeom"),
    redo: (api) => apply(api, "toBoardId", "nextGeom"),
  };
}

export const tileMoveCommand = (m) => ({
  ...tileBulkMoveCommand({ moves: [m] }),
  description: "Przesuń / zmień rozmiar kafla",
});

export function boardCreateCommand({ boardId, name, background, width, height }) {
  let id = boardId;
  return {
    description: `Utwórz tablicę: ${name}`,
    remapBoardId: (o, n) => { if (id === o) id = n; },
    undo: (api) => api.deleteBoard(id),
    async redo(api, { remapBoardId }) {
      const newId = await api.createBoard(name, background, width, height);
      if (newId !== id) { remapBoardId(id, newId); id = newId; }
    },
  };
}

export function boardEditCommand({ prevSnapshot, nextSnapshot }) {
  let id = nextSnapshot.id, prev = { ...prevSnapshot }, next = { ...nextSnapshot };
  return {
    description: `Edytuj tablicę: ${next.name}`,
    remapBoardId: (o, n) => { if (id === o) id = prev.id = next.id = n; },
    undo: (api) => api.updateBoard({ ...prev, id }),
    redo: (api) => api.updateBoard({ ...next, id }),
  };
}

export function boardDeleteCommand({ boardSnapshot }) {
  let id = boardSnapshot.id;
  const snap = { ...boardSnapshot, buttons: (boardSnapshot.buttons || []).map((b) => ({ ...b })) };
  return {
    description: `Usuń tablicę: ${snap.name}`,
    remapBoardId: (o, n) => { if (id === o) id = n; },
    async undo(api, { remapBoardId, remapTileId }) {
      const newId = await api.createBoard(snap.name, snap.background || "#437072", snap.width || 5, snap.height || 3);
      if (newId !== id) { remapBoardId(id, newId); id = newId; }
      for (const b of snap.buttons) await restoreTile(api, b, id, remapTileId);
    },
    redo: (api) => api.deleteBoard(id),
  };
}

export const boardCreateFromSnapshotCommand = ({ boardSnapshot }) =>
  invert(boardDeleteCommand({ boardSnapshot }), `Utwórz tablicę: ${boardSnapshot.name}`);

export function boardClearCommand({ boardId, tilesSnapshot }) {
  let id = boardId;
  const snaps = tilesSnapshot.map((b) => ({ ...b }));
  return {
    description: "Wyczyść tablicę",
    remapBoardId: (o, n) => { if (id === o) id = n; },
    remapTileId: (o, n) => snaps.forEach((b) => { if (b.id === o) b.id = n; }),
    async undo(api, { remapTileId }) { for (const b of snaps) await restoreTile(api, b, id, remapTileId); },
    redo: (api) => api.clearBoard(id),
  };
}
