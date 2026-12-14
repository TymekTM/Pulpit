import { computed, ref } from "vue";
import { api } from "./api.js";

export const SEASONS = ["christmas", "halloween", "easter", "valentines"];
export const SEASON_MODES = ["auto", "off", ...SEASONS];
export const seasonMode = ref("auto");
export const season = ref("off");
export const seasonOn = computed(() => season.value !== "off");

export const normalizeSeason = (v) => (SEASONS.includes(v) ? v : "off");

export function applySeason(value) {
  const next = normalizeSeason(value);
  season.value = next;
  if (typeof document !== "undefined") {
    if (next === "off") delete document.documentElement.dataset.season;
    else document.documentElement.dataset.season = next;
  }
}

const applyPayload = (p) => { if (SEASON_MODES.includes(p?.mode)) seasonMode.value = p.mode; applySeason(p?.season); };
export const initSeason = () => api.getSeason().then(applyPayload, () => applySeason("off"));
export const setSeasonMode = async (mode) => applyPayload(await api.setSeason(mode));
export const prefersReducedMotion = () => typeof window !== "undefined" && typeof window.matchMedia === "function" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
