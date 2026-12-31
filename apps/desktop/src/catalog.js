const sel = (vs) => vs.map((v) => ({ value: v, label: String(v) }));
const opts = (pairs) => pairs.map(([value, label]) => ({ value, label }));
const VM_INDEX = sel([0, 1, 2, 3, 4, 5, 6, 7]);
const VM_BUS_INDEX = ["0 (A1)", "1 (A2)", "2 (A3)", "3 (A4)", "4 (A5)", "5 (B1)", "6 (B2)", "7 (B3)"].map((label, value) => ({ value, label }));
const VM_SET_STRIP = sel("Mono Mute Solo MC Gain Pan_x Pan_y Color_x Color_y fx_x fx_y Audibility Comp Gate EqGain1 EqGain2 EqGain3 Label A1 A2 A3 A4 A5 B1 B2 B3 FadeTo Reverb Delay Fx1 Fx2 PostReverb PostDelay PostFx1 PostFx2".split(" "));
const VM_TOGGLE_STRIP = sel("Mono Mute Solo A1 A2 A3 A4 A5 B1 B2 B3".split(" "));
const VM_SLIDER_STRIP = sel(["Gain", "Comp", "Gate"]);
const VM_SET_BUS = sel("Mono Mute EQ.on Gain mode.normal mode.Amix mode.Bmix mode.Repeat mode.Composite FadeTo Label Sel ReturnReverb ReturnDelay ReturnFx1 ReturnFx2".split(" "));
const VM_TOGGLE_BUS = sel(["Mono", "Mute", "EQ.on"]);
const VM_SLIDER_BUS = sel(["Gain"]);
const UNAVAIL = "Niedostępne w Pulpit (wymaga rozszerzenia)";
const vmFields = (params, isBus, hasVal) => [
  { key: "param", kind: "select", label: "Parameter", options: params },
  { key: "number", kind: "select", label: "Index", options: isBus ? VM_BUS_INDEX : VM_INDEX, devices: isBus ? "vm-bus" : "vm-strip" },
  ...(hasVal ? [{ key: "value", label: "Value" }] : []),
];
const item = (value, label, icon, color, extra) => ({ value, label, icon, color, ...extra });
const div = { divider: true };
const hdr = (header) => ({ header });

export const VM_SLIDER_RESET = 60 / 72; // 0 dB in -60..12

export function vmSliderReset(cmd) {
  const p = String(cmd?.param || "").trim().toLowerCase();
  return p === "comp" || p === "gate" ? 0 : VM_SLIDER_RESET;
}

