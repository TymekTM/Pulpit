import { describe, it, expect, afterEach } from "vitest";
import { mount } from "@vue/test-utils";
import { nextTick } from "vue";
import ActionPicker from "../src/components/ActionPicker.vue";
import { vmSupported } from "../src/api.js";

const groups = [
  { header: "Pulpit", items: [{ value: "board", label: "Switch Board", icon: "th", color: "#2c3e50" }, { value: "multiaction", label: "Multi Actions", icon: "th-large" }] },
  { header: "System", items: [{ value: "url", label: "Open URL", icon: "link", color: "#2980b9" }, { value: "app", label: "Run Program" }] },
];
const mountPicker = (modelValue = "url", g = groups) => mount(ActionPicker, { props: { groups: g, modelValue }, attachTo: document.body });
const openPicker = async (w) => { await w.find(".trigger").trigger("click"); await nextTick(); };
const items = (w) => w.findAll(".item");
const search = (w) => w.find("input");
const hl = (w) => w.find(".item.hl .ilabel").text();

afterEach(() => { document.body.innerHTML = ""; localStorage.clear(); vmSupported.value = true; });

describe("ActionPicker", () => {
  it("renders trigger, custom unknown types, empty values, and opens via keyboard", async () => {
    const w = mountPicker("url");
    expect(w.find(".tval").text()).toBe("Open URL");
    expect(w.find(".trigger .chip i").classes()).toContain("fa-link");
    expect(w.find(".trigger .chip").attributes("style")).toMatch(/#2980b9|rgb\(41, 128, 185\)/);
    await w.find(".trigger").trigger("keydown", { key: "ArrowDown" });
    await nextTick();
    expect(w.find(".pop").exists()).toBe(true);
    expect(document.activeElement).toBe(search(w).element);
    expect(w.findAll(".ghead").map((h) => h.text())).toEqual(["Pulpit", "System"]);
    expect(items(w)).toHaveLength(4);
    expect(w.find(".item.sel").attributes("aria-selected")).toBe("true");
    expect(hl(w)).toBe("Open URL");
    expect(w.find(`#${search(w).attributes("aria-activedescendant")}`).find(".ilabel").text()).toBe("Open URL");

    const unk = mountPicker("ext-thing");
    expect(unk.find(".tval").text()).toBe("ext-thing");
    expect(unk.find(".trigger .chip i").classes()).toContain("fa-cog");
    await openPicker(unk);
    expect(unk.findAll(".ghead").map((h) => h.text())).toContain("Custom");
    expect(unk.find(".item.sel .ilabel").text()).toBe("ext-thing (custom)");

    const empty = mountPicker("");
    await openPicker(empty);
    expect(empty.findAll(".ghead").map((h) => h.text())).not.toContain("Custom");
    expect(hl(empty)).toBe("Switch Board");
  });

  it("filters, navigates with keyboard/mouse, picks, and closes cleanly", async () => {
    const w = mountPicker("board");
    await openPicker(w);
    await search(w).trigger("keydown", { key: "ArrowUp" });
    expect(hl(w)).toBe("Run Program");
    await search(w).trigger("keydown", { key: "ArrowDown" });
    expect(hl(w)).toBe("Switch Board");
    await search(w).trigger("keydown", { key: "End" });
    expect(hl(w)).toBe("Run Program");
    await search(w).trigger("keydown", { key: "Home" });
    expect(hl(w)).toBe("Switch Board");
    await items(w)[3].trigger("mouseenter");
    expect(hl(w)).toBe("Run Program");

    await search(w).setValue("  URL ");
    expect(items(w).map((i) => i.find(".ilabel").text())).toEqual(["Open URL"]);
    expect(w.findAll(".ghead").map((h) => h.text())).toEqual(["System"]);
    await search(w).setValue("multiaction");
    expect(items(w).map((i) => i.find(".ilabel").text())).toEqual(["Multi Actions"]);
    await search(w).setValue("o");
    expect(hl(w)).toBe("Switch Board");
    await search(w).setValue("zzz ");
    expect(items(w)).toHaveLength(0);
    expect(w.find(".empty").text()).toBe("No actions match “zzz”");
    await search(w).trigger("keydown", { key: "Enter" });
    expect(w.emitted("update:modelValue")).toBeUndefined();

    await search(w).trigger("keydown", { key: "Escape" });
    expect([search(w).element.value, w.find(".pop").exists()]).toEqual(["", true]);
    await search(w).trigger("keydown", { key: "Escape" });
    expect(w.find(".pop").exists()).toBe(false);

    await openPicker(w);
    await search(w).trigger("keydown", { key: "Tab" });
    expect(w.find(".pop").exists()).toBe(false);
    await openPicker(w);
    document.body.click();
    await nextTick();
    expect(w.find(".pop").exists()).toBe(false);

    await openPicker(w);
    await search(w).setValue("url");
    await w.find(".trigger").trigger("click");
    await openPicker(w);
    expect([search(w).element.value, items(w).length]).toEqual(["", 4]);

    await items(w)[0].trigger("click");
    expect(w.emitted("update:modelValue")).toEqual([["board"]]);
    expect(w.find(".pop").exists()).toBe(false);
    expect(document.activeElement).toBe(w.find(".trigger").element);

    localStorage.clear();
    const w2 = mountPicker("board");
    await openPicker(w2);
    await search(w2).trigger("keydown", { key: "ArrowDown" });
    await search(w2).trigger("keydown", { key: "Enter" });
    expect(w2.emitted("update:modelValue")).toEqual([["multiaction"]]);
  });

  it("gates vm- actions when Voicemeeter is unsupported and allows them when supported", async () => {
    const vmGroups = [{ header: "Voicemeeter", items: [
      { value: "vm-set-strip", label: "Set Strip Parameter", icon: "headphones", color: "#171A21" },
      { value: "speaker-device", label: "Set Audio Device", icon: "volume-up", color: "#27ae60" },
    ] }];
    vmSupported.value = false;
    const off = mountPicker("", vmGroups);
    await openPicker(off);
    const vmOff = items(off).find((it) => it.text().includes("Set Strip Parameter"));
    expect(vmOff.classes()).toContain("unavailable");
    expect(vmOff.attributes("aria-disabled")).toBe("true");
    expect(vmOff.attributes("title")).toBe("Voicemeeter is not available on this system");
    await vmOff.trigger("click");
    expect(off.emitted("update:modelValue")).toBeUndefined();
    expect(items(off).find((it) => it.text().includes("Set Audio Device")).classes()).not.toContain("unavailable");
    off.unmount();

    vmSupported.value = true;
    const on = mountPicker("", vmGroups);
    await openPicker(on);
    const vmOn = items(on).find((it) => it.text().includes("Set Strip Parameter"));
    expect(vmOn.classes()).not.toContain("unavailable");
    expect(vmOn.attributes("aria-disabled")).toBe("false");
    await vmOn.trigger("click");
    expect(on.emitted("update:modelValue")[0]).toEqual(["vm-set-strip"]);
    on.unmount();
  });
});
