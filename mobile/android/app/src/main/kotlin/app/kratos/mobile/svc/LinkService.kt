package app.kratos.mobile.svc

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import app.kratos.mobile.KratosApp
import app.kratos.mobile.MainActivity
import app.kratos.mobile.R
import app.kratos.mobile.brain.Device
import app.kratos.mobile.link.LinkStatus
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

/**
 * Keeps the PC link alive while the app is not on screen (foreground service, type connectedDevice).
 * Without it Android freezes the app ten seconds after another one comes to the front and ends its connections.
 */
class LinkService : Service() {
    private var watching: Job? = null
    /** Picking up the phone is when a link that was lost in its sleep should already be back. */
    private val awake = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) { app.link.check() }
    }
    private val app: KratosApp get() = application as KratosApp

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_DISCONNECT) {
            app.store.paused = true
            app.link.stop()
            end()
            return START_NOT_STICKY
        }
        try {
            ServiceCompat.startForeground(this, ID, note(app.link.status.value is LinkStatus.Online), ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        } catch (e: IllegalStateException) { // Android refuses a start from the background; the next visit to the app tries again
            stopSelf()
            return START_NOT_STICKY
        }
        if (watching == null) {
            ContextCompat.registerReceiver(this, awake, IntentFilter(Intent.ACTION_SCREEN_ON), ContextCompat.RECEIVER_NOT_EXPORTED)
            watching = app.scope.launch {
                app.link.status.map { it is LinkStatus.Online }.distinctUntilChanged()
                    .collect { getSystemService(NotificationManager::class.java).notify(ID, note(it)) }
            }
        }
        app.link.start()
        return START_STICKY
    }

    private fun note(linked: Boolean): Notification {
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val stop = PendingIntent.getService(this, 1, Intent(this, LinkService::class.java).setAction(ACTION_DISCONNECT), PendingIntent.FLAG_IMMUTABLE)
        return NotificationCompat.Builder(this, Device.CH_LINK)
            .setSmallIcon(R.drawable.ic_stat)
            .setContentTitle(getString(if (linked) R.string.svc_title else R.string.svc_away))
            .setContentText(getString(R.string.svc_text))
            .setOngoing(true).setSilent(true).setShowWhen(false).setContentIntent(open)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .addAction(0, getString(R.string.svc_stop), stop)
            .build()
    }

    private fun end() {
        unwatch()
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private fun unwatch() {
        if (watching == null) return
        watching?.cancel(); watching = null
        unregisterReceiver(awake)
    }

    override fun onDestroy() {
        unwatch()
        super.onDestroy()
    }

    companion object {
        const val ACTION_DISCONNECT = "app.kratos.mobile.DISCONNECT"
        private const val ID = 77

        fun sync(ctx: Context, wanted: Boolean) {
            val i = Intent(ctx, LinkService::class.java)
            try {
                if (wanted) ContextCompat.startForegroundService(ctx, i) else ctx.stopService(i)
            } catch (e: IllegalStateException) { /* Android may refuse a background start; the next foreground visit retries */ }
        }
    }
}

/** The phone restarted or the app was updated: link again without anybody opening the app. */
class StartLinkReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED && intent.action != Intent.ACTION_MY_PACKAGE_REPLACED) return
        val store = (context.applicationContext as KratosApp).store
        if (store.paired.value != null && store.settings.value.background && !store.paused) LinkService.sync(context, true)
    }
}
