import { describe, it, expect, afterEach } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import EditTileModal from "../src/components/EditTileModal.vue";
import ActionPicker from "../src/components/ActionPicker.vue";
import SelectField from "../src/components/SelectField.vue";
import { calls, dialog, handle } from "./tauri.js";

const hasSecondState = (w) => w.findAll(".lbl").some((h) => h.text() === "State you are editing");
const userCalls = () => calls.filter((c) => c.cmd !== "vm_devices");
const boards = [{ id: 1, name: "Main" }, { id: 2, name: "Stream" }, { id: 3, name: "Games" }];
const existing = (extra = {}) => ({
  id: 10, board_id: 1, type: "key", mode: "button", command: "CTRL + K", title: "Save", color: "#123456",
  border_color: "", shape: 0, title_position: 0, title_color: "", title_box_color: "", icon: "", icon_color: "",
  img: "", color2: "", icon2: "", img2: "", options: "", x: 0, y: 0, w: 1, h: 1, ...extra,
});
const mountEdit = (button, props = {}) => mount(EditTileModal, { props: { button, boards, ...props }, attachTo: document.body });
const mountCreate = (props = {}) => mountEdit(null, { create: { x: 2, y: 1, boardId: 1 }, ...props });
const fieldInput = (w, label) => {
  if (label === "Label") return w.find("#tile-label");
  const field = w.findAll(".field").find((f) => f.text().startsWith(label) && f.find("input, textarea, select").exists());
  if (!field) throw new Error(`no field "${label}"`);
  return field.find("input, textarea, select");
};
const btn = (w, text) => w.findAll("button").find((b) => b.text().trim() === text);
const pickAction = async (w, value) => { w.findComponent(ActionPicker).vm.$emit("update:modelValue", value); await w.vm.$nextTick(); };
async function save(w) {
  const label = w.find(".modal-actions .accent").text();
  await w.find(".modal-actions .accent").trigger("click");
  return w.emitted(label === "Add" ? "create" : "save").at(-1)[0];
}

afterEach(() => { document.body.innerHTML = ""; });

describe("EditTileModal basics", () => {
  it("creates and edits tiles while preserving unknown columns", async () => {
    const wc = mountCreate();
    expect(wc.find(".head-title").text()).toBe("New Button");
    expect(btn(wc, "Delete")).toBeUndefined();
    await fieldInput(wc, "Keystroke").setValue("CTRL + SHIFT + P");
    await fieldInput(wc, "Label").setValue("Palette");
    expect(await save(wc)).toMatchObject({ id: null, board_id: 1, type: "key", command: "CTRL + SHIFT + P", title: "Palette", x: 2, y: 1, w: 1, h: 1 });

    const we = mountEdit(existing({ extra_col: "kept" }));
    expect(we.find(".head-title").text()).toBe("Edit Button");
    expect(fieldInput(we, "Keystroke").element.value).toBe("CTRL + K");
    expect(await save(we)).toMatchObject({ id: 10, command: "CTRL + K", extra_col: "kept", color: "#123456" });
  });

  it("emits delete/close and guards overlay close when dirty (label or command)", async () => {
    const w = mountEdit(existing());
    await btn(w, "Delete").trigger("click");
    await btn(w, "Cancel").trigger("click");
    expect(w.emitted("delete")[0][0]).toMatchObject({ id: 10 });
    expect(w.emitted("close")).toHaveLength(1);

    await w.find(".overlay").trigger("click");
    expect(w.emitted("close")).toHaveLength(2);
    await fieldInput(w, "Label").setValue("changed");
    dialog.ask.mockResolvedValueOnce(false);
    await w.find(".overlay").trigger("click");
    await flushPromises();
    expect(dialog.ask).toHaveBeenLastCalledWith("Close the window and discard unsaved changes?", {
      title: "Unsaved changes", okLabel: "Discard changes", cancelLabel: "Go back", kind: "warning",
    });
    expect(w.emitted("close")).toHaveLength(2);
    dialog.ask.mockResolvedValueOnce(true);
    await w.find(".overlay").trigger("click");
    await flushPromises();
    expect(w.emitted("close")).toHaveLength(3);

    const w2 = mountEdit(existing());
    await fieldInput(w2, "Keystroke").setValue("ALT + F4");
    dialog.ask.mockResolvedValueOnce(false);
    await w2.find(".overlay").trigger("click");
    await flushPromises();
    expect(w2.emitted("close")).toBeUndefined();
  });
});

