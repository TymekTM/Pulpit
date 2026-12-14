<script setup>
import { computed, onMounted, onUnmounted, ref } from "vue";
import { open } from "@tauri-apps/plugin-dialog";
import { api } from "../../api";
import { ask } from "../../confirm";
import { t } from "../../i18n";

const props = defineProps({ status: { type: Object, required: true } });
const runningPort = computed(() => props.status.port || 8500);

const lanAddresses = ref([]), activeAddress = ref(0), lanLoading = ref(false);
async function refreshLan() {
  lanLoading.value = true;
  try { lanAddresses.value = (await api.listLanAddresses()) || []; } catch { lanAddresses.value = []; }
  finally { if (activeAddress.value >= lanAddresses.value.length) activeAddress.value = 0; lanLoading.value = false; }
}

const storedPort = ref(null), portLocked = ref(false), editingPort = ref(false), portDraft = ref(""), portError = ref(""), portBusy = ref(false);
const portPending = computed(() => (storedPort.value && storedPort.value !== runningPort.value ? storedPort.value : null));
function editPort() { portDraft.value = String(storedPort.value ?? runningPort.value); portError.value = ""; editingPort.value = true; }
async function savePort() {
  const s = String(portDraft.value).trim(), v = Number(s);
  if (!s || !Number.isInteger(v) || v < 1024 || v > 65535) { portError.value = t("The port must be a number between 1024 and 65535."); return; }
  portBusy.value = true;
  try { await api.setServerPort(v); storedPort.value = v; portError.value = ""; editingPort.value = false; }
  catch (e) { portError.value = e ? String(e) : t("Could not save the port."); }
  finally { portBusy.value = false; }
}

