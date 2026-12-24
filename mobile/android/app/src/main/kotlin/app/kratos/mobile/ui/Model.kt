package app.kratos.mobile.ui

import app.kratos.mobile.brain.Quote
import app.kratos.mobile.link.PcState
import app.kratos.mobile.link.Reply
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

enum class Target { PHONE, PC }

data class ChatMsg(
    val id: Int,
    val fromUser: Boolean,
    val text: String,
    val error: Boolean = false,
    val quote: String? = null,
    val note: String? = null,
)

/** One question and everything said after it. Words the PC sends on its own join the turn before them. */
fun turns(messages: List<ChatMsg>): List<List<ChatMsg>> {
    val out = mutableListOf<MutableList<ChatMsg>>()
    for (m in messages) if (m.fromUser || out.isEmpty()) out.add(mutableListOf(m)) else out.last().add(m)
    return out
}

/** What the core shows. Every state has its own shape, not only its own word. */
enum class OrbState(val word: String) {
    Ready("Ready"), Listening("Listening"), Thinking("Thinking"), Working("Working"),
    Speaking("Speaking"), Stopped("Stopped"), Offline("Offline"),
}

/** The PC's own mode, as the core shows it. */
fun orbOf(pc: PcState?): OrbState = when {
    pc == null -> OrbState.Offline
    pc.halted || pc.mode == "halted" -> OrbState.Stopped
    pc.mode == "listening" -> OrbState.Listening
    pc.mode == "thinking" -> OrbState.Thinking
    pc.mode == "executing" -> OrbState.Working
    pc.mode == "speaking" -> OrbState.Speaking
    else -> OrbState.Ready
}

/** What Home shows: this phone's own voice and work first, then the PC it talks to. */
fun homeOrb(listening: Boolean, speaking: Boolean, thinking: Boolean, stopped: Boolean, toPc: Boolean, online: Boolean, pc: PcState?): OrbState = when {
    listening -> OrbState.Listening
    speaking -> OrbState.Speaking
    thinking -> if (toPc && pc?.mode == "executing") OrbState.Working else OrbState.Thinking
    toPc && !online -> OrbState.Offline
    stopped -> OrbState.Stopped
    // the PC's microphone is not this phone's: here "Listening" would say that this one is open
    toPc && pc != null -> orbOf(pc).let { if (it == OrbState.Listening) OrbState.Ready else it }
    else -> OrbState.Ready
}

/** Whether Home shows Stop in place of its microphone. Work of the PC counts only while Home talks to it. */
fun homeBusy(thinking: Boolean, speaking: Boolean, toPc: Boolean, online: Boolean, pc: PcState?): Boolean =
    thinking || speaking || (toPc && online && pc?.busy == true)

const val NEEDS_OK = "Needs your OK"
const val STOP_UNHEARD = "Stopped here, but the PC did not confirm the stop. Check the PC."
private val STOPPED = Reply("Stopped.")

/** The ears, the mouth and the brake, kept behind an interface so the rules below run in a plain test. */
interface Body {
    val readAloud: Boolean
    /** False when this phone has no working voice. */
    fun speak(text: String, onDone: (() -> Unit)?): Boolean
    fun hush()
    fun canListen(): Boolean
    fun listen(onPartial: (String) -> Unit, onLevel: (Float) -> Unit, onFinal: (String) -> Unit, onError: (String) -> Unit)
    fun unlisten()
    /** False when the PC has something to stop and was not told. */
    fun cancelPc(): Boolean
}

