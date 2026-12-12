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
    "kelp" to Palette(0xFF0D1F1B, 0xFF15302A, 0xFF244640, 0xFFE4EEE8, 0xFF8BA59B, 0xFFA3C46C, 0xFFF0806E),
    "rust" to Palette(0xFF16110E, 0xFF211A16, 0xFF3A2E27, 0xFFF3ECE7, 0xFFA8998F, 0xFFF74C00, 0xFFF0506E),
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
    var Muted by mutableStateOf(Color(0xFF8BA59B))
    var Error by mutableStateOf(Color(0xFFF0806E))

    fun apply(theme: String, accent: Long) {
        val p = THEMES[theme] ?: THEMES.getValue("kelp")
        Deep = Color(p.deep); Surface = Color(p.surface); Line = Color(p.line)
        Text = Color(p.text); Muted = Color(p.muted); Error = Color(p.error)
        Kelp = Color(if (accent != 0L) accent else p.accent)
    }
}

@OptIn(ExperimentalTextApi::class)
private fun onest(w: Int) = Font(R.font.onest, FontWeight(w), variationSettings = FontVariation.Settings(FontVariation.weight(w)))

val Onest = FontFamily(onest(400), onest(500), onest(600), onest(700))

object Type {
    val Brand get() = TextStyle(fontFamily = Onest, fontWeight = FontWeight(650), fontSize = 26.sp, letterSpacing = (-0.02).em, color = K.Text)
    val Title get() = TextStyle(fontFamily = Onest, fontWeight = FontWeight(600), fontSize = 22.sp, letterSpacing = (-0.01).em, color = K.Text)
    val State get() = TextStyle(fontFamily = Onest, fontWeight = FontWeight(600), fontSize = 20.sp, color = K.Text)
    val Body get() = TextStyle(fontFamily = Onest, fontWeight = FontWeight(500), fontSize = 17.sp, color = K.Text)
    val Small get() = TextStyle(fontFamily = Onest, fontWeight = FontWeight(400), fontSize = 14.sp, lineHeight = 18.sp, color = K.Muted)
    val Mono get() = TextStyle(fontFamily = FontFamily.Monospace, fontSize = 11.sp, lineHeight = 15.sp, color = K.Muted)
}
