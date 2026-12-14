package app.pulpit.mobile.state

import android.content.Context
import android.util.Log
import java.io.File
import java.text.SimpleDateFormat
import java.util.*
import java.util.concurrent.Executors

object Plog {
    private val io = Executors.newSingleThreadExecutor { r -> Thread(r, "pulpit-log").apply { isDaemon = true } }
    @Volatile private var dir: File? = null

    fun init(context: Context) { dir = File(context.filesDir, "logs"); prune() }
    fun i(tag: String, msg: String) = log("I", tag, msg) { Log.i(tag, msg) }
    fun w(tag: String, msg: String) = log("W", tag, msg) { Log.w(tag, msg) }
    fun e(tag: String, msg: String) = log("E", tag, msg) { Log.e(tag, msg) }

    private fun log(level: String, tag: String, msg: String, emit: () -> Int) {
        emit()
        val d = dir ?: return
        io.execute {
            runCatching {
                d.mkdirs()
                var f = File(d, fileName(Date()))
                if (f.exists() && f.length() > 512L * 1024) {
                    f.renameTo(File(d, f.name.removeSuffix(".log") + "-${System.currentTimeMillis()}.log"))
                    prune(); f = File(d, fileName(Date()))
                }
                f.appendText(formatLine(System.currentTimeMillis(), level, tag, msg) + "\n")
            }
        }
    }

    fun formatLine(epochMs: Long, level: String, tag: String, msg: String) =
        "${SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss'Z'", Locale.US).apply { timeZone = TimeZone.getTimeZone("UTC") }.format(Date(epochMs))} $level $tag $msg"

    fun fileName(date: Date) = SimpleDateFormat("yyyy-MM-dd", Locale.US).format(date) + ".log"
    fun keepNames(names: List<String>, keep: Int) = names.sorted().takeLast(keep)

    private fun prune() {
        val d = dir ?: return
        io.execute {
            runCatching {
                val logs = d.listFiles { f -> f.name.endsWith(".log") }?.map { it.name } ?: return@execute
                val keep = keepNames(logs, 3).toSet()
                logs.filter { it !in keep }.forEach { File(d, it).delete() }
            }
        }
    }
}