export const CATALOG = [
  hdr("Pulpit"),
  item("board", "Switch Board", "th", "#2c3e50", { boardSelect: true }),
  item("multiaction", "Multi Actions", "th-large", "#2c3e50", {
    stepEditor: {
      addDefaults: { type: "delay", command: "100" },
      types: [
        { value: "delay", label: "Delay (ms)" },
        { value: "board", label: "Switch board", board: true },
        { value: "key", label: "Keystroke" },
        { value: "type", label: "Type text" },
        { value: "url", label: "Open URL" },
      ],
    },
  }),
  div, hdr("Keyboard & Mouse"),
  item("key", "Keyboard Macro", "keyboard", "#2c3e50", { fields: [{ key: "", label: "Keystroke", placeholder: "CTRL + SHIFT + K" }] }),
  item("advance-key", "Advance Keyboard Macro", "keyboard", "#2c3e50", {
    stepEditor: {
      addDefaults: { type: "down", command: "" },
      types: [
        { value: "down", label: "Key down" },
        { value: "up", label: "Key up" },
        { value: "delay", label: "Delay (ms)", number: true },
        { value: "type", label: "Type text" },
      ],
    },
  }),
  item("mouse-ctrl", "Mouse Control", "mouse", "#2c3e50", {
    fields: [
      { key: "action", kind: "select", label: "Action", options: opts([["move", "Move cursor"], ["lclick", "Left click"], ["rclick", "Right click"]]) },
      { key: "x", kind: "number", label: "X", showIf: { key: "action", value: "move" } },
      { key: "y", kind: "number", label: "Y", showIf: { key: "action", value: "move" } },
    ],
  }),
  item("type", "Type Text", "font", "#16a085", { fields: [{ key: "", label: "Text", kind: "textarea" }] }),
  div, hdr("System"),
  item("url", "Open URL", "link", "#2980b9", { fields: [{ key: "", label: "URL", placeholder: "https://..." }] }),
  item("url-to-call", "URL to Call", "link", "#ff29df", {
    fields: [
      { key: "urlToCall", label: "URL to call", placeholder: "http://..." },
      { key: "commandAction", label: "Command action", kind: "textarea", placeholder: "optional, stored with the tile" },
    ],
  }),
  item("http-request", "HTTP Request", "paper-plane", "#009688", {
    fields: [
      { key: "method", kind: "select", label: "Metoda", options: sel(["GET", "POST", "PUT", "PATCH", "DELETE"]) },
      { key: "url", label: "URL", placeholder: "https://... ({{var:klucz}} podstawia zmienną)" },
      { key: "headers", kind: "textarea", label: "Nagłówki", placeholder: "po jednym na linię:\nAuthorization: Bearer ..." },
      { key: "bodyType", kind: "select", label: "Typ treści", options: opts([["none", "Brak"], ["json", "JSON"], ["form", "Formularz"], ["text", "Tekst"]]) },
      { key: "body", kind: "textarea", label: "Treść", placeholder: '{"on": true}' },
      { key: "timeout", kind: "number", label: "Limit czasu (s)", placeholder: "10" },
      { key: "ignoreCertErrors", kind: "select", label: "Ignoruj błędy certyfikatu", options: opts([["nie", "Nie"], ["tak", "Tak"]]) },
      { key: "responseVar", label: "Zapisz odpowiedź do zmiennej", placeholder: "np. lampState" },
      { key: "jsonPath", label: "Ścieżka JSON", placeholder: "np. /state lub data.temp (bez ścieżki: kod odpowiedzi)" },
    ],
  }),
  item("dir", "Open Folder", "folder", "#f39c12", { fields: [{ key: "", label: "Directory path" }] }),
  item("app", "Run Program", "cog", "#7f8c8d", { fields: [{ key: "", label: "Executable path" }], options: true }),
  item("file", "Open File", "file", "#7f8c8d", { fields: [{ key: "", label: "File path" }] }),
  item("si-cpu", "CPU Load (graph)", "microchip", "#8E44AD", { mode: "graph", init: "si-load-cpu", select: opts([["si-load-cpu", "Load (%)"]]) }),
  item("si-ram", "RAM Usage (graph)", "memory", "#8E44AD", { mode: "graph", init: "si-load-p-ram", select: opts([["si-load-p-ram", "Used (%)"], ["si-load-gb-ram", "Used (GB)"]]) }),
  item("screenshot", "Capture Screenshot", "camera", "#8e44ad", { fields: [{ key: "", label: "Save to folder" }] }),
  div, hdr("Multimedia"),
  item("vol", "Multimedia", "play", "#27ae60", {
    init: "play",
    select: opts([["play", "Play / Pause"], ["prev", "Prev"], ["next", "Next"], ["vol_up", "Increase Volume"], ["vol_down", "Decrease Volume"], ["vol_mute", "Mute"]]),
  }),
  item("speaker-device", "Set Audio Device", "volume-up", "#27ae60", { dual: true, fields: [{ key: "speaker", label: "Device", devices: "audio" }] }),
  item("speaker-volume", "Volume Control", "sliders-h", "#27ae60", { mode: "slider" }),
  item("play", "Play Audio", "play-circle", "#27ae60", { fields: [{ key: "", label: "Audio file path" }] }),
  div, hdr("Voicemeeter"),
  item("vm-set-strip", "Set Strip Parameter", "headphones", "#171A21", { fields: vmFields(VM_SET_STRIP, false, true) }),
  item("vm-toggle-strip", "Toggle Strip Parameter", "microphone-slash", "#171A21", { dual: true, fields: vmFields(VM_TOGGLE_STRIP, false, false) }),
  item("vm-increase-strip", "Increase Strip Parameter", "volume-up", "#171A21", { fields: vmFields(VM_SLIDER_STRIP, false, true) }),
  item("vm-decrease-strip", "Decrease Strip Parameter", "volume-down", "#171A21", { fields: vmFields(VM_SLIDER_STRIP, false, true) }),
  item("vm-set-bus", "Set Bus Parameter", "headphones", "#171A21", { fields: vmFields(VM_SET_BUS, true, true) }),
  item("vm-toggle-bus", "Toggle Bus Parameter", "volume-mute", "#171A21", { dual: true, fields: vmFields(VM_TOGGLE_BUS, true, false) }),
  item("vm-increase-bus", "Increase Bus Parameter", "volume-up", "#171A21", { fields: vmFields(VM_SLIDER_BUS, true, true) }),
  item("vm-decrease-bus", "Decrease Bus Parameter", "volume-down", "#171A21", { fields: vmFields(VM_SLIDER_BUS, true, true) }),
  item("vm-slider-bus", "Volume Slider (Bus)", "sliders-h", "#171A21", { mode: "slider", fields: vmFields(VM_SLIDER_BUS, true, false) }),
  item("vm-slider-strip", "Volume Slider (Strip)", "sliders-h", "#171A21", { mode: "slider", fields: vmFields(VM_SLIDER_STRIP, false, false) }),
  item("vm-restart", "Restart Audio Engine", "sync", "#171A21"),
  div, hdr("OBS Studio"),
  item("obs-scene", "Switch Scene", "video", "#2980b9", { dual: true, fields: [{ key: "scene", label: "Scene name", devices: "obs-scenes" }] }),
  item("obs-source", "Toggle Source", "photo-video", "#2980b9", { dual: true, fields: [{ key: "source", label: "Source name", devices: "obs-sources" }] }),
  item("obs-device-audio", "Toggle Audio Source", "volume-up", "#2980b9", { dual: true, fields: [{ key: "device", label: "Source name", devices: "obs-inputs" }] }),
  item("obs-filter", "Toggle Filter", "filter", "#2980b9", { dual: true, fields: [{ key: "filter", label: "Filter name", devices: "obs-filters" }, { key: "source", label: "Source (optional)", devices: "obs-inputs" }] }),
  item("obs-studio-mode", "Toggle Studio Mode", "columns", "#2980b9", { dual: true }),
  item("obs-record", "Toggle Record", "dot-circle", "#2980b9", { dual: true }),
  item("obs-stream", "Toggle Stream", "broadcast-tower", "#2980b9", { dual: true }),
  item("obs-replay-save", "Save Replay Buffer", "save", "#2980b9"),
  item("obs-audio-slider", "Audio Slider", "sliders-h", "#2980b9", { mode: "slider", fields: [{ key: "device", label: "Source name", devices: "obs-inputs" }] }),
  div, hdr("Streamlabs & XSplit"),
  item("slobs-scene", "SLOBS: Switch Scene", "video", "#3070b0", { dual: true, unavailable: UNAVAIL, fields: [{ key: "scene", label: "Scene name" }] }),
  item("slobs-source", "SLOBS: Toggle Source", "photo-video", "#3070b0", { dual: true, unavailable: UNAVAIL, fields: [{ key: "source", label: "Source name" }] }),
  item("slobs-device-audio", "SLOBS: Toggle Audio Source", "volume-up", "#3070b0", { dual: true, unavailable: UNAVAIL, fields: [{ key: "device", label: "Source name" }] }),
  item("xsplit-scene", "XSplit: Switch Scene", "video", "#2d7dd2", { dual: true, unavailable: UNAVAIL, fields: [{ key: "scene", label: "Scene name" }] }),
  div, hdr("Twitch"),
  item("twitch-slow", "Slow Mode", "hourglass-half", "#9146ff", { dual: true, unavailable: UNAVAIL }),
  item("twitch-follow-only", "Followers-Only Mode", "user-plus", "#9146ff", { dual: true, unavailable: UNAVAIL }),
  item("twitch-subs-only", "Subs-Only Mode", "star", "#9146ff", { dual: true, unavailable: UNAVAIL }),
  item("twitch-emote-only", "Emote-Only Mode", "smile", "#9146ff", { dual: true, unavailable: UNAVAIL }),
  div, hdr("AI dev work"),
  item("ai-plan-limits", "AI Plan Limits (display)", "tachometer-alt", "#171A21", { mode: "status" }),
  item("ai-agent-status", "Agent Progress (display)", "robot", "#171A21", { mode: "status" }),
  item("ai-tokens-today", "AI Tokens Today (graph)", "coins", "#171A21", { mode: "graph" }),
  item("ai-tokens-hour", "AI Tokens Per Hour (graph)", "clock", "#171A21", { mode: "graph" }),
  div, hdr("Spotify"),
  item("spotify-playback", "Playback (Play / Next / Vol)", "play", "#1DB954", {
    select: opts([["play", "Play / Pause"], ["next", "Next"], ["prev", "Previous"], ["vol_up", "Increase Volume"], ["vol_down", "Decrease Volume"], ["vol_mute", "Mute"]]),
  }),
  item("spotify-shuffle", "Shuffle", "random", "#1DB954", { dual: true }),
  item("spotify-repeat", "Repeat", "repeat", "#1DB954", { dual: true }),
  item("spotify-like", "Like Current Track", "heart", "#1DB954", { dual: true }),
  item("spotify-add", "Add Track to Playlist", "plus", "#1DB954", { fields: [{ key: "playlist", label: "Playlist", devices: "spotify-playlists", placeholder: "playlist id or spotify:playlist:..." }] }),
  item("spotify-tracks", "Play Playlist / Album / Track", "record-vinyl", "#1DB954", { fields: [{ key: "uri", label: "URI", devices: "spotify-playlists", placeholder: "spotify:playlist:... (also album/track/artist)" }] }),
  item("spotify-device", "Transfer Playback to Device", "tv", "#1DB954", { fields: [{ key: "device", label: "Device", devices: "spotify", placeholder: "device name" }] }),
  item("spotify-volume", "Volume Control", "volume-up", "#1DB954", { mode: "slider" }),
  item("spotify-seek", "Seek", "clock", "#1DB954", { mode: "slider" }),
  item("spotify-now-playing", "Now Playing (display)", "music", "#1DB954", { mode: "status" }),
  div, hdr("Tools"),
  item("tool-clock", "Clock", "clock", "#34495e", {
    fields: [
      { key: "format", kind: "select", label: "Format", options: sel(["24h", "12h"]) },
      { key: "seconds", kind: "select", label: "Seconds", options: opts([["no", "Hide"], ["yes", "Show"]]) },
      { key: "date", kind: "select", label: "Date", options: opts([["no", "Hide"], ["yes", "Show"]]) },
      { key: "timezone", label: "Time zone", placeholder: "IANA zone, empty = device" },
    ],
  }),
  item("tool-timer", "Countdown Timer", "hourglass-half", "#34495e", {
    fields: [
      { key: "duration", label: "Duration (mm:ss)", placeholder: "05:00" },
      { key: "finish_action", kind: "select", label: "On finish", options: opts([["none", "Nothing"], ["play", "Play a sound"], ["board", "Switch board"]]) },
      { key: "sound_path", label: "Sound file path", showIf: { key: "finish_action", value: "play" } },
      { key: "board_id", kind: "number", label: "Board id", showIf: { key: "finish_action", value: "board" } },
    ],
  }),
  item("tool-stopwatch", "Stopwatch", "stopwatch", "#34495e"),
  item("tool-counter", "Counter", "calculator", "#34495e", {
    fields: [
      { key: "step", kind: "number", label: "Step", placeholder: "1" },
      { key: "start_value", kind: "number", label: "Start value", placeholder: "0" },
      { key: "label", label: "Label", placeholder: "Licznik" },
    ],
  }),
  item("pet", "Desk pet", "heart", "#1abc9c", { defaultSize: { w: 2, h: 2 } }),
  item("season-countdown", "Christmas countdown", "gifts", "#2f7d4a"),
  hdr("Multimedia (system)"),
  item("media-now-playing", "Teraz odtwarzane (wyświetlanie)", "music", "#8E44AD", { mode: "status" }),
  item("media-control", "Sterowanie multimediami", "play", "#8E44AD", {
    select: opts([["play-pause", "Play / Pause"], ["next", "Next"], ["previous", "Previous"], ["stop", "Stop"]]),
  }),
  item("media-seek", "Przewijanie utworu", "clock", "#8E44AD", { mode: "slider" }),
  div, hdr("Variables & Logic"),
  item("custom-value", "Variable Value (display)", "tag", "#171A21", { fields: [{ key: "", label: "Variable key", placeholder: "set by the Variables & Logic extension" }] }),
  div, hdr("Discord"),
  item("discord-voice-channel", "Discord: Join Voice Channel", "headphones", "#5865f2", { dual: true, fields: [{ key: "channel", label: "Channel id" }] }),
  item("discord-toggle-mute", "Discord: Toggle Mute", "microphone-slash", "#5865f2", { dual: true }),
  item("discord-toggle-deaf", "Discord: Toggle Deaf", "headphones", "#5865f2", { dual: true }),
  item("user-volume", "Discord: User Volume", "volume-up", "#5865f2", { mode: "slider", fields: [{ key: "user_id", label: "Discord user id" }] }),
  item("user-mute", "Discord: Mute User", "microphone-slash", "#5865f2", { dual: true, fields: [{ key: "user_id", label: "Discord user id" }] }),
];

