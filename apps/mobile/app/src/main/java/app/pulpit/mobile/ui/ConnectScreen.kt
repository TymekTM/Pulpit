package app.pulpit.mobile.ui

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.*
import app.pulpit.mobile.R
import app.pulpit.mobile.net.*
import app.pulpit.mobile.state.PulpitViewModel
import java.util.Calendar

fun shutdownGreeting(hour: Int) = if (hour >= 21 || hour < 6) R.string.main_goodnight else R.string.main_goodbye

@Composable
fun ShutdownScreen(onTap: () -> Unit) {
    val titleRes = remember { shutdownGreeting(Calendar.getInstance().get(Calendar.HOUR_OF_DAY)) }
    Column(
        Modifier.fillMaxSize().background(Color.Black).pointerInput(Unit) { detectTapGestures { onTap() } },
        Arrangement.Center, Alignment.CenterHorizontally,
    ) {
        Text(stringResource(titleRes), style = MaterialTheme.typography.headlineLarge, color = Color.White)
        Text(stringResource(R.string.main_shutdown_hint), style = MaterialTheme.typography.bodySmall, color = Color.White.copy(alpha = 0.6f))
    }
}

@Composable
fun ConnectScreen(vm: PulpitViewModel) {
    val cfg by vm.config.collectAsState(); val conn by vm.connState.collectAsState()
    val pairReq by vm.pairRequest.collectAsState(); val hapticConfig by vm.hapticConfig.collectAsState()
    val context = LocalContext.current
    var host by remember(cfg.host) { mutableStateOf(cfg.host) }
    var port by remember(cfg.port) { mutableStateOf(cfg.port.toString()) }
    var name by remember(cfg.name) { mutableStateOf(cfg.name) }
    var pairCode by remember { mutableStateOf("") }
    var addrErr by remember { mutableStateOf<AddressError?>(null) }
    val paired = !cfg.token.isNullOrBlank()
    var autoMode by remember { mutableStateOf(true) }
    val discovered = remember { mutableStateListOf<DiscoveredDesktop>() }

    DisposableEffect(autoMode, paired) {
        val nsd = if (autoMode && !paired) NsdDiscovery(context) { f ->
            if (discovered.none { it.host == f.host && it.port == f.port }) discovered.add(f)
        }.also { it.start() } else null
        onDispose { nsd?.stop() }
    }

    val form: @Composable () -> Unit = {
        Column(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(20.dp)).background(PulpitColors.tile)
                .border(1.dp, Color.White.copy(alpha = 0.05f), RoundedCornerShape(20.dp)).padding(24.dp),
        ) {
            SectionLabel(stringResource(R.string.connect_section_desktop))
            RoundedField(host, { host = it }, R.string.main_field_host, Modifier.fillMaxWidth())
            Row(Modifier.fillMaxWidth().padding(top = 10.dp)) {
                RoundedField(port, { port = it.filter(Char::isDigit).take(5) }, R.string.main_field_port, Modifier.weight(1f), KeyboardType.Number)
                RoundedField(name, { name = it }, R.string.main_field_device_name, Modifier.weight(1.4f).padding(start = 10.dp))
            }

            if (paired) {
                InfoBanner(Icons.Rounded.Link, PulpitColors.accent, PulpitColors.accentSoft, stringResource(R.string.main_paired_hint), PulpitColors.ink, Modifier.padding(top = 16.dp))
                val pm = context.getSystemService(PowerManager::class.java); val pkg = context.packageName
                Row(Modifier.padding(top = 4.dp), Arrangement.spacedBy(4.dp)) {
                    if (pm != null && !pm.isIgnoringBatteryOptimizations(pkg)) {
                        ActionTextButton(stringResource(R.string.main_battery_whitelist)) {
                            runCatching { context.startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$pkg")).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
                        }
                    }
                    ActionTextButton(stringResource(R.string.main_forget_pairing)) { vm.forgetPairing() }
                }
            } else {
                SectionLabel(stringResource(R.string.connect_section_pairing), Modifier.padding(top = 22.dp))
                Segmented(listOf(stringResource(R.string.pair_mode_auto), stringResource(R.string.pair_mode_manual)), if (autoMode) 0 else 1) { autoMode = it == 0 }
                if (autoMode) AutoPairingSection(pairReq, discovered, vm::cancelPairRequest) { vm.startPairRequest(it.host, it.port, name.ifBlank { Build.MODEL }) }
                else {
                    RoundedField(pairCode, { pairCode = it.uppercase().filter(Char::isLetterOrDigit).take(8) }, R.string.pair_code_field, Modifier.fillMaxWidth().padding(top = 14.dp))
                    ActionTextButton(stringResource(R.string.pair_usb_button)) { host = "127.0.0.1" }
                    Text(stringResource(R.string.pair_usb_command), style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace), color = PulpitColors.ink3, modifier = Modifier.padding(start = 12.dp))
                }
            }

            when (val c = conn) {
                is ConnState.Connecting -> Row(Modifier.padding(top = 18.dp), Arrangement.spacedBy(14.dp), Alignment.CenterVertically) {
                    RingSpinner(); Text(stringResource(R.string.main_connecting_to, cfg.host, cfg.port), color = PulpitColors.ink2, style = MaterialTheme.typography.bodyMedium)
                }
                is ConnState.Failed -> ErrorBanner(failedText(c))
                else -> {}
            }
            addrErr?.let { e -> ErrorBanner(e.resArg()?.let { stringResource(e.resId(), it) } ?: stringResource(e.resId())) }

            if (paired || !autoMode) {
                Button(
                    onClick = {
                        val portNum = port.toIntOrNull() ?: 0
                        addrErr = addressError(host.trim(), portNum)
                        if (addrErr != null) return@Button
                        vm.saveConfig(cfg.copy(host = host.trim(), port = portNum, name = name.trim()))
                        if (paired) vm.connect() else vm.connectWithPairCode(pairCode)
                    },
                    shape = RoundedCornerShape(14.dp), contentPadding = PaddingValues(vertical = 14.dp),
                    modifier = Modifier.padding(top = 20.dp).fillMaxWidth(),
                ) { Text(stringResource(if (paired) R.string.main_connect else R.string.main_pair), style = MaterialTheme.typography.titleSmall) }
            }
        }
    }

    val haptics: @Composable () -> Unit = { HapticsSettings(hapticConfig, vm::setHapticsEnabled, vm::setHapticIntensity, Modifier.padding(top = 14.dp)) }
    BoxWithConstraints(Modifier.fillMaxSize().background(PulpitColors.bg)) {
        val wide = maxWidth >= 720.dp
        Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(if (wide) 48.dp else 20.dp, 32.dp), Arrangement.Center, Alignment.CenterHorizontally) {
            if (wide) Row(Modifier.widthIn(max = 1040.dp).fillMaxWidth(), Arrangement.spacedBy(56.dp), Alignment.CenterVertically) {
                BrandColumn(paired, Modifier.weight(0.85f)); Column(Modifier.weight(1f)) { form(); haptics() }
            } else Column(Modifier.widthIn(max = 560.dp).fillMaxWidth()) {
                BrandColumn(paired, Modifier.padding(bottom = 24.dp)); form(); haptics()
            }
        }
    }
}

