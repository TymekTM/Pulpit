import { describe, it, expect, beforeEach } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { mount, flushPromises } from "@vue/test-utils";
import { handle, calls } from "./tauri.js";
import { applySeason, initSeason, normalizeSeason, season, seasonMode, setSeasonMode } from "../src/season.js";
import GeneralPage from "../src/components/settings/GeneralPage.vue";
import SeasonBurst from "../src/components/season/SeasonBurst.vue";
import SeasonAmbient from "../src/components/season/SeasonAmbient.vue";

describe("season", () => {
  beforeEach(() => { applySeason("off"); seasonMode.value = "auto"; });

  it("normalizes, applies html dataset, loads/handles errors, and updates mode", async () => {
    for (const s of ["christmas", "halloween", "easter", "valentines"]) expect(normalizeSeason(s)).toBe(s);
    expect([normalizeSeason("ramadan"), normalizeSeason(undefined)]).toEqual(["off", "off"]);

    applySeason("christmas"); expect(document.documentElement.dataset.season).toBe("christmas");
    applySeason("easter"); expect(document.documentElement.dataset.season).toBe("easter");
    applySeason("off"); expect(document.documentElement.dataset.season).toBeUndefined();

    handle("get_season", () => ({ mode: "halloween", season: "halloween" }));
    await initSeason();
    expect([seasonMode.value, season.value]).toEqual(["halloween", "halloween"]);

    handle("get_season", () => { throw new Error("no backend"); });
    await initSeason();
    expect(season.value).toBe("off");

    handle("set_season", ({ mode }) => ({ mode, season: mode === "off" ? "off" : "christmas" }));
    await setSeasonMode("off");
    expect([calls.at(-1), seasonMode.value, season.value]).toEqual([{ cmd: "set_season", args: { mode: "off" } }, "off", "off"]);
  });

  it("saves/reverts in GeneralPage and renders ambient particles & capped bursts", async () => {
    handle("get_settings", () => ({ hotkey: "Ctrl+Alt+D" }));
    handle("set_season", ({ mode }) => { if (mode === "christmas") throw "disk full"; return { mode, season: mode === "auto" ? "valentines" : "off" }; });
    const w = mount(GeneralPage);
    await flushPromises();
    const sel = w.find('select[aria-label="Seasonal theme"]');
    expect(sel.findAll("option").map((o) => o.element.value)).toEqual(["auto", "off", "christmas", "halloween", "easter", "valentines"]);
    await sel.setValue("christmas"); await flushPromises();
    expect(sel.element.value).toBe("auto");
    expect(w.text()).toContain("disk full");
    await sel.setValue("off"); await flushPromises();
    expect(seasonMode.value).toBe("off");
    await sel.setValue("auto"); await flushPromises();
    expect(w.text()).toContain("On right now: Valentine's Day.");

    expect(mount(SeasonAmbient, { props: { season: "christmas", count: 12 } }).findAll(".particle.snow")).toHaveLength(12);
    expect(mount(SeasonAmbient, { props: { season: "halloween", count: 20 } }).findAll(".particle.leaf").length).toBeGreaterThan(0);
    expect(mount(SeasonAmbient, { props: { season: "easter", count: 20 } }).findAll(".particle.petal").length).toBeGreaterThan(0);
    const hearts = mount(SeasonAmbient, { props: { season: "valentines", count: 20 } }).findAll(".particle.heart");
    expect(hearts.length > 0 && hearts.every((h) => h.classes("rise"))).toBe(true);

    const bw = mount(SeasonBurst);
    for (let i = 0; i < 10; i++) bw.vm.burst(100, 50);
    await bw.vm.$nextTick();
    expect(bw.findAll(".burst").length).toBeLessThanOrEqual(6);
    expect(bw.findAll(".burst")[0].attributes("style")).toContain("left: 100px");

    const vb = mount(SeasonBurst, { props: { season: "valentines" } });
    vb.vm.burst(10, 10);
    await vb.vm.$nextTick();
    expect(vb.findAll(".bit.heart")).toHaveLength(9);
  });

  it("pauses idle animations under window-inactive and drops topbar drop-shadow", () => {
    const seasonCss = readFileSync(resolve(process.cwd(), "src/season.css"), "utf8");
    const ambientVue = readFileSync(resolve(process.cwd(), "src/components/season/SeasonAmbient.vue"), "utf8");
    const spriteVue = readFileSync(resolve(process.cwd(), "src/components/TamagotchiSprite.vue"), "utf8");
    expect(seasonCss).not.toContain("drop-shadow");
    expect(seasonCss).toContain("window-inactive");
    expect(seasonCss).toContain("animation-play-state: paused");
    expect(ambientVue).toContain("window-inactive");
    expect(ambientVue).toContain("animation-play-state: paused");
    expect(spriteVue).toContain("window-inactive");
    expect(spriteVue).toContain("animation-play-state: paused");
  });
});
