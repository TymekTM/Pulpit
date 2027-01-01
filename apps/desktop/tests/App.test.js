import { describe, it, expect, afterEach, vi } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import App from "../src/App.vue";
import GridEditor from "../src/components/GridEditor.vue";
import { calls, handle, emit, dialog, listenerCount } from "./tauri.js";

const tile = (id, boardId, x, y, extra = {}) => ({
  id, board_id: boardId, x, y, w: 1, h: 1, type: "key", mode: "button", command: "", title: `t${id}`, ...extra,
});
function seed({ boards, dbOk = true, pendingToggle = false } = {}) {
  let list = boards ?? [
    { id: 1, name: "Main", width: 4, height: 3, background: "#101010", buttons: [tile(11, 1, 0, 0)] },
    { id: 2, name: "Stream", width: 2, height: 2, background: "#202020", buttons: [] },
  ];
  handle("server_status", () => ({ dbOk, port: 8500, clients: 2, version: "1.4.0" }));
  handle("list_known_inputs", () => [{ value: "ext-x", label: "Ext X", icon: "bolt", source: "extension" }]);
  handle("list_audio_devices", () => [{ id: "{a}", name: "Speakers" }]);
  handle("list_boards", () => list);
  handle("take_pending_touch_toggle", () => pendingToggle);
  handle("spotify_devices", () => []);
  handle("spotify_playlists", () => []);
  return { setBoards: (b) => (list = b) };
}
const mountApp = async () => { const w = mount(App, { attachTo: document.body }); await flushPromises(); return w; };
const cmds = (name) => calls.filter((c) => c.cmd === name);
const push = async (w, app, data) => { emit("app-status-update", { app, data }); await flushPromises(); return w.vm.customValues; };

afterEach(() => { document.body.innerHTML = ""; vi.useRealTimers(); });

describe("App startup", () => {
  it("loads state, registers/cleans listeners, merges extension metadata", async () => {
    seed();
    const w = await mountApp();
    expect(w.vm.currentId).toBe(1);
    expect(w.find(".board-title").text()).toBe("Main");
    expect(w.findAll(".board-entry .board-name").map((b) => b.text())).toEqual(["Main", "Stream"]);
    expect(w.find(".brand-ver").text()).toBe("1.4.0");
    expect([listenerCount("toggle-touch-mode"), listenerCount("change-board"), listenerCount("app-status-update")]).toEqual([1, 1, 1]);
    expect(w.vm.typeMeta["ext-x"]).toEqual({ label: "Ext X", icon: "bolt", color: "", mode: "" });
    expect(w.vm.typeMeta.url.icon).toBe("link");
    w.unmount();
    expect(listenerCount("app-status-update")).toBe(0);
  });

  it("handles locked DB, failed initial load, and pending touch toggle", async () => {
    seed({ dbOk: false });
    const locked = await mountApp();
    expect([locked.find(".banner").exists(), cmds("list_boards").length, locked.find(".rail-alert").exists()]).toEqual([true, 0, true]);

    const err = vi.spyOn(console, "error").mockImplementation(() => {});
    handle("server_status", () => { throw "ipc down"; });
    const failed = await mountApp();
    expect(err).toHaveBeenCalled();
    emit("toggle-touch-mode");
    expect(failed.vm.touchMode).toBe(true);

    seed({ pendingToggle: true });
    const pending = await mountApp();
    expect([pending.vm.touchMode, pending.vm.touchBoardId]).toEqual([true, 1]);
  });
});

