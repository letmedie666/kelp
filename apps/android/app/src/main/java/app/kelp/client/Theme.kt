package app.kelp.client

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp

/** Base palettes; the accent can be overridden separately. */
data class Palette(val deep: Long, val surface: Long, val line: Long, val text: Long, val muted: Long, val accent: Long, val error: Long)

val THEMES = mapOf(
    "kelp" to Palette(0xFF0D1F1B, 0xFF15302A, 0xFF244640, 0xFFE4EEE8, 0xFF8FAA9F, 0xFFA3C46C, 0xFFF0806E),
    "rust" to Palette(0xFF16110E, 0xFF231B17, 0xFF3D3029, 0xFFF3ECE7, 0xFFAC9D93, 0xFFF74C00, 0xFFF0506E),
)

/** Accent choices (0 = the theme's own). */
val ACCENTS = listOf(0xFFA3C46C, 0xFFF74C00, 0xFF5AA9E6, 0xFFA78BFA, 0xFFF472B6, 0xFFF5B83D)

/** Current colors; snapshot state, so a theme change redraws everything. */
object K {
    var Deep by mutableStateOf(Color(0xFF0D1F1B))
    var Kelp by mutableStateOf(Color(0xFFA3C46C))
    var Surface by mutableStateOf(Color(0xFF15302A))
    var Line by mutableStateOf(Color(0xFF244640))
    var Text by mutableStateOf(Color(0xFFE4EEE8))
    var Muted by mutableStateOf(Color(0xFF8FAA9F))
    var Error by mutableStateOf(Color(0xFFF0806E))

    /** A quiet fill in the accent color: the picked row, secondary actions. */
    val Tint: Color get() = Kelp.copy(alpha = 0.13f)

    fun apply(theme: String, accent: Long) {
        val p = THEMES[theme] ?: THEMES.getValue("kelp")
        Deep = Color(p.deep); Surface = Color(p.surface); Line = Color(p.line)
        Text = Color(p.text); Muted = Color(p.muted); Error = Color(p.error)
        Kelp = Color(if (accent != 0L) accent else p.accent)
    }
}

@OptIn(ExperimentalTextApi::class)
private fun onest(w: Int) = Font(R.font.onest, FontWeight(w), variationSettings = FontVariation.Settings(FontVariation.weight(w)))

val Onest = FontFamily(onest(400), onest(500), onest(600))

/** Digits of one width: a running clock or speed must not shake. */
private const val TABULAR = "tnum"

object Type {
    val Title get() = TextStyle(fontFamily = Onest, fontWeight = FontWeight(600), fontSize = 26.sp, lineHeight = 32.sp, letterSpacing = (-0.02).em, color = K.Text)
    val State get() = TextStyle(fontFamily = Onest, fontWeight = FontWeight(600), fontSize = 23.sp, lineHeight = 28.sp, letterSpacing = (-0.01).em, color = K.Text)
    val Body get() = TextStyle(fontFamily = Onest, fontWeight = FontWeight(500), fontSize = 16.sp, lineHeight = 21.sp, color = K.Text)
    val Button get() = TextStyle(fontFamily = Onest, fontWeight = FontWeight(600), fontSize = 16.sp, lineHeight = 20.sp, color = K.Text)
    val Small get() = TextStyle(fontFamily = Onest, fontWeight = FontWeight(400), fontSize = 14.sp, lineHeight = 19.sp, color = K.Muted)
    val Label get() = TextStyle(fontFamily = Onest, fontWeight = FontWeight(500), fontSize = 13.sp, lineHeight = 17.sp, color = K.Muted)
    val Tab get() = TextStyle(fontFamily = Onest, fontWeight = FontWeight(500), fontSize = 12.sp, lineHeight = 15.sp, color = K.Muted)
    val Mono get() = TextStyle(fontFamily = FontFamily.Monospace, fontSize = 11.sp, lineHeight = 16.sp, color = K.Muted)

    fun TextStyle.numbers() = copy(fontFeatureSettings = TABULAR)
}