export const STATE_BINDINGS = {
  "speaker-device": { watch: "speaker-device", key: "speaker" },
  "spotify-shuffle": { watch: "spotify-shuffle" },
  "spotify-repeat": { watch: "spotify-repeat-on" },
  "spotify-like": { watch: "spotify-liked" },
  "obs-scene": { watch: "obs-scene", cmd: "scene" },
  "obs-source": { watch: "obs-source", cmd: "source" },
  "obs-device-audio": { watch: "obs-device-audio", cmd: "device" },
  "obs-filter": { watch: "obs-filter", cmd: "filter" },
  "obs-studio-mode": { watch: "obs-studio-mode" },
  "obs-record": { watch: "obs-record" },
  "obs-stream": { watch: "obs-stream" },
  ...Object.fromEntries([
    "slobs-scene", "slobs-source", "slobs-device-audio", "xsplit-scene",
    "twitch-slow", "twitch-follow-only", "twitch-subs-only", "twitch-emote-only",
    "discord-voice-channel", "discord-toggle-mute", "discord-toggle-deaf", "user-mute",
    "vmod-voice", "vmod-hearmyself", "vmod-voicechanger", "vm-toggle-strip", "vm-toggle-bus",
  ].map((k) => [k, {}])),
};

export function vmStateKey(type, cmd) {
  let kind;
  if (type === "vm-toggle-strip" || type === "vm-slider-strip") kind = "strip";
  else if (type === "vm-toggle-bus" || type === "vm-slider-bus") kind = "bus";
  else return null;
  if (!cmd || typeof cmd !== "object") return null;
  const rawNum = cmd.number;
  if (rawNum === "" || rawNum == null || typeof rawNum === "boolean") return null;
  const n = Number(rawNum);
  const param = typeof cmd.param === "string" ? cmd.param.trim() : "";
  if (!Number.isInteger(n) || n < 0 || n > 32 || !/^[A-Za-z0-9._]+$/.test(param)) return null;
  return `vm-${kind}-${n}-${param}`;
}

