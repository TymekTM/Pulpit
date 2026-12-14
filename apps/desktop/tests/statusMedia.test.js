import { describe, it, expect, vi, beforeEach } from "vitest";

let media, calls, handle;
beforeEach(async () => {
  vi.resetModules();
  ({ calls, handle } = await import("./tauri.js"));
  media = await import("../src/statusMedia.js");
});
const resolve = (hash) => new Promise((r) => media.resolveStatusArt(hash, r));
const artCalls = () => calls.filter((c) => c.cmd === "asset_data_url");

describe("statusMedia", () => {
  it("handles empty hashes, memoization, sync hit, concurrent dedupe, and retry backoff", async () => {
    await expect(resolve("")).resolves.toBeNull();
    await expect(resolve(undefined)).resolves.toBeNull();
    expect(artCalls()).toHaveLength(0);

    handle("asset_data_url", ({ hash }) => `data:image/png;base64,${hash}`);
    await expect(resolve("abc")).resolves.toBe("data:image/png;base64,abc");
    await expect(resolve("abc")).resolves.toBe("data:image/png;base64,abc");
    expect(artCalls()).toEqual([{ cmd: "asset_data_url", args: { hash: "abc" } }]);
    let got;
    media.resolveStatusArt("abc", (url) => (got = url));
    expect(got).toBe("data:image/png;base64,abc");

    let release;
    handle("asset_data_url", () => new Promise((r) => (release = r)));
    const p = Promise.all([resolve("same"), resolve("same")]);
    await Promise.resolve();
    release("data:shared");
    await expect(p).resolves.toEqual(["data:shared", "data:shared"]);
    expect(artCalls()).toHaveLength(2);

    vi.useFakeTimers(); vi.setSystemTime(0);
    let broken = true;
    handle("asset_data_url", () => { if (broken) throw new Error("gone"); return "data:back"; });
    await expect(resolve("flaky")).resolves.toBeNull();
    await expect(resolve("flaky")).resolves.toBeNull();
    expect(artCalls()).toHaveLength(3);
    broken = false; vi.setSystemTime(20_000);
    await expect(resolve("flaky")).resolves.toBe("data:back");
    expect(artCalls()).toHaveLength(4);
    vi.useRealTimers();
  });

  it("enforces 32-entry LRU cap, stamps payloads by identity, and tracks document visibility", async () => {
    handle("asset_data_url", ({ hash }) => `url-${hash}`);
    for (let i = 0; i < 33; i++) await resolve(`h${i}`);
    await resolve("h32"); await resolve("h1");
    expect(artCalls()).toHaveLength(33);
    await resolve("h0");
    expect(artCalls()).toHaveLength(34);

    await resolve("playing");
    for (let i = 0; i < 40; i++) { await resolve(`other${i}`); await resolve("playing"); }
    expect(artCalls().filter((c) => c.args.hash === "playing")).toHaveLength(1);

    vi.useFakeTimers();
    try {
      vi.setSystemTime(1000);
      const p = { rows: [] };
      expect(media.payloadReceivedAt(p)).toBe(1000);
      vi.setSystemTime(5000);
      expect([media.payloadReceivedAt(p), media.payloadReceivedAt({ rows: [] })]).toEqual([1000, 5000]);
    } finally { vi.useRealTimers(); }

    const spy = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(media.windowVisible.value).toBe(false);
    spy.mockReturnValue(false);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(media.windowVisible.value).toBe(true);
  });
});
