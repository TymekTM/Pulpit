import { describe, it, expect, afterEach, vi } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import SettingsOverlay from "../src/components/SettingsOverlay.vue";
import GeneralPage, { comboFromEvent, comboAllowed } from "../src/components/settings/GeneralPage.vue";
import TabletsPage from "../src/components/settings/TabletsPage.vue";
import AboutPage from "../src/components/settings/AboutPage.vue";
import ObsPage from "../src/components/settings/ObsPage.vue";
import SpotifyPage from "../src/components/settings/SpotifyPage.vue";
import DiscordPage from "../src/components/settings/DiscordPage.vue";
import VoicemeeterPage from "../src/components/settings/VoicemeeterPage.vue";
import AidevPage from "../src/components/settings/AidevPage.vue";
import { calls, handle, dialog } from "./tauri.js";
import { vmSupported } from "../src/api.js";

const status = { dbOk: true, port: 8500, clients: 0, version: "1.4.0" };
const cmds = (name) => calls.filter((c) => c.cmd === name);
const fail = (msg) => () => { throw msg; };

function defaults() {
  handle("get_settings", () => ({ hotkey: "Ctrl+Alt+D", port: 8500, port_locked: false }));
  handle("get_autostart", () => false);
  handle("list_lan_addresses", () => [{ ipv4: "192.168.1.10", name: "Wi-Fi", qr: "data:qr" }]);
  handle("list_devices", () => []);
  handle("adb_devices", () => []);
  handle("aidev_status_config", () => ({ detected: [], show: [], summary: true, row_style: "name" }));
  handle("spotify_status", () => ({ configured: true, clientId: "", loggedIn: false }));
  handle("check_for_updates", () => ({ update_available: false, latest: "1.4.0", current: "1.4.0" }));
}

async function mountPage(component, props = {}) {
  const w = mount(component, { props, attachTo: document.body });
  await flushPromises();
  return w;
}

afterEach(() => { document.body.innerHTML = ""; vi.useRealTimers(); });

describe("SettingsOverlay shell", () => {
  it("opens lazily, switches pages, remembers last page, flags server down, closes on Esc/button", async () => {
    defaults();
    const w = await mountPage(SettingsOverlay, { status, initialPage: "general" });
    expect(w.find("[aria-current='page']").attributes("data-page")).toBe("general");
    expect(cmds("get_autostart")).toHaveLength(1);
    expect(cmds("list_devices")).toHaveLength(0);
    expect(cmds("discord_status")).toHaveLength(0);
    await w.find("[data-page='tablets']").trigger("click");
    await flushPromises();
    expect(w.find("[aria-current='page']").attributes("data-page")).toBe("tablets");
    expect(cmds("list_devices")).toHaveLength(1);
    expect(w.text()).toContain("192.168.1.10:8500");
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    await w.find("button.close").trigger("click");
    expect(w.emitted("close")).toHaveLength(2);
    w.unmount();

    const about = await mountPage(SettingsOverlay, { status, initialPage: "about" });
    about.unmount();
    const again = await mountPage(SettingsOverlay, { status });
    expect(again.find("[aria-current='page']").attributes("data-page")).toBe("about");
    again.unmount();

    const down = await mountPage(SettingsOverlay, { status: { ...status, dbOk: false }, initialPage: "general" });
    expect(down.find("[data-page='tablets'] .nav-alert").exists()).toBe(true);
  });
});