describe("App live state", () => {
  it("stores scalars, ignores bad payloads, keeps 60 graph samples & identity, dedupes snapshots", async () => {
    seed();
    const w = await mountApp();
    await push(w, "APP_OBS", { scene: "x" });
    emit("app-status-update", { app: "APP_CUSTOM_VALUE", data: "nope" });
    emit("app-status-update", null);
    await flushPromises();
    expect(w.vm.customValues).toEqual({});

    await push(w, "APP_CUSTOM_VALUE", { cpu: 42, "speaker-muted": true });
    await push(w, "THIRD_PARTY_APP", { "speaker-device": "{a}" });
    expect(w.vm.customValues).toMatchObject({ cpu: 42, "speaker-muted": true, "speaker-device": "{a}" });

    for (let i = 1; i <= 62; i++) await push(w, "APP_CUSTOM_VALUE", { g: { value: i, suffix: "%" } });
    expect(w.vm.customValues.g.values).toEqual(Array.from({ length: 60 }, (_, i) => i + 3));

    await push(w, "APP_CUSTOM_VALUE", { "si-load-cpu": { title: "CPU Load", value: "12.0", suffix: "%" } });
    await push(w, "APP_CUSTOM_VALUE", { "si-load-cpu": { title: "CPU Load", value: "30.5", suffix: "%" } });
    expect(w.vm.customValues["si-load-cpu"].values).toEqual(["12.0", "30.5"]);

    await push(w, "APP_CUSTOM_VALUE", { temp: { value: null }, blank: { value: "  " }, text: { value: "n/a" } });
    expect([w.vm.customValues.temp.values, w.vm.customValues.blank.values, w.vm.customValues.text.values]).toEqual([undefined, undefined, undefined]);

    await push(w, "APP_CUSTOM_VALUE", { idg: { value: 1, title: "T" } });
    const first = w.vm.customValues.idg;
    await push(w, "APP_CUSTOM_VALUE", { idg: { value: 1, title: "T" } });
    expect(w.vm.customValues.idg).toBe(first);
    await push(w, "APP_CUSTOM_VALUE", { idg: { value: 4, title: "T" } });
    expect(w.vm.customValues.idg).toBe(first);
    expect(w.vm.customValues.idg.value).toBe(4);
    expect(w.vm.customValues.idg.values).toEqual([1, 1, 4]);
    await push(w, "APP_CUSTOM_VALUE", { idg: { value: 2, title: "New" } });
    expect(w.vm.customValues.idg).not.toBe(first);
    expect(w.vm.customValues.idg.values).toEqual([1, 1, 4, 2]);

    await push(w, "APP_CUSTOM_VALUE", { s: { rows: [{ label: "a" }] } });
    const snap = w.vm.customValues.s;
    await push(w, "APP_CUSTOM_VALUE", { s: { rows: [{ label: "a" }] } });
    expect(w.vm.customValues.s).toBe(snap);
    await push(w, "APP_CUSTOM_VALUE", { s: { rows: [{ label: "b" }] } });
    expect(w.vm.customValues.s.rows[0].label).toBe("b");
  });

  it("buffers pushes while hidden and flushes on visibilitychange", async () => {
    seed();
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    const w = await mountApp();
    document.dispatchEvent(new Event("visibilitychange"));
    expect(document.documentElement.classList.contains("window-inactive")).toBe(true);
    await push(w, "APP_CUSTOM_VALUE", { cpu: 1 });
    await push(w, "APP_CUSTOM_VALUE", { cpu: 2, ram: 3 });
    expect(w.vm.customValues).toEqual({});
    hidden.mockReturnValue(false);
    document.dispatchEvent(new Event("visibilitychange"));
    await flushPromises();
    expect(document.documentElement.classList.contains("window-inactive")).toBe(false);
    expect(w.vm.customValues).toEqual({ cpu: 2, ram: 3 });

    // Mount / visibility restore hydrates cached Voicemeeter live state even when unchanged.
    handle("get_vm_state", () => ({ "vm-strip-0-Mute": "ON", "vm-strip-0-Gain": 0.75 }));
    const w2 = await mountApp();
    expect(w2.vm.customValues).toMatchObject({ "vm-strip-0-Mute": "ON", "vm-strip-0-Gain": 0.75 });
    handle("get_vm_state", () => ({ "vm-strip-0-Mute": "OFF" }));
    hidden.mockReturnValue(true);
    document.dispatchEvent(new Event("visibilitychange"));
    hidden.mockReturnValue(false);
    document.dispatchEvent(new Event("visibilitychange"));
    await flushPromises();
    expect(w2.vm.customValues["vm-strip-0-Mute"]).toBe("OFF");

    window.dispatchEvent(new Event("blur"));
    expect(document.documentElement.classList.contains("window-inactive")).toBe(false);

    hidden.mockReturnValue(true);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(document.documentElement.classList.contains("window-inactive")).toBe(true);
    w.unmount();
    expect(document.documentElement.classList.contains("window-inactive")).toBe(false);
  });
});

