package app.pulpit.mobile.state

import app.pulpit.mobile.R
import app.pulpit.mobile.net.ConnState
import app.pulpit.mobile.proto.Board
import app.pulpit.mobile.proto.BoardOp
import kotlinx.coroutines.flow.MutableStateFlow

const val LINK_STANDBY_MS = 3 * 60_000L

object LinkBus {
    val status = MutableStateFlow<LinkStatus?>(null)
    val keepLinkInBackground = MutableStateFlow(false)
}

data class LinkStatus(val resId: Int, val arg: String? = null)

fun showsBoard(conn: ConnState, hasBoards: Boolean, serverDown: Boolean, menuOpen: Boolean = false): Boolean =
    !serverDown && !menuOpen && !(conn is ConnState.Failed && !conn.retryable) && (conn is ConnState.Connected || hasBoards)

fun keepsScreenOn(showsBoard: Boolean, linkStandby: Boolean) = showsBoard && !linkStandby

fun linkStatus(conn: ConnState, host: String) = when (conn) {
    is ConnState.Connected -> LinkStatus(R.string.main_link_connected, host)
    is ConnState.Connecting -> LinkStatus(R.string.main_link_connecting, host)
    is ConnState.ServerDown -> LinkStatus(R.string.main_link_server_down)
    is ConnState.Failed -> LinkStatus(if (conn.retryable) R.string.main_link_unreachable else R.string.main_link_refused)
    is ConnState.Disconnected -> LinkStatus(R.string.main_link_disconnected)
}

fun closesLinkOnBackground(keepAlive: Boolean, refused: Boolean, pairingInFlight: Boolean) =
    !(keepAlive && !refused && !pairingInFlight)

internal fun applyBoardOps(boards: List<Board>, ops: List<BoardOp>): List<Board> {
    val result = boards.toMutableList()
    fun updateBoard(id: Long, edit: (Board) -> Board) {
        val at = result.indexOfFirst { it.id == id }
        if (at >= 0) result[at] = edit(result[at])
    }
    for (op in ops) when (op) {
        is BoardOp.BoardSet -> {
            val at = result.indexOfFirst { it.id == op.board.id }
            if (at >= 0) result[at] = op.board else result.add(op.board)
        }
        is BoardOp.BoardRemove -> result.removeAll { it.id == op.boardId }
        is BoardOp.TileSet -> updateBoard(op.boardId) { board ->
            val tiles = board.tiles.toMutableList()
            val at = tiles.indexOfFirst { it.id == op.tile.id }
            if (at >= 0) tiles[at] = op.tile else tiles.add(op.tile)
            board.copy(tiles = tiles)
        }
        is BoardOp.TileRemove -> updateBoard(op.boardId) { b -> b.copy(tiles = b.tiles.filterNot { it.id == op.tileId }) }
        is BoardOp.TileClear -> updateBoard(op.boardId) { it.copy(tiles = emptyList()) }
    }
    return result
}
