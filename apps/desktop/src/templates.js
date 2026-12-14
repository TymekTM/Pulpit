import { t } from "./i18n.js";

const PINE = "#1d2e25", GREEN = "#2f7d4a", RED = "#a8323a", GOLD = "#b8862b";
const tile = (x, y, w, h, fields) => ({ x, y, w, h, mode: "button", command: "", title: "", ...fields });

export const TEMPLATES = [{
  id: "christmas", label: "Christmas", icon: "tree",
  board: () => ({
    name: t("Christmas"), background: PINE, width: 6, height: 3,
    buttons: [
      tile(0, 0, 2, 2, { type: "season-countdown", color: GREEN, icon: "gifts" }),
      tile(2, 0, 2, 1, { type: "tool-clock", command: JSON.stringify({ format: "24h" }), color: RED, icon: "clock" }),
      tile(4, 0, 1, 1, { type: "vol", command: "vol_down", color: GOLD, icon: "volume-down", title: t("Quieter") }),
      tile(5, 0, 1, 1, { type: "vol", command: "vol_up", color: GOLD, icon: "volume-up", title: t("Louder") }),
      tile(2, 1, 1, 1, { type: "vol", command: "prev", color: GREEN, icon: "step-backward" }),
      tile(3, 1, 1, 1, { type: "vol", command: "play", color: RED, icon: "music", title: t("Carols") }),
      tile(4, 1, 1, 1, { type: "vol", command: "next", color: GREEN, icon: "step-forward" }),
      tile(5, 1, 1, 1, { type: "vol", command: "vol_mute", color: GOLD, icon: "volume-mute" }),
      tile(0, 2, 6, 1, { type: "speaker-volume", mode: "slider", color: PINE, icon: "sliders-h", title: t("Volume") }),
    ],
  }),
}];

export async function createFromTemplate(api, template) {
  const spec = template.board();
  const boardId = await api.createBoard(spec.name, spec.background, spec.width, spec.height);
  const buttons = [];
  try {
    for (const b of spec.buttons) {
      const id = await api.createButton(boardId, b.type, b.mode, b.x, b.y);
      const full = { ...b, id, board_id: boardId };
      await api.updateButton(full);
      buttons.push(full);
    }
  } catch (e) {
    await api.deleteBoard(boardId).catch(() => {});
    throw e;
  }
  return { id: boardId, name: spec.name, background: spec.background, width: spec.width, height: spec.height, buttons };
}
