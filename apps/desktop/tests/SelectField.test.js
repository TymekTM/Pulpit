import { describe, it, expect, afterEach } from "vitest";
import { mount } from "@vue/test-utils";
import { nextTick } from "vue";
import SelectField from "../src/components/SelectField.vue";

const opts = (...values) => values.map((v) => ({ value: v, label: String(v) }));
const mountField = (props) => mount(SelectField, { props: { label: "Pick", ...props }, attachTo: document.body });

afterEach(() => { document.body.innerHTML = ""; });

describe("SelectField", () => {
  it("renders 2..6 short options as a radio chip group with keyboard wrap and falls back otherwise", async () => {
    const w = mountField({ options: opts("a", "b", "c"), modelValue: "b" });
    expect([w.find(".chips").attributes("role"), w.find(".chips").attributes("aria-label")]).toEqual(["radiogroup", "Pick"]);
    const chips = w.findAll(".chip");
    expect([chips.length, chips[1].classes().includes("on"), chips[1].attributes("aria-checked"), chips[0].attributes("aria-checked"), chips[1].find(".fa-check").exists()])
      .toEqual([3, true, "true", "false", true]);

    const num = mountField({ options: opts(0, 1, 2), modelValue: 0 });
    await num.findAll(".chip")[2].trigger("click");
    expect(num.emitted("update:modelValue")).toEqual([[2]]);

    const kb = mountField({ options: opts("a", "b", "c"), modelValue: "a" });
    const kchips = kb.findAll(".chip");
    for (const [idx, key] of [[0, "ArrowRight"], [0, "ArrowLeft"], [2, "ArrowDown"], [0, "ArrowUp"], [0, "Enter"]]) {
      await kchips[idx].trigger("keydown", { key });
    }
    expect(kb.emitted("update:modelValue")).toEqual([["b"], ["c"], ["a"], ["c"]]);

    for (const options of [opts("a"), opts(1, 2, 3, 4, 5, 6, 7), [{ value: "x", label: "x" }, { value: "y", label: "A very long option label" }]]) {
      const fb = mountField({ options, modelValue: "" });
      expect([fb.find(".chips").exists(), fb.find(".trigger").exists()]).toEqual([false, true]);
    }
  });

  it("renders popover with labels, keyboard/outside close, focus management, and cleanup", async () => {
    const many = opts("a", "b", "c", "d", "e", "f", "g");
    expect(mountField({ options: many, modelValue: "c" }).find(".tval").text()).toBe("c");
    expect(mountField({ options: many, modelValue: "zz" }).find(".tval").text()).toBe("zz");
    expect(mountField({ options: many, modelValue: "" }).find(".tval").text()).toBe("");
    expect(mountField({ options: [{ value: 1, label: "One" }, ...many], modelValue: 1 }).find(".tval").text()).toBe("One");
    expect(mountField({ options: [] }).find(".trigger").attributes("disabled")).toBeDefined();

    const w = mountField({ options: many, modelValue: "d" });
    await w.find(".trigger").trigger("click");
    expect(w.find(".trigger").attributes("aria-expanded")).toBe("true");
    await nextTick();
    const o = w.findAll(".opt");
    expect([o.length, document.activeElement === o[3].element, o[3].attributes("aria-selected")]).toEqual([7, true, "true"]);
    await o[5].trigger("click");
    expect(w.emitted("update:modelValue")).toEqual([["f"]]);
    expect([w.find(".pop").exists(), document.activeElement === w.find(".trigger").element]).toEqual([false, true]);

    const kb = mountField({ options: many, modelValue: "nope" });
    await kb.find(".trigger").trigger("keydown", { key: "ArrowDown" });
    await nextTick();
    const ko = kb.findAll(".opt");
    expect(document.activeElement).toBe(ko[0].element);
    await ko[0].trigger("keydown", { key: "ArrowUp" });
    expect(document.activeElement).toBe(ko[6].element);
    await ko[6].trigger("keydown", { key: "ArrowDown" });
    expect(document.activeElement).toBe(ko[0].element);
    await ko[0].trigger("keydown", { key: "End" });
    expect(document.activeElement).toBe(ko[6].element);
    await ko[6].trigger("keydown", { key: "Home" });
    expect(document.activeElement).toBe(ko[0].element);
    expect(kb.emitted("update:modelValue")).toBeUndefined();

    await ko[0].trigger("keydown", { key: "Escape" });
    expect([kb.find(".pop").exists(), document.activeElement === kb.find(".trigger").element]).toEqual([false, true]);
    await kb.find(".trigger").trigger("click");
    await nextTick();
    await kb.findAll(".opt")[0].trigger("keydown", { key: "Tab" });
    expect(kb.find(".pop").exists()).toBe(false);
    await kb.find(".trigger").trigger("click");
    document.body.click();
    await nextTick();
    expect(kb.find(".pop").exists()).toBe(false);
    await kb.find(".trigger").trigger("click");
    await kb.find(".trigger").trigger("click");
    expect(kb.find(".pop").exists()).toBe(false);
    kb.unmount();
    expect(() => document.body.click()).not.toThrow();
  });
});
