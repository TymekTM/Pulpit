package app.pulpit.mobile.ui

import android.os.Build
import android.os.SystemClock
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.snapshots.SnapshotStateMap
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.*
import androidx.compose.ui.graphics.*
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.*
import app.pulpit.mobile.R
import app.pulpit.mobile.net.*
import app.pulpit.mobile.proto.*
import app.pulpit.mobile.state.PulpitViewModel
import app.pulpit.mobile.state.SeriesFeed

@Composable
fun BoardScreen(vm: PulpitViewModel) {
    val board by vm.currentBoard.collectAsState(); val conn by vm.connState.collectAsState()
    val boards by vm.boards.collectAsState(); val attempt by vm.reconnectAttempt.collectAsState()
    val status = statusFor(conn, boards.isNotEmpty(), attempt)
    val season = seasonOf(vm.channelValue(SEASON_CHANNEL).value)

    Box(Modifier.fillMaxSize().background(DeckColors.background).then(if (status != null) Modifier.blur(16.dp) else Modifier)) {
        ProvideTextStyle(TextStyle(fontFamily = FontFamily.Default)) {
            SeasonLayer(season, Modifier.fillMaxSize()) { BoardSwitcher(board, boards, vm, Modifier.fillMaxSize()) }
        }
        Box(Modifier.align(Alignment.BottomCenter).padding(bottom = 10.dp)) { BoardChip(vm, season) }
    }

    if (status != null) Box(Modifier.fillMaxSize()) {
        Box(Modifier.matchParentSize().background(Color.Black.copy(alpha = if (Build.VERSION.SDK_INT >= 31) 0.45f else 0.72f)).pointerInput(Unit) { detectTapGestures {} })
        Column(
            Modifier.align(Alignment.Center).widthIn(260.dp, 420.dp).clip(RoundedCornerShape(20.dp))
                .background(PulpitColors.ground.copy(alpha = 0.92f)).border(1.dp, Color.White.copy(alpha = 0.06f), RoundedCornerShape(20.dp)).padding(32.dp, 28.dp),
            Arrangement.spacedBy(16.dp), Alignment.CenterHorizontally,
        ) {
            RingSpinner()
            Text(status, color = PulpitColors.ink, style = MaterialTheme.typography.titleMedium, textAlign = TextAlign.Center)
        }
    }
}

@Composable
private fun BoardSwitcher(board: Board?, boards: List<Board>, vm: PulpitViewModel, modifier: Modifier = Modifier) {
    var settled by remember { mutableStateOf<Board?>(null) }
    var incoming by remember { mutableStateOf<Board?>(null) }
    var progress by remember { mutableFloatStateOf(0f) }
    var fromRight by remember { mutableStateOf(true) }
    var widthPx by remember { mutableIntStateOf(0) }

    LaunchedEffect(board?.id) {
        val cur = settled
        if (board == null || cur == null || cur.id == board.id) { settled = board; incoming = null; progress = 0f; return@LaunchedEffect }
        fromRight = boards.indexOfFirst { it.id == board.id } >= boards.indexOfFirst { it.id == cur.id }
        incoming = board; progress = 0f
        val start = withFrameNanos { it }
        while (true) {
            val t = (withFrameNanos { it } - start) / 1_000_000f / 300f
            progress = FastOutSlowInEasing.transform(t.coerceIn(0f, 1f))
            if (t >= 1f) break
        }
        withFrameNanos {}
        settled = board; incoming = null; progress = 0f
    }

    Box(modifier.onSizeChanged { widthPx = it.width }) {
        val inc = incoming
        for (b in listOfNotNull(settled, inc).distinctBy { it.id }) key(b.id) {
            val isInc = b === inc
            Box(Modifier.fillMaxSize().graphicsLayer {
                translationX = if (isInc) (if (fromRight) 1f else -1f) * (1f - progress) * widthPx
                else (0.25f * widthPx * if (incoming == null) 0f else progress).let { if (fromRight) -it else it }
            }) { BoardGrid(vm, if (board?.id == b.id) board else b, Modifier.fillMaxSize()) }
            if (!isInc) Box(Modifier.fillMaxSize().drawBehind {
                val dim = if (incoming == null) 0f else progress
                if (dim > 0f) drawRect(Color.Black.copy(alpha = 0.35f * dim))
            })
        }
    }
}

