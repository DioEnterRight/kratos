package app.kratos.mobile.brain

import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.speech.tts.TextToSpeech
import android.speech.tts.UtteranceProgressListener
import java.util.Locale
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

fun localeFor(lang: String): Locale = when (lang) {
    "en" -> Locale.US
    "hi" -> Locale("hi", "IN")
    else -> Locale.getDefault()
}

class Speaker(ctx: Context, private val lang: () -> String) {
    private val main = Handler(Looper.getMainLooper())
    private var ready = false
    private var failed = false
    private var queued: String? = null
    private var after: (() -> Unit)? = null
    private val _speaking = MutableStateFlow(false)
    val speaking: StateFlow<Boolean> = _speaking
    private val _beat = MutableStateFlow(0f)
    /** Flicks up on every spoken word, so the core can move with the voice. */
    val beat: StateFlow<Float> = _beat
    /** The sentence being said, or empty. The engine reports from its own thread and late, so older ones are ignored. */
    private var current = ""
    private var sentences = 0
    private var tts: TextToSpeech? = TextToSpeech(ctx.applicationContext) { st ->
        ready = st == TextToSpeech.SUCCESS
        failed = !ready
        if (ready) queued?.let { say(it) }
        queued = null
    }

    init {
        tts?.setOnUtteranceProgressListener(object : UtteranceProgressListener() {
            override fun onStart(utteranceId: String?) = about(utteranceId) { _speaking.value = true }
            override fun onRangeStart(utteranceId: String?, start: Int, end: Int, frame: Int) = about(utteranceId) { _beat.value = if (_beat.value > 0.5f) 0.25f else 0.8f }
            override fun onDone(utteranceId: String?) = about(utteranceId) {
                val next = after
                finished()
                next?.invoke()
            }
            override fun onStop(utteranceId: String?, interrupted: Boolean) = about(utteranceId) { finished() }
            @Deprecated("Deprecated in Java")
            override fun onError(utteranceId: String?) = about(utteranceId) { finished() }
        })
    }

    /** Decided on the main thread, where sentences start and stop, so a report cannot overtake a stop. */
    private fun about(utteranceId: String?, f: () -> Unit) { main.post { if (utteranceId == current) f() } }

    private fun finished() { current = ""; after = null; _speaking.value = false; _beat.value = 0f }

    /**
     * False when this phone has no working voice. `onDone` runs once the words are out; a stop or a
     * newer sentence drops it. Main thread only.
     */
    fun speak(text: String, onDone: (() -> Unit)? = null): Boolean {
        if (failed) return false
        after = onDone
        if (!ready) { queued = text; return true }
        return say(text)
    }

    private fun say(text: String): Boolean {
        val t = tts ?: return false
        t.language = localeFor(lang())
        current = "kratos-${++sentences}"
        val taken = t.speak(text.take(900), TextToSpeech.QUEUE_FLUSH, null, current) == TextToSpeech.SUCCESS
        if (!taken) finished()
        return taken
    }

    fun stop() { queued = null; finished(); tts?.stop() }
}

/** Wraps SpeechRecognizer. Call every method on the main thread. */
class Listener(private val ctx: Context, private val lang: () -> String) {
    private var rec: SpeechRecognizer? = null

    fun available(): Boolean = SpeechRecognizer.isRecognitionAvailable(ctx)

    fun start(onPartial: (String) -> Unit, onLevel: (Float) -> Unit, onFinal: (String) -> Unit, onError: (String) -> Unit) {
        stop()
        val r = SpeechRecognizer.createSpeechRecognizer(ctx)
        rec = r
        r.setRecognitionListener(object : RecognitionListener {
            override fun onReadyForSpeech(params: Bundle?) {}
            override fun onBeginningOfSpeech() {}
            // recognisers report roughly -2 (silence) to 10 dB (loud speech)
            override fun onRmsChanged(rmsdB: Float) { onLevel(((rmsdB + 2f) / 12f).coerceIn(0f, 1f)) }
            override fun onBufferReceived(buffer: ByteArray?) {}
            override fun onEndOfSpeech() {}
            override fun onEvent(eventType: Int, params: Bundle?) {}
            override fun onPartialResults(partialResults: Bundle?) {
                partialResults?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull()?.let(onPartial)
            }
            override fun onResults(results: Bundle?) {
                val t = results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull().orEmpty()
                cleanup()
                if (t.isBlank()) onError("I did not catch that. Try again.") else onFinal(t)
            }
            override fun onError(error: Int) {
                cleanup()
                onError(when (error) {
                    SpeechRecognizer.ERROR_NO_MATCH, SpeechRecognizer.ERROR_SPEECH_TIMEOUT -> "I did not catch that. Try again."
                    SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> "Turn on the microphone for KRATOS to use voice."
                    SpeechRecognizer.ERROR_NETWORK, SpeechRecognizer.ERROR_NETWORK_TIMEOUT -> "Voice needs an internet connection on this phone."
                    SpeechRecognizer.ERROR_RECOGNIZER_BUSY -> "Voice is busy. Try again in a moment."
                    else -> "Voice did not work. Try again, or type."
                })
            }
        })
        val i = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
            .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE, localeFor(lang()).toLanguageTag())
        r.startListening(i)
    }

    fun stop() { try { rec?.stopListening() } catch (_: Exception) {}; cleanup() }

    private fun cleanup() { try { rec?.destroy() } catch (_: Exception) {}; rec = null }
}