describe("General page", () => {
  it("loads stored values and falls back to defaults when backend fails", async () => {
    defaults();
    handle("get_settings", () => ({ hotkey: "Ctrl+Shift+P", port: 8500, start_minimized: true }));
    handle("get_autostart", () => true);
    const w = await mountPage(GeneralPage);
    expect([w.vm.hotkey, w.vm.startMinimized, w.vm.autostart]).toEqual(["Ctrl+Shift+P", true, true]);

    handle("get_settings", fail("down"));
    handle("get_autostart", fail("down"));
    const w2 = await mountPage(GeneralPage);
    expect([w2.vm.hotkey, w2.vm.autostart]).toEqual(["Ctrl+Alt+D", false]);
  });

  it("flips autostart and start-minimized, reverting on failure", async () => {
    defaults();
    handle("get_settings", () => ({ hotkey: "X", start_minimized: true }));
    const w = await mountPage(GeneralPage);
    await w.vm.toggleAutostart();
    expect(cmds("set_autostart")[0].args).toEqual({ enable: true });
    expect(w.vm.autostart).toBe(true);
    handle("set_autostart", fail("registry locked"));
    await w.vm.toggleAutostart();
    expect([w.vm.autostart, w.vm.autostartError]).toEqual([true, "registry locked"]);

    await w.vm.toggleStartMinimized();
    expect(cmds("set_start_minimized")[0].args).toEqual({ enable: false });
    handle("set_start_minimized", fail("disk full"));
    await w.vm.toggleStartMinimized();
    expect([w.vm.startMinimized, w.vm.startMinimizedError]).toEqual([false, "disk full"]);
  });

  it("records shortcut, refuses bare key, keeps Esc in capture, shows backend rejection", async () => {
    defaults();
    const w = await mountPage(GeneralPage);
    await w.find("button.act").trigger("click");
    const cap = w.find(".kbd.capturing");
    await cap.trigger("keydown", { key: "Control", code: "ControlLeft", ctrlKey: true });
    expect(cmds("set_touch_mode_hotkey")).toHaveLength(0);
    await cap.trigger("keydown", { key: "a", code: "KeyA" });
    expect(w.vm.hotkeyError).toContain("Ctrl or Alt");
    const onWin = vi.fn();
    window.addEventListener("keydown", onWin);
    await cap.trigger("keydown", { key: "Escape", code: "Escape" });
    window.removeEventListener("keydown", onWin);
    expect(onWin).not.toHaveBeenCalled();
    expect(w.vm.capturing).toBe(false);

    await w.find("button.act").trigger("click");
    await w.find(".kbd.capturing").trigger("keydown", { key: "t", code: "KeyT", ctrlKey: true, shiftKey: true });
    await flushPromises();
    expect(cmds("set_touch_mode_hotkey")[0].args).toEqual({ combo: "Ctrl+Shift+T" });
    expect(w.vm.hotkey).toBe("Ctrl+Shift+T");

    handle("set_touch_mode_hotkey", fail("taken by another app"));
    await w.vm.saveHotkey("Ctrl+C");
    await flushPromises();
    expect(w.vm.hotkey).toBe("Ctrl+Shift+T");
    expect(w.find(".err").text()).toBe("taken by another app");
  });

  it.each([
    [{ code: "KeyD", ctrlKey: true, altKey: true }, "Ctrl+Alt+D"],
    [{ code: "Digit5", altKey: true }, "Alt+5"],
    [{ code: "F9" }, "F9"],
    [{ code: "Space", metaKey: true }, "Super+Space"],
    [{ code: "ShiftLeft", shiftKey: true }, null],
  ])("comboFromEvent %j -> %s", (ev, combo) => expect(comboFromEvent(ev)).toBe(combo));

  it.each([["Ctrl+Alt+D", true], ["F9", true], ["Shift+F12", true], ["Shift+A", false], ["A", false]])(
    "comboAllowed %s -> %s",
    (c, ok) => expect(comboAllowed(c)).toBe(ok),
  );
});