const pairingOffer = ref(null), pairingBusy = ref(false), pairingLeft = ref(0), pairingError = ref("");
let pairingTimer = null;
const stopPairingClock = () => { clearInterval(pairingTimer); pairingTimer = null; };
async function generatePairing() {
  pairingBusy.value = true; pairingError.value = "";
  try {
    pairingOffer.value = await api.createPairingCode();
    pairingLeft.value = pairingOffer.value.expires_in_secs;
    stopPairingClock();
    pairingTimer = setInterval(() => { if (--pairingLeft.value <= 0) { pairingOffer.value = null; stopPairingClock(); } }, 1000);
  } catch (e) { pairingError.value = e ? String(e) : t("Could not generate a pairing code."); }
  finally { pairingBusy.value = false; }
}
const pairingClock = computed(() => { const s = Math.max(0, pairingLeft.value); return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`; });

const devices = ref([]), devicesBusy = ref(false), revokeError = ref("");
let devicePoll = null;
const refreshDevices = () => api.listDevices().then((l) => (devices.value = l || [])).catch(() => (devices.value = []));

async function revokeDevice(device) {
  revokeError.value = "";
  const ok = await ask(
    t("The device's token will be removed and its connection closed immediately. The tablet only comes back through a new pairing."),
    { title: t("Revoke trust for {name}?", { name: device.name }), kind: "warning", okLabel: t("Revoke"), cancelLabel: t("Cancel") },
  );
  if (!ok) return;
  devicesBusy.value = true;
  try { await api.revokeDevice(device.id); }
  catch (e) { revokeError.value = e ? String(e) : t("Could not revoke the device."); }
  finally { devicesBusy.value = false; }
  refreshDevices();
}

function lastSeenLabel(unixSecs) {
  if (!unixSecs) return t("never");
  const diff = Math.max(0, Date.now() / 1000 - unixSecs);
  if (diff < 90) return t("now");
  if (diff < 3600) return t("{n} min ago", { n: Math.floor(diff / 60) });
  if (diff < 48 * 3600) return t("{n} h ago", { n: Math.floor(diff / 3600) });
  return new Date(unixSecs * 1000).toLocaleDateString();
}

const adbList = ref([]), adbLoaded = ref(false), adbMissing = ref(""), adbBusy = ref(false), adbNote = ref(""), adbNoteBad = ref(false);
const readyAdbDevices = computed(() => adbList.value.filter((d) => d.endsWith("(device)")));

async function refreshAdb() {
  adbBusy.value = true;
  try { adbList.value = (await api.adbDevices()) || []; adbMissing.value = ""; }
  catch (e) { adbList.value = []; adbMissing.value = e ? String(e) : "adb"; }
  finally { adbLoaded.value = true; adbBusy.value = false; }
}

async function runAdbOp(msg, fn) {
  adbBusy.value = true; adbNote.value = msg; adbNoteBad.value = false;
  try { adbNote.value = (await fn()) || t("Done."); }
  catch (e) { adbNote.value = String(e); adbNoteBad.value = true; }
  finally { adbBusy.value = false; }
  refreshAdb();
}

async function installApk() {
  const path = await open({ multiple: false, filters: [{ name: "APK", extensions: ["apk"] }] });
  if (path) await runAdbOp(t("Installing (app data is kept)..."), () => api.adbInstallApk(String(path)));
}
const updateTablet = () => runAdbOp(t("Downloading the APK from GitHub and installing it on the tablet..."), () => api.installTabletUpdate());

onMounted(async () => {
  try {
    const s = await api.getSettings();
    storedPort.value = Number(s?.port) || null;
    portLocked.value = Boolean(s?.port_locked);
  } catch {}
  refreshLan(); refreshDevices(); refreshAdb();
  devicePoll = setInterval(refreshDevices, 4000);
});
onUnmounted(() => { stopPairingClock(); clearInterval(devicePoll); });
</script>

<template>
  <div class="page">
    <header class="page-head">
      <h2>{{ t("Tablets") }}</h2>
      <span v-if="!status.dbOk" class="chip bad">{{ t("server off") }}</span>
      <span v-else class="chip" :class="status.clients ? 'ok' : ''">{{ t("connected: {n}", { n: status.clients || 0 }) }}</span>
    </header>
    <p class="lead">{{ t("Tablets connect to this computer over the local network. Both the Pulpit app and the original Deckboard app work.") }}</p>

    <div v-if="!status.dbOk" class="banner" role="alert">
      <i class="fas fa-exclamation-triangle" aria-hidden="true"></i>
      <span>{{ t("The server is not running - the database is locked or missing. Close the original Deckboard app and start Pulpit again.") }}</span>
    </div>

    <section class="group">
      <h3 class="group-title">{{ t("Address") }}</h3>
      <div class="card">
        <div class="card-body">
          <div v-if="lanAddresses.length" class="pair">
            <img class="qr" :src="lanAddresses[activeAddress]?.qr" :alt="t('QR code with the Pulpit address')" />
            <div class="addr-list">
              <button v-for="(a, i) in lanAddresses" :key="a.ipv4" class="addr" :class="{ sel: i === activeAddress }" @click="activeAddress = i">
                <span class="mono">{{ a.ipv4 }}:{{ runningPort }}</span><span class="addr-name">{{ a.name }}</span>
              </button>
              <p class="note">{{ t("The QR is for the original Deckboard app. In the Pulpit app pick this computer from the list or type the address.") }}</p>
              <button class="act ghost addr-refresh" :disabled="lanLoading" @click="refreshLan"><i class="fas fa-sync-alt" aria-hidden="true"></i> {{ t("Refresh") }}</button>
            </div>
          </div>
          <template v-else>
            <p class="empty">{{ t("Pulpit sees no local network - connect Wi-Fi or Ethernet and refresh.") }}</p>
            <button class="act" :disabled="lanLoading" @click="refreshLan"><i class="fas fa-sync-alt" aria-hidden="true"></i> {{ t("Refresh") }}</button>
          </template>
        </div>
        <div class="row">
          <div class="row-text">
            <span class="row-name">{{ t("Port") }}</span>
            <span v-if="portLocked" class="row-note">{{ t("Set by the PULPIT_PORT environment variable.") }}</span>
            <span v-else-if="portPending" class="row-note">{{ t("Port {port} is saved and takes effect after Pulpit restarts. Point the tablets at the new port.", { port: portPending }) }}</span>
            <span v-else class="row-note">{{ t("Change it only if 8500 is taken by another program.") }}</span>
          </div>
          <div class="row-ctl">
            <template v-if="editingPort">
              <input v-model="portDraft" class="field narrow mono" inputmode="numeric" autocomplete="off" :aria-label="t('New port')" @keyup.enter="savePort" />
              <button class="act accent" :disabled="portBusy" @click="savePort">{{ t("Save") }}</button>
              <button class="act ghost" @click="editingPort = false; portError = ''">{{ t("Cancel") }}</button>
            </template>
            <template v-else>
              <span class="mono">{{ runningPort }}</span>
              <button v-if="!portLocked" class="act" @click="editPort">{{ t("Change") }}</button>
            </template>
          </div>
        </div>
      </div>
      <p v-if="portError" class="err">{{ portError }}</p>
    </section>

    <section class="group">
      <h3 class="group-title">{{ t("Pair the Pulpit app") }}</h3>
      <div class="card">
        <div class="row top">
          <div class="row-text">
            <span class="row-name">{{ t("Pairing code") }}</span>
            <span class="row-note">{{ t("Usually not needed: on the tablet pick this computer from the list and confirm the code shown on both screens. If the tablet does not see the computer, generate a code and type it in on the tablet.") }}</span>
          </div>
          <div class="row-ctl">
            <button v-if="!pairingOffer" class="act primary" :disabled="pairingBusy || !status.dbOk" @click="generatePairing"><i class="fas fa-key" aria-hidden="true"></i> {{ t("Generate code") }}</button>
          </div>
        </div>
        <div v-if="pairingOffer" class="card-body">
          <div class="row-ctl">
            <span class="code">{{ pairingOffer.code }}</span>
            <span class="chip ok mono">{{ pairingClock }}</span>
            <button class="act ghost" :disabled="pairingBusy" @click="generatePairing">{{ t("New code") }}</button>
          </div>
          <p class="note">{{ t("Works once, for 5 minutes.") }}</p>
        </div>
      </div>
      <p v-if="pairingError" class="err">{{ pairingError }}</p>
    </section>

    <section class="group">
      <h3 class="group-title">{{ t("Trusted devices") }}</h3>
      <div class="card">
        <ul v-if="devices.length" class="list">
          <li v-for="d in devices" :key="d.id" class="list-item">
            <i class="fas fa-tablet-alt" aria-hidden="true"></i>
            <span class="list-main">
              <span class="list-name">{{ d.name }}</span>
              <span class="list-sub">{{ t("last seen: {time}", { time: lastSeenLabel(d.last_seen) }) }}</span>
            </span>
            <button class="act danger" :disabled="devicesBusy" @click="revokeDevice(d)">{{ t("Revoke") }}</button>
          </li>
        </ul>
        <p v-else class="empty">{{ t("No paired tablets yet. The original Deckboard app connects without pairing and is not listed here.") }}</p>
      </div>
      <p v-if="revokeError" class="err">{{ revokeError }}</p>
    </section>

    <section class="group">
      <h3 class="group-title">{{ t("Install over USB") }}</h3>
      <div class="card">
        <div class="row top">
          <div class="row-text">
            <span class="row-name">{{ t("Connected over USB") }}</span>
            <span v-if="!adbLoaded" class="row-note">{{ t("Checking...") }}</span>
            <span v-else-if="adbMissing" class="row-note">{{ t("adb is not available - install Android platform-tools and add it to PATH.") }}</span>
            <span v-else-if="adbList.length" class="row-note mono">{{ adbList.join(", ") }}</span>
            <span v-else class="row-note">{{ t("No tablet. Connect it with a cable and allow USB debugging.") }}</span>
          </div>
          <button class="act ghost" :disabled="adbBusy" @click="refreshAdb"><i class="fas fa-sync-alt" aria-hidden="true"></i> {{ t("Refresh") }}</button>
        </div>
        <div class="row">
          <div class="row-text">
            <span class="row-name">{{ t("Pulpit app on the tablet") }}</span>
            <span class="row-note">{{ t("Installs the latest release from GitHub, or an APK file you pick. Settings and pairing on the tablet are kept.") }}</span>
          </div>
          <div class="row-ctl">
            <button class="act" :disabled="adbBusy || !readyAdbDevices.length" @click="installApk">{{ t("APK file…") }}</button>
            <button class="act accent" :disabled="adbBusy || !readyAdbDevices.length" @click="updateTablet">{{ t("Install latest") }}</button>
          </div>
        </div>
      </div>
      <p v-if="adbNote" :class="adbNoteBad ? 'err' : 'note ok pre'">{{ adbNote }}</p>
    </section>
  </div>
</template>