export function stateActive(tile, cmd, customValues, typeMeta) {
  const binding = STATE_BINDINGS[tile.type];
  let value;
  if (tile.type === "vol") {
    if (tile.command !== "vol_mute") return null;
    value = customValues["speaker-muted"];
  } else if (tile.type === "spotify-playback") {
    if (tile.command !== "play") return null;
    value = customValues["spotify-playing"];
  } else if (tile.type === "user-mute") {
    const uid = String(cmd?.user_id ?? "").trim();
    if (!uid) return null;
    value = customValues[`user-mute_${uid}`];
  } else if (tile.type === "vm-toggle-strip" || tile.type === "vm-toggle-bus") {
    const key = vmStateKey(tile.type, cmd);
    if (!key) return null;
    value = customValues[key];
  } else if (binding?.watch) {
    value = customValues[binding.watch];
  } else if (typeMeta?.[tile.type]?.mode === "custom-value") {
    value = customValues[tile.type];
  } else {
    return null;
  }
  const cmdValue = cmd[binding?.cmd || binding?.key];
  if (typeof value === "boolean") return value;
  if (value == null) return null;
  if (cmdValue !== undefined) {
    if (value === false || value === "") return null;
    if (Array.isArray(value)) return value.includes(cmdValue);
    return typeof value === "string" ? value === cmdValue : Boolean(value);
  }
  return typeof value === "string" && (value === "ON" || value === "1");
}

