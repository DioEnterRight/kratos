package app.kratos.mobile

import android.app.Application
import app.kratos.mobile.brain.Brain
import app.kratos.mobile.brain.Device
import app.kratos.mobile.brain.Gemini
import app.kratos.mobile.brain.Listener
import app.kratos.mobile.brain.Speaker
import app.kratos.mobile.link.LinkManager
import app.kratos.mobile.store.Store
import app.kratos.mobile.ui.Assistant
import app.kratos.mobile.svc.LinkService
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
    lateinit var link: LinkManager
    lateinit var brain: Brain
    lateinit var assistant: Assistant

    override fun onCreate() {
        super.onCreate()
        store = Store(this)
        speaker = Speaker(this) { store.settings.value.lang }
        listener = Listener(this) { store.settings.value.lang }
        device = Device(this) { speaker.speak(it) }
        link = LinkManager(this, store, device, scope)
        val gemini = Gemini({ store.geminiKey() }, { n, a -> brain.execTool(n, a) })
        brain = Brain(store, device, gemini, link)
        assistant = Assistant(this)
        scope.launch { link.events.collect { assistant.pcEvent(it.title, it.text) } }
        // unpaired from either side: nothing left for the background link to do
        scope.launch { store.paired.collect { if (it == null) LinkService.sync(this@KratosApp, false) } }
        link.start()
    }
}
