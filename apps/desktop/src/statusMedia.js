import { ref } from "vue";
import { api } from "./api";

export const windowVisible = ref(typeof document === "undefined" || !document.hidden);
if (typeof document !== "undefined") document.addEventListener("visibilitychange", () => { windowVisible.value = !document.hidden; });

const artUrlCache = new Map(), artFailedAt = new Map(), artPending = new Map(), receivedAt = new WeakMap();

function rememberArt(hash, url) {
  artUrlCache.delete(hash);
  artUrlCache.set(hash, url);
  while (artUrlCache.size > 32) artUrlCache.delete(artUrlCache.keys().next().value);
}

export function resolveStatusArt(hash, done) {
  if (!hash) { done(null); return; }
  const cached = artUrlCache.get(hash);
  if (cached !== undefined) { rememberArt(hash, cached); done(cached); return; }
  const failedAt = artFailedAt.get(hash);
  if (failedAt !== undefined && Date.now() - failedAt < 10_000) { done(null); return; }
  let pending = artPending.get(hash);
  if (!pending) {
    artFailedAt.delete(hash);
    pending = api.assetDataUrl(hash)
      .then((url) => { if (!url) throw new Error("empty asset data url"); artFailedAt.delete(hash); rememberArt(hash, url); return url; })
      .catch(() => { artFailedAt.set(hash, Date.now()); return null; })
      .finally(() => artPending.delete(hash));
    artPending.set(hash, pending);
  }
  pending.then(done);
}

export function payloadReceivedAt(payload) {
  let at = receivedAt.get(payload);
  if (at === undefined) { at = Date.now(); receivedAt.set(payload, at); }
  return at;
}
