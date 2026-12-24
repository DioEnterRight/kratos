package app.kratos.mobile.link

import java.math.BigInteger
import java.security.AlgorithmParameters
import java.security.GeneralSecurityException
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.MessageDigest
import java.security.PrivateKey
import java.security.PublicKey
import java.security.SecureRandom
import java.security.spec.ECGenParameterSpec
import java.security.spec.ECParameterSpec
import java.security.spec.ECPoint
import java.security.spec.ECPrivateKeySpec
import java.security.spec.ECPublicKeySpec
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.KeyAgreement
import javax.crypto.Mac
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/** Pure-JVM crypto for KRATOS Link v1 (no android.* imports so it runs in unit tests). */
object B64 {
    private val enc = Base64.getUrlEncoder().withoutPadding()
    private val dec = Base64.getUrlDecoder()
    fun enc(b: ByteArray): String = enc.encodeToString(b)
    fun dec(s: String): ByteArray = dec.decode(s)
    fun stdEnc(b: ByteArray): String = Base64.getEncoder().encodeToString(b)
    fun stdDec(s: String): ByteArray = Base64.getDecoder().decode(s)
}

class LinkException(val code: String, message: String) : Exception(message)

class Ephemeral(val priv: PrivateKey, val epk: ByteArray)

object Crypto {
    private val params: ECParameterSpec by lazy {
        val ap = AlgorithmParameters.getInstance("EC")
        ap.init(ECGenParameterSpec("secp256r1"))
        ap.getParameterSpec(ECParameterSpec::class.java)
    }
    private val rng = SecureRandom()

    fun random(n: Int): ByteArray = ByteArray(n).also { rng.nextBytes(it) }

    private fun fixed32(v: BigInteger): ByteArray {
        val raw = v.toByteArray()
        val out = ByteArray(32)
        val src = if (raw.size > 32) raw.copyOfRange(raw.size - 32, raw.size) else raw
        System.arraycopy(src, 0, out, 32 - src.size, src.size)
        return out
    }

    fun encodePoint(p: ECPoint): ByteArray = byteArrayOf(4) + fixed32(p.affineX) + fixed32(p.affineY)

    fun newEphemeral(): Ephemeral {
        val g = KeyPairGenerator.getInstance("EC")
        g.initialize(ECGenParameterSpec("secp256r1"))
        val kp = g.generateKeyPair()
        val w = (kp.public as java.security.interfaces.ECPublicKey).w
        return Ephemeral(kp.private, encodePoint(w))
    }

    /** Test helper: build an ephemeral from a raw 32-byte scalar and its known public point. */
    fun ephemeralFromScalar(scalar: ByteArray, epk: ByteArray): Ephemeral {
        val priv = KeyFactory.getInstance("EC").generatePrivate(ECPrivateKeySpec(BigInteger(1, scalar), params))
        return Ephemeral(priv, epk)
    }

    fun decodePublic(b: ByteArray): PublicKey {
        if (b.size != 65 || b[0].toInt() != 4) throw LinkException("auth", "bad public key")
        val x = BigInteger(1, b.copyOfRange(1, 33))
        val y = BigInteger(1, b.copyOfRange(33, 65))
        val p = (params.curve.field as java.security.spec.ECFieldFp).p
        if (x >= p || y >= p) throw LinkException("auth", "point out of range")
        val lhs = y.multiply(y).mod(p)
        val rhs = (x.pow(3) + params.curve.a.multiply(x) + params.curve.b).mod(p)
        if (lhs != rhs) throw LinkException("auth", "point not on curve")
        return KeyFactory.getInstance("EC").generatePublic(ECPublicKeySpec(ECPoint(x, y), params))
    }

    fun ecdh(priv: PrivateKey, peerEpk: ByteArray): ByteArray {
        val ka = KeyAgreement.getInstance("ECDH")
        ka.init(priv)
        ka.doPhase(decodePublic(peerEpk), true)
        val s = ka.generateSecret()
        return if (s.size == 32) s else fixed32(BigInteger(1, s))
    }

    fun sha256(vararg parts: ByteArray): ByteArray {
        val md = MessageDigest.getInstance("SHA-256")
        parts.forEach { md.update(it) }
        return md.digest()
    }

    fun hmac(key: ByteArray, data: ByteArray): ByteArray {
        val m = Mac.getInstance("HmacSHA256")
        m.init(SecretKeySpec(key, "HmacSHA256"))
        return m.doFinal(data)
    }

    /** RFC 5869 HKDF-SHA256. */
    fun hkdf(salt: ByteArray, ikm: ByteArray, info: ByteArray, length: Int): ByteArray {
        val prk = hmac(if (salt.isEmpty()) ByteArray(32) else salt, ikm)
        val out = java.io.ByteArrayOutputStream()
        var t = ByteArray(0)
        var i = 1
        while (out.size() < length) {
            t = hmac(prk, t + info + byteArrayOf(i.toByte()))
            out.write(t)
            i++
        }
        return out.toByteArray().copyOf(length)
    }

    fun constantTimeEquals(a: ByteArray, b: ByteArray): Boolean = MessageDigest.isEqual(a, b)

    fun transcriptHash(mode: String, id: String, epkPhone: ByteArray, nPhone: ByteArray, epkPc: ByteArray, nPc: ByteArray): ByteArray {
        val z = byteArrayOf(0)
        return sha256(
            "kratos-link-v1".toByteArray(), z, mode.toByteArray(), z, id.toByteArray(), z,
            epkPhone, nPhone, epkPc, nPc,
        )
    }

    class Keys(val th: ByteArray, val phoneToPc: ByteArray, val pcToPhone: ByteArray, val pcMac: ByteArray, val phoneMac: ByteArray)

    fun deriveKeys(psk: ByteArray, shared: ByteArray, th: ByteArray): Keys {
        val okm = hkdf(psk, shared, "kratos-link-v1 keys".toByteArray() + th, 128)
        return Keys(
            th,
            okm.copyOfRange(0, 32), okm.copyOfRange(32, 64),
            hmac(okm.copyOfRange(64, 96), th), hmac(okm.copyOfRange(96, 128), th),
        )
    }
}

/** One direction of the sealed channel: AES-256-GCM, nonce = 4 zero bytes || u64 BE counter. */
class FrameCipher(private val key: ByteArray) {
    private var counter = 0L

    private fun nonce(c: Long): ByteArray {
        val n = ByteArray(12)
        for (i in 0 until 8) n[11 - i] = (c ushr (8 * i)).toByte()
        return n
    }

    @Synchronized
    fun seal(plain: ByteArray): ByteArray {
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.ENCRYPT_MODE, SecretKeySpec(key, "AES"), GCMParameterSpec(128, nonce(counter)))
        counter++
        return c.doFinal(plain)
    }

    @Synchronized
    fun open(frame: ByteArray): ByteArray {
        if (frame.size < 16) throw LinkException("auth", "short frame")
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.DECRYPT_MODE, SecretKeySpec(key, "AES"), GCMParameterSpec(128, nonce(counter)))
        val out = try {
            c.doFinal(frame)
        } catch (e: GeneralSecurityException) {
            throw LinkException("auth", "frame rejected")
        }
        counter++
        return out
    }

    fun sealText(s: String): ByteArray = seal(s.toByteArray(Charsets.UTF_8))
    fun openText(b: ByteArray): String = String(open(b), Charsets.UTF_8)
}
