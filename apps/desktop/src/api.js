import { invoke } from "@tauri-apps/api/core";
import { ref } from "vue";

export const vmDevicesState = ref({ strips: [], buses: [] });
export const vmSupported = ref(true);
let vmSupportProbed = false;

export function probeVmSupport() {
  if (vmSupportProbed) return;
  vmSupportProbed = true;
  invoke("vm_supported").then((s) => { vmSupported.value = s !== false; }).catch(() => {});
}
probeVmSupport();

const cmd = (name, ...keys) => (...args) =>
  keys.length ? invoke(name, Object.fromEntries(keys.map((k, i) => [k, args[i]]))) : invoke(name);

export const api = {
  serverStatus: cmd("server_status"),
  listBoards: cmd("list_boards"),
  createBoard: cmd("create_board", "name", "background", "width", "height"),
  updateBoard: cmd("update_board", "board"),
  deleteBoard: cmd("delete_board", "boardId"),
  reorderBoards: cmd("reorder_boards", "orderedIds"),
  createButton: cmd("create_button", "boardId", "kind", "mode", "x", "y"),
  updateButton: cmd("update_button", "button"),
  moveButton: cmd("move_button", "id", "boardId", "x", "y", "w", "h"),
  deleteButton: cmd("delete_button", "id", "boardId"),
  clearBoard: cmd("clear_board", "boardId"),
  execButton: cmd("exec_button", "id"),
  getPet: cmd("get_pet"),
  adoptPet: cmd("adopt_pet", "saved"),
  getVmState: cmd("get_vm_state"),
  execButtonGesture: cmd("exec_button_gesture", "id", "gesture"),
  execSlider: cmd("exec_slider", "id", "value"),
  getSettings: cmd("get_settings"),
  openDataDir: cmd("open_data_dir", "logs"),
  setHotkey: cmd("set_touch_mode_hotkey", "combo"),
  setServerPort: cmd("set_server_port", "port"),
  getAutostart: cmd("get_autostart"),
  setAutostart: cmd("set_autostart", "enable"),
  setStartMinimized: cmd("set_start_minimized", "enable"),
  setLang: cmd("set_lang", "lang", "locale"),
  getSeason: cmd("get_season"),
  setSeason: cmd("set_season", "mode"),
  readImageData: cmd("read_image_data", "path"),
  listKnownInputs: cmd("list_known_inputs"),
  listLanAddresses: cmd("list_lan_addresses"),
  createPairingCode: cmd("create_pairing_code"),
  listDevices: cmd("list_devices"),
  revokeDevice: cmd("revoke_device", "id"),
  resolveOperatorAsk: cmd("resolve_operator_ask", "id", "approved"),
  pendingOperatorAsk: cmd("pending_operator_ask"),
  takePendingTouchToggle: cmd("take_pending_touch_toggle"),
  adbDevices: cmd("adb_devices"),
  adbInstallApk: cmd("adb_install_apk", "path"),
  installTabletUpdate: cmd("install_tablet_update"),
  checkForUpdates: cmd("check_for_updates"),
  installUpdate: cmd("install_update"),
  listAudioDevices: cmd("list_audio_devices"),
  exportBoards: cmd("export_boards", "ids", "path"),
  importBoards: cmd("import_boards", "path"),
  aidevStatusConfig: cmd("aidev_status_config"),
  setAidevStatusConfig: cmd("set_aidev_status_config", "show", "summary", "rowStyle"),
  spotifyStatus: cmd("spotify_status"),
  spotifySetClientId: cmd("spotify_set_client_id", "clientId"),
  spotifyLogin: cmd("spotify_login"),
  spotifyLogout: cmd("spotify_logout"),
  spotifyPlaylists: cmd("spotify_playlists"),
  spotifyDevices: cmd("spotify_devices"),
  mediaSessions: cmd("media_sessions"),
  obsStatus: cmd("obs_status"),
  obsApplyConfig: cmd("obs_apply_config", "enabled", "host", "port", "password"),
  obsTestConnection: cmd("obs_test_connection", "host", "port", "password"),
  obsChoices: cmd("obs_choices"),
  assetDataUrl: cmd("asset_data_url", "hash"),
  discordStatus: cmd("discord_status"),
  discordSaveConfig: cmd("discord_save_config", "clientId", "clientSecret"),
  discordAuthorize: cmd("discord_authorize"),
  discordDisconnect: cmd("discord_disconnect"),
  vmStatus: cmd("vm_status"),
  vmSetDllOverride: cmd("vm_set_dll_override", "path"),
  vmReconnect: cmd("vm_reconnect"),
  vmRun: cmd("vm_run", "vmType"),
  vmDevices: cmd("vm_devices"),
};

export async function refreshVmDevices() {
  try { vmDevicesState.value = (await api.vmDevices()) || { strips: [], buses: [] }; }
  catch { vmDevicesState.value = { strips: [], buses: [] }; }
}
