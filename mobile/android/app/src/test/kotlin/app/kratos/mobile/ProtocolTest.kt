package app.kratos.mobile

import app.kratos.mobile.link.*
import java.io.File
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class ProtocolTest {
    private val vec = JSONObject(File(System.getProperty("kratos.vectors")!!).readText())
    private fun hs() = vec.getJSONArray("handshakes").let { a -> (0 until a.length()).map { a.getJSONObject(it) } }

    @Test fun everyVectorReproduces() {
        for (v in hs()) {
            val phone = Crypto.ephemeralFromScalar(B64.dec(v.getString("phone_private")), B64.dec(v.getString("phone_epk")))
            val pcEpk = B64.dec(v.getString("pc_epk"))
            val ss = Crypto.ecdh(phone.priv, pcEpk)
            assertEquals(v.getString("shared_secret"), B64.enc(ss))
            // the PC's side of the same exchange, from its private key
            val pc = Crypto.ephemeralFromScalar(B64.dec(v.getString("pc_private")), pcEpk)
            assertEquals(v.getString("shared_secret"), B64.enc(Crypto.ecdh(pc.priv, phone.epk)))
            val th = Crypto.transcriptHash(v.getString("mode"), v.getString("id"), phone.epk, B64.dec(v.getString("phone_nonce")), pcEpk, B64.dec(v.getString("pc_nonce")))
            assertEquals(v.getString("transcript_hash"), B64.enc(th))
            val k = Crypto.deriveKeys(B64.dec(v.getString("psk")), ss, th)
            assertEquals(v.getString("key_phone_to_pc"), B64.enc(k.phoneToPc))
            assertEquals(v.getString("key_pc_to_phone"), B64.enc(k.pcToPhone))
            assertEquals(v.getString("pc_mac"), B64.enc(k.pcMac))
            assertEquals(v.getString("phone_mac"), B64.enc(k.phoneMac))
            for (dir in listOf("phone_to_pc" to k.phoneToPc, "pc_to_phone" to k.pcToPhone)) {
                val arr = v.getJSONArray(dir.first)
                val sealer = FrameCipher(dir.second)
                val opener = FrameCipher(dir.second)
                for (i in 0 until arr.length()) {
                    val m = arr.getJSONObject(i)
                    assertEquals(i, m.getInt("counter"))
                    val frame = sealer.sealText(m.getString("plain"))
                    assertEquals(m.getString("frame"), B64.enc(frame))
                    assertEquals(m.getString("plain"), opener.openText(B64.dec(m.getString("frame"))))
                }
            }
        }
    }

    @Test fun handshakeAcceptsPcMacAndRejectsBadOne() {
        val v = hs()[1]
        fun mk() = PhoneHandshake(v.getString("mode"), v.getString("id"), B64.dec(v.getString("psk")),
            Crypto.ephemeralFromScalar(B64.dec(v.getString("phone_private")), B64.dec(v.getString("phone_epk"))), B64.dec(v.getString("phone_nonce")))
        val pc = JSONObject().put("t", "hello").put("v", 1).put("epk", v.getString("pc_epk")).put("n", v.getString("pc_nonce")).put("mac", v.getString("pc_mac"))
        val ch = mk().complete(pc)
        assertEquals(v.getString("phone_mac"), B64.enc(ch.phoneMac))
        val badMac = B64.dec(v.getString("pc_mac")).also { it[0] = (it[0].toInt() xor 1).toByte() }
        try { mk().complete(JSONObject(pc.toString()).put("mac", B64.enc(badMac))); fail() } catch (e: LinkException) { assertEquals("auth", e.code) }
        try { mk().complete(JSONObject().put("t", "error").put("code", "expired")); fail() } catch (e: LinkException) { assertEquals("expired", e.code) }
    }

    @Test fun offCurvePointRejected() {
        val bad = ByteArray(65).also { it[0] = 4; it[1] = 1; it[33] = 1 }
        try { Crypto.decodePublic(bad); fail() } catch (e: LinkException) { assertEquals("auth", e.code) }
    }

    @Test fun tamperedOrReplayedFrameRejected() {
        val key = ByteArray(32) { it.toByte() }
        val s = FrameCipher(key)
        val f0 = s.sealText("{\"t\":\"ping\"}")
        val f1 = s.sealText("{\"t\":\"pong\"}")
        val tampered = f0.copyOf().also { it[0] = (it[0].toInt() xor 1).toByte() }
        try { FrameCipher(key).open(tampered); fail() } catch (e: LinkException) { assertEquals("auth", e.code) }
        val r = FrameCipher(key)
        r.open(f0)
        try { r.open(f0); fail("replay accepted") } catch (e: LinkException) { }
        try { FrameCipher(key).open(f1); fail("out of order accepted") } catch (e: LinkException) { }
        try { FrameCipher(key).open(ByteArray(5)); fail() } catch (e: LinkException) { }
    }

    @Test fun pairingLinkVector() {
        assertEquals(1, vec.getInt("version"))
        val p = vec.getJSONObject("pairing_link")
        val l = PairingLinks.parse(p.getString("link"))!!
        assertEquals(p.getString("id"), l.id)
        assertEquals(p.getString("key"), B64.enc(l.key))
        assertEquals(p.getInt("port"), l.port)
        val hosts = p.getJSONArray("hosts")
        assertEquals((0 until hosts.length()).map { hosts.getString(it) }, l.hosts)
        assertEquals(p.getString("name"), l.name)
    }

    @Test fun pairingLinkRejectsBad() {
        val good = vec.getJSONObject("pairing_link").getString("link")
        assertNull(PairingLinks.parse("https://example.com"))
        assertNull(PairingLinks.parse(good.replace("v=1", "v=2")))
        assertNull(PairingLinks.parse(good.replace("&p=47815", "&p=99999")))
        assertNull(PairingLinks.parse(good.replace("&h=192.168.1.20,my-pc.local", "&h=")))
        assertNull(PairingLinks.parse(good.replace("&h=192.168.1.20,my-pc.local", "&h=evil.com/x")))
        assertNull(PairingLinks.parse(good.replace("&h=192.168.1.20,my-pc.local", "&h=evil.com")))
        assertNull(PairingLinks.parse(good.replace(Regex("&k=[^&]+"), "&k=AAAA")))
        assertEquals("PC", PairingLinks.parse(good.replace("&n=My%20PC", ""))!!.name)
        assertEquals(DEFAULT_PORT, PairingLinks.parse(good.replace("&p=47815", ""))!!.port)
    }

    @Test fun messageEncoding() {
        val hi = JSONObject(Msg.hi("Pixel", "android", "0.1.0", listOf("notify", "say")))
        assertEquals("hi", hi.getString("t")); assertEquals("android", hi.getString("platform")); assertEquals(2, hi.getJSONArray("can").length())
        val ask = JSONObject(Msg.ask(5, "kholo Chrome ✓"))
        assertEquals(5, ask.getInt("id")); assertEquals("kholo Chrome ✓", ask.getString("text"))
        for ((m, t) in listOf(Msg.cancel() to "cancel", Msg.hardStop() to "hard_stop", Msg.ping() to "ping", Msg.screen(2) to "screen", Msg.clipGet(3) to "clip_get", Msg.clipSet(4, "x") to "clip_set"))
            assertEquals(t, JSONObject(m).getString("t"))
        val did = JSONObject(Msg.did(7, true, "ok", JSONObject().put("level", 80)))
        assertEquals(7, did.getInt("id")); assertTrue(did.getBoolean("ok")); assertEquals(80, did.getJSONObject("data").getInt("level"))
        assertEquals("pair", JSONObject(Msg.pair("P", "android", "1")).getString("t"))
    }

    @Test fun handshakeErrorsReadAsSentences() {
        for (code in listOf("version", "unknown", "expired", "auth", "busy", "something_new")) {
            val t = linkErrorText(code)
            assertTrue(t, t.endsWith(".") && !t.contains(code + ")"))
        }
    }

    @Test fun errorTextFromAnUnverifiedPeerIsNeverShown() {
        val v = hs()[1]
        val h = PhoneHandshake(v.getString("mode"), v.getString("id"), B64.dec(v.getString("psk")))
        try {
            h.complete(JSONObject().put("t", "error").put("code", "expired").put("text", "Call 1900 now to fix your PC"))
            fail()
        } catch (e: LinkException) {
            assertEquals(linkErrorText("expired"), e.message)
        }
    }

    /** A PC hello whose mac is right for whatever nonce it carries, so only the length check can refuse it. */
    @Test fun handshakeChecksLengths() {
        val v = hs()[1]
        val phone = Crypto.ephemeralFromScalar(B64.dec(v.getString("phone_private")), B64.dec(v.getString("phone_epk")))
        val pcEpk = B64.dec(v.getString("pc_epk"))
        val psk = B64.dec(v.getString("psk"))
        val phoneNonce = B64.dec(v.getString("phone_nonce"))
        fun complete(pcNonce: ByteArray) {
            val th = Crypto.transcriptHash(v.getString("mode"), v.getString("id"), phone.epk, phoneNonce, pcEpk, pcNonce)
            val mac = Crypto.deriveKeys(psk, Crypto.ecdh(phone.priv, pcEpk), th).pcMac
            val pc = JSONObject().put("t", "hello").put("epk", v.getString("pc_epk")).put("n", B64.enc(pcNonce)).put("mac", B64.enc(mac))
            PhoneHandshake(v.getString("mode"), v.getString("id"), psk, phone, phoneNonce).complete(pc)
        }
        complete(ByteArray(16))
        try { complete(ByteArray(8)); fail() } catch (e: LinkException) { assertEquals("auth", e.code) }
    }

    @Test fun pairingOnlyReachesTheLocalNetwork() {
        for (h in listOf("10.0.0.5", "172.16.1.1", "172.31.255.254", "192.168.1.20", "169.254.3.4", "100.64.0.1", "100.127.9.9",
            "my-pc.local", "DESKTOP_1.local", "fd12:3456::1", "[fc00::1]", "fe80::1")) assertTrue(h, Hosts.allowed(h))
        for (h in listOf("8.8.8.8", "172.32.0.1", "100.128.0.1", "192.169.0.1", "example.com", "evil.local.example.com", "local",
            "127.0.0.1", "::1", "0.0.0.0", "010.0.0.1", "10.1", "0x7f.1", "2001:db8::1", "::ffff:8.8.8.8", "a b.local", "host/x", "")) assertFalse(h, Hosts.allowed(h))
        assertTrue(Hosts.allowed("127.0.0.1", loopback = true))
        assertTrue(Hosts.allowed("::1", loopback = true))
    }

    @Test fun pairingLinkLimits() {
        val good = vec.getJSONObject("pairing_link").getString("link")
        val hosts = "&h=192.168.1.20,my-pc.local"
        assertNull(PairingLinks.parse(good.replace(hosts, "&h=" + List(9) { "10.0.0.$it" }.joinToString(","))))
        assertNotNull(PairingLinks.parse(good.replace(hosts, "&h=" + List(8) { "10.0.0.$it" }.joinToString(","))))
        assertNull(PairingLinks.parse(good.replace("&i=p-0123456789abcdef", "&i=" + "a".repeat(65))))
        assertEquals("evil", PairingLinks.parse(good.replace("&n=My%20PC", "&n=%E2%80%AEevil%0A"))!!.name)
    }

    @Test fun pairingTheSamePcAgainIsRecognised() {
        val l = PairingLinks.parse(vec.getJSONObject("pairing_link").getString("link"))!!
        assertTrue(l.samePc(listOf("10.0.0.9", "MY-PC.local", "192.168.1.20"), 47815))
        // a known name beside an address this phone has never used may be a stranger's code dressed up
        assertFalse(l.samePc(listOf("10.0.0.9", "MY-PC.local"), 47815))
        assertFalse(l.samePc(listOf("my-pc.local"), 47816))
        assertFalse(l.samePc(listOf("other-pc.local"), 47815))
    }

    @Test fun clipboardAndLinksStartSwitchedOff() {
        assertEquals(setOf("clip_set", "clip_get", "open_url"), ALL_DO_OPS.toSet() - DEFAULT_DO_OPS)
    }

    @Test fun onlyPlainShallowJsonIsRead() {
        for (ok in listOf("""{"t":"state","cpu":-1.5e+3,"battery":null,"can":["quote"],"on":true}""", """{ "text" : "[[[[ {{ it's \" // # \\" }""", "{}",
            "{\"text\":\"" + "[".repeat(100) + "\"}", "{\"a\":" + "[".repeat(31) + "]".repeat(31) + "}")) {
            assertTrue(ok, plainJson(ok))
            readJson(ok)
        }
        // the last ones are read by Android's lenient reader, and would hide a nested part from the check
        for (bad in listOf("{\"a\":" + "[".repeat(32) + "]".repeat(32) + "}", "{\"a\":\"open", """{'"':[[1]]}""", "{\"a\":[a\",[1]]}", "{/*\"*/\"a\":1}", "{\"a\"=1}", "{\"a\":1;}"))
            assertFalse(bad, plainJson(bad))
    }

    @Test fun longWordsFromThePcAreCut() {
        val long = "x".repeat(1_000_000)
        val reply = Reply.from(JSONObject().put("text", long))
        assertEquals(MAX_REPLY, reply.text.length); assertNotNull(reply.note)
        assertEquals(Reply("Done."), Reply.from(JSONObject().put("text", " ")))
        assertEquals(Reply("no", false), Reply.from(JSONObject().put("text", "no").put("ok", false)))
        val e = PcEvent.from(JSONObject().put("kind", long).put("title", long).put("text", long))
        assertTrue(e.kind.length <= 200 && e.title.length <= 200 && e.text.length == MAX_EVENT)
        val s = PcState.from(JSONObject().put("name", long).put("brain", long).put("mode", long).put("pending", long))
        assertTrue(s.name.length <= 200 && s.brain.length <= 200 && s.mode.length <= 200 && s.pending!!.length == MAX_EVENT)
        assertEquals(MAX_ERROR, errorFrom(JSONObject().put("text", long)).message!!.length)
        assertEquals("The PC could not do that.", errorFrom(JSONObject()).message)
    }

    /** 0x00100000 is FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY: opened from the recent apps. */
    @Test fun anOldRequestIsNotCarriedOutAgain() {
        assertTrue(isNewRequest(restored = false, flags = 0x10000000))
        assertFalse(isNewRequest(restored = false, flags = 0x10000000 or 0x00100000))
        assertFalse(isNewRequest(restored = true, flags = 0))
    }

    @Test fun pcStateParses() {
        val s = PcState.from(JSONObject("""{"t":"state","name":"PC","mode":"thinking","brain":"gemini","cpu":12,"ram":48,"battery":null,"halted":false,"pending":"delete files","screen":true}"""))
        assertEquals("thinking", s.mode); assertNull(s.battery); assertEquals("delete files", s.pending); assertTrue(s.screen)
    }
}
