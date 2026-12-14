import { describe, it, expect, afterEach } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import { nextTick } from "vue";
import SettingsOverlay from "../src/components/SettingsOverlay.vue";
import EditTileModal from "../src/components/EditTileModal.vue";
import ToolTile from "../src/components/tiles/ToolTile.vue";
import { setLocaleForTest } from "../src/i18n.js";
import { handle } from "./tauri.js";

afterEach(() => { setLocaleForTest("en"); document.body.innerHTML = ""; });

describe("i18n assembly", () => {
  it("switches all three locale domains and Intl date formatting live", async () => {
    handle("get_settings", () => ({ hotkey: "Ctrl+Alt+D", port: 8500, port_locked: false }));
    handle("get_autostart", () => false);
    handle("list_lan_addresses", () => []);
    handle("list_devices", () => []);
    handle("aidev_status_config", () => ({ detected: [], show: [], summary: true, row_style: "name" }));
    handle("spotify_status", () => ({ configured: true, clientId: "", loggedIn: false }));

    const settings = mount(SettingsOverlay, { props: { status: { dbOk: true, port: 8500, clients: 0, version: "1.4.0" } }, attachTo: document.body });
    const edit = mount(EditTileModal, {
      props: { button: { id: 10, board_id: 1, type: "key", mode: "button", command: "CTRL + K", title: "Save", color: "#123456" }, boards: [{ id: 1, name: "Main" }] },
      attachTo: document.body,
    });
    const tool = mount(ToolTile, { props: { tile: { id: 1, type: "tool-timer", title: "" }, state: { running: false, elapsedMs: 60000 } }, attachTo: document.body });
    const clock = mount(ToolTile, { props: { tile: { id: 2, type: "tool-clock", title: "" }, cmd: { date: "yes" } }, attachTo: document.body });
    await flushPromises();

    const hasBtn = (txt) => edit.findAll("button").some((b) => b.text().trim() === txt);
    const enDate = clock.find(".tool-sub").text();
    expect([settings.find("h1").text(), hasBtn("Cancel"), tool.find(".tool-sub").text()]).toEqual(["Settings", true, "Paused"]);
    expect(enDate).toMatch(/sun|mon|tue|wed|thu|fri|sat/i);

    setLocaleForTest("pl");
    await nextTick(); await nextTick();
    const plDate = clock.find(".tool-sub").text();
    expect([settings.find("h1").text(), hasBtn("Anuluj"), tool.find(".tool-sub").text()]).toEqual(["Ustawienia", true, "Pauza"]);
    expect(plDate).toMatch(/niedz|nd|pon|wt|śr|czw|pt|sob/);
    expect(plDate).not.toMatch(/sun|mon|tue|wed|thu|fri|sat/i);
    expect(plDate).not.toBe(enDate);

    setLocaleForTest("en");
    await nextTick();
    expect(settings.find("h1").text()).toBe("Settings");
    expect(clock.find(".tool-sub").text()).toMatch(/sun|mon|tue|wed|thu|fri|sat/i);
  });
});
