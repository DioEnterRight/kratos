package app.kratos.mobile.link

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.os.Build
import android.os.PowerManager
import android.os.SystemClock
import app.kratos.mobile.BuildConfig
import app.kratos.mobile.brain.Device
import app.kratos.mobile.brain.Outcome
import app.kratos.mobile.brain.PcLink
import app.kratos.mobile.brain.clipTo
import app.kratos.mobile.control.CONTROL_OPS
import app.kratos.mobile.control.Control
import app.kratos.mobile.control.OPENING_OPS
import app.kratos.mobile.store.Paired
import app.kratos.mobile.store.Store
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel as KChannel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import org.json.JSONException
import org.json.JSONObject

sealed interface LinkStatus {
    data object Unpaired : LinkStatus
    data object Connecting : LinkStatus
    data class Online(val host: String) : LinkStatus
    data class Offline(val reason: String) : LinkStatus
}

const val NO_PICTURE = "The picture from the PC did not open. Try again."

/** A link that was not used for a while gets this long to prove that it still works. */
private const val PROOF_MS = 6_000L
/** The longest one request may keep a sleeping phone awake. */
private const val AWAKE_MS = 20_000L
/** The PC answers every stop with its state at once; no word within this time means it did not hear. */
private const val STOP_HEARD_MS = 3_000L
private const val NETWORK_LOST = "This phone lost its network connection."
private const val WENT_QUIET = "The PC stopped answering."