describe("EditTileModal command mapping", () => {
  it("writes/clears JSON object fields, keeps unknown keys, and recovers malformed JSON", async () => {
    const w = mountEdit(existing({ type: "url-to-call", command: JSON.stringify({ urlToCall: "http://a", extra: 1 }) }));
    expect(fieldInput(w, "URL to call").element.value).toBe("http://a");
    await fieldInput(w, "URL to call").setValue("http://b");
    await fieldInput(w, "Command action").setValue("note");
    expect(JSON.parse((await save(w)).command)).toEqual({ urlToCall: "http://b", commandAction: "note", extra: 1 });

    await fieldInput(w, "Command action").setValue("");
    expect(JSON.parse((await save(w)).command)).toEqual({ urlToCall: "http://b", extra: 1 });

    const bad = mountEdit(existing({ type: "url-to-call", command: "{oops" }));
    expect(fieldInput(bad, "URL to call").element.value).toBe("");
    await fieldInput(bad, "URL to call").setValue("http://x");
    expect(JSON.parse((await save(bad)).command)).toEqual({ urlToCall: "http://x" });
  });

  it("handles number fields, showIf hiding, and clearing", async () => {
    const w = mountCreate();
    await pickAction(w, "mouse-ctrl");
    await fieldInput(w, "X").setValue("120");
    await fieldInput(w, "Y").setValue("abc");
    expect(JSON.parse((await save(w)).command)).toEqual({ action: "move", x: 120 });

    const click = mountEdit(existing({ type: "mouse-ctrl", command: JSON.stringify({ action: "lclick", x: 5 }) }));
    expect(click.findAll("label.field").some((f) => f.text().startsWith("X"))).toBe(false);
    expect(JSON.parse((await save(click)).command)).toEqual({ action: "lclick", x: 5 });

    const clr = mountEdit(existing({ type: "mouse-ctrl", command: JSON.stringify({ action: "move", x: 5, y: 6 }) }));
    await fieldInput(clr, "X").setValue("");
    expect(JSON.parse((await save(clr)).command)).toEqual({ action: "move", y: 6 });
  });

  it("creates system resource graphs bound to a live channel", async () => {
    const cpu = mountCreate();
    await pickAction(cpu, "si-cpu");
    expect(await save(cpu)).toMatchObject({ type: "si-cpu", mode: "graph", command: "si-load-cpu" });
    const ram = mountCreate();
    await pickAction(ram, "si-ram");
    await fieldInput(ram, "RAM Usage (graph)").setValue("si-load-gb-ram");
    expect(await save(ram)).toMatchObject({ type: "si-ram", mode: "graph", command: "si-load-gb-ram" });
  });

  it("handles Voicemeeter numeric selects, board switches, raw selects, options and unknown types", async () => {
    const vm = mountCreate();
    await pickAction(vm, "vm-toggle-bus");
    const selects = vm.findAllComponents(SelectField);
    expect(selects).toHaveLength(2);
    selects[1].vm.$emit("update:modelValue", 5);
    await vm.vm.$nextTick();
    expect(JSON.parse((await save(vm)).command)).toEqual({ param: "Mono", number: 5 });

    const bd = mountEdit(existing({ type: "board", command: JSON.stringify({ id: 2 }) }));
    const sel = fieldInput(bd, "Switch to");
    expect(sel.findAll("option").map((o) => o.text())).toEqual(["- pick board -", "Stream", "Games"]);
    expect(sel.element.value).toBe("2");
    await sel.setValue("3");
    expect(JSON.parse((await save(bd)).command)).toEqual({ id: 3 });

    const emptyBd = mountCreate();
    await pickAction(emptyBd, "board");
    expect((await save(emptyBd)).command).toBe("");

    const vol = mountCreate();
    await pickAction(vol, "vol");
    expect((await save(vol)).command).toBe("play");
    await fieldInput(vol, "Multimedia").setValue("vol_mute");
    expect((await save(vol)).command).toBe("vol_mute");

    const raw = mountEdit(existing({ type: "something-custom", command: "raw" }));
    await fieldInput(raw, "Command").setValue("raw2");
    expect((await save(raw)).command).toBe("raw2");

    const app = mountCreate();
    expect(app.findAll("label.field").some((f) => f.text().startsWith("Options"))).toBe(false);
    await pickAction(app, "app");
    await fieldInput(app, "Options").setValue("--fullscreen");
    expect((await save(app)).options).toBe("--fullscreen");
  });

  it("edits multi-action and advance-key step lists", async () => {
    const steps = [{ type: "key", command: "CTRL + C" }, { type: "board", command: JSON.stringify({ id: 2 }) }];
    const w = mountEdit(existing({ type: "multiaction", command: JSON.stringify(steps) }));
    expect(w.findAll(".step")).toHaveLength(2);
    await btn(w, "Add step").trigger("click");
    expect(w.findAll(".step")).toHaveLength(3);
    await w.findAll(".step")[1].findAll("select")[1].setValue("3");
    await w.findAll(".step-del")[0].trigger("click");
    expect(JSON.parse((await save(w)).command)).toEqual([
      { type: "board", command: JSON.stringify({ id: 3 }) },
      { type: "delay", command: "100" },
    ]);

    const adv = mountEdit(existing({ type: "advance-key", command: JSON.stringify([{ type: "down", command: "SHIFT" }, { type: "delay", command: "250" }, { type: "delay", command: "" }]) }));
    expect(JSON.parse((await save(adv)).command)).toEqual([{ type: "down", command: "SHIFT" }, { type: "delay", command: 250 }, { type: "delay", command: "" }]);

    expect(mountEdit(existing({ type: "multiaction", command: '{"a":1}' })).findAll(".step")).toHaveLength(0);
  });
});

