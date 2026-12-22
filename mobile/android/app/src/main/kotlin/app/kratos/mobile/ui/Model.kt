package app.kratos.mobile.ui

import app.kratos.mobile.KratosApp
import app.kratos.mobile.link.Reply
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

enum class Target { PHONE, PC }
enum class OrbState { Idle, Listening, Thinking, Speaking }
data class ChatMsg(val fromUser: Boolean, val text: String, val error: Boolean = false)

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
    private val _pcReply = MutableStateFlow<Reply?>(null)
    val pcReply: StateFlow<Reply?> = _pcReply
    private val _pcBusy = MutableStateFlow(false)
    val pcBusy: StateFlow<Boolean> = _pcBusy

    fun setTarget(t: Target) { _target.value = t }

    private fun add(m: ChatMsg) { _messages.value = (_messages.value + m).takeLast(60) }

    fun submit(text: String, target: Target = _target.value) {
        val t = text.trim()
        if (t.isEmpty() || _thinking.value) return
        add(ChatMsg(true, t))
        _thinking.value = true
        app.scope.launch {
            val reply = try {
                if (target == Target.PC) app.brain.askPc(t) else app.brain.askPhone(t)
            } catch (e: Exception) { Reply("That did not work. Try again.", false) }
            add(ChatMsg(false, reply.text, !reply.ok))
            _thinking.value = false
            if (app.store.settings.value.spoken) app.speaker.speak(reply.text)
        }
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

    fun startVoice(onProblem: (String) -> Unit) {
        if (!app.listener.available()) { onProblem("This phone has no speech recognition. Type instead."); return }
        app.speaker.stop()
        _listening.value = true; _partial.value = ""
        app.listener.start(
            onPartial = { _partial.value = it },
            onFinal = { _listening.value = false; _partial.value = ""; submit(it) },
            onError = { _listening.value = false; _partial.value = ""; onProblem(it) },
        )
    }

    fun stopVoice() { app.listener.stop(); _listening.value = false }
}
