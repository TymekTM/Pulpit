import { describe, it, expect, afterEach } from "vitest";
import { mount } from "@vue/test-utils";
import GridEditor from "../src/components/GridEditor.vue";

const tile = (id, x, y, extra = {}) => ({ id, x, y, w: 1, h: 1, type: "key", mode: "button", command: "", title: `t${id}`, ...extra });
const mountGrid = (buttons, props = {}, board = {}) =>
  mount(GridEditor, { props: { board: { id: 1, name: "B", width: 4, height: 3, buttons, ...board }, ...props }, attachTo: document.body });
const slot = (w, id) => w.find(`[data-tile-id="${id}"]`);
const tileOf = (w, id) => slot(w, id).find(".tile");
const pinGridRect = (w, rect = { left: 0, top: 0, width: 384, height: 300 }) => {
  w.find(".board-grid").element.getBoundingClientRect = () => rect;
};
const ptr = (type, init = {}) => window.dispatchEvent(new MouseEvent(type, init));
async function drag(el, dx, dy, button = 0) {
  await el.trigger("pointerdown", { button, clientX: 0, clientY: 0 });
  ptr("pointermove", { clientX: dx, clientY: dy });
  ptr("pointerup");
}

afterEach(() => { document.body.innerHTML = ""; });

describe("GridEditor layout", () => {
  it("sizes/scales grid, maps pointers through scale, clamps overhanging/junk tiles, and builds empty cells", async () => {
    const zStyle = mountGrid([], { zoom: 1.5 }).find(".board-grid").attributes("style");
    expect(zStyle).toContain("width: 576px");
    expect(zStyle).toContain("height: 450px");
    expect(mountGrid([], {}, { image: "bg.png" }).find(".board-grid").attributes("style")).toContain("bg.png");

    const ws = mountGrid([tile(1, 0, 0, { w: 2 })], { scale: 1.5 });
    expect(ws.find(".board-grid").attributes("style")).toContain("width: 384px");
    expect(ws.find(".board-grid").attributes("style")).toContain("transform: scale(1.5)");
    expect(ws.find(".board-sizer").attributes("style")).toContain("width: 576px");
    expect(ws.find(".board-sizer").attributes("style")).toContain("height: 450px");
    pinGridRect(ws, { left: 0, top: 0, width: 576, height: 450 });
    await ws.find(".board-grid").trigger("click", { clientX: 144 * 2 + 5, clientY: 155 });
    expect(ws.emitted("tile-add")).toEqual([[{ x: 2, y: 1 }]]);
    await drag(tileOf(ws, 1), 144, 150);
    await ws.vm.$nextTick();
    expect(ws.emitted("tile-moved")[0].slice(1)).toEqual([1, 1, 2, 1]);

    const pStyle = slot(mountGrid([tile(1, 2, 1, { w: 2 })]), 1).attributes("style");
    expect(pStyle).toContain("left: 192px");
    expect(pStyle).toContain("top: 100px");
    expect(pStyle).toContain("width: 192px");
    expect(pStyle).toContain("height: 100px");
    const cStyle = slot(mountGrid([tile(1, 9, 9, { w: 2, h: 2 })]), 1).attributes("style");
    expect(cStyle).toContain("left: 192px");
    expect(cStyle).toContain("top: 100px");

    expect(mountGrid([tile(1, 0, 0, { w: 2, h: 2 })]).findAll(".empty-cell")).toHaveLength(8);
    expect(mountGrid([], { touch: true }).findAll(".empty-cell")).toHaveLength(0);
    for (const dims of [{ width: 33, height: 2 }, { width: 2.5, height: 2 }, { width: 0, height: 2 }, { width: "x", height: 2 }]) {
      expect(mountGrid([], {}, dims).findAll(".empty-cell")).toHaveLength(0);
    }
    expect(mountGrid([tile(1, 3, 2, { w: 1e9, h: 1e9 })]).findAll(".empty-cell")).toHaveLength(11);
  });
});