describe("EditTileModal modes, icons, windows & pickers", () => {
  it("enforces fixed modes, segmented mode control, dual-state visibility and plan windows", async () => {
    const w = mountCreate();
    expect(hasSecondState(w)).toBe(false);
    await pickAction(w, "speaker-volume");
    expect((await save(w)).mode).toBe("slider");
    await pickAction(w, "ai-plan-limits");
    expect(w.find(".mode-locked").exists()).toBe(true);
    expect(w.find(".mode-seg").exists()).toBe(false);
    const [five, week] = w.findAll(".win-check input");
    expect([five.element.checked, week.element.checked]).toEqual([true, true]);
    await five.setValue(false);
    expect((await save(w)).options).toBe("windows:week");

    const free = mountCreate();
    await btn(free, "Toggle").trigger("click");
    expect(free.find(".mode-seg .on").text()).toBe("Toggle");
    expect((await save(free)).mode).toBe("toggle");

    await pickAction(free, "obs-scene");
    expect(hasSecondState(free)).toBe(true);
    expect(hasSecondState(mountEdit(existing({ mode: "toggle" })))).toBe(true);
    expect(hasSecondState(mountEdit(existing({ icon2: "stop" })))).toBe(true);
  });

  it("curates, picks, and searches icons", async () => {
    const w = mountEdit(existing());
    await w.find(".icon-btn").trigger("click");
    const groups = w.findAll(".icon-group").map((g) => g.text());
    expect(groups).toContain("Media");
    expect(groups).toContain("Arrows");
    expect(w.findAll(".icon-cell").length).toBeGreaterThan(300);
    await w.find('.icon-cell[title="rocket"]').trigger("click");
    expect(w.find('.icon-cell[title="rocket"]').classes()).toContain("on");
    expect((await save(w)).icon).toBe("rocket");

    await w.find(".icon-search").setValue("hourglass");
    const names = w.findAll(".icon-cell").map((c) => c.attributes("title"));
    expect(names[0].startsWith("hourglass")).toBe(true);
    expect(names).toContain("hourglass-half");
    expect(w.find(".icon-group").exists()).toBe(false);
    await w.find(".icon-search").setValue("zzzzzz");
    expect(w.findAll(".icon-cell")).toHaveLength(0);
    expect(w.find(".icon-empty").text()).toContain("zzzzzz");
    await w.find(".icon-search").setValue("");
    expect(w.findAll(".icon-group").length).toBeGreaterThan(5);
  });

  it("populates audio and Spotify dynamic pickers with free-text fallback", async () => {
    const a = mountCreate({ audioDevices: [{ id: "{a}", name: "Speakers" }, { id: "{b}", name: "Headset" }] });
    await pickAction(a, "speaker-device");
    expect(a.findComponent(SelectField).props("options")).toEqual([{ value: "{a}", label: "Speakers" }, { value: "{b}", label: "Headset" }]);
    expect(JSON.parse((await save(a)).command)).toEqual({ speaker: "{a}" });

    const sp = mountCreate({ spotifyPlaylists: [{ uri: "spotify:playlist:1", name: "Mix" }], spotifyDevices: [{ name: "Desk" }, { name: "Phone" }] });
    await pickAction(sp, "spotify-tracks");
    expect(sp.findComponent(SelectField).props("options")).toEqual([{ value: "spotify:playlist:1", label: "Mix" }]);
    await pickAction(sp, "spotify-device");
    expect(sp.findComponent(SelectField).props("options").map((o) => o.value)).toEqual(["Desk", "Phone"]);

    const empty = mountCreate();
    await pickAction(empty, "spotify-tracks");
    expect(empty.findComponent(SelectField).exists()).toBe(false);
    await fieldInput(empty, "URI").setValue("spotify:album:9");
    expect(JSON.parse((await save(empty)).command)).toEqual({ uri: "spotify:album:9" });
  });
});

