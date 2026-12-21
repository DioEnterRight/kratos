import AVFoundation
import Foundation
import Observation
import Speech

/// Audio/recognition plumbing kept off the main actor (tap and result callbacks run on other threads).
final class SpeechCore: @unchecked Sendable {
    private let engine = AVAudioEngine()
    private var request: SFSpeechAudioBufferRecognitionRequest?
    private var task: SFSpeechRecognitionTask?

    func start(locale: Locale, onText: @escaping @Sendable (String, Bool) -> Void, onFail: @escaping @Sendable () -> Void) throws {
        guard let rec = SFSpeechRecognizer(locale: locale) ?? SFSpeechRecognizer(), rec.isAvailable else { throw LinkError.closed }
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.playAndRecord, mode: .measurement, options: [.duckOthers, .defaultToSpeaker])
        try session.setActive(true, options: .notifyOthersOnDeactivation)
        let req = SFSpeechAudioBufferRecognitionRequest()
        req.shouldReportPartialResults = true
        request = req
        task = rec.recognitionTask(with: req) { result, error in
            if let r = result { onText(r.bestTranscription.formattedString, r.isFinal) }
            if error != nil { onFail() }
        }
        let node = engine.inputNode
        let fmt = node.outputFormat(forBus: 0)
        node.installTap(onBus: 0, bufferSize: 1024, format: fmt) { [weak req] buf, _ in req?.append(buf) }
        engine.prepare()
        try engine.start()
    }

    func stop() {
        if engine.isRunning { engine.stop() }
        engine.inputNode.removeTap(onBus: 0)
        request?.endAudio()
        request = nil
    }

    func cancel() {
        stop()
        task?.cancel()
        task = nil
    }
}

@MainActor @Observable
final class VoiceService: NSObject, AVSpeechSynthesizerDelegate {
    enum Permission { case unknown, granted, denied }

    private(set) var permission: Permission = .unknown
    private(set) var listening = false
    private(set) var speaking = false
    private(set) var partial = ""
    var failure: String?

    @ObservationIgnored private let core = SpeechCore()
    @ObservationIgnored private let synth = AVSpeechSynthesizer()
    @ObservationIgnored private var onFinalText: ((String) -> Void)?
    @ObservationIgnored private var delivered = false

    override init() {
        super.init()
        synth.delegate = self
    }

    func requestPermissions() async -> Bool {
        let speech: Bool = await withCheckedContinuation { k in
            SFSpeechRecognizer.requestAuthorization { k.resume(returning: $0 == .authorized) }
        }
        let mic = await AVAudioApplication.requestRecordPermission()
        permission = (speech && mic) ? .granted : .denied
        return speech && mic
    }

    func start(localeID: String, onFinal: @escaping (String) -> Void) async {
        guard !listening else { return }
        failure = nil
        if permission != .granted, !(await requestPermissions()) { return }
        synth.stopSpeaking(at: .immediate)
        partial = ""
        delivered = false
        onFinalText = onFinal
        do {
            try core.start(locale: Locale(identifier: localeID), onText: { [weak self] text, isFinal in
                Task { @MainActor in self?.heard(text, isFinal: isFinal) }
            }, onFail: { [weak self] in
                Task { @MainActor in self?.finish() }
            })
            listening = true
        } catch {
            failure = "Speech recognition is not available right now."
            core.cancel()
        }
    }

    func stop() {
        guard listening else { return }
        listening = false
        core.stop()
        Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 900_000_000)
            if let me = self, !me.listening { me.finish() }
        }
    }

    private func heard(_ t: String, isFinal: Bool) {
        partial = t
        if isFinal { finish() }
    }

    private func finish() {
        listening = false
        core.cancel()
        guard !delivered else { return }
        delivered = true
        let t = partial.trimmingCharacters(in: .whitespacesAndNewlines)
        partial = ""
        if !t.isEmpty { onFinalText?(t) }
    }

    // MARK: speaking

    func speak(_ text: String, language: AppLanguage) {
        let devanagari = text.unicodeScalars.contains { (0x0900...0x097F).contains($0.value) }
        let id = devanagari ? "hi-IN" : (language == .hindi ? "en-IN" : (language == .english ? "en-US" : Locale.current.identifier))
        let u = AVSpeechUtterance(string: text)
        u.voice = AVSpeechSynthesisVoice(language: id) ?? AVSpeechSynthesisVoice(language: Locale.current.identifier)
        u.rate = AVSpeechUtteranceDefaultSpeechRate
        try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .spokenAudio, options: [.duckOthers])
        try? AVAudioSession.sharedInstance().setActive(true)
        speaking = true
        synth.speak(u)
    }

    func stopSpeaking() { synth.stopSpeaking(at: .immediate) }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didFinish u: AVSpeechUtterance) {
        Task { @MainActor [weak self] in self?.speaking = false }
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didCancel u: AVSpeechUtterance) {
        Task { @MainActor [weak self] in self?.speaking = false }
    }
}