export const CELL_W = 96;
export const ROW_H = 100;
export const MAX_BOARD_DIM = 32;

export const clamp = (v, min, max) => Math.min(max, Math.max(min, v));

export function tileIconScale(w, h) {
  return Math.min(1.6, 1 + 0.25 * (Math.max(1, Number(w) || 1) - 1) + 0.25 * (Math.max(1, Number(h) || 1) - 1));
}

export function boardDim(value, fallback) {
  const n = Math.trunc(Number(value));
  return Number.isFinite(n) ? clamp(n, 1, MAX_BOARD_DIM) : fallback;
}

export function statusProgressAt(progress, receivedAtMs, nowMs) {
  if (!progress || typeof progress !== "object") return null;
  const pos = Number(progress.position_ms), dur = Number(progress.duration_ms);
  if (!Number.isFinite(pos) || !Number.isFinite(dur) || dur <= 0) return null;
  const base = clamp(pos, 0, dur);
  return progress.playing === true ? Math.min(dur, base + Math.max(0, nowMs - receivedAtMs)) : base;
}

export function mmss(ms) {
  const s = Math.max(0, Math.round(ms / 1000));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

export function parsePlanWindows(options) {
  const m = String(options || "").match(/(?:^|;)windows:([^;]*)/);
  const want = m ? m[1].split(",").map((s) => s.trim()).filter(Boolean) : null;
  return { five: !want || want.includes("5h"), week: !want || want.includes("week") };
}

export function setPlanWindows(options, windows) {
  const rest = String(options || "").replace(/(^|;)windows:[^;]*/g, "").replace(/^;+|;+$/g, "").replace(/;;+/g, ";");
  const token = `windows:${[windows.five && "5h", windows.week && "week"].filter(Boolean).join(",")}`;
  return rest ? `${rest};${token}` : token;
}
