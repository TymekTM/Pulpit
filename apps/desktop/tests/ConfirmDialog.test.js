import { describe, it, expect, afterEach, vi } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import ConfirmDialog from "../src/components/ConfirmDialog.vue";

const real = await vi.importActual("../src/confirm.js");
let w;
afterEach(() => { w?.unmount(); w = null; real.answerConfirm(false); });

describe("ConfirmDialog", () => {
  it("renders lazily, shows custom labels, resolves confirm/cancel/Esc/backdrop, focuses Cancel, blocks keys behind, and supersedes", async () => {
    w = mount(ConfirmDialog, { attachTo: document.body });
    expect(w.find(".confirm").exists()).toBe(false);

    const a1 = real.ask('Delete tile "t1"?', { title: "Delete tile", kind: "warning", okLabel: "Delete", cancelLabel: "Keep" });
    await flushPromises();
    expect(w.text()).toContain("Delete tile");
    expect(w.text()).toContain('Delete tile "t1"?');
    const btns = w.findAll("button");
    expect(btns.map((b) => b.text())).toEqual(["Keep", "Delete"]);
    expect(btns[1].classes()).toContain("danger-solid");
    expect(document.activeElement).toBe(btns[0].element);

    const behind = vi.fn();
    window.addEventListener("keydown", behind);
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true, cancelable: true }));
    expect(behind).not.toHaveBeenCalled();
    window.removeEventListener("keydown", behind);
    await btns[1].trigger("click");
    expect([await a1, w.find(".confirm").exists()]).toEqual([true, false]);

    const a2 = real.ask("Sure?"); await flushPromises();
    await w.findAll("button")[0].trigger("click");
    expect(await a2).toBe(false);

    const esc = real.ask("Sure?"); await flushPromises();
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    expect(await esc).toBe(false);

    const back = real.ask("Sure?"); await flushPromises();
    await w.find(".veil").trigger("mousedown");
    expect(await back).toBe(false);

    const first = real.ask("one"), second = real.ask("two");
    expect(await first).toBe(false);
    await flushPromises();
    expect(w.text()).toContain("two");
    real.answerConfirm(true);
    expect(await second).toBe(true);
  });
});
