import { describe, it, expect, vi, afterEach } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import ToolTile from "../src/components/tiles/ToolTile.vue";
import { windowVisible } from "../src/statusMedia.js";

const mountTool = (type, state, cmd = {}) => mount(ToolTile, { props: { tile: { id: 1, type, title: "", w: 1, h: 1 }, state, cmd }, attachTo: document.body });
afterEach(() => { windowVisible.value = true; document.body.innerHTML = ""; vi.useRealTimers(); });

describe("ToolTile ticking", () => {
  it("ticks stopwatch, timer countdown/flash, paused no-op, hidden pause/resume, and clock", async () => {
    vi.useFakeTimers(); vi.setSystemTime(100_000);
    const sw = mountTool("tool-stopwatch", { running: true, startedAtMs: 100_000, elapsedMs: 0 });
    await flushPromises();
    expect(sw.find(".tool-value").text()).toBe("00:00");
    await vi.advanceTimersByTimeAsync(3050);
    expect(sw.find(".tool-value").text()).toBe("00:04");
    const renders = [];
    for (let i = 0; i < 5; i++) { await vi.advanceTimersByTimeAsync(200); renders.push(sw.find(".tool-value").text()); }
    expect(new Set(renders).size).toBeLessThanOrEqual(2);
    sw.unmount();
    expect(vi.getTimerCount()).toBe(0);

    vi.setSystemTime(100_000);
    const tm = mountTool("tool-timer", { running: true, startedAtMs: 100_000, elapsedMs: 0, durationMs: 3000 });
    await flushPromises();
    expect(tm.find(".tool-value").text()).toBe("00:03");
    await vi.advanceTimersByTimeAsync(1100);
    expect(tm.find(".tool-value").text()).toBe("00:02");
    await vi.advanceTimersByTimeAsync(2500);
    expect([tm.find(".tool-value").text(), tm.find(".tool-body").classes().includes("flashing"), vi.getTimerCount()]).toEqual(["00:00", true, 0]);
    tm.unmount();

    const paused = mountTool("tool-stopwatch", { running: false, elapsedMs: 5000 });
    await flushPromises();
    expect(vi.getTimerCount()).toBe(0);
    paused.unmount();

    vi.setSystemTime(100_000);
    windowVisible.value = false;
    const hid = mountTool("tool-stopwatch", { running: true, startedAtMs: 100_000, elapsedMs: 0 });
    await flushPromises();
    expect(vi.getTimerCount()).toBe(0);
    await vi.advanceTimersByTimeAsync(5000);
    expect(hid.find(".tool-value").text()).toBe("00:00");
    windowVisible.value = true; await flushPromises();
    expect([vi.getTimerCount(), hid.find(".tool-value").text()]).toEqual([1, "00:05"]);
    windowVisible.value = false; await flushPromises();
    expect(vi.getTimerCount()).toBe(0);
    hid.unmount();

    windowVisible.value = true;
    vi.setSystemTime(Date.UTC(2026, 0, 1, 12, 0, 0));
    const clk = mountTool("tool-clock", null, { seconds: "yes", timezone: "UTC", format: "24h" });
    await flushPromises();
    const first = clk.find(".tool-time").text();
    await vi.advanceTimersByTimeAsync(2100);
    expect(clk.find(".tool-time").text()).not.toBe(first);
    clk.unmount();
    expect(vi.getTimerCount()).toBe(0);
  });
});