@Composable
private fun statusFor(conn: ConnState, hasBoards: Boolean, attempt: Int): String? = when {
    conn is ConnState.Connected && !hasBoards -> stringResource(R.string.board_syncing)
    conn is ConnState.Connected -> null
    conn is ConnState.Connecting -> if (attempt > 0) stringResource(R.string.board_reconnecting_attempt, attempt) else stringResource(R.string.board_connecting)
    else -> if (attempt > 0) stringResource(R.string.board_disconnected_attempt, attempt) else stringResource(R.string.board_disconnected)
}

@Composable
private fun BoardChip(vm: PulpitViewModel, season: Season?) {
    val accent = season?.accent ?: PulpitColors.accent
    val boards by vm.boards.collectAsState(); val board by vm.currentBoard.collectAsState()
    var menuOpen by remember { mutableStateOf(false) }
    val index = boards.indexOfFirst { it.id == board?.id }; val pill = RoundedCornerShape(50)

    Box(Modifier.padding(horizontal = 10.dp)) {
        Row(
            Modifier.clip(pill).background(PulpitColors.ground.copy(alpha = 0.62f)).border(1.dp, Color.White.copy(alpha = 0.08f), pill)
                .clickable { menuOpen = true }.padding(start = 10.dp, end = 12.dp, top = 6.dp, bottom = 6.dp),
            Arrangement.spacedBy(8.dp), Alignment.CenterVertically,
        ) {
            Icon(Icons.Rounded.GridView, null, tint = accent, modifier = Modifier.size(15.dp))
            Text(board?.name ?: stringResource(R.string.app_name), fontSize = 13.sp, fontWeight = FontWeight.Medium, color = PulpitColors.ink.copy(alpha = 0.92f), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.widthIn(max = 260.dp))
            if (boards.size > 1 && index >= 0) Text("${index + 1}/${boards.size}", fontSize = 11.sp, color = PulpitColors.ink3)
            Icon(Icons.Rounded.UnfoldMore, null, tint = PulpitColors.ink3, modifier = Modifier.size(15.dp))
        }
        DropdownMenu(menuOpen, { menuOpen = false }) {
            boards.forEach { b ->
                val cur = b.id == board?.id
                DropdownMenuItem(
                    text = { Text(b.name.ifEmpty { stringResource(R.string.board_name_fallback, b.id) }, color = if (cur) PulpitColors.ink else PulpitColors.ink2, fontWeight = if (cur) FontWeight.SemiBold else FontWeight.Normal) },
                    leadingIcon = { Box(Modifier.size(14.dp).clip(RoundedCornerShape(4.dp)).background(hex(b.background?.color, DeckColors.tileFallback))) },
                    trailingIcon = { if (cur) Icon(Icons.Rounded.Check, null, tint = accent, modifier = Modifier.size(18.dp)) },
                    onClick = { menuOpen = false; vm.selectBoard(b) },
                )
            }
        }
    }
}

@Composable private fun <V> rememberMapEntry(map: State<Map<String, V>>, key: String?) =
    remember(map, key) { derivedStateOf(structuralEqualityPolicy()) { key?.let { map.value[it] } } }.value

/** Subscribes to the feed's version and copies the ring once per change; a channel that did not move allocates nothing. */
@Composable private fun seriesPoints(feed: SeriesFeed): List<Double> {
    feed.version.value // the read subscribes this scope to appends
    return feed.points()
}

