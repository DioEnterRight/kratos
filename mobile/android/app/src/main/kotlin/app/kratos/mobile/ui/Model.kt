package app.kratos.mobile.ui

import app.kratos.mobile.KratosApp
import app.kratos.mobile.link.Reply
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

enum class Target { PHONE, PC }
enum class OrbState { Idle, Listening, Thinking, Speaking }
data class ChatMsg(val id: Int, val fromUser: Boolean, val text: String, val error: Boolean = false)

/** What the screens share: the conversation, what is running, and requests that arrive from outside. */
class Assistant(private val app: KratosApp) {
    private val _messages = MutableStateFlow<List<ChatMsg>>(emptyList())
    val messages: StateFlow<List<ChatMsg>> = _messages
    private val _target = MutableStateFlow(Target.PHONE)
    val target: StateFlow<Target> = _target
    private val _thinking = MutableStateFlow(false)
    val thinking: StateFlow<Boolean> = _thinking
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
    /** Text shared into KRATOS from another app, waiting for the person to pick what to do. */
    val shared = MutableStateFlow<String?>(null)

    private var nextId = 0
    private var job: Job? = null

    fun setTarget(t: Target) { _target.value = t }

    private fun add(fromUser: Boolean, text: String, error: Boolean = false) {
        _messages.value = (_messages.value + ChatMsg(++nextId, fromUser, text, error)).takeLast(60)
    }

    fun clear() { _messages.value = emptyList() }

    /** An alert from the PC also belongs in the conversation. */
    fun pcEvent(title: String, text: String) = add(false, if (text.isBlank()) title else "$title. $text")

    fun submit(text: String, target: Target = _target.value, spokenTurn: Boolean = false) {
        val t = text.trim()
        if (t.isEmpty() || _thinking.value) return
        _problem.value = null
        app.speaker.stop()
        add(true, t)
        _thinking.value = true
        job = app.scope.launch {
            val reply = try {
                if (target == Target.PC) app.brain.askPc(t) else app.brain.askPhone(t)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                Reply("That did not work. Try again.", false)
            }
            add(false, reply.text, !reply.ok)
            _thinking.value = false
            if (app.store.settings.value.spoken) {
                // a spoken question gets a spoken follow-up: listen again, once the answer is out
                val again = spokenTurn && reply.text.trimEnd().endsWith("?")
                app.speaker.speak(reply.text) { if (again) startVoice() }
            }
        }
    }

    /** Shared text: talked about, never obeyed. */
    fun askAbout(text: String) {
        if (_thinking.value) return
        add(true, text.take(600))
        _thinking.value = true
        job = app.scope.launch {
            val reply = app.brain.askAbout(text)
            add(false, reply.text, !reply.ok)
            _thinking.value = false
        }
    }

    /** Stop whatever is running: the answer being fetched, the speech, and the PC's task. */
    fun stop() {
        job?.cancel()
        job = null
        if (_thinking.value) {
            _thinking.value = false
            add(false, "Stopped.")
        }
        app.speaker.stop()
        // always: with no key, "This phone" hands the question to the PC
        app.link.cancel()
    }

    fun askPcOnly(text: String) {
        val t = text.trim()
        if (t.isEmpty() || _pcBusy.value) return
        _pcBusy.value = true; _pcReply.value = null
        app.scope.launch {
            _pcReply.value = app.brain.askPc(t)
            _pcBusy.value = false
        }
    }

    fun startVoice() {
        if (!app.listener.available()) { _problem.value = "This phone has no speech recognition. Type instead."; return }
        app.speaker.stop()
        _problem.value = null
        _listening.value = true; _partial.value = ""
        app.listener.start(
            onPartial = { _partial.value = it },
            onLevel = { _level.value = it },
            onFinal = { quiet(); submit(it, spokenTurn = true) },
            onError = { quiet(); _problem.value = it },
        )
    }

    fun stopVoice() { app.listener.stop(); quiet() }

    private fun quiet() {
        _listening.value = false
        _partial.value = ""
        _level.value = 0f
    }
}