describe("App boards, tiles and touch mode", () => {
  it("switches boards, follows change-board, and runs tiles in touch mode", async () => {
    seed();
    const w = await mountApp();
    await w.findAll(".board-entry")[1].trigger("click");
    expect(w.find(".board-title").text()).toBe("Stream");
    expect(w.find(".canvas-hint").exists()).toBe(true);
    await w.findAll(".board-entry")[0].trigger("click");

    emit("change-board", 2);
    await flushPromises();
    expect([w.vm.currentId, w.vm.touchBoardId]).toEqual([2, 2]);
    emit("change-board", 1);
    await flushPromises();

    await w.find(".touch-btn[title='Touch mode']").trigger("click");
    expect([w.find(".sidebar").exists(), w.find(".topbar").exists()]).toEqual([false, false]);
    await w.find('[data-tile-id="11"] .tile').trigger("click");
    await flushPromises();
    expect(cmds("exec_button")).toEqual([{ cmd: "exec_button", args: { id: 11 } }]);

    emit("change-board", 2);
    await flushPromises();
    expect([w.vm.currentId, w.vm.touchBoardId]).toEqual([1, 2]);
    expect(w.findComponent(GridEditor).props("board").name).toBe("Stream");

    await w.find(".touch-exit").trigger("click");
    expect(w.vm.touchMode).toBe(false);
  });

  it("runs, slides, moves, reloads on refusal, and paints pet snapshot", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    seed();
    handle("get_pet", () => ({ species: "cat", stage: "baby", label: "Cat · Content" }));
    handle("exec_button", () => { throw "extension crashed"; });
    const w = await mountApp();
    await flushPromises();
    expect(w.vm.customValues.pet).toMatchObject({ species: "cat", stage: "baby" });
    expect(calls.some((c) => c.cmd === "set_pet")).toBe(false);

    w.vm.runTileNow(11);
    w.vm.tileSlider({ id: 11 }, 0.4);
    await flushPromises();
    expect(w.find(".flash").text()).toBe("Running the tile failed: extension crashed");
    expect(cmds("exec_slider")[0].args).toEqual({ id: 11, value: 0.4 });

    const t = w.vm.boards[0].buttons[0];
    await w.vm.tileMoved(t, 2, 1, 2, 1);
    expect(cmds("move_button")[0].args).toEqual({ id: 11, boardId: 1, x: 2, y: 1, w: 2, h: 1 });
    expect(t).toMatchObject({ x: 2, y: 1, w: 2, h: 1 });

    handle("move_button", () => { throw "overlap"; });
    await w.vm.tileMoved(t, 0, 0, 1, 1);
    expect(cmds("list_boards")).toHaveLength(2);
    expect(w.vm.flash).toContain("Moving the tile failed");
  });

  it("creates, edits, deletes tiles, fetches Spotify pickers, and handles missing touch board", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const s = seed();
    let created = false;
    handle("create_button", () => { created = true; return 99; });
    handle("list_boards", () => created ? [{ id: 1, name: "Main", width: 4, height: 3, buttons: [tile(99, 1, 1, 1)] }] : [{ id: 1, name: "Main", width: 4, height: 3, buttons: [tile(11, 1, 0, 0)] }]);
    handle("spotify_devices", () => [{ name: "Desk" }]);
    handle("spotify_playlists", () => { throw "not logged in"; });

    const w = await mountApp();
    w.vm.createFlow = { x: 1, y: 1, boardId: 1 };
    await flushPromises();
    expect([cmds("spotify_devices").length, cmds("spotify_playlists").length, cmds("vm_devices").length]).toEqual([0, 0, 0]);
    await w.vm.tileCreated({ board_id: 1, type: "url", mode: "", x: 1, y: 1, command: "https://x", w: 0 });
    expect(cmds("create_button")[0].args).toEqual({ boardId: 1, kind: "url", mode: "button", x: 1, y: 1 });
    expect(cmds("update_button")[0].args.button).toMatchObject({ id: 99, board_id: 1, command: "https://x", w: 1, h: 1 });
    expect([w.vm.createFlow, w.vm.editingTile]).toEqual([null, null]);

    handle("create_button", () => { throw "board full"; });
    w.vm.createFlow = { x: 1, y: 1, boardId: 1 };
    await w.vm.tileCreated({ board_id: 1, type: "key", x: 1, y: 1 });
    expect(w.vm.createFlow).not.toBeNull();
    expect(w.vm.flash).toBe("Creating the tile failed: board full");

    w.vm.editingTile = w.vm.boards[0].buttons[0];
    await w.vm.tileEdited({ id: 11, title: "x" });
    expect(cmds("update_button").at(-1).args).toEqual({ button: { id: 11, title: "x" } });
    expect(w.vm.editingTile).toBeNull();

    const t = tile(11, 1, 0, 0);
    dialog.ask.mockResolvedValueOnce(false);
    await w.vm.tileDeleted(t);
    expect(cmds("delete_button")).toHaveLength(0);
    await w.vm.tileDeleted(t);
    expect(dialog.ask).toHaveBeenLastCalledWith('Delete tile "t11"?', { title: "Delete tile", okLabel: "Delete", kind: "warning" });
    expect(cmds("delete_button")[0].args).toEqual({ id: 11, boardId: 1 });

    w.vm.editingTile = t;
    await flushPromises();
    await w.findAll(".modal-actions button, button").find((b) => b.text().trim() === "Delete").trigger("click");
    await flushPromises();
    expect(cmds("delete_button")).toHaveLength(2);
    expect(w.vm.editingTile).toBeNull();

    emit("change-board", 2);
    s.setBoards([{ id: 1, name: "Main", width: 4, height: 3, buttons: [] }]);
    handle("list_boards", () => [{ id: 1, name: "Main", width: 4, height: 3, buttons: [] }]);
    await w.vm.loadBoards();
    expect([w.vm.currentId, w.vm.touchBoardId]).toEqual([1, 1]);
  });
});

