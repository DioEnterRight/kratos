package app.kratos.mobile

import android.app.Application
import app.kratos.mobile.brain.Brain
import app.kratos.mobile.brain.Device
import app.kratos.mobile.brain.Gemini
import app.kratos.mobile.brain.Listener
import app.kratos.mobile.brain.Speaker
import app.kratos.mobile.brain.tool
import app.kratos.mobile.control.Control
import app.kratos.mobile.link.LinkManager
import app.kratos.mobile.link.Pairing
import app.kratos.mobile.store.Store
import app.kratos.mobile.svc.LinkService
import app.kratos.mobile.ui.Assistant
import app.kratos.mobile.ui.Body
import app.kratos.mobile.ui.OrbField
import app.kratos.mobile.ui.Target
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

class KratosApp : Application() {
    val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    lateinit var store: Store
    lateinit var speaker: Speaker
    lateinit var listener: Listener
    lateinit var device: Device
    lateinit var control: Control
    lateinit var link: LinkManager
    lateinit var pairing: Pairing
    lateinit var mind: Gemini
    lateinit var assistant: Assistant

    override fun onCreate() {
        super.onCreate()
        store = Store(this)
        speaker = Speaker(this) { store.settings.value.lang }
        listener = Listener(this) { store.settings.value.lang }
        device = Device(this) {
            when {
                assistant.listening.value -> "The phone is listening right now."
                assistant.say(it) -> null
                else -> "This phone has no working voice."
            }
        }
        control = Control(this, scope, device)
        link = LinkManager(this, store, device, control, scope)
        control.stopAll = { link.dropJobs(); link.cancel() }
        pairing = Pairing(scope, link::askPairing, link::sealPairing, link::adoptPairing)
        mind = Gemini({ store.geminiKey() }, { n, a -> device.tool(n, a) }, { store.hasGeminiKey.value })
        val brain = Brain(device::run, mind, link) { store.paired.value != null }
        assistant = Assistant(scope, PhoneBody(), mind::forget) { text, toPc, quote -> brain.ask(text, toPc, quote) }
        scope.launch { link.events.collect { assistant.pcEvent(it.title, it.text) } }
        scope.launch {
            var last = store.paired.value?.id
            store.paired.collect {
                if (it?.id != last) assistant.pcChanged()
                last = it?.id
                // unpaired from either side: nothing left for the background link to do, and nobody at the PC to ask
                if (it == null) { assistant.setTarget(Target.PHONE); LinkService.sync(this@KratosApp, false) }
            }
        }
        link.start()
        // the finest layer of the core takes a moment to work out: begin before the first screen asks for it
        scope.launch(Dispatchers.Default) { OrbField.veils }
    }

    private inner class PhoneBody : Body {
        override val readAloud get() = store.settings.value.spoken
        override fun speak(text: String, onDone: (() -> Unit)?): Boolean = speaker.speak(text, onDone)
        override fun hush() = speaker.stop()
        override fun canListen() = listener.available()
        override fun listen(onPartial: (String) -> Unit, onLevel: (Float) -> Unit, onFinal: (String) -> Unit, onError: (String) -> Unit) =
            listener.start(onPartial, onLevel, onFinal, onError)
        override fun unlisten() = listener.stop()
        override fun cancelPc(): Boolean {
            val matters = link.waiting || link.pc.value?.busy == true
            return link.cancel { if (matters) assistant.stopUnheard() } || !matters
        }
    }
}
