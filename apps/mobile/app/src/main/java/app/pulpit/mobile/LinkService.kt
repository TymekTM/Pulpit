package app.pulpit.mobile

import android.app.*
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import app.pulpit.mobile.state.LinkBus
import app.pulpit.mobile.state.LinkStatus
import kotlinx.coroutines.*

class LinkService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ServiceCompat.startForeground(this, NOTIFICATION_ID, buildNotification(LinkBus.status.value), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        scope.launch {
            LinkBus.status.collect { st ->
                (getSystemService(NOTIFICATION_SERVICE) as NotificationManager).notify(NOTIFICATION_ID, buildNotification(st))
            }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) { LinkBus.keepLinkInBackground.value = false; stopSelf() }
        else LinkBus.keepLinkInBackground.value = true
        return START_STICKY
    }

    override fun onDestroy() { LinkBus.keepLinkInBackground.value = false; scope.cancel(); super.onDestroy() }

    override fun onTaskRemoved(rootIntent: Intent?) {
        LinkBus.keepLinkInBackground.value = false; stopSelf(); super.onTaskRemoved(rootIntent)
    }

    private fun buildNotification(status: LinkStatus?): Notification {
        if (Build.VERSION.SDK_INT >= 26) {
            (getSystemService(NOTIFICATION_SERVICE) as NotificationManager).createNotificationChannel(
                NotificationChannel(CHANNEL_ID, getString(R.string.main_notification_channel), NotificationManager.IMPORTANCE_LOW),
            )
        }
        val text = status?.let { it.arg?.let { a -> getString(it.resId, a) } ?: getString(it.resId) } ?: getString(R.string.main_notification_text)
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), flags)
        val stop = PendingIntent.getService(this, 1, Intent(this, LinkService::class.java).setAction(ACTION_STOP), flags)
        val builder = if (Build.VERSION.SDK_INT >= 26) NotificationCompat.Builder(this, CHANNEL_ID)
        else @Suppress("DEPRECATION") NotificationCompat.Builder(this)
        return builder.setSmallIcon(R.drawable.ic_notification).setContentTitle(getString(R.string.app_name))
            .setContentText(text).setOngoing(true).setContentIntent(open)
            .addAction(0, getString(R.string.main_notification_disconnect), stop)
            .setPriority(NotificationCompat.PRIORITY_LOW).build()
    }

    companion object {
        const val CHANNEL_ID = "link"
        const val ACTION_STOP = "app.pulpit.mobile.link.STOP"
        const val NOTIFICATION_ID = 42
    }
}
