import CryptoKit
import XCTest
@testable import Kratos

@MainActor
final class LinkFlowTests: XCTestCase {
    func testHandshakeAndSealedMessages() async throws {
        let pc = FakePC()
        pc.devices["d-1"] = randomBytes(32)
        let (a, b) = MemoryTransport.pair()
        async let server: (SealedConnection, String)? = pc.handshake(b)
        let ch = try await Handshake.client(a, mode: "device", id: "d-1", psk: pc.devices["d-1"]!)
        let accepted = try await server
        let (srv, mode) = try XCTUnwrap(accepted)
        XCTAssertEqual(mode, "device")
        let phone = SealedConnection(a, channel: ch)
        try phone.send(["t": "ping"])
        let got = try await srv.receive()
        XCTAssertEqual(got["t"] as? String, "ping")
        try srv.send(["t": "pong"])
        let back = try await phone.receive()
        XCTAssertEqual(back["t"] as? String, "pong")
    }

    func testWrongKeyFailsClosed() async throws {
        let pc = FakePC()
        pc.devices["d-1"] = randomBytes(32)
        let (a, b) = MemoryTransport.pair()
        Task { _ = try? await pc.handshake(b) }
        do {
            _ = try await Handshake.client(a, mode: "device", id: "d-1", psk: randomBytes(32))
            XCTFail("handshake must fail with another key")
        } catch {
            XCTAssertEqual(error as? LinkError, .badMac)
        }
    }

    func testUnknownDeviceKeepsNothing() async throws {
        let pc = FakePC()
        let (a, b) = MemoryTransport.pair()
        Task { _ = try? await pc.handshake(b) }
        do {
            _ = try await Handshake.client(a, mode: "device", id: "d-nope", psk: randomBytes(32))
            XCTFail()
        } catch {
            XCTAssertEqual(error as? LinkError, .server("unknown"))
        }
    }

