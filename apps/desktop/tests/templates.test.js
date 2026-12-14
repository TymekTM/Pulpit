import { describe, it, expect, afterEach } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import { calls, handle } from "./tauri.js";
import { api } from "../src/api.js";
import { TEMPLATES, createFromTemplate } from "../src/templates.js";
import { boardCreateFromSnapshotCommand } from "../src/editorHistory.js";
import BoardModal from "../src/components/BoardModal.vue";
import { CATALOG } from "../src/catalog.js";

afterEach(() => { document.body.innerHTML = ""; });
const christmas = TEMPLATES.find((t) => t.id === "christmas");
const fakeIds = () => { let n = 100; handle("create_board", () => 7); handle("create_button", () => n++); };

describe("templates", () => {
  it("validates layout, catalog types, countdown tile, creation, rollback, and undo/redo", async () => {
    const spec = christmas.board(), taken = new Set();
    for (const b of spec.buttons) {
      expect(b.x + b.w).toBeLessThanOrEqual(spec.width);
      expect(b.y + b.h).toBeLessThanOrEqual(spec.height);
      expect(CATALOG.some((c) => c.value === b.type), b.type).toBe(true);
      for (let x = b.x; x < b.x + b.w; x++) for (let y = b.y; y < b.y + b.h; y++) {
        expect(taken.has(`${x},${y}`)).toBe(false);
        taken.add(`${x},${y}`);
      }
    }
    expect(spec.buttons.find((b) => b.type === "season-countdown")).toMatchObject({ mode: "button", title: "" });

    fakeIds();
    const snap = await createFromTemplate(api, christmas);
    expect(calls[0]).toEqual({ cmd: "create_board", args: { name: spec.name, background: spec.background, width: 6, height: 3 } });
    expect(calls.filter((c) => c.cmd === "create_button")).toHaveLength(spec.buttons.length);
    const updates = calls.filter((c) => c.cmd === "update_button").map((c) => c.args.button);
    expect(updates.map((b) => b.board_id)).toEqual(spec.buttons.map(() => 7));
    expect(updates[0]).toMatchObject({ id: 100, type: "season-countdown", w: 2, h: 2 });
    expect(snap).toMatchObject({ id: 7, name: spec.name, width: 6, height: 3 });
    expect(snap.buttons.map((b) => b.id)).toEqual(updates.map((b) => b.id));

    calls.length = 0;
    const remapped = [];
    const ctx = { remapBoardId: (a, b) => remapped.push(["board", a, b]), remapTileId: (a, b) => remapped.push(["tile", a, b]) };
    const cmd = boardCreateFromSnapshotCommand({ boardSnapshot: snap });
    await cmd.undo(api, ctx);
    expect(calls).toEqual([{ cmd: "delete_board", args: { boardId: 7 } }]);
    calls.length = 0;
    handle("create_board", () => 8);
    await cmd.redo(api, ctx);
    expect([calls[0].cmd, calls.filter((c) => c.cmd === "update_button").length, remapped[0]]).toEqual(["create_board", snap.buttons.length, ["board", 7, 8]]);
    calls.length = 0;
    await cmd.undo(api, ctx);
    expect(calls).toEqual([{ cmd: "delete_board", args: { boardId: 8 } }]);

    fakeIds();
    let n = 0;
    handle("update_button", () => { if (++n === 3) throw "db locked"; });
    await expect(createFromTemplate(api, christmas)).rejects.toBe("db locked");
    expect(calls.at(-1)).toEqual({ cmd: "delete_board", args: { boardId: 7 } });
  });

  it("offers templates in BoardModal create mode only and handles success/failure", async () => {
    const btn = (w) => w.find(".template-btn");
    expect(btn(mount(BoardModal, { props: { mode: "edit", board: { id: 3, name: "Main", width: 5, height: 3, background: "#101010" } } })).exists()).toBe(false);
    fakeIds();
    const w = mount(BoardModal, { props: { mode: "create" } });
    expect(btn(w).text()).toBe("Christmas");
    await btn(w).trigger("click");
    await flushPromises();
    const [[info]] = w.emitted("saved");
    expect([info.mode, info.board.id, info.board.buttons.length]).toEqual(["template", 7, christmas.board().buttons.length]);

    handle("create_board", () => { throw "disk full"; });
    const w2 = mount(BoardModal, { props: { mode: "create" } });
    await btn(w2).trigger("click");
    await flushPromises();
    expect([w2.find(".modal-error").text(), w2.emitted("saved")]).toEqual(["disk full", undefined]);
  });
});