class LinkManager(
    private val ctx: Context,
    private val store: Store,
    private val device: Device,
    private val control: Control,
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
    /** How often the PC has said how it is. */
    private val states = AtomicInteger()
    val hardStop = HardStop(scope, { session?.send(Msg.hardStop()) ?: false }, { session?.close(LinkException("net", WENT_QUIET)) }, SystemClock::elapsedRealtime)
    private var loop: Job? = null
    /** Held for every change of the status and the session, so a loop that was just ended cannot write over its end. */
    private val gate = Any()
    private var settingsJob: Job? = null
    private var idleStop: Job? = null
    private val wake = KChannel<Unit>(KChannel.CONFLATED)
    private val asks = Asks()
    /** How many of the PC's requests this phone carries out at the same time. */
    private val doing = Semaphore(8)
    /** The PC's requests that run here, by their number: one that nobody waits for any more is ended. */
    private val jobs = ConcurrentHashMap<Int, Job>()
    private var netRegistered = false

    private val deviceName: String get() = (Build.MODEL ?: "Android").take(40)

    /** The app is on screen: keep the link up. */
    fun onForeground() { idleStop?.cancel(); store.paused = false; start(); check() }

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
    fun retry() { store.paused = false; hurry() }

    private fun hurry() { start(); wake.trySend(Unit) }

    /** After a sleep: try again at once when there is no link, and drop one that no longer answers. */
    fun check() {
        val s = session ?: return hurry()
        scope.launch(Dispatchers.IO) {
            val heard = s.lastRx
            s.send(Msg.ping())
            delay(PROOF_MS)
            if (session === s && s.lastRx == heard) s.close(LinkException("net", WENT_QUIET))
        }
    }

    fun start() {
        registerNetwork()
        if (store.paired.value == null || store.paused || loop?.isActive == true) return
        loop = scope.launch(Dispatchers.IO) { runLoop() }
        if (settingsJob == null) settingsJob = scope.launch { store.settings.collect { if (_status.value is LinkStatus.Online) sendHi() } }
    }

    private fun restart() { stop(); start() }

    fun stop() {
        synchronized(gate) {
            loop?.cancel(); loop = null
            session?.close(); session = null
            dropJobs()
            _pc.value = null
            _status.value = if (store.paired.value == null) LinkStatus.Unpaired else LinkStatus.Offline("Paused.")
        }
    }

    /** For the loop that runs as [job]; ends it when it has been cancelled. */
    private fun asLoop(job: Job, change: () -> Unit) = synchronized(gate) { job.ensureActive(); change() }

    fun unpair() {
        stop()
        control.withdraw()
        hardStop.withdraw()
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
                    if (current != null && current != network) session?.close(LinkException("net", NETWORK_LOST))
                    current = network
                    wake.trySend(Unit)
                }

                override fun onLost(network: Network) {
                    if (network != current) return
                    current = null
                    session?.close(LinkException("net", NETWORK_LOST))
                }
            })
        } catch (e: SecurityException) { /* reconnect still works on backoff */ }
    }

    private suspend fun runLoop() {
        val backoff = Backoff()
        val job = currentCoroutineContext().job
        while (true) {
            val p = store.paired.value ?: return
            asLoop(job) { _status.value = LinkStatus.Connecting }
            var connected = false
            var why = LinkException("net", UNREACHABLE)
            for (host in p.hosts) {
                val s = LinkSession(http, linkUrl(host, p.port), PhoneHandshake("device", p.id, p.key)) { handle(p.id, it) }
                s.start()
                try {
                    withTimeout(10_000) { s.ready.await() }
                    asLoop(job) { session = s }
                    hardStop.online()
                    asLoop(job) { _status.value = LinkStatus.Online(host) }
                    sendHi()
                    watch(s)
                    why = s.closed.await() ?: LinkException("closed", "The PC closed the link.")
                    break
                } catch (e: LinkException) {
                    why = moreTelling(why, e)
                    s.close()
                } catch (e: kotlinx.coroutines.TimeoutCancellationException) {
                    why = moreTelling(why, LinkException("net", UNREACHABLE))
                    s.close()
                } finally {
                    if (s.proven) connected = true
                    s.close() // also runs when the loop is cancelled: never leave a socket behind
                    synchronized(gate) { if (session === s) { session = null; _pc.value = null } }
                    asks.drop()
                    dropJobs()
                }
                if (store.paired.value == null) return
            }
            if (store.paired.value == null) return
            asLoop(job) { _status.value = LinkStatus.Offline(why.message ?: why.code) }
            withTimeoutOrNull(backoff.after(connected)) { wake.receive() }
        }
    }

    /** Pings every 20 s; drops the link after 60 s of silence. */
    private fun watch(s: LinkSession) {
        scope.launch(Dispatchers.IO) {
            while (!s.closed.isCompleted) {
                delay(20_000)
                if (s.closed.isCompleted) break
                if (s.silentForMs() > 60_000) { s.close(LinkException("net", WENT_QUIET)); break }
                s.send(Msg.ping())
            }
        }
    }

    private fun sendHi() {
        val can = ALL_DO_OPS.filter { it in store.settings.value.allowedOps }
        // always listed: a PC then knows that this app can be used from there, and says what to switch on when it is off
        session?.send(Msg.hi(deviceName, "android", BuildConfig.VERSION_NAME, can + CONTROL_OPS))
    }

    private fun handle(pairedAs: String, m: JSONObject) {
        when (m.optString("t")) {
            "state" -> {
                val state = PcState.from(m)
                states.incrementAndGet()
                _pc.value = state
                hardStop.heard(state.halted)
            }
            "event" -> {
                val e = PcEvent.from(m)
                _events.tryEmit(e)
                if ("notify" in store.settings.value.allowedOps) scope.launch(Dispatchers.Default) { device.notify(e.title, e.text) }
            }
            // said about this pairing: it must not undo a newer one that was made in the meantime
            "unpaired" -> scope.launch(Dispatchers.Main) { if (store.paired.value?.id == pairedAs) unpair() }
            "drop" -> jobs.remove(m.optInt("id"))?.cancel()
            "do" -> if (!doing.tryAcquire()) session?.send(Msg.did(m.optInt("id"), false, "The phone is still busy with the last requests.")) else runJob(m.optInt("id")) {
                // held only while this request runs, so a phone in a pocket finishes what it began
                val awake = ctx.getSystemService(PowerManager::class.java).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "kratos:request")
                awake.setReferenceCounted(false)
                awake.acquire(AWAKE_MS)
                try {
                    val r = carryOut(m.optString("op"), m.optJSONObject("args") ?: JSONObject())
                    session?.send(Msg.did(m.optInt("id"), r.ok, r.text, r.data))
                } finally {
                    awake.release()
                }
            }
            "pong" -> {}
            // the PC asks whether this phone is still there: its message wakes a sleeping phone, a timer in here would not
            "ping" -> session?.send(Msg.pong())
            else -> asks.answer(m)
        }
    }

    /** Runs one request of the PC until it is done, called off, or the link it came over is gone. */
    private fun runJob(id: Int, work: suspend CoroutineScope.() -> Unit) {
        val job = scope.launch(Dispatchers.Default, CoroutineStart.LAZY, work)
        jobs[id] = job
        job.invokeOnCompletion { jobs.remove(id, job); doing.release() }
        job.start()
    }

    /** Ends every request that still runs: Stop, Disconnect, or the PC is gone. */
    fun dropJobs() { for (id in jobs.keys.toList()) jobs.remove(id)?.cancel() }

    private suspend fun carryOut(op: String, args: JSONObject): Outcome = try {
        val refused = if (op in OPENING_OPS) control.refuseOpening() else null
        if (op in CONTROL_OPS) control.run(op, args)
        else if (refused != null) refused
        else {
            // the microphone is opened on the main thread: speech is decided there too, so the two never overlap
            val r = withContext(if (op == "say") Dispatchers.Main else Dispatchers.Default) { device.doOp(op, args, store.settings.value.allowedOps) }
            if (r.ok && op in OPENING_OPS) control.shown(r) else r
        }
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        Outcome(false, "That did not work on the phone.")
    }

    /** Sends a request and waits for the reply with the same id. */
    private suspend fun request(build: (Int) -> String, timeoutMs: Long = 60_000): JSONObject {
        val s = session ?: throw LinkException("net", "Your PC is not reachable right now.")
        return asks.ask(timeoutMs) { s.send(build(it)) }
    }

    private fun check(m: JSONObject): JSONObject {
        if (m.optString("t") == "error") throw errorFrom(m)
        return m
    }

    override suspend fun ask(text: String, quote: String?): Reply {
        // a PC that does not know the field would ignore it and answer without the text: say so instead
        if (quote != null && !can("quote")) throw LinkException("quote", "Your PC cannot read shared text yet. Update KRATOS there.")
        return Reply.from(check(request({ Msg.ask(it, text.clipTo(MAX_ASK), quote?.clipTo(MAX_ASK)) }, 120_000)))
    }
    suspend fun clipSet(text: String) { check(request({ Msg.clipSet(it, text) })) }
    suspend fun clipGet(): String = check(request({ Msg.clipGet(it) })).optString("text")
    suspend fun screen(): ByteArray = check(request({ Msg.screen(it) }, 30_000)).let {
        if (it.optString("t") != "screen") throw LinkException("screen_off", "Screen viewing is off on the PC.")
        try {
            B64.stdDec(it.getString("jpeg"))
        } catch (e: JSONException) {
            throw LinkException("picture", NO_PICTURE)
        } catch (e: IllegalArgumentException) {
            throw LinkException("picture", NO_PICTURE)
        }
    }
    /** A question from this phone is still open at the PC. */
    val waiting: Boolean get() = asks.size > 0

    /** False when nothing could be sent. `unheard` runs when it was sent but the PC never answered. */
    fun cancel(unheard: () -> Unit = {}): Boolean {
        val s = session ?: return false
        val before = states.get()
        if (!s.send(Msg.cancel())) return false
        scope.launch {
            delay(STOP_HEARD_MS)
            if (session !== s || states.get() == before) unheard()
        }
        return true
    }
    override fun isOnline(): Boolean = _status.value is LinkStatus.Online
    override fun can(ability: String): Boolean = ability in (_pc.value?.can ?: emptySet())

    /** The three steps of a pairing, in the order [Pairing] takes them. */
    suspend fun askPairing(link: PairingLink): Paired = withContext(Dispatchers.IO) {
        val r = LinkOps.pair(http, link, deviceName, BuildConfig.VERSION_NAME)
        // the host that answered goes first next time
        Paired(r.id, r.key, listOf(r.host) + link.hosts.filter { it != r.host }, link.port, r.name)
    }

    suspend fun sealPairing(p: Paired): String = withContext(Dispatchers.IO) { store.sealPaired(p) }

    /** Main thread. A stop meant for the old PC must not reach the new one. */
    fun adoptPairing(p: Paired, sealed: String) {
        hardStop.withdraw()
        // switched on for the PC before: a different one has to be allowed again, by the person, in Android's settings
        store.paired.value?.let { if (!samePc(p.hosts, p.port, it.hosts, it.port)) control.withdraw() }
        store.adoptPaired(p, sealed)
        restart()
    }
}
