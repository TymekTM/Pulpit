import { describe, it, expect, vi, afterEach } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import TileCell from "../src/components/TileCell.vue";
import { VM_SLIDER_RESET } from "../src/catalog.js";
import { handle, calls } from "./tauri.js";

const baseTile = { id: 1, type: "key", mode: "button", command: "", options: "", title: "", w: 1, h: 1 };
const mountTile = (tile, props = {}) => mount(TileCell, { props: { tile: { ...baseTile, ...tile }, ...props }, attachTo: document.body });
const tileEl = (w) => w.find(".tile");
const styleOf = (w) => tileEl(w).attributes("style") || "";

afterEach(() => { document.body.innerHTML = ""; vi.useRealTimers(); });

describe("TileCell styling & dual state", () => {
  it("handles null placeholder, colors, fallbacks, shape, icons, title, board names, aria, malformed cmd, images", () => {
    expect(tileEl(mountTile({ id: null })).exists()).toBe(false);
    const s = styleOf(mountTile({ color: "#112233", border_color: "#445566" }));
    expect(s).toMatch(/#112233|rgb\(17, 34, 51\)/);
    expect(s).toMatch(/#445566|rgb\(68, 85, 102\)/);
    expect(s).toContain("border-radius: 8px");
    expect(styleOf(mountTile({}, { typeMeta: { key: { color: "#abcdef" } } }))).toMatch(/#abcdef|rgb\(171, 205, 239\)/);
    expect(styleOf(mountTile({}))).toMatch(/#2c3e50|rgb\(44, 62, 80\)/);
    expect(styleOf(mountTile({ shape: 1 }))).toContain("border-radius: 50%");
    expect(mountTile({}, { typeMeta: { key: { icon: "keyboard" } } }).find("i.tile-icon").classes()).toContain("fa-keyboard");
    for (const [command, cls] of [["play", "fa-play"], ["prev", "fa-fast-backward"], ["next", "fa-fast-forward"], ["vol_up", "fa-volume-up"], ["vol_down", "fa-volume-down"], ["vol_mute", "fa-volume-off"]]) {
      expect(mountTile({ type: "vol", command, icon: "star" }).find("i.tile-icon").classes()).toContain(cls);
    }
    const wt = mountTile({ title: "Hello", title_position: 2, title_color: "#ff0000" });
    expect([wt.find(".tile-title").text(), wt.find(".tile-title").classes().includes("pos-2")]).toEqual(["Hello", true]);
    const wb = mountTile({ type: "board", command: JSON.stringify({ id: 5 }) }, { boardNames: { 5: "Streaming" } });
    expect([wb.find(".tile-title").text(), tileEl(wb).attributes("aria-label")]).toEqual(["Streaming", "Streaming"]);
    expect(tileEl(mountTile({}, { typeMeta: { key: { label: "Keyboard Macro" } } })).attributes("aria-label")).toBe("Keyboard Macro");
    expect(tileEl(mountTile({ type: "url-to-call" })).attributes("aria-label")).toBe("url to call");
    expect(mountTile({ type: "board", command: "{bad" }, { boardNames: { 1: "x" } }).find(".tile-title").exists()).toBe(false);
    expect(mountTile({ img: "a.png", img2: "b.png" }).find("img.tile-img").attributes("src")).toBe("a.png");
    expect(mountTile({ img: "a.png", img2: "b.png" }, { active: true }).find("img.tile-img").attributes("src")).toBe("b.png");
  });

  it("handles session flip, live state override, state-2 fallback, aria-pressed", () => {
    const dual = { type: "obs-scene", mode: "toggle", color: "#111111", color2: "#222222", icon: "video", icon2: "stop", shape: 0, shape2: 1 };
    const off = mountTile(dual), on = mountTile(dual, { active: true });
    expect(tileEl(off).attributes("aria-pressed")).toBe("false");
    expect(tileEl(on).attributes("aria-pressed")).toBe("true");
    expect(styleOf(on)).toContain("border-radius: 50%");
    expect(on.find("i.tile-icon").classes()).toContain("fa-stop");
    expect(tileEl(mountTile({ mode: "button" })).attributes("aria-pressed")).toBeUndefined();

    const vol = { ...dual, type: "vol", command: "vol_mute" };
    expect(styleOf(mountTile(vol, { active: false, customValues: { "speaker-muted": "ON" } }))).toMatch(/#222222|rgb\(34, 34, 34\)/);
    expect(styleOf(mountTile(vol, { active: true, customValues: { "speaker-muted": false } }))).toMatch(/#111111|rgb\(17, 17, 17\)/);
    expect(mountTile({ type: "obs-scene", color: "#111111", icon: "video" }, { active: true }).find("i.tile-icon").classes()).toContain("fa-video");
  });
});

describe("TileCell live values, status & media", () => {
  const status = (value, tile = {}) => mountTile({ mode: "status", type: "ai-plan-limits", w: 2, h: 2, ...tile }, { customValues: { "ai-plan-limits": value } });
  const planRows = [
    { label: "GLM 5h", value: "40%", state: "ok", percent: 40 },
    { label: "GLM week", value: "80%", state: "warn", percent: 80 },
    { label: "Claude 5h", value: "10%", state: "ok", percent: 10 },
  ];

  it("renders custom-value labels and sparkline graphs", async () => {
    const cv = mountTile({ mode: "custom-value", type: "custom-value", command: "cpu", icon: "tag" }, { customValues: { cpu: 42 } });
    expect([cv.find(".tile-value").text(), cv.find("i.tile-icon").exists()]).toEqual(["42", false]);
    expect(mountTile({ mode: "custom-value", type: "custom-value", command: "cpu", title: "CPU" }, { customValues: { cpu: 42 } }).find(".tile-value").exists()).toBe(false);
    expect(mountTile({ mode: "custom-value", type: "custom-value", command: "cpu" }, { customValues: { cpu: { values: [1] } } }).find(".tile-value").exists()).toBe(false);

    const g = mountTile({ mode: "graph", type: "ai-tokens-today" }, { customValues: { "ai-tokens-today": { values: [1, 5, 3], suffix: "k", title: "Tokens" } } });
    expect([g.find(".tile-graph-head b").text(), g.find(".tile-graph-val").text()]).toEqual(["Tokens", "3k"]);
    expect(g.find("polyline").attributes("points").split(" ").slice(0, 2)).toEqual(["0.0,95.0", "50.0,5.0"]);
    expect(g.find("polygon").attributes("points")).toMatch(/^0,100 .* 100,100$/);
    expect(mountTile({ mode: "graph", type: "g" }, { customValues: { g: { values: [7], value_label: "7 tok" } } }).find("polyline").attributes("points")).toBe("50.0,95.0");
    expect(mountTile({ mode: "graph", type: "g" }, { customValues: { g: { values: [] } } }).find(".tile-spark").exists()).toBe(false);

    const hr = mountTile({ mode: "graph", type: "ai-tokens-hour" }, { customValues: { "ai-tokens-hour": { values: [1, 2], rows: [{ label: "Claude", value: "3k", provider: "claude" }] } } });
    await tileEl(hr).trigger("click");
    expect(hr.emitted("tap")).toBeUndefined();
    expect(hr.find(".tile-hour-rows .status-label").text()).toBe("Claude");
    await tileEl(hr).trigger("click");
    expect(hr.find(".tile-spark").exists()).toBe(true);
  });

  it("plots bounded graphs on a fixed scale and time axis", () => {
    const graph = (data, tile = {}) => mountTile({ mode: "graph", type: "si-cpu", command: "k", ...tile }, { customValues: { k: data } });
    const line = (w) => w.find("polyline").attributes("points").split(" ").map((p) => p.split(",").map(Number));
    const cpu = graph({ values: ["1", "3"], suffix: "%", max: 100, title: "CPU Load" }, { title: "Procesor" });
    expect(cpu.find(".tile-graph-val").text()).toBe("3%");
    expect(cpu.text().match(/Procesor/g)).toHaveLength(1);
    expect(line(cpu)).toEqual([[98.3, 97], [100, 95.1]]);
    expect(line(graph({ values: ["100"], suffix: "%" }))).toEqual([[100, 2]]);
    expect(line(graph({ values: Array(80).fill("50"), max: 100 }))).toHaveLength(60);
    const ram = graph({ values: ["12.4"], suffix: "GB", max: 31.9 });
    expect(ram.find(".tile-graph-val").text()).toBe("12.4 / 31.9 GB");
  });

  it("renders status rows, windows filter, logo/mini/compact views, headers, empty fallback", () => {
    const w = status({ rows: [...planRows, { label: "X", percent: 150, state: "hot" }], summary: "s" });
    expect(w.findAll(".status-row")).toHaveLength(4);
    expect(w.findAll(".status-row")[3].find(".status-bar i").attributes("style")).toContain("width: 100%");
    expect(status({ rows: planRows, summary: "ignored" }).find(".status-summary").text()).toBe("GLM week 80%");
    const five = status({ rows: planRows }, { options: "windows:5h" });
    expect([five.findAll(".status-row").length, five.find(".status-summary").text()]).toEqual([2, "GLM 5h 40%"]);
    expect(status({ rows: [{ label: "a", state: "working" }], summary: "1 busy" }).find(".status-summary").text()).toBe("1 busy");
    expect(status({ rows: planRows, hide_summary: true }).find(".status-summary").exists()).toBe(false);
    expect(status({ rows: [{ label: "Plans", state: "header" }, planRows[0]] }).findAll(".status-row")[0].find(".status-dot").exists()).toBe(false);

    const logo = status({ rows: [planRows[0], { label: "Mystery 5h", percent: 5 }], row_style: "logo" }).findAll(".status-row");
    expect([logo[0].find(".provider-glyph svg").exists(), logo[1].find(".status-label").text()]).toEqual([true, "Mystery 5h"]);
    expect(status({ rows: planRows }, { w: 1, h: 1 }).findAll(".mini-usage")).toHaveLength(3);

    const compact = [{ provider: "claude", count: 2, state: "working" }];
    expect(status({ rows: planRows, compact }, { w: 2, h: 1 }).find(".compact-count").text()).toBe("2");
    expect(status({ rows: planRows, compact }, { w: 2, h: 2 }).findAll(".compact-provider")).toHaveLength(0);
    expect(status({ rows: Array.from({ length: 9 }, (_, i) => ({ label: `r${i}`, state: "ok" })), compact }, { w: 2, h: 2 }).findAll(".compact-provider")).toHaveLength(1);
    expect(status({ rows: [] }, { icon: "robot" }).find("i.tile-icon").classes()).toContain("fa-robot");
  });

  it("renders media card, branding, layout sizes, error fallback, and playing ticker", async () => {
    const rows = [{ label: "Track", value: "Song" }, { label: "Artist", value: "Band" }, { label: "Album", value: "LP" }, { label: "Device", value: "PC" }];
    const np = (value, tile = {}) => mountTile({ mode: "status", type: "spotify-now-playing", w: 2, h: 2, ...tile }, { customValues: { "spotify-now-playing": value } });
    handle("asset_data_url", () => "data:image/png;base64,AAA");
    const w = np({ rows, image: "hash1", provider: "spotify", progress: { position_ms: 61_000, duration_ms: 180_000, playing: false } });
    await flushPromises();
    expect(w.find("img.status-art").attributes("src")).toBe("data:image/png;base64,AAA");
    expect(w.findAll(".media-sub").map((s) => s.text())).toEqual(["Band", "LP", "Device: PC"]);
    expect(w.find(".status-progress-time").text()).toBe("1:01 / 3:00");
    expect(w.find(".status-corner-glyph svg").exists()).toBe(true);

    const mediaRows = [{ label: "Track", value: "Song" }, { label: "Artist", value: "Band" }, { label: "Album", value: "LP" }, { label: "App", value: "Spotify" }];
    const sp = mountTile({ mode: "status", type: "media-now-playing", w: 2, h: 2 }, { customValues: { "media-now-playing": { rows: mediaRows, image: "a1", provider: "spotify" } } });
    const ch = mountTile({ mode: "status", type: "media-now-playing", w: 2, h: 2 }, { customValues: { "media-now-playing": { rows: mediaRows.map((r) => (r.label === "App" ? { label: "App", value: "Chrome" } : r)), image: "a2" } } });
    await flushPromises();
    expect(sp.findAll(".media-sub").map((s) => s.text())).toEqual(["Band", "LP"]);
    expect([ch.find(".status-corner-glyph").exists(), ch.findAll(".media-sub").map((s) => s.text())]).toEqual([false, ["Band", "LP", "App: Chrome"]]);

    expect(np({ rows, progress: { position_ms: 0, duration_ms: 1000, playing: false } }, { w: 2, h: 1 }).findAll(".media-sub")).toHaveLength(1);
    expect(np({ rows, progress: { position_ms: 0, duration_ms: 1000, playing: false } }, { w: 1, h: 2 }).find(".status-progress-time").exists()).toBe(false);
    const wide = np({ rows, image: "h" }, { w: 3, h: 2 });
    await flushPromises();
    expect(wide.find(".tile-status").classes()).toContain("art-beside");

    handle("asset_data_url", () => { throw new Error("gone"); });
    const miss = np({ rows, image: "missing" });
    await flushPromises();
    expect([miss.find("img.status-art").exists(), miss.findAll(".status-row").length]).toEqual([false, 4]);

    vi.useFakeTimers(); vi.setSystemTime(100_000);
    handle("asset_data_url", () => "data:image/png;base64,AAA");
    const makeP = (pos = 0) => ({ rows, image: "hash1", progress: { position_ms: pos, duration_ms: 100_000, playing: true } });
    const live = np(makeP(0));
    await flushPromises();
    const spy = vi.spyOn(globalThis, "setInterval");
    const lookups = calls.filter((c) => c.cmd === "asset_data_url").length;
    for (let i = 1; i <= 3; i++) {
      await live.setProps({ customValues: { "spotify-now-playing": makeP(i * 1000) } });
      await vi.advanceTimersByTimeAsync(1000);
    }
    expect(spy).not.toHaveBeenCalled();
    expect(calls.filter((c) => c.cmd === "asset_data_url")).toHaveLength(lookups);
    await vi.advanceTimersByTimeAsync(2000);
    expect(live.find(".status-progress-time").text()).toBe("0:06 / 1:40");
    spy.mockRestore(); live.unmount();
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("TileCell interaction & sliders", () => {
  const slider = (extra = {}, props = {}) => mountTile({ mode: "slider", type: "speaker-volume", ...extra }, { touch: true, ...props });
  function stubRect(w) {
    const el = w.find(".slider-capture").element;
    el.getBoundingClientRect = () => ({ top: 0, height: 100, left: 0, width: 100 });
    el.setPointerCapture = () => {};
    return w.find(".slider-capture");
  }

  it("handles dblclick, click, ctx, resize, Enter/Space, repeat/modified guard", async () => {
    const edit = mountTile({}), touch = mountTile({}, { touch: true });
    await tileEl(edit).trigger("dblclick");
    await tileEl(edit).trigger("click"); await tileEl(edit).trigger("contextmenu"); await tileEl(edit).trigger("pointerdown");
    await edit.find(".resize-handle").trigger("pointerdown");
    await tileEl(edit).trigger("keydown", { key: "Enter" });
    expect([edit.emitted("open").length, edit.emitted("tap").length, edit.emitted("ctx").length, edit.emitted("resize").length]).toEqual([2, 1, 1, 1]);

    await tileEl(touch).trigger("dblclick");
    await tileEl(touch).trigger("keydown", { key: "Enter" });
    await tileEl(touch).trigger("keydown", { key: " " });
    await tileEl(touch).trigger("keydown", { key: "Enter", repeat: true });
    await tileEl(touch).trigger("keydown", { key: "Enter", ctrlKey: true });
    expect([touch.emitted("open"), touch.emitted("tap").length, touch.find(".resize-handle").exists()]).toEqual([undefined, 2, false]);
  });

  it("handles slider badges, live values, arrow keys, drag, and VM double-tap reset", async () => {
    expect(mountTile({ mode: "slider" }).find(".tile-badge").exists()).toBe(true);
    expect(slider({}, { customValues: { "speaker-volume": "0.3" } }).find(".slider-fill").attributes("style")).toContain("height: 30%");
    expect(slider({}, { customValues: { "speaker-volume": 4 } }).find(".slider-fill").attributes("style")).toContain("height: 100%");
    expect(slider({ type: "spotify-volume" }, { customValues: { "spotify-volume": "50", "spotify-volume-level": "0.5" } }).find(".slider-fill").attributes("style")).toContain("height: 50%");
    expect(slider({ type: "vm-slider-strip", command: JSON.stringify({ number: 2, param: "Gain" }) }, { customValues: { "vm-strip-2-Gain": 0.75 } }).find(".slider-fill").attributes("style")).toContain("height: 75%");
    expect(slider({ type: "vm-slider-bus", command: JSON.stringify({ number: 0, param: "Gain" }) }, { customValues: { "vm-bus-0-Gain": 0.25 } }).find(".slider-fill").attributes("style")).toContain("height: 25%");

    const k = slider({}, { customValues: { "speaker-volume": 0.98 } });
    await tileEl(k).trigger("keydown", { key: "ArrowUp" });
    await tileEl(k).trigger("keydown", { key: "ArrowLeft" });
    expect(k.emitted("slider").map(([v]) => v)).toEqual([1, expect.closeTo(0.95, 10)]);
    const btn = mountTile({}, { touch: true });
    await tileEl(btn).trigger("keydown", { key: "ArrowUp" });
    expect(btn.emitted("slider")).toBeUndefined();

    const d = slider(), cap = stubRect(d);
    await cap.trigger("pointerdown", { clientY: 25, pointerId: 1 });
    window.dispatchEvent(new MouseEvent("pointermove", { clientY: 90 }));
    window.dispatchEvent(new MouseEvent("pointerup", { clientY: 120 }));
    const sent = d.emitted("slider").map(([v]) => v);
    expect([sent[0], sent.at(-1)]).toEqual([expect.closeTo(0.75, 10), expect.closeTo(0.1, 10)]);
    window.dispatchEvent(new MouseEvent("pointermove", { clientY: 50 }));
    expect(d.emitted("slider")).toHaveLength(sent.length);

    const vm = slider({ type: "vm-slider-bus" }), vmCap = stubRect(vm);
    for (let i = 0; i < 2; i++) {
      await vmCap.trigger("pointerdown", { clientY: 10, pointerId: 1 });
      window.dispatchEvent(new MouseEvent("pointerup", { clientY: 10 }));
    }
    expect(vm.emitted("slider").at(-1)[0]).toBeCloseTo(VM_SLIDER_RESET, 10);

    // Comp and Gate sliders reset to 0 on double-tap (not 60/72 which is 8.33 on 0..10).
    for (const param of ["Comp", "Gate"]) {
      const cg = slider({ type: "vm-slider-strip", command: JSON.stringify({ number: 0, param }) });
      const cgCap = stubRect(cg);
      for (let i = 0; i < 2; i++) {
        await cgCap.trigger("pointerdown", { clientY: 10, pointerId: 1 });
        window.dispatchEvent(new MouseEvent("pointerup", { clientY: 10 }));
      }
      expect(cg.emitted("slider").at(-1)[0]).toBe(0);
    }

    // After dragging a live-synced slider, subsequent external live updates move the fill.
    const synced = slider(
      { type: "vm-slider-strip", command: JSON.stringify({ number: 0, param: "Gain" }) },
      { customValues: { "vm-strip-0-Gain": 0.5 } },
    );
    const sCap = stubRect(synced);
    await sCap.trigger("pointerdown", { clientY: 25, pointerId: 1 });
    // Live update arriving mid-drag does not snap the slider away from the pointer.
    await synced.setProps({ customValues: { "vm-strip-0-Gain": 0.1 } });
    expect(synced.find(".slider-fill").attributes("style")).toContain("height: 75%");
    window.dispatchEvent(new MouseEvent("pointerup", { clientY: 25 }));
    expect(synced.find(".slider-fill").attributes("style")).toContain("height: 75%");
    // Once released, a new external live value takes over cleanly.
    await synced.setProps({ customValues: { "vm-strip-0-Gain": 0.2 } });
    expect(synced.find(".slider-fill").attributes("style")).toContain("height: 20%");

    const spk = slider(), spkCap = stubRect(spk);
    for (let i = 0; i < 2; i++) {
      await spkCap.trigger("pointerdown", { clientY: 10, pointerId: 1 });
      window.dispatchEvent(new MouseEvent("pointerup", { clientY: 10 }));
    }
    expect(spk.emitted("slider").every(([v]) => Math.abs(v - 0.9) < 1e-9)).toBe(true);
  });
});