describe("EditTileModal extensions, styling, images, hotkeys & gestures", () => {
  const knownInputs = [
    {
      source: "extension", extension: "Lights", value: "lights-set", label: "", icon: "lightbulb", color: "#ffaa00",
      command: '{"preset":"warm"}',
      fields: [
        { key: "preset", label: "Preset", kind: "input:select", items: [{ value: "warm", label: "Warm" }, { value: "cold", label: "Cold" }] },
        { key: "hotkey", label: "Hotkey", kind: "input:key" },
        { key: "file", label: "Scene file", kind: "input:file" },
        { key: "dir", label: "Scene folder", kind: "input:folder" },
        { key: "note", label: "Note", kind: "input:text" },
      ],
    },
    { source: "extension", extension: "Lights", value: "lights-off", mode: "toggle" },
    { source: "extension", value: "key" },
    { source: "native", value: "native-thing" },
  ];

  it("groups extension inputs, maps fields, seeds templates, and applies modes", async () => {
    const w = mountCreate({ knownInputs });
    const groups = w.findComponent(ActionPicker).props("groups");
    expect(groups.find((g) => g.header === "Lights").items.map((i) => [i.value, i.label])).toEqual([["lights-set", "Lights set"], ["lights-off", "Lights off"]]);
    expect(groups.some((g) => g.items.some((i) => i.value === "native-thing"))).toBe(false);
    expect(groups.flatMap((g) => g.items).filter((i) => i.value === "key")).toHaveLength(1);

    await pickAction(w, "lights-set");
    expect(w.findComponent(SelectField).props("options")).toEqual([{ value: "warm", label: "Warm" }, { value: "cold", label: "Cold" }]);
    expect(fieldInput(w, "Hotkey").attributes("placeholder")).toBe("e.g. CTRL + K");
    expect(fieldInput(w, "Scene file").attributes("placeholder")).toBe("file path");
    expect(fieldInput(w, "Scene folder").attributes("placeholder")).toBe("folder path");
    await fieldInput(w, "Note").setValue("hi");
    expect(JSON.parse((await save(w)).command)).toEqual({ preset: "warm", note: "hi" });

    await pickAction(w, "lights-off");
    expect(w.find(".no-opts").exists()).toBe(true);
    expect((await save(w)).mode).toBe("toggle");
  });

  it("edits properties, clears colors, previews fallback icons, and loads/handles images", async () => {
    const w = mountCreate();
    await btn(w, "Round").trigger("click");
    await btn(w, "Top").trigger("click");
    await w.find('.swatch-btn[title="Border Color"]').trigger("click");
    await w.find(".hex").setValue("#00ff00");
    await w.find(".icon-btn").trigger("click");
    await w.find('.icon-cell[title="rocket"]').trigger("click");
    expect(await save(w)).toMatchObject({ shape: 1, title_position: 2, border_color: "#00ff00", icon: "rocket" });

    const clr = mountEdit(existing({ border_color: "#ff0000" }));
    await clr.find('.swatch-btn[title="Border Color"]').trigger("click");
    await btn(clr, "None").trigger("click");
    expect((await save(clr)).border_color).toBe("");

    const fb = mountCreate();
    await pickAction(fb, "url");
    expect(fb.find(".prev-tile i").classes()).toContain("fa-link");

    dialog.open.mockResolvedValueOnce("C:/pic.png");
    handle("read_image_data", () => "data:image/png;base64,QQ==");
    const img = mountEdit(existing());
    await img.find(".img-btn").trigger("click");
    await flushPromises();
    expect(userCalls()).toEqual([{ cmd: "read_image_data", args: { path: "C:/pic.png" } }]);
    expect(img.find(".prev-img").attributes("src")).toBe("data:image/png;base64,QQ==");
    dialog.ask.mockResolvedValueOnce(false);
    await img.find(".overlay").trigger("click");
    await flushPromises();
    expect(img.emitted("close")).toBeUndefined();

    const cancel = mountEdit(existing());
    await cancel.find(".img-btn").trigger("click");
    await flushPromises();
    expect(userCalls()).toHaveLength(1);

    dialog.open.mockResolvedValueOnce("C:/huge.png");
    handle("read_image_data", () => { throw "image too large"; });
    const err = mountEdit(existing({ mode: "toggle" }));
    await btn(err, "State on").trigger("click");
    await err.find(".img-btn").trigger("click");
    await flushPromises();
    expect(err.find(".dual-error").text()).toBe("image too large");
  });

  it("edits second state, records keystrokes, and gates/toggles gestures", async () => {
    const dual = mountEdit(existing({ mode: "toggle", color: "#111111" }));
    expect(dual.findAll(".prev-tile")).toHaveLength(2);
    await btn(dual, "State on").trigger("click");
    expect(dual.findAll(".swatch-btn").map((b) => b.attributes("title"))).toEqual(["Background 2"]);
    expect(dual.find("#tile-label").exists()).toBe(false);
    await dual.find('.swatch-btn[title="Background 2"]').trigger("click");
    await dual.find(".hex").setValue("#00aa00");
    await dual.find(".icon-btn").trigger("click");
    await dual.find('.icon-cell[title="rocket"]').trigger("click");
    expect(await save(dual)).toMatchObject({ color: "#111111", color2: "#00aa00", icon2: "rocket" });

    const rec = mountEdit(existing());
    expect(rec.findAll(".caps kbd").map((k) => k.text())).toEqual(["CTRL", "K"]);
    await btn(rec, "Record").trigger("click");
    const input = rec.find(".hotkey input");
    await input.trigger("keydown", { key: "Shift", code: "ShiftLeft", shiftKey: true });
    expect(rec.find(".hotkey").classes()).toContain("rec");
    await input.trigger("keydown", { key: "M", code: "KeyM", ctrlKey: true, shiftKey: true });
    expect(rec.find(".hotkey").classes()).not.toContain("rec");
    expect(rec.findAll(".caps kbd").map((k) => k.text())).toEqual(["CTRL", "SHIFT", "M"]);
    expect((await save(rec)).command).toBe("CTRL + SHIFT + M");

    expect(mountEdit(existing()).find(".gestures").exists()).toBe(true);
    expect(mountEdit(existing({ mode: "toggle" })).find(".gestures").exists()).toBe(true);
    expect(mountEdit(existing({ mode: "slider" })).find(".gestures").exists()).toBe(false);
    expect(mountEdit(existing({ type: "tool-timer" })).find(".gestures").exists()).toBe(false);
    const fixed = mountCreate();
    await pickAction(fixed, "speaker-volume");
    expect(fixed.find(".gestures").exists()).toBe(false);

    const card = () => rec.findAll(".gcard").find((c) => c.text().startsWith("Hold"));
    expect(card().text()).toContain("Off");
    await card().find("input.switch").setValue(true);
    expect(card().classes()).toContain("on");
    expect(card().text()).toContain("Tile action (default)");
    expect(JSON.parse((await save(rec)).options).gestures).toEqual(["long-press"]);
  });

  it("lazy-loads Spotify and Voicemeeter pickers only when needed", async () => {
    handle("spotify_devices", () => [{ name: "Desk" }]);
    handle("spotify_playlists", () => [{ uri: "spotify:playlist:1", name: "Mix" }]);
    handle("vm_devices", () => ({ strips: [{ value: 0, label: "0 (Mic)" }], buses: [{ value: 0, label: "0 (A1)" }] }));
    const count = (name) => calls.filter((c) => c.cmd === name).length;

    const plain = mountEdit(existing({ type: "key" }));
    await flushPromises();
    expect([count("spotify_devices"), count("spotify_playlists"), count("vm_devices")]).toEqual([0, 0, 0]);

    await pickAction(plain, "spotify-device");
    await flushPromises();
    expect([count("spotify_devices"), count("spotify_playlists"), count("vm_devices")]).toEqual([1, 0, 0]);
    expect(plain.findComponent(SelectField).props("options")).toEqual([{ value: "Desk", label: "Desk" }]);

    await pickAction(plain, "spotify-tracks");
    await flushPromises();
    expect([count("spotify_devices"), count("spotify_playlists"), count("vm_devices")]).toEqual([1, 1, 0]);
    expect(plain.findComponent(SelectField).props("options")).toEqual([{ value: "spotify:playlist:1", label: "Mix" }]);

    await pickAction(plain, "vm-toggle-bus");
    await flushPromises();
    expect([count("spotify_devices"), count("spotify_playlists"), count("vm_devices")]).toEqual([1, 1, 1]);

    // Opening directly on a VM tile loads vm_devices immediately without calling Spotify.
    const before = [count("spotify_devices"), count("spotify_playlists"), count("vm_devices")];
    mountEdit(existing({ type: "vm-set-strip", command: JSON.stringify({ param: "Mute", number: 0, value: 1 }) }));
    await flushPromises();
    expect([count("spotify_devices") - before[0], count("spotify_playlists") - before[1], count("vm_devices") - before[2]]).toEqual([0, 0, 1]);
  });
});
