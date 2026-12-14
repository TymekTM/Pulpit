import { describe, it, expect, vi, afterEach } from "vitest";
import { mount } from "@vue/test-utils";
import PetTile from "../src/components/tiles/PetTile.vue";
import { api } from "../src/api.js";

vi.mock("../src/api.js", () => ({ api: { execButtonGesture: vi.fn(() => Promise.resolve()) } }));

const tile = { id: 7, type: "pet", title: "", w: 2, h: 2 };
const live = { species: "cat", stage: "adult", mood: "happy", activity: "idle", poos: 0, sleeping: false, food: 88, fun: 72, rest: 15, clean: 95, ageMs: 93_720_000, generations: 1, label: "Kot · Zadowolone" };
const mountPet = (state, touch = true) => mount(PetTile, { props: { tile, state, touch }, attachTo: document.body });

afterEach(() => { document.body.innerHTML = ""; vi.useRealTimers(); vi.clearAllMocks(); });

describe("PetTile", () => {
  it("renders egg placeholder, stat bars with low warning, and dead state", () => {
    const egg = mountPet(null);
    expect([egg.find(".tam-sprite").exists(), egg.classes().includes("dead"), egg.findAll(".pet-bar").length]).toEqual([true, false, 4]);
    egg.unmount();

    const alive = mountPet(live);
    const fills = alive.findAll(".pet-bar .fill");
    expect(fills.map((f) => f.attributes("style"))).toEqual(["width: 88%;", "width: 72%;", "width: 15%;", "width: 95%;"]);
    expect(fills[2].classes()).toContain("low");
    alive.unmount();

    const dead = mountPet({ ...live, stage: "dead", mood: "dead" });
    expect([dead.classes().includes("dead"), dead.find(".pet-rip").text(), dead.find(".pet-bars").exists()]).toEqual([true, "R.I.P.", false]);
    dead.unmount();
  });

  it("handles tap, double-tap, long-press in touch mode and ignores non-touch pointers", async () => {
    vi.useFakeTimers();
    const w = mountPet(live), face = w.find(".pet-tile");
    await face.trigger("pointerdown", { clientY: 10 });
    await face.trigger("pointerup", { clientY: 12 });
    expect(w.emitted("tap")).toBeUndefined();
    await vi.advanceTimersByTime(301);
    expect([w.emitted("tap").length, api.execButtonGesture.mock.calls.length]).toEqual([1, 0]);

    await face.trigger("pointerdown", { clientY: 10 }); await face.trigger("pointerup", { clientY: 12 });
    await face.trigger("pointerdown", { clientY: 10 }); await face.trigger("pointerup", { clientY: 12 });
    expect(api.execButtonGesture).toHaveBeenCalledWith(7, "double-tap");
    await vi.advanceTimersByTime(400);
    expect(w.emitted("tap")).toHaveLength(1);

    await face.trigger("pointerdown", { clientY: 10 });
    await vi.advanceTimersByTime(500);
    expect(api.execButtonGesture).toHaveBeenCalledWith(7, "long-press");
    await face.trigger("pointerup", { clientY: 10 });
    await vi.advanceTimersByTime(400);
    expect(w.emitted("tap")).toHaveLength(1);
    w.unmount();

    vi.clearAllMocks();
    const ed = mountPet(live, false);
    await ed.find(".pet-tile").trigger("pointerdown", { clientY: 10 });
    await vi.advanceTimersByTime(600);
    await ed.find(".pet-tile").trigger("pointerup", { clientY: 10 });
    await vi.advanceTimersByTime(400);
    expect([api.execButtonGesture.mock.calls.length, ed.emitted("tap")]).toEqual([0, undefined]);
    ed.unmount();
  });
});