describe("GridEditor edit-mode interaction", () => {
  it("adds tiles, opens menus/editor, ignores edit click, and moves/resizes with overlap checks", async () => {
    const t = tile(1, 0, 0);
    const w = mountGrid([t]);
    pinGridRect(w);
    await w.findAll(".tile-slot").find((s) => !s.attributes("data-tile-id")).trigger("click");
    await w.find(".board-grid").trigger("click", { clientX: 96 * 2 + 5, clientY: 105 });
    await w.find(".board-grid").trigger("click", { clientX: 5, clientY: 5 });
    expect(w.emitted("tile-add")).toEqual([[{ x: 1, y: 0 }], [{ x: 2, y: 1 }]]);

    await w.find(".board-grid").trigger("contextmenu", { clientX: 5, clientY: 5 });
    expect(w.emitted("ctx-empty")).toBeUndefined();
    await w.find(".board-grid").trigger("contextmenu", { clientX: 9999, clientY: 9999 });
    expect(w.emitted("ctx-empty")[0][0]).toEqual({ x: 3, y: 2 });

    await tileOf(w, 1).trigger("contextmenu");
    await tileOf(w, 1).trigger("dblclick");
    await tileOf(w, 1).trigger("click");
    expect([w.emitted("ctx-tile")[0][0], w.emitted("tile-open")[0][0], w.emitted("tile-exec")]).toEqual([t, t, undefined]);

    const wm = mountGrid([tile(1, 0, 0, { w: 2 })]);
    await tileOf(wm, 1).trigger("pointerdown", { button: 0, clientX: 0, clientY: 0 });
    ptr("pointermove", { clientX: 96 * 5, clientY: 120 });
    await wm.vm.$nextTick();
    expect(slot(wm, 1).attributes("style")).toContain("z-index: 10");
    expect(tileOf(wm, 1).classes()).toContain("dragging");
    ptr("pointerup");
    await wm.vm.$nextTick();
    expect(wm.emitted("tile-moved")[0].slice(1)).toEqual([2, 1, 2, 1]);
    expect(tileOf(wm, 1).classes()).not.toContain("dragging");

    const wSame = mountGrid([tile(1, 1, 1)]);
    await drag(tileOf(wSame, 1), 20, 20);
    await drag(tileOf(wSame, 1), 300, 0, 2);
    expect(wSame.emitted("tile-moved")).toBeUndefined();

    const wCol = mountGrid([tile(1, 0, 0), tile(2, 1, 0)]);
    await drag(tileOf(wCol, 1), 96, 0);
    expect(wCol.emitted("tile-moved")).toBeUndefined();
    expect(wCol.emitted("move-refused")[0][0]).toBe("Cannot move: tiles would overlap other tiles");

    const wFree = mountGrid([tile(1, 0, 0), tile(2, 3, 0)]);
    await drag(tileOf(wFree, 1), 96, 0);
    expect(wFree.emitted("tile-moved")[0].slice(1)).toEqual([1, 0, 1, 1]);
    expect(wFree.emitted("move-refused")).toBeUndefined();

    const wResCol = mountGrid([tile(1, 0, 0), tile(2, 2, 0)]);
    await drag(slot(wResCol, 1).find(".resize-handle"), 192, 0);
    expect(wResCol.emitted("tile-moved")).toBeUndefined();
    expect(wResCol.emitted("move-refused")[0][0]).toBe("Cannot resize: tile would overlap another tile");

    const wRes = mountGrid([tile(1, 1, 1), tile(2, 0, 0)]);
    await drag(slot(wRes, 1).find(".resize-handle"), 960, 100);
    expect(wRes.emitted("tile-moved")[0].slice(1)).toEqual([1, 1, 3, 2]);
    await drag(slot(wRes, 2).find(".resize-handle"), -500, -500);
    expect(wRes.emitted("tile-moved")).toHaveLength(1);

    const wOut = mountGrid([tile(1, 6, 0)]);
    await drag(slot(wOut, 1).find(".resize-handle"), 0, 100);
    expect(wOut.emitted("tile-moved")[0][3]).toBeGreaterThanOrEqual(1);
    expect(wOut.emitted("tile-moved")[0][4]).toBe(2);
  });

  it("navigates keyboard focus across tiles and ignores modifiers/edges", async () => {
    const w = mountGrid([tile(1, 0, 0), tile(2, 2, 0), tile(3, 1, 1), tile(4, 0, 2)]);
    tileOf(w, 1).element.focus();
    await tileOf(w, 1).trigger("keydown", { key: "ArrowLeft" });
    await tileOf(w, 1).trigger("keydown", { key: "ArrowUp" });
    await tileOf(w, 1).trigger("keydown", { key: "ArrowRight", shiftKey: true });
    expect(document.activeElement).toBe(tileOf(w, 1).element);
    await tileOf(w, 1).trigger("keydown", { key: "ArrowRight" });
    expect(document.activeElement).toBe(tileOf(w, 2).element);
    await tileOf(w, 2).trigger("keydown", { key: "ArrowDown" });
    expect(document.activeElement).toBe(tileOf(w, 3).element);
    await tileOf(w, 3).trigger("keydown", { key: "ArrowLeft" });
    expect([tileOf(w, 1).element, tileOf(w, 4).element]).toContain(document.activeElement);
  });
});

describe("GridEditor touch mode", () => {
  it("executes buttons, flips toggles, handles sliders, opens settings on contextmenu, and blocks edit gestures", async () => {
    const b = tile(1, 0, 0), tg = tile(2, 1, 0, { mode: "toggle", color: "#111111", color2: "#222222" }), sl = tile(3, 2, 0, { mode: "slider" });
    const w = mountGrid([b, tg, sl], { touch: true });
    pinGridRect(w);
    await tileOf(w, 1).trigger("click");
    expect(w.emitted("tile-exec")[0][0]).toStrictEqual(b);

    expect(tileOf(w, 2).attributes("aria-pressed")).toBe("false");
    await tileOf(w, 2).trigger("click");
    expect(tileOf(w, 2).attributes("aria-pressed")).toBe("true");
    await tileOf(w, 2).trigger("click");
    expect(tileOf(w, 2).attributes("aria-pressed")).toBe("false");
    expect(w.emitted("tile-exec")).toHaveLength(3);

    await tileOf(w, 3).trigger("click");
    expect(w.emitted("tile-exec")).toHaveLength(3);
    await tileOf(w, 3).trigger("keydown", { key: "ArrowUp" });
    expect(w.emitted("tile-slider")[0][0]).toStrictEqual(sl);
    expect(w.emitted("tile-slider")[0][1]).toBeCloseTo(0.55, 10);

    await tileOf(w, 1).trigger("contextmenu");
    expect([w.emitted("tile-open").length, w.emitted("ctx-tile")]).toEqual([1, undefined]);

    await drag(tileOf(w, 1), 300, 300);
    await w.find(".board-grid").trigger("click", { clientX: 300, clientY: 5 });
    await w.find(".board-grid").trigger("contextmenu", { clientX: 300, clientY: 5 });
    expect([w.emitted("tile-moved"), w.emitted("tile-add"), w.emitted("ctx-empty")]).toEqual([undefined, undefined, undefined]);
  });
});
