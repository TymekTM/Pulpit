const NAMED = {
  Enter: "ENTER", Tab: "TAB", Escape: "ESC", " ": "SPACE", Backspace: "BACKSPACE", Delete: "DELETE",
  Insert: "INSERT", Home: "HOME", End: "END", PageUp: "PAGEUP", PageDown: "PAGEDOWN",
  ArrowUp: "UP", ArrowDown: "DOWN", ArrowLeft: "LEFT", ArrowRight: "RIGHT", "+": "PLUS",
};
const MODIFIERS = new Set(["Control", "Shift", "Alt", "Meta", "AltGraph", "OS"]);

export function hotkeyFromEvent(e) {
  if (MODIFIERS.has(e.key)) return null;
  let key = NAMED[e.key];
  if (!key && /^F([1-9]|1\d|2[0-4])$/.test(e.key)) key = e.key;
  if (!key && /^Key[A-Z]$/.test(e.code || "")) key = e.code.slice(3);
  if (!key && /^Digit\d$/.test(e.code || "")) key = e.code.slice(5);
  if (!key && e.key?.length === 1) key = e.key.toUpperCase();
  if (!key) return null;
  return [e.ctrlKey && "CTRL", e.shiftKey && "SHIFT", e.altKey && "ALT", e.metaKey && "WIN", key].filter(Boolean).join(" + ");
}

export function hotkeyParts(value) {
  const raw = String(value || "").trim();
  if (!raw) return [];
  return raw === "+" ? ["+"] : raw.split("+").map((p) => p.trim().toUpperCase()).filter(Boolean);
}