describe("Tablets page", () => {
  it("lists LAN addresses with QR, resets on shrink, handles listing failure", async () => {
    defaults();
    handle("list_lan_addresses", () => [{ ipv4: "10.0.0.1", name: "a", qr: "q1" }, { ipv4: "10.0.0.2", name: "b", qr: "q2" }]);
    const w = await mountPage(TabletsPage, { status });
    await w.findAll("button.addr")[1].trigger("click");
    expect(w.find("img.qr").attributes("src")).toBe("q2");
    handle("list_lan_addresses", () => [{ ipv4: "10.0.0.1", name: "a", qr: "q1" }]);
    await w.vm.refreshLan();
    expect([w.vm.activeAddress, w.find("img.qr").attributes("src")]).toEqual([0, "q1"]);

    handle("list_lan_addresses", fail("no adapters"));
    const w2 = await mountPage(TabletsPage, { status });
    expect(w2.vm.lanAddresses).toEqual([]);
    expect(w2.text()).toContain("sees no local network");
  });

  it.each(["80", "70000", "abc", "1024.5", ""])("rejects invalid port %j", async (draft) => {
    defaults();
    const w = await mountPage(TabletsPage, { status });
    w.vm.editPort(); w.vm.portDraft = draft;
    await w.vm.savePort();
    expect(cmds("set_server_port")).toHaveLength(0);
    expect(w.vm.portError).toContain("1024");
  });

  it("saves port, shows pending, handles refusal and env lock", async () => {
    defaults();
    handle("get_settings", () => ({ hotkey: "X", port: 9000 }));
    const w = await mountPage(TabletsPage, { status });
    expect(w.vm.portPending).toBe(9000);
    w.vm.editPort(); w.vm.portDraft = " 9100 ";
    await w.vm.savePort();
    expect(cmds("set_server_port")[0].args).toEqual({ port: 9100 });
    expect([w.vm.portPending, w.vm.editingPort]).toEqual([9100, false]);
    w.vm.editPort(); w.vm.portDraft = "8500";
    await w.vm.savePort();
    expect(w.vm.portPending).toBeNull();

    handle("set_server_port", fail("port in use"));
    w.vm.editPort(); w.vm.portDraft = "9100";
    await w.vm.savePort();
    expect([w.vm.portError, w.vm.editingPort]).toEqual(["port in use", true]);

    handle("get_settings", () => ({ port: 8500, port_locked: true }));
    const locked = await mountPage(TabletsPage, { status });
    expect(locked.text()).toContain("PULPIT_PORT");
    expect(locked.findAll("button").some((b) => b.text() === "Change")).toBe(false);
  });

  it("mints pairing codes, counts down, avoids timer stacking, polls devices", async () => {
    vi.useFakeTimers();
    defaults();
    handle("create_pairing_code", () => ({ code: "ABC123", expires_in_secs: 3 }));
    const w = await mountPage(TabletsPage, { status });
    const base = vi.getTimerCount();
    await w.vm.generatePairing();
    await w.vm.generatePairing();
    expect(vi.getTimerCount()).toBe(base + 1);
    expect(w.vm.pairingClock).toBe("0:03");
    await vi.advanceTimersByTimeAsync(1000);
    expect(w.vm.pairingClock).toBe("0:02");
    await vi.advanceTimersByTimeAsync(2000);
    expect(w.vm.pairingOffer).toBeNull();
    handle("list_devices", () => [{ id: "d1", name: "Tab", last_seen: 0 }]);
    await vi.advanceTimersByTimeAsync(4000);
    expect(w.vm.devices).toHaveLength(1);
    w.unmount();
    expect(vi.getTimerCount()).toBe(0);

    handle("create_pairing_code", fail("v2 stack down"));
    const w2 = await mountPage(TabletsPage, { status });
    await w2.vm.generatePairing();
    expect([w2.vm.pairingError, w2.vm.pairingBusy]).toEqual(["v2 stack down", false]);
  });

  it("revokes devices after confirmation, handles cancel/error, formats last-seen", async () => {
    defaults();
    const dev = { id: "d1", name: "Tablet", last_seen: 0 };
    handle("list_devices", () => [dev]);
    const w = await mountPage(TabletsPage, { status });
    dialog.ask.mockResolvedValueOnce(false);
    await w.vm.revokeDevice(dev);
    expect(cmds("revoke_device")).toHaveLength(0);
    await w.vm.revokeDevice(dev);
    expect(dialog.ask.mock.calls[1][1]).toMatchObject({ kind: "warning" });
    expect(cmds("revoke_device")[0].args).toEqual({ id: "d1" });
    handle("revoke_device", fail("unknown device"));
    await w.vm.revokeDevice(dev);
    expect(w.vm.revokeError).toBe("unknown device");
    for (const [off, lbl] of [[0, "never"], [-30, "now"], [-600, "10 min ago"], [-10800, "3 h ago"]]) {
      expect(w.vm.lastSeenLabel(off === 0 ? 0 : Date.now() / 1000 + off)).toBe(lbl);
    }
  });

  it("handles adb devices, missing adb, APK install, and tablet update", async () => {
    defaults();
    handle("adb_devices", () => ["R52T (device)"]);
    const w = await mountPage(TabletsPage, { status });
    expect(w.vm.readyAdbDevices).toEqual(["R52T (device)"]);
    await w.vm.installApk();
    expect(cmds("adb_install_apk")).toHaveLength(0);
    dialog.open.mockResolvedValueOnce("C:/pulpit.apk");
    handle("adb_install_apk", () => "Success");
    handle("adb_devices", () => ["emulator-5554 (device)"]);
    await w.vm.installApk();
    await flushPromises();
    expect(cmds("adb_install_apk")[0].args).toEqual({ path: "C:/pulpit.apk" });
    expect([w.vm.adbNote, w.vm.adbList]).toEqual(["Success", ["emulator-5554 (device)"]]);

    handle("install_tablet_update", () => "R52T: ok");
    await w.vm.updateTablet();
    expect([w.vm.adbNote, w.vm.adbNoteBad]).toEqual(["R52T: ok", false]);
    handle("install_tablet_update", fail("Brak tabletu"));
    await w.vm.updateTablet();
    expect([w.vm.adbNote, w.vm.adbNoteBad]).toEqual(["Brak tabletu", true]);

    handle("adb_devices", fail("adb nie znaleziony"));
    const missing = await mountPage(TabletsPage, { status });
    expect(missing.text()).toContain("platform-tools");
    expect(missing.vm.adbNoteBad).toBe(false);
  });
});