describe("App clipboard, context menus and shell", () => {
  it("copies/pastes clamped tiles, runs context menus, clamps position, and clears/deletes boards", async () => {
    seed();
    handle("create_button", () => 50);
    const w = await mountApp();
    const t = w.vm.boards[0].buttons[0];
    const source = { ...t, w: 2, h: 2, color: "#abcdef" };
    w.vm.copyTile(source);
    source.color = "#000000";
    await w.vm.pasteTile(w.vm.tileClipboard, { x: 3, y: 2 });
    expect(cmds("create_button")[0].args).toEqual({ boardId: 1, kind: "key", mode: "button", x: 2, y: 1 });
    expect(cmds("update_button")[0].args.button).toMatchObject({ id: 50, x: 2, y: 1, w: 2, h: 2, color: "#abcdef" });

    w.vm.tileClipboard = null;
    w.vm.emptyContextMenu({ x: 1, y: 1 }, { clientX: 10, clientY: 10 });
    await flushPromises();
    expect(w.findAll(".ctx-menu .menu-item").map((b) => b.text())).toEqual(["New button here"]);
    w.vm.copyTile(t);
    w.vm.emptyContextMenu({ x: 1, y: 1 }, { clientX: 10, clientY: 10 });
    await flushPromises();
    expect(w.findAll(".ctx-menu .menu-item").map((b) => b.text())).toEqual(["New button here", "Paste button here"]);
    await w.findAll(".ctx-menu .menu-item")[0].trigger("click");
    expect(w.vm.createFlow).toEqual({ x: 1, y: 1, boardId: 1 });

    await w.find('[data-tile-id="11"] .tile').trigger("contextmenu", { clientX: 5, clientY: 5 });
    expect(w.findAll(".ctx-menu .menu-item").map((b) => b.text())).toEqual([
      "Edit tile", "Run now", "Copy", "Duplicate", "Move to board...", "Copy to board...", "Delete",
    ]);
    await w.findAll(".ctx-menu .menu-item")[1].trigger("click");
    await flushPromises();
    expect(cmds("exec_button")[0].args).toEqual({ id: 11 });

    w.vm.openContextMenu({ clientX: 99999, clientY: 99999 }, [{ label: "a", run() {} }]);
    expect([w.vm.contextMenu.x, w.vm.contextMenu.y]).toEqual([window.innerWidth - 216, window.innerHeight - 44 - 38]);
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    expect(w.vm.contextMenu).toBeNull();
    w.vm.openContextMenu({ clientX: 1, clientY: 1 }, [{ label: "a", run() {} }]);
    document.body.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    expect(w.vm.contextMenu).toBeNull();

    const board = w.vm.boards[1];
    w.vm.boardContextMenu(board, { clientX: 1, clientY: 1 });
    await w.vm.contextMenu.items.find((i) => i.label === "Clear tiles").run();
    w.vm.boardContextMenu(board, { clientX: 1, clientY: 1 });
    await w.vm.contextMenu.items.find((i) => i.label === "Delete board").run();
    expect(cmds("clear_board")[0].args).toEqual({ boardId: 2 });
    expect(cmds("delete_board")[0].args).toEqual({ boardId: 2 });
    w.vm.boardContextMenu(board, { clientX: 1, clientY: 1 });
    w.vm.contextMenu.items.find((i) => i.label === "Set current").run();
    expect(w.vm.currentId).toBe(2);
  });

  it("handles zoom, fit, export/import, flash timeout, server card, and sidebar toggle", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    seed();
    const w = await mountApp();
    for (let i = 0; i < 10; i++) w.vm.bumpZoom(1);
    expect(w.vm.zoom).toBe(1.5);
    for (let i = 0; i < 20; i++) w.vm.bumpZoom(-1);
    expect(w.vm.zoom).toBe(0.5);
    w.vm.bumpZoom(1);
    await flushPromises();
    expect(w.find(".zoom-value").text()).toBe("60%");

    w.vm.zoomMode = "fit";
    w.vm.canvasSize.w = 1400; w.vm.canvasSize.h = 800;
    await flushPromises();
    expect(w.vm.zoom).toBe(1.5);
    w.vm.canvasSize.w = 400;
    await flushPromises();
    expect(w.vm.zoom).toBe(0.81);
    w.vm.bumpZoom(1);
    expect([w.vm.zoomMode, w.vm.zoom]).toEqual(["manual", 0.9]);
    await w.find(".fit-btn").trigger("click");
    expect(w.vm.zoom).toBe(0.81);
    await w.find(".zoom-value").trigger("click");
    expect(w.vm.zoom).toBe(1);

    await w.vm.doExport();
    await w.vm.doImport();
    expect([cmds("export_boards").length, cmds("import_boards").length]).toEqual([0, 0]);
    dialog.save.mockResolvedValueOnce("C:/out.boardjson");
    await w.vm.doExport();
    expect(cmds("export_boards")[0].args).toEqual({ ids: [1, 2], path: "C:/out.boardjson" });
    dialog.open.mockResolvedValueOnce("C:/in.boardjson");
    await w.vm.doImport();
    expect(cmds("import_boards")[0].args).toEqual({ path: "C:/in.boardjson" });
    expect(cmds("list_boards")).toHaveLength(2);

    dialog.open.mockResolvedValueOnce("C:/bad.boardjson");
    handle("import_boards", () => { throw "too many tiles"; });
    vi.useFakeTimers();
    await w.vm.doImport();
    expect(w.vm.flash).toBe("Importing boards failed: too many tiles");
    vi.advanceTimersByTime(6000);
    expect(w.vm.flash).toBeNull();

    const card = w.find(".server-card");
    expect(card.text()).toContain("Server running");
    expect(card.text()).toContain("Port 8500");
    expect(card.text()).toContain("Clients: 2");
    await card.trigger("click");
    expect([w.vm.settingsOpen, w.vm.settingsPage]).toEqual([true, "tablets"]);
    await w.find(".topbar .icon-btn[title='Toggle board list']").trigger("click");
    expect(w.find(".sidebar").exists()).toBe(false);
  });
});