@Composable
private fun AutoPairingSection(waiting: PulpitViewModel.PairRequestUi?, discovered: List<DiscoveredDesktop>, onCancel: () -> Unit, onPick: (DiscoveredDesktop) -> Unit) = when {
    waiting != null -> Column(
        Modifier.padding(top = 14.dp).fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(PulpitColors.well).padding(16.dp, 18.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(waiting.code, style = MaterialTheme.typography.displayMedium.copy(fontWeight = FontWeight.SemiBold, letterSpacing = 8.sp), color = PulpitColors.ink)
        Text(stringResource(R.string.pair_confirm_match), color = PulpitColors.ink2, style = MaterialTheme.typography.bodyMedium, textAlign = TextAlign.Center, modifier = Modifier.padding(top = 6.dp))
        OutlinedButton(onClick = onCancel, shape = RoundedCornerShape(12.dp), modifier = Modifier.padding(top = 12.dp)) { Text(stringResource(R.string.pair_cancel)) }
    }
    discovered.isEmpty() -> InfoBanner(Icons.Rounded.WifiFind, PulpitColors.ink3, PulpitColors.well, stringResource(R.string.pair_searching), PulpitColors.ink2, Modifier.padding(top = 14.dp), 22.dp, 14.dp, 16.dp)
    else -> Column(Modifier.padding(top = 14.dp), Arrangement.spacedBy(8.dp)) {
        discovered.forEach { d ->
            Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(PulpitColors.tile2).clickable { onPick(d) }.padding(14.dp, 12.dp), verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.size(38.dp).clip(RoundedCornerShape(10.dp)).background(PulpitColors.accentSoft), Alignment.Center) {
                    Icon(Icons.Rounded.Computer, null, tint = PulpitColors.accent, modifier = Modifier.size(20.dp))
                }
                Column(Modifier.weight(1f).padding(start = 14.dp)) {
                    Text(d.name, style = MaterialTheme.typography.titleSmall, color = PulpitColors.ink, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text("${d.host}:${d.port}", style = MaterialTheme.typography.bodySmall, color = PulpitColors.ink3)
                }
                Icon(Icons.Rounded.ChevronRight, null, tint = PulpitColors.ink3)
            }
        }
    }
}

@Composable private fun ErrorBanner(text: String) =
    InfoBanner(Icons.Rounded.ErrorOutline, MaterialTheme.colorScheme.error, Color(0x24E74C3C), text, MaterialTheme.colorScheme.error, Modifier.padding(top = 14.dp))