describe("About, AI usage, Spotify, Discord, OBS, Voicemeeter pages", () => {
  it("About: checks/installs updates, handles failure, opens folders", async () => {
    defaults();
    const up = await mountPage(AboutPage, { status });
    expect([up.vm.updateReady, up.vm.updateNote]).toEqual(["", "You have the latest version."]);
    await up.vm.openFolder(false); await up.vm.openFolder(true);
    expect(cmds("open_data_dir").map((c) => c.args)).toEqual([{ logs: false }, { logs: true }]);

    handle("check_for_updates", () => ({ update_available: true, latest: "1.5.0" }));
    handle("install_update", () => "Restarting...");
    const w = await mountPage(AboutPage, { status });
    expect(w.vm.updateReady).toBe("1.5.0");
    await w.vm.installUpdate();
    expect([w.vm.updateNote, w.vm.updateBusy]).toEqual(["Restarting...", true]);

    handle("install_update", fail("sha256 mismatch"));
    const w2 = await mountPage(AboutPage, { status });
    await w2.vm.installUpdate();
    expect([w2.vm.updateNote, w2.vm.updateNoteBad, w2.vm.updateBusy]).toEqual(["sha256 mismatch", true, false]);
  });

  it("AI usage: groups rows, filters saved selection, toggles rows/summary/style, polls", async () => {
    vi.useFakeTimers();
    defaults();
    const detected = [{ id: "glm:5h", label: "GLM 5h" }, { id: "glm:week", label: "GLM week" }, { id: "claude:5h", label: "Claude 5h" }, { id: "mystery:x", label: "Mystery" }];
    const empty = await mountPage(AidevPage);
    handle("aidev_status_config", () => ({ detected, show: [] }));
    await vi.advanceTimersByTimeAsync(5000);
    expect(empty.vm.detected).toHaveLength(4);
    empty.unmount();

    handle("aidev_status_config", () => ({ detected, show: ["glm:5h", "gone:row"], summary: false, row_style: "logo" }));
    const w = await mountPage(AidevPage);
    expect(w.vm.groups.map((g) => [g.name, g.rows.length])).toEqual([["GLM", 2], ["Claude", 1], ["mystery", 1]]);
    expect([w.vm.show, w.vm.summary, w.vm.rowStyle]).toEqual([["glm:5h"], false, "logo"]);
    w.vm.toggleRow("glm:5h");
    expect(w.vm.note).toContain("At least one");
    w.vm.toggleRow("glm:week");
    await flushPromises();
    expect(cmds("set_aidev_status_config").at(-1).args.show).toEqual(["glm:5h", "glm:week"]);
    w.vm.toggleRow("claude:5h"); w.vm.toggleRow("mystery:x");
    await flushPromises();
    expect(cmds("set_aidev_status_config").at(-1).args.show).toEqual([]);
    w.vm.toggleSummary(); w.vm.setRowStyle("logo"); w.vm.setRowStyle("name");
    await flushPromises();
    expect(cmds("set_aidev_status_config").at(-1).args).toMatchObject({ summary: true, rowStyle: "name" });
    w.unmount();
  });

  it("Spotify: status, live auth override, broken config, login/logout, copy URI", async () => {
    defaults();
    const w = await mountPage(SpotifyPage);
    expect([w.vm.loggedIn, w.vm.chip.text, w.vm.helpOpen]).toEqual([false, "not set up", true]);
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    await w.vm.copyRedirectUri();
    expect(writeText).toHaveBeenCalledWith("http://127.0.0.1:8502/spotify/callback");

    handle("spotify_login", () => ({ user: "tymek" }));
    w.vm.clientIdDraft = "  abc  ";
    await w.vm.login();
    expect(cmds("spotify_set_client_id")[0].args).toEqual({ clientId: "abc" });
    expect(w.vm.note).toBe("Logged in as tymek.");
    await w.vm.logout();
    expect(cmds("spotify_logout")).toHaveLength(1);
    handle("spotify_login", fail("login timed out"));
    w.vm.clientIdDraft = "";
    await w.vm.login();
    expect(w.vm.error).toBe("login timed out");

    handle("spotify_status", () => ({ configured: true, clientId: "cid", loggedIn: true, user: "tymek", product: "premium" }));
    const w2 = await mountPage(SpotifyPage, { customValues: { "spotify-device": "Desk", "spotify-auth": "needs-login" } });
    expect([w2.vm.loggedIn, w2.vm.chip.text]).toEqual([false, "login required"]);
    await w2.setProps({ customValues: { "spotify-device": "Desk", "spotify-auth": "ok" } });
    expect([w2.vm.loggedIn, w2.vm.statusLine]).toEqual([true, "Logged in as tymek (Premium) - device: Desk"]);

    handle("spotify_status", () => ({ configured: false }));
    const broken = await mountPage(SpotifyPage, { customValues: { "spotify-auth": "ok" } });
    expect([broken.vm.loggedIn, broken.vm.statusLine]).toEqual([false, expect.stringContaining("corrupted")]);
  });

  it("Discord: status wording, save-before-authorize, stop on save failure", async () => {
    handle("discord_status", () => ({ clientId: "1", hasSecret: true, statusType: "not_running" }));
    const w = await mountPage(DiscordPage);
    expect(w.vm.statusLine).toContain("not running");
    handle("discord_status", () => ({ clientId: "1", hasSecret: true, statusType: "error", error: "pipe broke" }));
    await w.vm.recheck();
    expect([w.vm.statusLine, w.vm.chip.cls]).toEqual(["Error: pipe broke", "bad"]);

    handle("discord_status", () => ({ clientId: "", hasSecret: false, statusType: "not_configured" }));
    handle("discord_authorize", () => ({ statusType: "connected", username: "tymek" }));
    const w2 = await mountPage(DiscordPage);
    w2.vm.clientIdDraft = "123"; w2.vm.secretDraft = "s3cret";
    await w2.vm.connect();
    expect(cmds("discord_save_config")[0].args).toEqual({ clientId: "123", clientSecret: "s3cret" });
    expect([w2.vm.connected, w2.vm.statusLine]).toEqual([true, "Connected as tymek."]);

    handle("discord_save_config", fail("disk full"));
    w2.vm.clientIdDraft = "123"; w2.vm.secretDraft = "x";
    await w2.vm.connect();
    expect(cmds("discord_authorize")).toHaveLength(1);
    expect(w2.vm.error).toBe("disk full");
  });

  it("OBS: toggle, password handling, port validation, auth failure", async () => {
    const obs = { enabled: false, connected: false, authFailed: false, host: "10.0.0.5", port: 4455, hasPassword: true };
    handle("obs_status", () => obs);
    const w = await mountPage(ObsPage);
    await w.vm.toggleEnabled();
    expect(cmds("obs_apply_config")[0].args).toEqual({ enabled: true, host: "10.0.0.5", port: 4455, password: null });
    await w.vm.save();
    expect(cmds("obs_apply_config")[1].args.password).toBeNull();
    w.vm.passwordDraft = "pw";
    await w.vm.save();
    expect(cmds("obs_apply_config")[2].args.password).toBe("pw");
    await w.vm.clearPassword();
    expect(cmds("obs_apply_config")[3].args.password).toBe("");
    w.vm.portDraft = "99999";
    await w.vm.save();
    expect(w.vm.error).toContain("65535");
    w.unmount();

    handle("obs_status", () => ({ ...obs, enabled: true, authFailed: true }));
    const bad = await mountPage(ObsPage);
    expect(bad.vm.chip).toEqual({ text: "wrong password", cls: "bad" });
    bad.unmount();
  });

  it("Voicemeeter + unsupported-platform gating", async () => {
    handle("vm_status", () => ({ installed: true, logged_in: false, dll_path: "C:/vm.dll" }));
    const w = await mountPage(VoicemeeterPage);
    expect(w.vm.chip.text).toBe("not running");
    await w.vm.runVoicemeeter();
    expect(cmds("vm_run")[0].args).toEqual({ vmType: 2 });
    w.unmount();

    handle("vm_status", () => ({ installed: false }));
    const nf = await mountPage(VoicemeeterPage);
    expect(nf.text()).toContain("Remote API DLL");
    nf.unmount();

    defaults();
    vmSupported.value = false;
    try {
      const ov = await mountPage(SettingsOverlay, { status, initialPage: "general" });
      const nav = ov.find("[data-page='voicemeeter']");
      expect([nav.attributes("aria-disabled"), nav.classes().includes("unavailable")]).toEqual(["true", true]);
      await nav.trigger("click");
      await flushPromises();
      expect(ov.find("[aria-current='page']").attributes("data-page")).toBe("general");
      ov.unmount();

      const fb = await mountPage(SettingsOverlay, { status, initialPage: "voicemeeter" });
      expect(fb.find("[aria-current='page']").attributes("data-page")).toBe("general");
      fb.unmount();

      const page = await mountPage(VoicemeeterPage);
      expect(page.text()).toContain("Voicemeeter is not available on this system");
      expect(page.text()).not.toContain("Remote API DLL");
      page.unmount();
    } finally {
      vmSupported.value = true;
    }

    vi.resetModules();
    const fresh = await import("../src/api.js");
    expect(cmds("vm_supported").length).toBeGreaterThanOrEqual(1);
    expect(fresh.vmSupported.value).toBe(true);
  });
});