/** Re-requests the asset whenever it or [epoch] changes, so tiles retry their assets after a reconnect. */
@Composable
private fun rememberAsset(vm: PulpitViewModel, epoch: Int, bitmaps: State<Map<String, ImageBitmap>>, hash: String?, maxDim: Int = PulpitViewModel.ASSET_TILE_DIM): ImageBitmap? {
    hash?.let { h -> LaunchedEffect(h, epoch) { vm.ensureAsset(h, maxDim) } }
    return remember(bitmaps, hash) { derivedStateOf { hash?.let { bitmaps.value[it] } } }.value
}

@Composable
private fun BoardGrid(vm: PulpitViewModel, board: Board, modifier: Modifier) {
    val channelMeta = vm.channelMeta.collectAsState(); val bitmaps = vm.bitmaps.collectAsState()
    val assetEpoch by vm.assetEpoch.collectAsState()
    val positions = remember(board.id) { mutableStateMapOf<Long, Boolean>() }
    val bgBitmap = rememberAsset(vm, assetEpoch, bitmaps, board.background?.hash, PulpitViewModel.ASSET_BG_DIM)

    BoxWithConstraints(modifier.background(hex(board.background?.color, DeckColors.background))) {
        bgBitmap?.let { Image(it, null, contentScale = ContentScale.Crop, modifier = Modifier.matchParentSize()) }
        val tw = maxWidth / board.width.coerceAtLeast(1); val th = maxHeight / board.height.coerceAtLeast(1)
        board.tiles.forEach { t ->
            key(t.id) {
                Box(Modifier.offset(tw * t.x, th * t.y).width(tw * t.w).height(th * t.h)) {
                    TileCell(vm, board.id, t, assetEpoch, channelMeta, bitmaps, positions)
                }
            }
        }
    }
}

/** Reads each channel through its own slot, so a patch recomposes only the tiles whose channels it carries. */
@Composable
private fun TileCell(
    vm: PulpitViewModel, boardId: Long, t: Tile, assetEpoch: Int,
    channelMeta: State<Map<String, ChannelInfo>>, bitmaps: State<Map<String, ImageBitmap>>,
    positions: SnapshotStateMap<Long, Boolean>,
) {
    val ch = t.state?.channel
    val live = ch?.let { vm.channelValue(it).value }; val liveLabel = t.textState?.channel?.let { vm.channelValue(it).value }
    // Only a graph tile (or one whose state is declared a series) needs the history. Asking for every
    // stateful tile would allocate a ring buffer per scalar channel and leak empty "[]" lists into the cache.
    val wantsSeries = t.kind == V2.KIND_GRAPH || t.state?.shape == V2.SHAPE_SERIES
    val feed = if (wantsSeries) ch?.let(vm::channelSeries) else null; val points = if (feed == null) emptyList() else seriesPoints(feed)
    val meta = rememberMapEntry(channelMeta, ch)
    val status = statusData(t, live); val haptics = LocalHaptics.current
    val active = if (ch != null) isActiveValue(live) else positions[t.id] ?: false

    Tile(
        tile = t, active = active, liveText = displayText(live), liveValue = numericValue(live),
        series = SeriesWindow(points), channel = meta, items = TileItems(listItems(t, live)), status = status,
        image = rememberAsset(vm, assetEpoch, bitmaps, t.assetHash), image2 = rememberAsset(vm, assetEpoch, bitmaps, t.assetHash2),
        statusImage = rememberAsset(vm, assetEpoch, bitmaps, status?.image),
        statusReceivedAtMs = remember(live) { SystemClock.elapsedRealtime() }, liveElement = live, labelText = displayText(liveLabel),
        onPressStart = { vm.pressStart(boardId, t) },
        onPressEnd = {
            if (t.kind == V2.KIND_TOGGLE || templateFor(t) == "toggle") { positions[t.id] = !(positions[t.id] ?: false); haptics.toggleFlip() }
            vm.pressEnd(boardId, t)
        },
        onSlider = { vm.slider(boardId, t, it) }, onGesture = { vm.gesture(boardId, t, it) },
    )
}