/** What the screens share: the conversation, what is running, and requests that arrive from outside. */
class Assistant(
    private val scope: CoroutineScope,
    private val body: Body,
    private val forget: () -> Unit = {},
    private val think: suspend (text: String, toPc: Boolean, quote: Quote?) -> Reply,
) {
    private val _messages = MutableStateFlow<List<ChatMsg>>(emptyList())
    val messages: StateFlow<List<ChatMsg>> = _messages
    private val _target = MutableStateFlow(Target.PHONE)
    val target: StateFlow<Target> = _target
    private val _thinking = MutableStateFlow(false)
    val thinking: StateFlow<Boolean> = _thinking
    private val _stopped = MutableStateFlow(false)
    /** True for a moment after Stop, so the core can show that it heard. */
    val stopped: StateFlow<Boolean> = _stopped
    private val _listening = MutableStateFlow(false)
    val listening: StateFlow<Boolean> = _listening
    private val _partial = MutableStateFlow("")
    val partial: StateFlow<String> = _partial
    private val _level = MutableStateFlow(0f)
    /** How loud the voice is right now, 0..1, while listening. */
    val level: StateFlow<Float> = _level
    private val _problem = MutableStateFlow<String?>(null)
    val problem: StateFlow<String?> = _problem
    private val _pcReply = MutableStateFlow<Reply?>(null)
    val pcReply: StateFlow<Reply?> = _pcReply
    private val _pcBusy = MutableStateFlow(false)
    val pcBusy: StateFlow<Boolean> = _pcBusy

    /** A request to start listening, from the launcher shortcut or the assist gesture. */
    val talkRequest = MutableStateFlow(false)
    /** What was said after something outside the app opened the microphone. It waits in the field until the person sends it. */
    val heard = MutableStateFlow<String?>(null)
    /** Text from another app, waiting for a question. One at a time, whichever screen asks. */
    val quote = MutableStateFlow<Quote?>(null)

    /** Settings asked for a different PC: the PC screen shows how to pair one. */
    val pairAnother = MutableStateFlow(false)

    private var nextId = 0
    private var job: Job? = null
    private var pcJob: Job? = null
    private var stoppedJob: Job? = null
    /** The "Stopped." line of the last stop, while the PC may still turn out not to have heard it. */
    private var stopLine = 0

    fun setTarget(t: Target) { _target.value = t }

    private fun add(m: (Int) -> ChatMsg) { _messages.value = (_messages.value + m(++nextId)).takeLast(60) }

    /** A clean page: whatever was running for the old conversation ends with it. */
    fun newChat() {
        if (_listening.value) stopVoice()
        val told = if (_thinking.value) stop() else { body.hush(); true }
        forget()
        _messages.value = emptyList()
        _problem.value = if (told) null else STOP_UNHEARD
        quote.value = null
        unstop()
    }

    /** An alert from the PC also belongs in the conversation. */
    fun pcEvent(title: String, text: String) = add { ChatMsg(it, false, if (text.isBlank()) title else "$title. $text") }

    /** Takes the waiting quote, if there is one, together with the person's own words. */
    fun submit(text: String, toPc: Boolean = _target.value == Target.PC, spokenTurn: Boolean = false) {
        val about = quote.value
        val t = text.trim().ifEmpty { if (about != null) Quote.QUESTION else return }
        if (_thinking.value) return
        // sent by hand while the microphone was open: what it still hears is not another question
        if (_listening.value) stopVoice()
        quote.value = null
        _problem.value = null
        unstop()
        body.hush()
        add { ChatMsg(it, true, t, quote = about?.used) }
        _thinking.value = true
        job = scope.launch {
            val reply = answer(t, toPc, about)
            _thinking.value = false
            add { ChatMsg(it, false, reply.text, !reply.ok, note = reply.note) }
            // never into an open microphone: the phone would take its own words for the person's
            if (body.readAloud && !_listening.value) {
                // a spoken question gets a spoken follow-up: listen again once the answer is out.
                // Never after a quote: a foreign text must not be able to open the microphone.
                val again = spokenTurn && about == null && reply.text.trimEnd().endsWith("?")
                body.speak(reply.text, if (again) ({ startVoice() }) else null)
            }
        }
    }

    /** The question field on the PC screen. */
    fun askPcOnly(text: String) {
        val about = quote.value
        val t = text.trim().ifEmpty { if (about != null) Quote.QUESTION else return }
        if (_pcBusy.value) return
        quote.value = null
        _pcBusy.value = true
        _pcReply.value = null
        pcJob = scope.launch {
            val reply = answer(t, true, about)
            _pcBusy.value = false
            _pcReply.value = reply
        }
    }

    private suspend fun answer(text: String, toPc: Boolean, about: Quote?): Reply =
        try {
            think(text, toPc, about)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Reply("That did not work. Try again.", false)
        }

    /** Stop whatever is running: the answer being fetched, the speech, and the PC's task. False when the PC was not told. */
    fun stop(): Boolean {
        // always: with no key, "This phone" hands the question to the PC. First, while the question still counts as open.
        val told = body.cancelPc()
        if (_listening.value) stopVoice()
        val line = if (told) STOPPED else Reply(STOP_UNHEARD, false)
        job?.cancel(); job = null
        pcJob?.cancel(); pcJob = null
        stopLine = 0
        val running = _thinking.value || _pcBusy.value
        if (_thinking.value) {
            _thinking.value = false
            add { ChatMsg(it, false, line.text, !line.ok) }
            stopLine = nextId
        }
        if (_pcBusy.value) {
            _pcBusy.value = false
            _pcReply.value = line
        }
        if (!told && !running) { _problem.value = STOP_UNHEARD; _pcReply.value = line }
        body.hush()
        stoppedJob?.cancel()
        _stopped.value = true
        stoppedJob = scope.launch { delay(4_000); _stopped.value = false }
        return told
    }

    /** The stop was sent, but no word came back: say so where it said "Stopped.". */
    fun stopUnheard() {
        val said = _messages.value.any { it.id == stopLine }
        _messages.value = _messages.value.map { if (it.id == stopLine) it.copy(text = STOP_UNHEARD, error = true) else it }
        val onPc = _pcReply.value == STOPPED
        if (onPc || !said) _pcReply.value = Reply(STOP_UNHEARD, false)
        if (!onPc && !said) _problem.value = STOP_UNHEARD
        stopLine = 0
    }

    /** Another PC, or none: what the last one said, or still owes, is not this one's. */
    fun pcChanged() {
        pcJob?.cancel(); pcJob = null
        _pcBusy.value = false
        _pcReply.value = null
    }

    /**
     * Words the PC wants spoken. False without a working voice, and while the microphone is open: they
     * would come back as the person's own.
     */
    fun say(text: String): Boolean {
        if (_listening.value) return false
        return body.speak(text, null)
    }

    private fun unstop() { stoppedJob?.cancel(); _stopped.value = false }

    /** `review`: opened from outside the app, where anyone may be the one talking, so nothing is sent by itself. */
    fun startVoice(review: Boolean = false) {
        if (!body.canListen()) { _problem.value = "This phone has no speech recognition. Type instead."; return }
        body.hush()
        unstop()
        _problem.value = null
        _listening.value = true; _partial.value = ""
        body.listen(
            onPartial = { _partial.value = it },
            onLevel = { _level.value = it },
            onFinal = { quiet(); if (review) heard.value = it else submit(it, spokenTurn = true) },
            onError = { quiet(); _problem.value = it },
        )
    }

    fun stopVoice() { body.unlisten(); quiet() }

    private fun quiet() {
        _listening.value = false
        _partial.value = ""
        _level.value = 0f
    }
}
