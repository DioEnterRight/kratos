package app.kratos.mobile.link

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.os.Build
import app.kratos.mobile.BuildConfig
import app.kratos.mobile.brain.Device
import app.kratos.mobile.brain.PcLink
import app.kratos.mobile.brain.clipTo
import app.kratos.mobile.store.Paired
import app.kratos.mobile.store.Store
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel as KChannel
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import org.json.JSONArray
import org.json.JSONObject

sealed interface LinkStatus {
    data object Unpaired : LinkStatus
    data object Connecting : LinkStatus
    data class Online(val host: String) : LinkStatus
    data class Offline(val reason: String) : LinkStatus
}

data class PcEvent(val kind: String, val title: String, val text: String)

class LinkManager(
    private val ctx: Context,
    private val store: Store,
    private val device: Device,
    private val scope: CoroutineScope,
) : PcLink {
    private val http: OkHttpClient = newLinkHttp()
    private val _status = MutableStateFlow<LinkStatus>(if (store.paired.value == null) LinkStatus.Unpaired else LinkStatus.Offline("Looking for your PC."))
    val status: StateFlow<LinkStatus> = _status
    private val _pc = MutableStateFlow<PcState?>(null)
    val pc: StateFlow<PcState?> = _pc
    private val _events = MutableSharedFlow<PcEvent>(extraBufferCapacity = 16)
    val events: SharedFlow<PcEvent> = _events

    @Volatile private var session: LinkSession? = null
    private var loop: Job? = null
    private var settingsJob: Job? = null
    private var idleStop: Job? = null
    private val wake = KChannel<Unit>(KChannel.CONFLATED)
    private val ids = AtomicInteger(1)
    private val pending = ConcurrentHashMap<Int, CompletableDeferred<JSONObject>>()
    private var netRegistered = false

    private val deviceName: String get() = (Build.MODEL ?: "Android").take(40)

    /** The app is on screen: keep the link up. */
    fun onForeground() { idleStop?.cancel(); start() }

    /**
     * The app left the screen without the background service: hang up, but not at once, so a PC
     * request that opened another app can still be answered.
     */
    fun onBackground() {
        idleStop?.cancel()
        idleStop = scope.launch {
            delay(120_000)
            if (!store.settings.value.background) stop()
        }
    }

    /** Skips the backoff wait. */
    fun retry() { start(); wake.trySend(Unit) }

    fun start() {
        registerNetwork()
        if (store.paired.value == null || loop?.isActive == true) return
        loop = scope.launch(Dispatchers.IO) { runLoop() }
        if (settingsJob == null) settingsJob = scope.launch { store.settings.collect { if (_status.value is LinkStatus.Online) sendHi() } }
    }

    private fun restart() { stop(); start() }

    fun stop() {
        loop?.cancel(); loop = null
        session?.close(); session = null
        _pc.value = null
        _status.value = if (store.paired.value == null) LinkStatus.Unpaired else LinkStatus.Offline("Paused.")
    }

    fun unpair() {
        stop()
        store.forgetPaired()
        _status.value = LinkStatus.Unpaired
    }

    private fun registerNetwork() {
        if (netRegistered) return
        netRegistered = true
        val cm = ctx.getSystemService(ConnectivityManager::class.java)
        try {
            cm.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
                private var current: Network? = null

                override fun onAvailable(network: Network) {
                    // a socket opened on the old network is dead: drop it now, not after 60 s of silence
                    if (current != null && current != network) session?.close()
                    current = network
                    wake.trySend(Unit)
                }

                override fun onLost(network: Network) {
                    if (network != current) return
                    current = null
                    session?.close()
                }
            })
        } catch (e: SecurityException) { /* reconnect still works on backoff */ }
    }

    private suspend fun runLoop() {
        val backoff = Backoff()
        while (true) {
            val p = store.paired.value ?: return
            _status.value = LinkStatus.Connecting
            var connected = false
            var lastReason = UNREACHABLE
            for (host in p.hosts) {
                val s = LinkSession(http, linkUrl(host, p.port), PhoneHandshake("device", p.id, p.key)) { handle(it) }
                s.start()
                try {
                    withTimeout(10_000) { s.ready.await() }
                    session = s
                    _status.value = LinkStatus.Online(host)
                    sendHi()
                    watch(s)
                    lastReason = s.closed.await()?.message ?: "The PC closed the link."
                    break
                } catch (e: LinkException) {
                    lastReason = e.message ?: e.code
                    s.close()
                } catch (e: kotlinx.coroutines.TimeoutCancellationException) {
                    lastReason = UNREACHABLE
                    s.close()
                } finally {
                    if (s.proven) connected = true
                    s.close() // also runs when the loop is cancelled: never leave a socket behind
                    if (session === s) { session = null; _pc.value = null }
                    failPending()
                }
                if (store.paired.value == null) return
            }
            if (store.paired.value == null) return
            _status.value = LinkStatus.Offline(lastReason)
            withTimeoutOrNull(backoff.after(connected)) { wake.receive() }
        }
    }

    /** Pings every 20 s; drops the link after 60 s of silence. */
    private fun watch(s: LinkSession) {
        scope.launch(Dispatchers.IO) {
            while (!s.closed.isCompleted) {
                delay(20_000)
                if (s.closed.isCompleted) break
                if (s.silentForMs() > 60_000) { s.close(); break }
                s.send(Msg.ping())
            }
        }
    }

    private fun failPending() {
        pending.values.forEach { it.completeExceptionally(LinkException("net", "The link to the PC dropped.")) }
        pending.clear()
    }

    private fun sendHi() {
        val can = ALL_DO_OPS.filter { it in store.settings.value.allowedOps }
        session?.send(Msg.hi(deviceName, "android", BuildConfig.VERSION_NAME, can))
    }

    private fun handle(m: JSONObject) {
        when (m.optString("t")) {
            "state" -> _pc.value = PcState.from(m)
            "event" -> {
                val e = PcEvent(m.optString("kind", "info"), m.optString("title", "KRATOS"), m.optString("text"))
                _events.tryEmit(e)
                if ("notify" in store.settings.value.allowedOps) scope.launch(Dispatchers.Default) { device.notify(e.title, e.text) }
            }
            "unpaired" -> scope.launch(Dispatchers.Main) { unpair() }
            "do" -> scope.launch(Dispatchers.Default) {
                val id = m.optInt("id")
                val r = try {
                    device.doOp(m.optString("op"), m.optJSONObject("args") ?: JSONObject(), store.settings.value.allowedOps)
                } catch (e: Exception) {
                    app.kratos.mobile.brain.Outcome(false, "That did not work on the phone.")
                }
                session?.send(Msg.did(id, r.ok, r.text, r.data))
            }
            "pong" -> {}
            else -> if (m.has("id")) pending.remove(m.optInt("id"))?.complete(m)
        }
    }

    /** Sends a request and waits for the reply with the same id. */
    private suspend fun request(build: (Int) -> String, timeoutMs: Long = 60_000): JSONObject {
        val s = session ?: throw LinkException("net", "Your PC is not reachable right now.")
        val id = ids.getAndIncrement()
        val d = CompletableDeferred<JSONObject>()
        pending[id] = d
        if (!s.send(build(id))) { pending.remove(id); throw LinkException("net", "Your PC is not reachable right now.") }
        return try { withTimeout(timeoutMs) { d.await() } } catch (e: kotlinx.coroutines.TimeoutCancellationException) {
            pending.remove(id); throw LinkException("net", "The PC did not answer in time.")
        }
    }

    private fun check(m: JSONObject): JSONObject {
        if (m.optString("t") == "error") throw LinkException(m.optString("code", "error"), m.optString("text").ifBlank { "The PC could not do that." })
        return m
    }

    override suspend fun ask(text: String, quote: String?): Reply {
        // a PC that does not know the field would ignore it and answer without the text: say so instead
        if (quote != null && !can("quote")) throw LinkException("quote", "Your PC cannot read shared text yet. Update KRATOS there.")
        return check(request({ Msg.ask(it, text.clipTo(MAX_ASK), quote?.clipTo(MAX_ASK)) }, 120_000))
            .let { Reply(it.optString("text").ifBlank { "Done." }, it.optBoolean("ok", true)) }
    }
    suspend fun clipSet(text: String) { check(request({ Msg.clipSet(it, text) })) }
    suspend fun clipGet(): String = check(request({ Msg.clipGet(it) })).optString("text")
    suspend fun screen(): ByteArray = check(request({ Msg.screen(it) }, 30_000)).let {
        if (it.optString("t") != "screen") throw LinkException("screen_off", "Screen viewing is off on the PC.")
        B64.stdDec(it.getString("jpeg"))
    }
    fun cancel(): Boolean = session?.send(Msg.cancel()) ?: false
    fun hardStop(): Boolean = session?.send(Msg.hardStop()) ?: false
    override fun isOnline(): Boolean = _status.value is LinkStatus.Online
    override fun can(ability: String): Boolean = ability in (_pc.value?.can ?: emptySet())

    /** Pairs from a confirmed link, stores the device key, starts the device link. */
    suspend fun pair(link: PairingLink): Result<String> = withContext(Dispatchers.IO) {
        try {
            val r = LinkOps.pair(http, link, deviceName, BuildConfig.VERSION_NAME)
            // cancelled while the PC was answering: nothing may be paired behind the person's back
            ensureActive()
            // the host that answered goes first next time
            val hosts = listOf(r.host) + link.hosts.filter { it != r.host }
            store.savePaired(Paired(r.id, r.key, hosts, link.port, r.name))
            withContext(Dispatchers.Main) { restart() }
            Result.success(r.name)
        } catch (e: LinkException) {
            Result.failure(e)
        }
    }
}
