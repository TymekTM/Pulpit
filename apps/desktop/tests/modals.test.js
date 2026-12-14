import { describe, it, expect, afterEach, vi } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import BoardModal from "../src/components/BoardModal.vue";
import OperatorAskModal from "../src/components/OperatorAskModal.vue";
import { calls, handle, dialog, emit, listenerCount } from "./tauri.js";

afterEach(() => { document.body.innerHTML = ""; });

const board = { id: 3, name: "Main", width: 5, height: 3, background: "#101010", extra: "kept" };
const btn = (w, text) => w.findAll("button").find((b) => b.text() === text);

describe("BoardModal", () => {
  it("creates boards with defaults/clamping/Enter, shows errors, and guards overlay close", async () => {
    const w = mount(BoardModal, { props: { mode: "create" } });
    expect([w.find(".modal-head").text(), btn(w, "Delete board")]).toEqual(["New board", undefined]);
    await w.find(".overlay").trigger("click");
    expect(w.emitted("close")).toHaveLength(1);
    await btn(w, "Save").trigger("click");
    await flushPromises();
    expect(calls).toEqual([{ cmd: "create_board", args: { name: "New board", background: "#437072", width: 6, height: 4 } }]);
    expect(w.emitted("saved")).toHaveLength(1);

    const [name, width, height] = w.findAll("input");
    await name.setValue("Stream");
    await width.setValue("99");
    await height.setValue("0");
    await w.find(".overlay").trigger("click");
    expect(w.emitted("close")).toHaveLength(1);
    await btn(w, "Cancel").trigger("click");
    expect(w.emitted("close")).toHaveLength(2);
    await w.find("input").trigger("keyup", { key: "Enter" });
    await flushPromises();
    expect(calls.at(-1).args).toMatchObject({ name: "Stream", width: 32, height: 1 });

    handle("create_board", () => { throw "duplicate board name"; });
    await btn(w, "Save").trigger("click");
    await flushPromises();
    expect(w.find(".modal-error").text()).toBe("duplicate board name");
    expect(w.emitted("saved")).toHaveLength(2);
  });

  it("edits boards, truncates fractions, and confirms clear/delete with fallback errors", async () => {
    const w = mount(BoardModal, { props: { mode: "edit", board } });
    expect([w.find(".modal-head").text(), w.find("input").element.value]).toEqual(["Edit board", "Main"]);
    await w.find("input").setValue("Renamed");
    await w.findAll("input")[1].setValue("7.6");
    await btn(w, "Save").trigger("click");
    await flushPromises();
    expect(calls).toEqual([{ cmd: "update_board", args: { board: { ...board, name: "Renamed", width: 7 } } }]);

    dialog.ask.mockResolvedValueOnce(false);
    await btn(w, "Clear tiles").trigger("click");
    await flushPromises();
    expect(calls).toHaveLength(1);
    await btn(w, "Clear tiles").trigger("click");
    await flushPromises();
    expect(dialog.ask).toHaveBeenLastCalledWith('Clear every tile from "Main"?', { title: "Clear board", okLabel: "Clear", kind: "warning" });
    expect(calls.at(-1)).toEqual({ cmd: "clear_board", args: { boardId: 3 } });

    handle("clear_board", () => { throw ""; });
    await btn(w, "Clear tiles").trigger("click");
    await flushPromises();
    expect(w.find(".modal-error").text()).toBe("Clearing the board failed.");

    handle("delete_board", () => { throw "cannot delete the last board"; });
    await btn(w, "Delete board").trigger("click");
    await flushPromises();
    expect(calls.at(-1)).toEqual({ cmd: "delete_board", args: { boardId: 3 } });
    expect(w.find(".modal-error").text()).toBe("cannot delete the last board");
  });
});

describe("OperatorAskModal", () => {
  const mountAsk = async () => { const w = mount(OperatorAskModal); await flushPromises(); return w; };
  const resolves = () => calls.filter((c) => c.cmd === "resolve_operator_ask");

  it("loads pending asks, handles live requests, deduplicates in-flight clicks, and cleans up", async () => {
    handle("pending_operator_ask", () => ({ id: 5, kind: "pair-request", name: "Late", code: "424242" }));
    const w = await mountAsk();
    expect([w.find(".ask-name").text(), w.find(".ask-code").text(), listenerCount("operator-ask")]).toEqual(["Late", "424242", 1]);
    await w.find(".act.trust").trigger("click");
    await flushPromises();
    expect(resolves()).toEqual([{ cmd: "resolve_operator_ask", args: { id: 5, approved: true } }]);
    expect(w.find(".veil").exists()).toBe(false);

    emit("operator-ask", { id: 7, kind: "pair-request", name: "Tablet", code: "123456" });
    await flushPromises();
    expect([w.find("h2").text(), w.find(".ask-name").text(), w.find(".ask-code").text()]).toEqual(["Pairing request", "Tablet", "123456"]);

    emit("operator-ask", { id: 8, kind: "pairing-code", name: "Phone" });
    await flushPromises();
    expect([w.find("h2").text(), w.find(".ask-code").exists()]).toEqual(["Trust this device?", false]);
    await w.findAll("button").find((b) => b.text().includes("Deny")).trigger("click");
    await flushPromises();
    expect(resolves().at(-1)).toEqual({ cmd: "resolve_operator_ask", args: { id: 8, approved: false } });

    const err = vi.spyOn(console, "error").mockImplementation(() => {});
    handle("resolve_operator_ask", () => { throw "expired"; });
    emit("operator-ask", { id: 1, kind: "pair-request", name: "Old" });
    emit("operator-ask", { id: 2, kind: "pair-request", name: "New" });
    await flushPromises();
    expect(w.find(".ask-name").text()).toBe("New");
    await w.find(".act.trust").trigger("click");
    await flushPromises();
    expect([w.find(".veil").exists(), err.mock.calls.length > 0]).toEqual([false, true]);

    let release;
    handle("resolve_operator_ask", () => new Promise((r) => (release = r)));
    emit("operator-ask", { id: 3, kind: "pair-request", name: "T" });
    await flushPromises();
    const before = resolves().length;
    await w.find(".act.trust").trigger("click");
    await w.find(".act").trigger("click");
    expect(resolves().length - before).toBe(1);
    expect(w.find(".act").attributes("disabled")).toBeDefined();
    release();
    await flushPromises();
    w.unmount();
    expect(listenerCount("operator-ask")).toBe(0);
  });
});
