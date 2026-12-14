package app.pulpit.mobile.ui

import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.*
import androidx.compose.ui.unit.sp
import app.pulpit.mobile.R

object DeckColors {
    val background = Color(0xFF12171B); val boardBg = Color(0xFF171C21)
    val tileFallback = Color(0xFF34495E); val accent = Color(0xFF1ABC9C)
}

object PulpitColors {
    val bg = Color(0xFF12171B); val ground = Color(0xFF171C21); val tile = Color(0xFF222A31)
    val tile2 = Color(0xFF2C353E); val lift = Color(0xFF3A4753); val line = Color(0xFF252F38)
    val well = Color(0xFF13181C); val ink = Color(0xFFECF0F1); val ink2 = Color(0xFFA3B0B8)
    val ink3 = Color(0xFF8B97A1); val accent = Color(0xFF1ABC9C); val accentInk = Color(0xFF0B2A23)
    val accentSoft = Color(0x241ABC9C); val danger = Color(0xFFF19488)
}

val Inter = FontFamily(
    Font(R.font.inter_regular, FontWeight.Normal),
    Font(R.font.inter_medium, FontWeight.Medium),
    Font(R.font.inter_semibold, FontWeight.SemiBold),
)

private val DarkScheme = darkColorScheme(
    primary = PulpitColors.accent, onPrimary = PulpitColors.accentInk,
    secondary = PulpitColors.accent, onSecondary = PulpitColors.accentInk,
    background = PulpitColors.bg, onBackground = PulpitColors.ink,
    surface = PulpitColors.tile, onSurface = PulpitColors.ink,
    surfaceVariant = PulpitColors.tile2, onSurfaceVariant = PulpitColors.ink2,
    surfaceContainer = PulpitColors.tile, surfaceContainerHigh = PulpitColors.tile2,
    outline = PulpitColors.lift, outlineVariant = PulpitColors.line, error = PulpitColors.danger,
)

private val PulpitTypography = Typography().run {
    fun TextStyle.f(w: FontWeight? = null) = copy(fontFamily = Inter, fontWeight = w ?: fontWeight)
    copy(
        displayLarge = displayLarge.f(), displayMedium = displayMedium.f(), displaySmall = displaySmall.f(),
        headlineLarge = headlineLarge.f(), headlineMedium = headlineMedium.f(FontWeight.SemiBold).copy(letterSpacing = (-0.4).sp),
        headlineSmall = headlineSmall.f(), titleLarge = titleLarge.f(), titleMedium = titleMedium.f(FontWeight.SemiBold),
        titleSmall = titleSmall.f(FontWeight.SemiBold), bodyLarge = bodyLarge.f(), bodyMedium = bodyMedium.f(),
        bodySmall = bodySmall.f(), labelLarge = labelLarge.f(FontWeight.SemiBold), labelMedium = labelMedium.f(), labelSmall = labelSmall.f(),
    )
}

@Composable
fun DeckboardTheme(content: @Composable () -> Unit) = MaterialTheme(DarkScheme, typography = PulpitTypography, content = content)
