import { describe, it, expect } from "vitest";
import {
  tileIconScale, CATALOG, STATE_BINDINGS, VM_SLIDER_RESET, vmSliderReset, vmStateKey, stateActive,
  boardDim, clamp, statusProgressAt, mmss, parsePlanWindows, setPlanWindows,
} from "../src/catalog.js";

const entries = CATALOG.filter((c) => c.value);

describe("CATALOG & STATE_BINDINGS invariants", () => {
  it("keeps catalog structure, fields, selects, steps, VM indices, and sliders valid", () => {
    const values = entries.map((c) => c.value);
    expect(new Set(values).size).toBe(values.length);
    expect(CATALOG[0].header).toBeTruthy();
    for (let i = 0; i < CATALOG.length; i++) {
      expect([CATALOG[i].header, CATALOG[i].divider, CATALOG[i].value].filter(Boolean)).toHaveLength(1);
      if (i > 0) expect(CATALOG[i].divider && CATALOG[i - 1].divider).toBeFalsy();
    }
    for (const e of entries) {
      expect(e.label && e.icon, e.value).toBeTruthy();
      expect(e.color, e.value).toMatch(/^#[0-9a-fA-F]{6}$/);
      if (e.mode !== undefined) expect(["slider", "status", "graph"], e.value).toContain(e.mode);
      const keys = (e.fields || []).map((f) => f.key);
      expect(new Set(keys).size, e.value).toBe(keys.length);
      for (const f of e.fields || []) {
        if (f.kind === "select") {
          expect(f.options.length, `${e.value}.${f.key}`).toBeGreaterThan(0);
          expect(new Set(f.options.map((o) => o.value)).size).toBe(f.options.length);
        }
        if (f.showIf) {
          const t = e.fields.find((x) => x.key === f.showIf.key);
          expect(t, `${e.value}.${f.key}`).toBeTruthy();
          if (t.kind === "select") expect(t.options.map((o) => o.value)).toContain(f.showIf.value);
        }
      }
      if (e.select) {
        const sv = e.select.map((o) => o.value);
        expect(new Set(sv).size).toBe(sv.length);
        if (e.init) expect(sv).toContain(e.init);
      }
      if (e.stepEditor) expect(e.stepEditor.types.map((t) => t.value)).toContain(e.stepEditor.addDefaults.type);
      if (e.value.startsWith("vm-")) {
        const idx = (e.fields || []).find((f) => f.key === "number");
        if (idx) {
          expect(idx.options.every((o) => typeof o.value === "number")).toBe(true);
          expect(idx.options.map((o) => o.value)).toEqual([0, 1, 2, 3, 4, 5, 6, 7]);
        }
      }
    }
    const busLabels = entries.find((e) => e.value === "vm-set-bus").fields.find((f) => f.key === "number").options.map((o) => o.label);
    expect([busLabels[0], busLabels[5], busLabels[7]]).toEqual(["0 (A1)", "5 (B1)", "7 (B3)"]);
    expect(entries.filter((e) => e.mode === "slider").map((e) => e.value)).toEqual(
      expect.arrayContaining(["speaker-volume", "vm-slider-bus", "vm-slider-strip", "spotify-volume", "spotify-seek"]),
    );

    const valSet = new Set(values);
    for (const e of entries.filter((x) => x.dual)) expect(STATE_BINDINGS[e.value], e.value).toBeDefined();
    for (const [type, b] of Object.entries(STATE_BINDINGS)) {
      expect(b.app, type).toBeUndefined();
      expect(valSet.has(type) || type.startsWith("vmod-"), type).toBe(true);
      const field = b.cmd || b.key;
      if (field) expect(entries.find((e) => e.value === type).fields.map((f) => f.key), type).toContain(field);
    }
  });
});

describe("stateActive", () => {
  const volMute = { type: "vol", command: "vol_mute" };
  const speakerCmd = { speaker: "endpoint-a" };
  const speakerTile = { type: "speaker-device", command: JSON.stringify(speakerCmd) };

  it("handles vol_mute, speaker-device, custom-value, spotify, and unbound types", () => {
    for (const [v, want] of [["ON", true], ["1", true], [true, true], ["OFF", false], ["0", false], ["", false], [false, false], [1, false], [{ on: true }, false], ["on", false]]) {
      expect(stateActive(volMute, {}, { "speaker-muted": v }, {})).toBe(want);
    }
    expect([stateActive(volMute, {}, {}, {}), stateActive(volMute, {}, { "speaker-muted": null }, {})]).toEqual([null, null]);
    for (const c of ["play", "prev", "next", "vol_up", "vol_down"]) {
      expect(stateActive({ type: "vol", command: c }, {}, { "speaker-muted": "ON" }, {})).toBeNull();
    }

    const at = (v) => stateActive(speakerTile, speakerCmd, { "speaker-device": v }, {});
    expect([at("endpoint-a"), at("endpoint-b"), at(["endpoint-b", "endpoint-a"]), at(["endpoint-b"]), at([]), at(true), at(false), at(""), at(undefined), at(3), at(0)])
      .toEqual([true, false, true, false, false, true, false, null, null, true, false]);
    expect([stateActive(speakerTile, {}, { "speaker-device": "ON" }, {}), stateActive(speakerTile, {}, { "speaker-device": "endpoint-a" }, {})]).toEqual([true, false]);

    const cv = { type: "my-var", command: "" }, cvMeta = { "my-var": { mode: "custom-value" } };
    expect([
      stateActive(cv, {}, { "my-var": "ON" }, cvMeta), stateActive(cv, {}, { "my-var": "OFF" }, cvMeta),
      stateActive(cv, {}, { "my-var": true }, cvMeta), stateActive(cv, {}, {}, cvMeta),
      stateActive(cv, {}, { "my-var": "ON" }, {}), stateActive(cv, {}, { "my-var": "ON" }, undefined),
    ]).toEqual([true, false, true, null, null, null]);

    const play = { type: "spotify-playback", command: "play" };
    expect([stateActive(play, {}, { "spotify-playing": "ON" }, {}), stateActive(play, {}, { "spotify-playing": "OFF" }, {}), stateActive(play, {}, {}, {})]).toEqual([true, false, null]);
    for (const c of ["next", "prev", "vol_up", "vol_down", "vol_mute"]) {
      expect(stateActive({ type: "spotify-playback", command: c }, {}, { "spotify-playing": "ON" }, {})).toBeNull();
    }
    for (const [type, key] of [["spotify-shuffle", "spotify-shuffle"], ["spotify-repeat", "spotify-repeat-on"], ["spotify-like", "spotify-liked"]]) {
      const tile = { type, command: "" };
      expect([stateActive(tile, {}, { [key]: "ON" }, {}), stateActive(tile, {}, { [key]: "OFF" }, {}), stateActive(tile, {}, {}, {})]).toEqual([true, false, null]);
      if (key !== type) expect(stateActive(tile, {}, { [type]: "ON" }, {})).toBeNull();
    }
    for (const type of ["slobs-scene", "vm-toggle-strip", "discord-toggle-mute", "vmod-voice", "key"]) {
      expect(stateActive({ type, command: "" }, {}, { [type]: "ON", anything: "ON" }, {})).toBeNull();
    }

    // Voicemeeter live toggle & slider keys
    expect(vmStateKey("vm-toggle-strip", { number: 0, param: "Mute" })).toBe("vm-strip-0-Mute");
    expect(vmStateKey("vm-toggle-bus", { number: "2", param: "EQ.on" })).toBe("vm-bus-2-EQ.on");
    expect(vmStateKey("vm-slider-strip", { number: 1, param: "Gain" })).toBe("vm-strip-1-Gain");
    expect(vmStateKey("vm-slider-bus", { number: 3, param: "Gain" })).toBe("vm-bus-3-Gain");
    expect(vmStateKey("vm-toggle-strip", { number: -1, param: "Mute" })).toBeNull();
    expect(vmStateKey("vm-toggle-strip", { number: 0, param: "Mute;x" })).toBeNull();
    expect(vmStateKey("vm-set-strip", { number: 0, param: "Mute" })).toBeNull();
    const vmStrip = { type: "vm-toggle-strip", command: JSON.stringify({ number: 0, param: "Mute" }) };
    const vmBus = { type: "vm-toggle-bus", command: JSON.stringify({ number: 1, param: "Mute" }) };
    expect([
      stateActive(vmStrip, { number: 0, param: "Mute" }, { "vm-strip-0-Mute": "ON" }, {}),
      stateActive(vmStrip, { number: 0, param: "Mute" }, { "vm-strip-0-Mute": "OFF" }, {}),
      stateActive(vmStrip, { number: 0, param: "Mute" }, {}, {}),
      stateActive(vmBus, { number: 1, param: "Mute" }, { "vm-bus-1-Mute": true }, {}),
      stateActive(vmBus, { number: 1, param: "Mute" }, { "vm-bus-1-Mute": false }, {}),
    ]).toEqual([true, false, null, true, false]);
  });
});

describe("helpers: boardDim, clamp, VM_SLIDER_RESET, statusProgressAt, mmss, planWindows, tileIconScale", () => {
  it("clamps boardDim, clamp, VM_SLIDER_RESET, and tileIconScale", () => {
    for (const [v, want] of [[5, 5], ["7", 7], [7.9, 7], ["7.9", 7], [0, 1], [-4, 1], [32, 32], [33, 32], [1e9, 32], ["", 1]]) {
      expect(boardDim(v, 4)).toBe(want);
    }
    expect([boardDim("abc", 4), boardDim(undefined, 6), boardDim(NaN, 3), boardDim(Infinity, 3)]).toEqual([4, 6, 3, 3]);
    expect([clamp(5, 0, 10), clamp(-1, 0, 10), clamp(11, 0, 10), clamp(0, 0, 0), clamp(10, 0, 10)]).toEqual([5, 0, 10, 0, 10]);
    expect(VM_SLIDER_RESET).toBeCloseTo(60 / 72, 10);
    expect(-60 + VM_SLIDER_RESET * 72).toBeCloseTo(0, 10);
    expect(vmSliderReset({ param: "Gain" })).toBeCloseTo(VM_SLIDER_RESET, 10);
    expect(vmSliderReset({})).toBeCloseTo(VM_SLIDER_RESET, 10);
    expect(vmSliderReset({ param: "Comp" })).toBe(0);
    expect(vmSliderReset({ param: "Gate" })).toBe(0);
    for (const [w, h, want] of [[1, 1, 1], [2, 1, 1.25], [1, 2, 1.25], [2, 2, 1.5], [3, 2, 1.6], [8, 8, 1.6], [0, 0, 1], [-3, 1, 1], [undefined, undefined, 1]]) {
      expect(tileIconScale(w, h)).toBe(want);
    }
  });

  it("computes statusProgressAt and mmss", () => {
    const playing = { position_ms: 10_000, duration_ms: 60_000, playing: true };
    for (const bad of [null, "x", {}, { position_ms: 1, duration_ms: 0 }, { position_ms: 1, duration_ms: -5 }, { position_ms: "a", duration_ms: 10 }]) {
      expect(statusProgressAt(bad, 0, 0)).toBeNull();
    }
    expect([
      statusProgressAt(playing, 1000, 1000), statusProgressAt(playing, 1000, 4500),
      statusProgressAt(playing, 0, 1e9), statusProgressAt({ ...playing, position_ms: 90_000 }, 0, 0),
      statusProgressAt({ ...playing, position_ms: -5 }, 0, 0), statusProgressAt(playing, 5000, 1000),
      statusProgressAt({ position_ms: "500", duration_ms: "1000" }, 0, 0),
    ]).toEqual([10_000, 13_500, 60_000, 60_000, 0, 10_000, 500]);
    for (const p of [false, "true", 1, undefined]) expect(statusProgressAt({ ...playing, playing: p }, 0, 99_999)).toBe(10_000);
    for (const [ms, want] of [[0, "0:00"], [499, "0:00"], [500, "0:01"], [9_000, "0:09"], [61_000, "1:01"], [600_000, "10:00"], [3_725_000, "62:05"], [-3000, "0:00"]]) {
      expect(mmss(ms)).toBe(want);
    }
  });

  it("parses, writes, deduplicates, and round-trips plan windows tokens", () => {
    for (const [opts, five, week] of [
      ["", true, true], [null, true, true], [undefined, true, true], ["windows:5h,week", true, true],
      ["windows:5h", true, false], ["windows:week", false, true], ["windows:", false, false],
      ["windows: 5h , week ", true, true], ["other:x;windows:week", false, true],
      ["windows:week;other:x", false, true], ["windows:not-a-window", false, false], ["xwindows:5h", true, true],
    ]) expect(parsePlanWindows(opts)).toEqual({ five, week });
    for (const [win, want] of [[{ five: true, week: true }, "windows:5h,week"], [{ five: true, week: false }, "windows:5h"], [{ five: false, week: true }, "windows:week"], [{ five: false, week: false }, "windows:"]]) {
      expect(setPlanWindows("", win)).toBe(want);
      expect(parsePlanWindows(setPlanWindows("", win))).toEqual(win);
    }
    expect(setPlanWindows("flag:x;windows:5h", { five: false, week: true })).toBe("flag:x;windows:week");
    expect(setPlanWindows("windows:5h;flag:x", { five: true, week: true })).toBe("flag:x;windows:5h,week");
    expect(setPlanWindows("a:1;windows:5h;b:2", { five: true, week: false })).toBe("a:1;b:2;windows:5h");
    expect(setPlanWindows("windows:5h;windows:week", { five: true, week: false })).toBe("windows:5h");
    for (const five of [true, false]) for (const week of [true, false]) {
      const written = setPlanWindows("other:x", { five, week });
      expect(written).toContain("other:x");
      expect(parsePlanWindows(written)).toEqual({ five, week });
    }
  });
});
