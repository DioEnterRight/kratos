package app.kratos.mobile.store

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import app.kratos.mobile.link.ALL_DO_OPS
import app.kratos.mobile.link.DEFAULT_DO_OPS
import app.kratos.mobile.link.opsForNewPc
import app.kratos.mobile.link.samePc
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONArray
import org.json.JSONObject

/** Wraps secrets at rest. The Android implementation keeps an AES-GCM key inside the Keystore. */
interface SecureBox {
    fun seal(plain: ByteArray): ByteArray
    fun open(blob: ByteArray): ByteArray
}

class KeystoreBox(private val alias: String = "kratos_box_v1") : SecureBox {
    private fun key(): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (ks.getKey(alias, null) as? SecretKey)?.let { return it }
        val g = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        g.init(
            KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build(),
        )
        return g.generateKey()
    }

    override fun seal(plain: ByteArray): ByteArray {
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.ENCRYPT_MODE, key())
        return c.iv + c.doFinal(plain)
    }

    override fun open(blob: ByteArray): ByteArray {
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, blob, 0, 12))
        return c.doFinal(blob, 12, blob.size - 12)
    }
}

data class Paired(val id: String, val key: ByteArray, val hosts: List<String>, val port: Int, val pcName: String)

data class Settings(
    val accent: Int = 0,
    val spoken: Boolean = true,
    val lang: String = "system", // system | en | hi
    /** The link stays up while the app is closed. On unless the person says otherwise: without it Android ends the link after seconds. */
    val background: Boolean = true,
    val allowedOps: Set<String> = DEFAULT_DO_OPS,
)

object Accents {
    // red, green and amber are left out on purpose: they mean danger, success and attention
    val names = listOf("Cyan", "Violet", "Blue", "Rose", "White")
    val colors = listOf(0xFF00E5FF, 0xFFA66BFF, 0xFF4D8DFF, 0xFFFF5C8A, 0xFFE8EEF5)
}

class Store(ctx: Context, private val box: SecureBox = KeystoreBox()) {
    private val sp = ctx.applicationContext.getSharedPreferences("kratos", Context.MODE_PRIVATE)

    private val _settings = MutableStateFlow(loadSettings())
    val settings: StateFlow<Settings> = _settings

    private val _paired = MutableStateFlow(loadPaired())
    val paired: StateFlow<Paired?> = _paired

    private val _hasGeminiKey = MutableStateFlow(geminiKey() != null)
    val hasGeminiKey: StateFlow<Boolean> = _hasGeminiKey

    private fun loadSettings(): Settings {
        val ops = sp.getString("ops", null)?.split(',')?.filter { it in ALL_DO_OPS }?.toSet() ?: DEFAULT_DO_OPS
        return Settings(
            accent = sp.getInt("accent2", 0).coerceIn(0, Accents.colors.size - 1),
            spoken = sp.getBoolean("spoken", true),
            lang = sp.getString("lang", "system") ?: "system",
            // a new name: the old one was written as "off" by any change of another setting, whoever chose it or not
            background = sp.getBoolean("stay_linked", true),
            allowedOps = ops,
        )
    }

    fun update(f: (Settings) -> Settings) {
        val s = f(_settings.value)
        sp.edit()
            .putInt("accent2", s.accent).putBoolean("spoken", s.spoken).putString("lang", s.lang)
            .putBoolean("stay_linked", s.background).putString("ops", s.allowedOps.joinToString(","))
            .apply()
        _settings.value = s
    }

    /** "Disconnect" in the notification: no link until the app is opened again, also not after a restart. */
    var paused: Boolean
        get() = sp.getBoolean("paused", false)
        set(on) = sp.edit().putBoolean("paused", on).apply()

    private fun readSecret(name: String): ByteArray? {
        val raw = sp.getString(name, null) ?: return null
        return try { box.open(Base64.decode(raw, Base64.NO_WRAP)) } catch (e: Exception) { null }
    }

    private fun sealed(bytes: ByteArray): String = Base64.encodeToString(box.seal(bytes), Base64.NO_WRAP)

    private fun writeSecret(name: String, bytes: ByteArray?) {
        if (bytes == null) sp.edit().remove(name).apply()
        else sp.edit().putString(name, sealed(bytes)).apply()
    }

    private fun loadPaired(): Paired? {
        val b = readSecret("paired") ?: return null
        return try {
            val j = JSONObject(String(b, Charsets.UTF_8))
            val hosts = j.getJSONArray("hosts").let { a -> (0 until a.length()).map { a.getString(it) } }
            Paired(j.getString("id"), app.kratos.mobile.link.B64.dec(j.getString("key")), hosts, j.getInt("port"), j.optString("name", "PC"))
        } catch (e: Exception) { null }
    }

    /** The slow half of storing a pairing. It throws when the Keystore refuses; nothing is stored yet. */
    fun sealPaired(p: Paired): String {
        val j = JSONObject().put("id", p.id).put("key", app.kratos.mobile.link.B64.enc(p.key))
            .put("hosts", JSONArray(p.hosts)).put("port", p.port).put("name", p.pcName)
        return sealed(j.toString().toByteArray(Charsets.UTF_8))
    }

    /** From here on the phone belongs to this PC. One that was not here before starts without the clipboard and links. */
    fun adoptPaired(p: Paired, sealed: String) {
        val old = _paired.value
        if (old == null || !samePc(p.hosts, p.port, old.hosts, old.port)) update { it.copy(allowedOps = opsForNewPc(it.allowedOps)) }
        sp.edit().putString("paired", sealed).apply()
        _paired.value = p
    }

    fun forgetPaired() { writeSecret("paired", null); _paired.value = null }

    fun geminiKey(): String? = readSecret("gemini")?.toString(Charsets.UTF_8)?.takeIf { it.isNotBlank() }

    /** False when the Keystore refused to encrypt; nothing is stored then. */
    fun setGeminiKey(k: String?): Boolean {
        val t = k?.trim().orEmpty()
        val ok = try {
            writeSecret("gemini", if (t.isEmpty()) null else t.toByteArray(Charsets.UTF_8))
            true
        } catch (e: Exception) { false }
        if (ok) _hasGeminiKey.value = t.isNotEmpty()
        return ok
    }
}