@Composable
private fun InfoBanner(icon: ImageVector, tint: Color, bg: Color, text: String, textColor: Color, modifier: Modifier = Modifier, iconSize: Dp = 18.dp, radius: Dp = 12.dp, padV: Dp = 10.dp) =
    Row(modifier.fillMaxWidth().clip(RoundedCornerShape(radius)).background(bg).padding(14.dp, padV), Arrangement.spacedBy(10.dp), Alignment.CenterVertically) {
        Icon(icon, null, tint = tint, modifier = Modifier.size(iconSize)); Text(text, color = textColor, style = MaterialTheme.typography.bodyMedium)
    }

@Composable
private fun RoundedField(value: String, onChange: (String) -> Unit, labelRes: Int, modifier: Modifier, keyboardType: KeyboardType = KeyboardType.Text) =
    OutlinedTextField(value, onChange, modifier, singleLine = true, label = { Text(stringResource(labelRes)) }, shape = RoundedCornerShape(12.dp), keyboardOptions = KeyboardOptions(keyboardType = keyboardType))

@Composable
private fun BrandColumn(paired: Boolean, modifier: Modifier = Modifier) = Column(modifier) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Image(painterResource(R.drawable.pulpit_glyph), null, Modifier.size(40.dp))
        Text(stringResource(R.string.app_name), style = MaterialTheme.typography.headlineMedium, color = PulpitColors.ink, modifier = Modifier.padding(start = 14.dp))
    }
    Text(stringResource(R.string.main_connect_subtitle), style = MaterialTheme.typography.bodyLarge, color = PulpitColors.ink2, modifier = Modifier.padding(top = 10.dp))
    if (!paired) Column(Modifier.padding(top = 28.dp), Arrangement.spacedBy(14.dp)) {
        listOf(R.string.connect_step_open, R.string.connect_step_pick, R.string.connect_step_confirm).forEachIndexed { i, res ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.size(28.dp).clip(CircleShape).background(PulpitColors.tile2), Alignment.Center) { Text("${i + 1}", style = MaterialTheme.typography.labelLarge, color = PulpitColors.accent) }
                Text(stringResource(res), style = MaterialTheme.typography.bodyMedium, color = PulpitColors.ink2, modifier = Modifier.padding(start = 14.dp))
            }
        }
    }
}

@Composable private fun SectionLabel(text: String, modifier: Modifier = Modifier) =
    Text(text.uppercase(), style = MaterialTheme.typography.labelSmall.copy(letterSpacing = 1.2.sp), color = PulpitColors.ink3, modifier = modifier.padding(bottom = 10.dp))

@Composable
private fun Segmented(options: List<String>, selected: Int, onSelect: (Int) -> Unit) =
    Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(PulpitColors.well).padding(4.dp), Arrangement.spacedBy(4.dp)) {
        options.forEachIndexed { i, label ->
            val on = i == selected
            Box(Modifier.weight(1f).clip(RoundedCornerShape(9.dp)).background(if (on) PulpitColors.tile2 else Color.Transparent).clickable { onSelect(i) }.padding(vertical = 10.dp), Alignment.Center) {
                Text(label, style = MaterialTheme.typography.labelLarge, color = if (on) PulpitColors.ink else PulpitColors.ink3)
            }
        }
    }

@Composable private fun ActionTextButton(text: String, onClick: () -> Unit) = TextButton(onClick) { Text(text, color = PulpitColors.ink2, style = MaterialTheme.typography.labelLarge) }
@Composable private fun failedText(failed: ConnState.Failed) = failed.reasonRes?.let { res -> failed.reasonResArg?.let { stringResource(res, it) } ?: stringResource(res) } ?: failed.reason

@Composable
fun HapticsSettings(config: HapticConfig, onEnabledChange: (Boolean) -> Unit, onIntensityChange: (HapticIntensity) -> Unit, modifier: Modifier = Modifier) {
    val haptics = LocalHaptics.current
    Column(modifier.fillMaxWidth().clip(RoundedCornerShape(20.dp)).background(PulpitColors.tile).padding(24.dp, 18.dp)) {
        Row(Modifier.fillMaxWidth(), Arrangement.SpaceBetween, Alignment.CenterVertically) {
            Column {
                Text(stringResource(R.string.main_haptics_title), style = MaterialTheme.typography.titleSmall, color = PulpitColors.ink)
                Text(if (config.enabled) stringResource(R.string.main_haptics_on, stringResource(config.intensity.labelRes)) else stringResource(R.string.main_haptics_off), style = MaterialTheme.typography.bodySmall, color = PulpitColors.ink3)
            }
            Switch(config.enabled, { onEnabledChange(it); if (it) haptics.click() })
        }
        if (config.enabled) Row(Modifier.fillMaxWidth().padding(top = 8.dp), Arrangement.spacedBy(8.dp)) {
            HapticIntensity.entries.forEach { intensity ->
                val onClick = { onIntensityChange(intensity); haptics.click() }
                val label: @Composable RowScope.() -> Unit = { Text(stringResource(intensity.labelRes), style = MaterialTheme.typography.labelMedium) }
                if (config.intensity == intensity) Button(onClick, Modifier.weight(1f), content = label) else OutlinedButton(onClick, Modifier.weight(1f), content = label)
            }
        }
    }
}
