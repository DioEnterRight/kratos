package app.kratos.mobile.svc

import android.app.Notification
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import app.kratos.mobile.KratosApp
import app.kratos.mobile.MainActivity
import app.kratos.mobile.R
import app.kratos.mobile.brain.AppVisibility
import app.kratos.mobile.brain.Device

/** Keeps the PC link alive in the background (foreground service, type connectedDevice). */
class LinkService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            val app = application as KratosApp
            app.store.update { it.copy(background = false) }
            if (!AppVisibility.visible) app.link.onBackground()
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
            return START_NOT_STICKY
        }
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val stop = PendingIntent.getService(this, 1, Intent(this, LinkService::class.java).setAction(ACTION_STOP), PendingIntent.FLAG_IMMUTABLE)
        val n: Notification = NotificationCompat.Builder(this, Device.CH_LINK)
            .setSmallIcon(R.drawable.ic_stat)
            .setContentTitle(getString(R.string.svc_title))
            .setContentText(getString(R.string.svc_text))
            .setOngoing(true).setContentIntent(open)
            .addAction(0, getString(R.string.svc_stop), stop)
            .build()
        ServiceCompat.startForeground(this, 77, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        (application as KratosApp).link.start()
        return START_STICKY
    }

    companion object {
        const val ACTION_STOP = "app.kratos.mobile.STOP_LINK"

        fun sync(ctx: Context, wanted: Boolean) {
            val i = Intent(ctx, LinkService::class.java)
            try {
                if (wanted) ContextCompat.startForegroundService(ctx, i) else ctx.stopService(i)
            } catch (e: Exception) { /* Android may refuse a background start; the next foreground visit retries */ }
        }
    }
}
