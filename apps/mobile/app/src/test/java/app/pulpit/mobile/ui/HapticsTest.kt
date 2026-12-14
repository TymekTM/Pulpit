package app.pulpit.mobile.ui

import org.junit.Assert.*
import org.junit.Test

class HapticsTest {
    @Test
    fun intensityAndConfigParsing() {
        for ((s, exp) in listOf(
            "Lekkie" to HapticIntensity.Light, "lekkie" to HapticIntensity.Light, "Light" to HapticIntensity.Light,
            "Normalne" to HapticIntensity.Normal, "normalne" to HapticIntensity.Normal, "Normal" to HapticIntensity.Normal,
            "Mocne" to HapticIntensity.Strong, "mocne" to HapticIntensity.Strong, "Strong" to HapticIntensity.Strong,
            null to HapticIntensity.Normal, "" to HapticIntensity.Normal, "unknown" to HapticIntensity.Normal,
        )) assertEquals(exp, HapticIntensity.fromString(s))
        assertEquals(HapticIntensity.Strong, HapticIntensity.fromString("invalid", HapticIntensity.Strong))

        assertEquals(HapticConfig(true, HapticIntensity.Strong), HapticConfig.fromPreferences(true, "Mocne"))
        assertEquals(HapticConfig(false, HapticIntensity.Light), HapticConfig.fromPreferences(false, "lekkie"))
        assertEquals(HapticConfig(true, HapticIntensity.Normal), HapticConfig.fromPreferences(null, null))
    }

    @Test
    fun vibrationParamsScaleAndConstantsResolve() {
        for (kind in HapticKind.entries) {
            val (ld, la) = fallbackVibrationParams(kind, HapticIntensity.Light)
            val (nd, na) = fallbackVibrationParams(kind, HapticIntensity.Normal)
            val (sd, sa) = fallbackVibrationParams(kind, HapticIntensity.Strong)
            assertTrue(ld < nd && nd < sd)
            assertTrue(la in 1..255 && na in 1..255 && sa in 1..255 && la < na && na < sa)
            for (intensity in HapticIntensity.entries) assertNotNull(resolveHapticFeedbackConstant(kind, intensity))
        }
        assertTrue(fallbackVibrationParams(HapticKind.Heavy, HapticIntensity.Normal).first > fallbackVibrationParams(HapticKind.Click, HapticIntensity.Normal).first)
        assertTrue(fallbackVibrationParams(HapticKind.SliderTick, HapticIntensity.Light).first <= fallbackVibrationParams(HapticKind.Click, HapticIntensity.Light).first)
    }
}