    func testTamperedFrameClosesConnection() async throws {
        let k = LinkCrypto.Keys(phoneToPC: randomBytes(32), pcToPhone: randomBytes(32), macPC: Data(), macPhone: Data())
        let (a, b) = MemoryTransport.pair()
        let phone = SealedConnection(a, channel: SealedChannel(sendKey: k.phoneToPC, recvKey: k.pcToPhone))
        var pcChan = SealedChannel(sendKey: k.pcToPhone, recvKey: k.phoneToPC)
        var frame = try pcChan.seal(Data(#"{"t":"pong"}"#.utf8))
        frame[frame.startIndex + 2] ^= 0x80
        try await b.send(data: frame)
        do {
            _ = try await phone.receive()
            XCTFail("tampered frame accepted")
        } catch {
            XCTAssertEqual(error as? LinkError, .frame)
        }
    }

    func testStopCancelsAWaitingAsk() async throws {
        let pc = FakePC()
        let mgr = LinkManager(store: MemoryStore(), deviceName: "x", factory: { _ in
            let (a, b) = MemoryTransport.pair()
            pc.accept(b)
            return a
        })
        try await mgr.pair(PairingLink(id: pc.pairingId, key: pc.pairingKey, port: 1, hosts: ["a"], name: "Fake"))
        try await waitFor(5, "connected") { mgr.status == .connected }
        let settings = Settings(defaults: UserDefaults(suiteName: "stop-test")!, store: MemoryStore())
        settings.spoken = false
        let assistant = Assistant(settings: settings, link: mgr, actions: DeviceActions())
        let waiting = Task { await assistant.submit("slow", to: .pc) }
        try await waitFor(5, "the ask") { pc.asked == ["slow"] }
        XCTAssertTrue(assistant.busy)
        XCTAssertTrue(assistant.stop())
        XCTAssertFalse(assistant.busy)
        await waiting.value
        XCTAssertEqual(assistant.messages.map(\.text), ["slow", "Stopped."])
        try await waitFor(5, "cancel at the PC") { pc.cancels == 1 }
        mgr.stop()
    }

    func testRepliesCannotTurnTheReadingDirection() async throws {
        let pc = FakePC()
        let mgr = LinkManager(store: MemoryStore(), deviceName: "x", factory: { _ in
            let (a, b) = MemoryTransport.pair()
            pc.accept(b)
            return a
        })
        try await mgr.pair(PairingLink(id: pc.pairingId, key: pc.pairingKey, port: 1, hosts: ["a"], name: "Fake"))
        try await waitFor(5, "connected") { mgr.status == .connected }
        let reply = try await mgr.ask("invoice\u{202E}fdp.exe")
        XCTAssertEqual(reply.text, "echo: invoicefdp.exe")
        mgr.stop()
    }

    func testAPCThatTurnsUsAwayIsNotALink() async throws {
        let pc = FakePC()
        let mgr = LinkManager(store: MemoryStore(), deviceName: "x", firstRetry: 0.02, factory: { _ in
            let (a, b) = MemoryTransport.pair()
            pc.accept(b)
            return a
        })
        pc.turnsAway = true
        try await mgr.pair(PairingLink(id: pc.pairingId, key: pc.pairingKey, port: 1, hosts: ["a"], name: "Fake"))
        try await waitFor(5, "three attempts") {
            XCTAssertNotEqual(mgr.status, .connected)
            return pc.hellos >= 3
        }
        // Every refusal doubles the wait; a reset would keep it at the first value.
        XCTAssertGreaterThanOrEqual(mgr.retryDelay, 0.08 - 0.001)
        pc.turnsAway = false
        try await waitFor(5, "connected") { mgr.status == .connected }
        mgr.stop()
    }

    func testNothingOfOnePCSurvivesUnpairing() async throws {
        let pc = FakePC()
        let mgr = LinkManager(store: MemoryStore(), deviceName: "x", factory: { _ in
            let (a, b) = MemoryTransport.pair()
            pc.accept(b)
            return a
        })
        try await mgr.pair(PairingLink(id: pc.pairingId, key: pc.pairingKey, port: 1, hosts: ["a"], name: "Fake"))
        try await waitFor(5, "connected") { mgr.status == .connected }
        try await mgr.refreshPicture()
        XCTAssertNotNil(mgr.picture)
        mgr.events = [PCEvent(kind: "info", title: "t", text: "x")]
        mgr.unpair()
        XCTAssertNil(mgr.picture)
        XCTAssertTrue(mgr.events.isEmpty)
        XCTAssertNil(mgr.state)
    }

    func testAPictureAskedForBeforeLeavingDoesNotComeBack() async throws {
        let pc = FakePC()
        let mgr = LinkManager(store: MemoryStore(), deviceName: "x", factory: { _ in
            let (a, b) = MemoryTransport.pair()
            pc.accept(b)
            return a
        })
        try await mgr.pair(PairingLink(id: pc.pairingId, key: pc.pairingKey, port: 1, hosts: ["a"], name: "Fake"))
        try await waitFor(5, "connected") { mgr.status == .connected }
        pc.holdsScreen = true
        let asked = Task { try await mgr.refreshPicture() }
        try await waitFor(5, "the request") { pc.screensAsked == 1 }
        mgr.forgetPicture()
        pc.holdsScreen = false
        try await asked.value
        XCTAssertNil(mgr.picture)
        mgr.stop()
    }

    func testThePCHearsWhenAnAbilityIsSwitchedOn() async throws {
        let pc = FakePC()
        let mgr = LinkManager(store: MemoryStore(), deviceName: "x", factory: { _ in
            let (a, b) = MemoryTransport.pair()
            pc.accept(b)
            return a
        })
        var ops = ["battery", "clip_get"]
        mgr.capabilities = { ops }
        // The first session of a new pairing already goes by what pairing resets.
        mgr.onPaired = { ops = ["battery"] }
        try await mgr.pair(PairingLink(id: pc.pairingId, key: pc.pairingKey, port: 1, hosts: ["a"], name: "Fake"))
        try await waitFor(5, "connected") { mgr.status == .connected }
        XCTAssertEqual(pc.hiCaps, ["battery"])
        ops = ["battery", "open_url"]
        mgr.abilitiesChanged()
        try await waitFor(10, "the new list") { pc.hiCaps == ["battery", "open_url"] && mgr.status == .connected }
        XCTAssertEqual(pc.hellos, 2)
        mgr.stop()
    }

    func testARemovedPhoneIsToldSoEvenWhenAnotherAddressIsDead() async throws {
        let pc = FakePC()
        let mgr = LinkManager(store: MemoryStore(), deviceName: "x", factory: { url in
            let (a, b) = MemoryTransport.pair()
            if url.host == "b" { a.close() } else { pc.accept(b) }
            return a
        })
        try await mgr.pair(PairingLink(id: pc.pairingId, key: pc.pairingKey, port: 1, hosts: ["a", "b"], name: "Fake"))
        try await waitFor(5, "connected") { mgr.status == .connected }
        mgr.stop()
        XCTAssertEqual(mgr.word, "Offline", "the last state of the PC is no news without a link")
        XCTAssertFalse(mgr.hardStop(), "a hard stop that was not sent must not look sent")
        pc.devices = [:]
        mgr.nudge()
        try await waitFor(5, "the reason") { mgr.status == .offline("The PC does not know this phone. Pair again.") }
        mgr.stop()
    }

    func testScreenOffSaysWhatToAllow() {
        XCTAssertEqual(LinkError.server("screen_off").errorDescription, "Allow screen viewing on the PC, under Phone in its settings.")
    }

    func testCancelledPairingKeepsNothing() async throws {
        let pc = FakePC()
        let store = MemoryStore()
        let mgr = LinkManager(store: store, deviceName: "x", factory: { _ in
            let (a, b) = MemoryTransport.pair()
            pc.accept(b)
            return a
        })
        let link = PairingLink(id: pc.pairingId, key: pc.pairingKey, port: 1, hosts: ["a"], name: "Fake")
        let attempt = Task { try await mgr.pair(link) }
        attempt.cancel()
        do {
            try await attempt.value
            XCTFail("a cancelled pairing succeeded")
        } catch {
            XCTAssertTrue(error is CancellationError)
        }
        XCTAssertNil(mgr.pc)
        XCTAssertNil(store.get(LinkManager.account))
    }

    func testPairReconnectAskAndDo() async throws {
        let pc = FakePC()
        let mgr = LinkManager(store: MemoryStore(), deviceName: "Test iPhone", appVersion: "t", factory: { _ in
            let (a, b) = MemoryTransport.pair()
            pc.accept(b)
            return a
        })
        mgr.capabilities = { ["notify", "battery"] }
        mgr.onDo = { op, _ in ActionResult(ok: true, text: "did \(op)", data: ["level": 80]) }
        let link = PairingLink(id: pc.pairingId, key: pc.pairingKey, port: 1, hosts: ["127.0.0.1"], name: "Fake")
        try await mgr.pair(link)
        XCTAssertEqual(mgr.pc?.deviceId, "d-test")
        XCTAssertEqual(mgr.pc?.name, "TEST-PC")
        try await waitFor(5, "connected") { mgr.status == .connected }
        XCTAssertEqual(pc.hiCaps, ["notify", "battery"])
        XCTAssertEqual(mgr.state?.name, "TEST-PC")
        XCTAssertEqual(mgr.state?.cpu, 3)
        XCTAssertNil(mgr.state?.pending)
        let r = try await mgr.ask("hello ✓")
        XCTAssertEqual(r.text, "echo: hello ✓")
        XCTAssertTrue(r.ok)
        let refused = try await mgr.ask("fail")
        XCTAssertFalse(refused.ok)
        do {
            _ = try await mgr.ask(String(repeating: "a", count: LinkManager.maxAsk + 1))
            XCTFail("an oversized ask was sent")
        } catch {
            XCTAssertEqual(error as? LinkError, .tooLarge)
        }
        try await waitFor(5, "did") { pc.didReceived.count == 1 }
        XCTAssertEqual(pc.didReceived[0]["id"] as? Int, 7)
        XCTAssertEqual(pc.didReceived[0]["ok"] as? Bool, true)
        // Background then foreground: the link closes and comes back.
        mgr.stop()
        XCTAssertEqual(mgr.status, .offline("Paused"))
        XCTAssertFalse(mgr.cancel())
        mgr.nudge()
        try await waitFor(5, "reconnected") { mgr.status == .connected }
        let again = try await mgr.ask("again")
        XCTAssertEqual(again.text, "echo: again")
        // A forced nudge replaces a live link without failing later requests.
        mgr.nudge(force: true)
        try await waitFor(5, "replaced") { mgr.status == .connected }
        let replaced = try await mgr.ask("replaced")
        XCTAssertEqual(replaced.text, "echo: replaced")
        mgr.stop()
        mgr.unpair()
        XCTAssertNil(mgr.pc)
        XCTAssertEqual(mgr.status, .unpaired)
    }

    func testTimeoutUnblocksASilentPeer() async throws {
        let (a, _) = MemoryTransport.pair()
        do {
            _ = try await withTimeout(0.2, onTimeout: { a.close() }) { try await a.receive() }
            XCTFail("nothing was sent")
        } catch {}
    }

    func testPairReportsAFailedSave() async throws {
        let pc = FakePC()
        let mgr = LinkManager(store: ReadOnlyStore(), deviceName: "x", factory: { _ in
            let (a, b) = MemoryTransport.pair()
            pc.accept(b)
            return a
        })
        let link = PairingLink(id: pc.pairingId, key: pc.pairingKey, port: 1, hosts: ["a", "b"], name: "Fake")
        do {
            try await mgr.pair(link)
            XCTFail("a pairing that was not saved succeeded")
        } catch {
            XCTAssertEqual(error as? LinkError, .storage)
        }
        XCTAssertNil(mgr.pc)
    }

    func testUnauthenticatedErrorTextIsIgnored() async throws {
        let (a, b) = MemoryTransport.pair()
        try await b.send(text: #"{"t":"error","code":"Call 555 now","text":"Your phone is infected"}"#)
        do {
            _ = try await Handshake.client(a, mode: "device", id: "d", psk: randomBytes(32))
            XCTFail("an error frame was accepted")
        } catch {
            XCTAssertEqual(error as? LinkError, .server("error"))
            XCTAssertEqual((error as? LinkError)?.errorDescription, "The PC could not do that.")
        }
    }

    func testPairFailsWithWrongSecret() async throws {
        let pc = FakePC()
        let mgr = LinkManager(store: MemoryStore(), deviceName: "x", factory: { _ in
            let (a, b) = MemoryTransport.pair()
            pc.accept(b)
            return a
        })
        let link = PairingLink(id: pc.pairingId, key: randomBytes(32), port: 1, hosts: ["h"], name: "Fake")
        do { try await mgr.pair(link); XCTFail() } catch {}
        XCTAssertNil(mgr.pc)
    }
}
