package app.pulpit.mobile.ui

import android.content.Context
import android.os.*
import android.provider.Settings
import android.view.HapticFeedbackConstants
import android.view.View
import androidx.compose.runtime.staticCompositionLocalOf
import app.pulpit.mobile.R

enum class HapticIntensity(val labelRes: Int, val amplitude: Int) {
    Light(R.string.main_haptic_light, 80),
    Normal(R.string.main_haptic_normal, 150),
    Strong(R.string.main_haptic_strong, 240);

    companion object {
        fun fromString(value: String?, default: HapticIntensity = Normal) = when (value?.lowercase()?.trim()) {
            "light", "lekkie" -> Light; "normal", "normalne" -> Normal; "strong", "mocne" -> Strong; else -> default
        }
    }
}

data class HapticConfig(val enabled: Boolean = true, val intensity: HapticIntensity = HapticIntensity.Normal) {
    companion object {
        const val PREF_KEY_ENABLED = "haptics_enabled"
        const val PREF_KEY_INTENSITY = "haptics_intensity"
        val DEFAULT = HapticConfig()
        fun fromPreferences(enabled: Boolean?, intensityStr: String?) =
            HapticConfig(enabled ?: true, HapticIntensity.fromString(intensityStr))
    }
}

enum class HapticKind(val durationsMs: LongArray) {
    Click(longArrayOf(8L, 12L, 20L)),
    ToggleFlip(longArrayOf(12L, 18L, 28L)),
    SliderTick(longArrayOf(5L, 8L, 12L)),
    Heavy(longArrayOf(25L, 40L, 65L)),
}

interface Haptics {
    fun perform(kind: HapticKind)
    fun click() = perform(HapticKind.Click)
    fun toggleFlip() = perform(HapticKind.ToggleFlip)
    fun sliderTick() = perform(HapticKind.SliderTick)
    fun heavy() = perform(HapticKind.Heavy)
}

object NoOpHaptics : Haptics { override fun perform(kind: HapticKind) {} }
val LocalHaptics = staticCompositionLocalOf<Haptics> { NoOpHaptics }

private val CLICK_CONSTANTS = intArrayOf(
    HapticFeedbackConstants.CLOCK_TICK, HapticFeedbackConstants.KEYBOARD_TAP, HapticFeedbackConstants.VIRTUAL_KEY,
)

fun resolveHapticFeedbackConstant(kind: HapticKind, intensity: HapticIntensity): Int? = when (kind) {
    HapticKind.Click -> CLICK_CONSTANTS[intensity.ordinal]
    HapticKind.ToggleFlip -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) HapticFeedbackConstants.CONFIRM else CLICK_CONSTANTS[intensity.ordinal]
    HapticKind.SliderTick -> if (intensity == HapticIntensity.Strong) HapticFeedbackConstants.KEYBOARD_TAP else HapticFeedbackConstants.CLOCK_TICK
    HapticKind.Heavy -> HapticFeedbackConstants.LONG_PRESS
}

fun fallbackVibrationParams(kind: HapticKind, intensity: HapticIntensity) =
    kind.durationsMs[intensity.ordinal] to intensity.amplitude

@Suppress("DEPRECATION")
fun isSystemHapticFeedbackEnabled(context: Context) = runCatching {
    Settings.System.getInt(context.contentResolver, Settings.System.HAPTIC_FEEDBACK_ENABLED, 1) != 0
}.getOrDefault(true)

internal const val SYSTEM_HAPTICS_CACHE_MS = 1_000L

class AndroidHaptics(
    private val viewProvider: () -> View?,
    private val context: Context,
    private val configProvider: () -> HapticConfig,
) : Haptics {
    @Suppress("DEPRECATION")
    private val vibrator by lazy { context.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator }
    private var systemOn = true
    private var lastReadAtMs = 0L
    private var readOnce = false

    private fun systemHapticsOn(): Boolean {
        val now = SystemClock.elapsedRealtime()
        if (!readOnce || now - lastReadAtMs >= SYSTEM_HAPTICS_CACHE_MS) {
            systemOn = isSystemHapticFeedbackEnabled(context); lastReadAtMs = now; readOnce = true
        }
        return systemOn
    }

    override fun perform(kind: HapticKind) {
        val cfg = configProvider()
        if (!cfg.enabled || !systemHapticsOn()) return
        val c = resolveHapticFeedbackConstant(kind, cfg.intensity)
        if (c != null && viewProvider()?.performHapticFeedback(c, HapticFeedbackConstants.FLAG_IGNORE_VIEW_SETTING) == true) return
        val vib = vibrator?.takeIf { it.hasVibrator() } ?: return
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val eff = when (kind) {
                    HapticKind.Click -> VibrationEffect.EFFECT_CLICK; HapticKind.ToggleFlip -> VibrationEffect.EFFECT_DOUBLE_CLICK
                    HapticKind.SliderTick -> VibrationEffect.EFFECT_TICK; HapticKind.Heavy -> VibrationEffect.EFFECT_HEAVY_CLICK
                }
                if (runCatching { vib.vibrate(VibrationEffect.createPredefined(eff)) }.isSuccess) return
            }
            val (dur, amp) = fallbackVibrationParams(kind, cfg.intensity)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                vib.vibrate(VibrationEffect.createOneShot(dur, if (vib.hasAmplitudeControl() && amp > 0) amp.coerceIn(1, 255) else VibrationEffect.DEFAULT_AMPLITUDE))
            } else @Suppress("DEPRECATION") vib.vibrate(dur)
        }
    }
}
