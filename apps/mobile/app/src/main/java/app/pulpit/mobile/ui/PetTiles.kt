package app.pulpit.mobile.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.*
import app.pulpit.mobile.proto.Tile
import kotlinx.coroutines.isActive
import kotlinx.serialization.json.*
import kotlin.math.min

data class PetState(
    val species: String = "blob", val stage: String = "egg", val mood: String = "neutral",
    val activity: String = "idle", val poos: Int = 0, val sleeping: Boolean = false,
    val food: Int = 100, val fun_: Int = 100, val rest: Int = 100, val clean: Int = 100,
)

private val PET_SPECIES = setOf("blob", "cat", "frog", "chick", "axolotl")
private val PET_STAGES = setOf("egg", "hatching", "baby", "adult", "dead")
private val PET_MOODS = setOf("happy", "neutral", "sad", "hungry", "sleepy", "dirty", "sick", "dead")
private val PET_ACTIVITIES = setOf("idle", "eat", "play", "pet", "sleep")

fun parsePetState(live: JsonElement?): PetState {
    val obj = live as? JsonObject ?: return PetState()
    fun text(k: String) = (obj[k] as? JsonPrimitive)?.takeIf { it.isString }?.content
    fun num(k: String) = (obj[k] as? JsonPrimitive)?.doubleOrNull
    fun stat(k: String) = (num(k) ?: 100.0).coerceIn(0.0, 100.0).toInt()
    val sleeping = (obj["sleeping"] as? JsonPrimitive)?.booleanOrNull ?: false
    return PetState(
        species = text("species")?.takeIf { it in PET_SPECIES } ?: "blob",
        stage = text("stage")?.takeIf { it in PET_STAGES } ?: "egg",
        mood = text("mood")?.takeIf { it in PET_MOODS } ?: "neutral",
        activity = text("activity")?.takeIf { it in PET_ACTIVITIES } ?: if (sleeping) "sleep" else "idle",
        poos = (num("poos") ?: 0.0).coerceIn(0.0, 3.0).toInt(), sleeping = sleeping,
        food = stat("food"), fun_ = stat("fun"), rest = stat("rest"), clean = stat("clean"),
    )
}

internal const val PET_LOW_STAT = 20
fun petStatLow(value: Int) = value < PET_LOW_STAT
fun petShowsZzz(pet: PetState) = petSpriteBranch(pet.stage) == "creature" && pet.activity == "sleep"

@Composable
fun PetTile(tile: Tile, live: JsonElement?, onPress: () -> Unit, onGesture: (String) -> Unit, modifier: Modifier = Modifier) {
    val pet = parsePetState(live)
    val dead = pet.stage == "dead"
    val born = remember { System.nanoTime() }
    val frame = remember { mutableLongStateOf(born) }
    LaunchedEffect(Unit) { while (isActive) withFrameNanos { frame.longValue = it } }
    val enteredAt = remember(petSpriteBranch(pet.stage)) { System.nanoTime() }
    val faceAt = remember(pet.mood, pet.activity == "sleep") { System.nanoTime() }

    BoxWithConstraints(
        modifier.fillMaxSize().pointerInput(tile.id) {
            detectTapGestures(onTap = { onPress() }, onDoubleTap = { onGesture("double-tap") }, onLongPress = { onGesture("long-press") })
        },
    ) {
        val w = maxWidth
        Column(
            Modifier.fillMaxSize().padding(start = w * 0.1f, end = w * 0.1f, top = w * 0.08f, bottom = w * 0.06f),
            Arrangement.spacedBy(4.dp, Alignment.Bottom), Alignment.CenterHorizontally,
        ) {
            BoxWithConstraints(Modifier.weight(1f).fillMaxWidth(0.78f)) {
                Canvas(Modifier.fillMaxSize()) {
                    val now = frame.longValue
                    val clock = PetClock((now - born).coerceAtLeast(0) / 1_000_000, (now - enteredAt).coerceAtLeast(0) / 1_000_000, (now - faceAt).coerceAtLeast(0) / 1_000_000)
                    val side = min(size.width, size.height)
                    withTransform({ translate((size.width - side) / 2f, size.height - side); scale(side / 200f, side / 200f, Offset.Zero) }) {
                        drawPetSprite(pet, clock)
                    }
                }
                if (dead) {
                    val shadowPx = with(LocalDensity.current) { 1.dp.toPx() }
                    Text(
                        "R.I.P.",
                        style = TextStyle(
                            color = Color.White.copy(alpha = 0.75f), fontSize = (maxWidth.value * 0.16f).coerceIn(10f, 18f).sp,
                            letterSpacing = 0.12.em, shadow = Shadow(Color.Black.copy(alpha = 0.4f), Offset(0f, shadowPx), 2f * shadowPx),
                        ),
                        modifier = Modifier.align(Alignment.TopCenter).padding(top = maxHeight * 0.06f),
                    )
                }
            }
            if (!dead) {
                val shape = RoundedCornerShape(50)
                Row(Modifier.fillMaxWidth().height(4.dp), Arrangement.spacedBy(w * 0.8f * 0.06f)) {
                    for (stat in intArrayOf(pet.food, pet.fun_, pet.rest, pet.clean)) {
                        Box(Modifier.weight(1f).fillMaxHeight().background(Color.Black.copy(alpha = 0.28f), shape)) {
                            Box(Modifier.fillMaxHeight().fillMaxWidth(stat.coerceIn(0, 100) / 100f).background(if (petStatLow(stat)) Color(0xFFF1C40F) else Color(0xFF1ABC9C), shape))
                        }
                    }
                }
            }
        }
    }
}
