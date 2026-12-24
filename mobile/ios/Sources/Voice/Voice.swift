import AVFoundation
import Foundation
import Observation
import os
import Speech

/// Loudness of the microphone (0...1): written on the audio thread, read by the orb each frame.
final class AudioMeter: Sendable {
    private let store = OSAllocatedUnfairLock(initialState: Float(0))

    var level: Float { store.withLock { $0 } }

    func reset() { set(0) }
    func set(_ level: Float) { store.withLock { $0 = level } }

    func push(_ buffer: AVAudioPCMBuffer) {
        guard let samples = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return }
        var sum: Float = 0
        for i in 0..<Int(buffer.frameLength) { sum += samples[i] * samples[i] }
        let decibels = 10 * log10(max(sum / Float(buffer.frameLength), 1e-10))
        // Speech sits roughly between -50 and -10 dBFS.
        let value = min(1, max(0, (decibels + 50) / 40))
        store.withLock { $0 = value }
    }
}

/// Audio/recognition plumbing kept off the main actor (tap and result callbacks run on other threads).
final class SpeechCore: @unchecked Sendable {
    let meter = AudioMeter()
    private let engine = AVAudioEngine()
    private var recognizer: SFSpeechRecognizer?
    private var request: SFSpeechAudioBufferRecognitionRequest?
    private var task: SFSpeechRecognitionTask?

    func start(locale: Locale, onText: @escaping @Sendable (String, Bool) -> Void, onFail: @escaping @Sendable (_ silent: Bool) -> Void) throws {
        guard let rec = SFSpeechRecognizer(locale: locale) ?? SFSpeechRecognizer(), rec.isAvailable else { throw LinkError.closed }
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.playAndRecord, mode: .measurement, options: [.duckOthers, .defaultToSpeaker, .allowBluetooth])
        try session.setActive(true, options: .notifyOthersOnDeactivation)
        let node = engine.inputNode
        let format = node.outputFormat(forBus: 0)
        // Without a usable input, installTap raises an Objective-C exception that Swift cannot catch.
        guard format.sampleRate > 0, format.channelCount > 0 else { throw LinkError.closed }
        let req = SFSpeechAudioBufferRecognitionRequest()
        req.shouldReportPartialResults = true
        request = req
        recognizer = rec
        task = rec.recognitionTask(with: req) { result, error in
            if let r = result { onText(r.bestTranscription.formattedString, r.isFinal) }
            // "No speech detected" is an answer. Any other error means that nothing listened.
            if let e = error as NSError? { onFail(e.domain == "kAFAssistantErrorDomain" && e.code == 1110) }
        }
        node.removeTap(onBus: 0)
        node.installTap(onBus: 0, bufferSize: 1024, format: format) { [weak req, meter = self.meter] buffer, _ in
            req?.append(buffer)
            meter.push(buffer)
        }
        engine.prepare()
        try engine.start()
    }

    func stop() {
        if engine.isRunning {
            engine.stop()
            engine.inputNode.removeTap(onBus: 0)
        }
        request?.endAudio()
        request = nil
        meter.reset()
    }

    func cancel() {
        stop()
        task?.cancel()
        task = nil
        recognizer = nil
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
    private static let unavailable = "Speech is not available right now. Type instead."

    @ObservationIgnored private let core = SpeechCore()
    /// The microphone while listening, otherwise the beat of the spoken words.
    var meter: AudioMeter { listening ? core.meter : beat }
    @ObservationIgnored private let beat = AudioMeter()
    @ObservationIgnored private var beatEnd: Task<Void, Never>?
    @ObservationIgnored private let synth = AVSpeechSynthesizer()
    @ObservationIgnored private var onFinalText: ((String) -> Void)?
    @ObservationIgnored private var delivered = true
    @ObservationIgnored private var starting = false
    /// Callbacks of an older recognition session must not end the current one.
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var silence: Task<Void, Never>?

    override init() {
        super.init()
        synth.delegate = self
    }

    func requestPermissions() async -> Bool {
        let speech: Bool = await withCheckedContinuation { k in
            SFSpeechRecognizer.requestAuthorization { @Sendable status in k.resume(returning: status == .authorized) }
        }
        let mic = await AVAudioApplication.requestRecordPermission()
        permission = (speech && mic) ? .granted : .denied
        return speech && mic
    }

    func start(localeID: String, onFinal: @escaping (String) -> Void) async {
        guard !listening, !starting else { return }
        starting = true
        defer { starting = false }
        failure = nil
        if permission != .granted {
            let asked = generation
            // KRATOS may have left the screen while iOS was asking: then the microphone stays off.
            guard await requestPermissions(), generation == asked else { return }
        }
        synth.stopSpeaking(at: .immediate)
        partial = ""
        delivered = false
        onFinalText = onFinal
        generation += 1
        let mine = generation
        do {
            try core.start(locale: Locale(identifier: localeID), onText: { [weak self] text, isFinal in
                Task { @MainActor in
                    guard let self, self.generation == mine else { return }
                    self.heard(text, isFinal: isFinal)
                }
            }, onFail: { [weak self] silent in
                Task { @MainActor in
                    guard let self, self.generation == mine else { return }
                    // After our own stop an error only means that there were no words.
                    self.finish(broken: self.listening && !silent)
                }
            })
            listening = true
            // Nothing said at all: give up after a while.
            armSilence(seconds: 6)
        } catch {
            failure = Self.unavailable
            delivered = true
            core.cancel()
            release()
        }
    }

    /// Stops the microphone and waits briefly for the final transcript.
    func stop() {
        guard listening else { return }
        silence?.cancel()
        listening = false
        core.stop()
        let mine = generation
        Task { [weak self] in
            try? await Task.sleep(nanoseconds: 900_000_000)
            guard let self, self.generation == mine, !self.listening else { return }
            self.finish()
        }
    }

    /// Drops whatever was heard (the app left the screen).
    func abort() {
        generation += 1
        silence?.cancel()
        listening = false
        partial = ""
        failure = nil
        delivered = true
        core.cancel()
        synth.stopSpeaking(at: .immediate)
        release()
    }

    private func armSilence(seconds: Double) {
        silence?.cancel()
        silence = Task { [weak self] in
            try? await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
            guard !Task.isCancelled else { return }
            self?.stop()
        }
    }

    private func heard(_ text: String, isFinal: Bool) {
        partial = text
        if isFinal {
            finish()
        } else if listening {
            armSilence(seconds: 1.6)
        }
    }

    private func finish(broken: Bool = false) {
        silence?.cancel()
        listening = false
        core.cancel()
        release()
        guard !delivered else { return }
        delivered = true
        let text = partial.trimmingCharacters(in: .whitespacesAndNewlines)
        partial = ""
        if text.isEmpty { failure = broken ? Self.unavailable : "I didn't catch that." } else { onFinalText?(text) }
    }

    /// Hands audio back to other apps once neither listening nor speaking.
    private func release() {
        guard !listening, !synth.isSpeaking else { return }
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    // MARK: speaking

    /// False when nothing is spoken.
    @discardableResult func speak(_ text: String, language: AppLanguage) -> Bool {
        // Changing the audio category under a live microphone would break the recognition.
        guard !listening, !text.isEmpty else { return false }
        synth.stopSpeaking(at: .immediate)
        let devanagari = text.unicodeScalars.contains { (0x0900...0x097F).contains($0.value) }
        let id: String
        if devanagari {
            id = "hi-IN"
        } else {
            switch language {
            case .hindi: id = "en-IN"
            case .english: id = "en-US"
            case .system: id = AVSpeechSynthesisVoice.currentLanguageCode()
            }
        }
        let utterance = AVSpeechUtterance(string: text)
        utterance.voice = AVSpeechSynthesisVoice(language: id)
        try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .spokenAudio, options: [.duckOthers])
        try? AVAudioSession.sharedInstance().setActive(true)
        speaking = true
        synth.speak(utterance)
        return true
    }

    func stopSpeaking() { synth.stopSpeaking(at: .immediate) }

    /// Each spoken word lifts the beat for a moment, so the core pulses with the voice.
    private func word() {
        beat.set(0.9)
        beatEnd?.cancel()
        beatEnd = Task { [beat] in
            try? await Task.sleep(nanoseconds: 110_000_000)
            if !Task.isCancelled { beat.set(0.2) }
        }
    }

    #if DEBUG
    /// Screenshot runs: a fixed state without the microphone or a voice.
    func seedDemo(listening on: Bool = false, partial text: String = "", speaking talks: Bool = false) {
        listening = on
        partial = text
        speaking = talks
        core.meter.set(on ? 0.7 : 0)
        beat.set(talks ? 0.7 : 0)
    }
    #endif

    private func settle() {
        speaking = synth.isSpeaking
        if !speaking {
            beatEnd?.cancel()
            beat.reset()
        }
        release()
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, willSpeakRangeOfSpeechString r: NSRange, utterance u: AVSpeechUtterance) {
        Task { @MainActor [weak self] in self?.word() }
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didFinish u: AVSpeechUtterance) {
        Task { @MainActor [weak self] in self?.settle() }
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didCancel u: AVSpeechUtterance) {
        Task { @MainActor [weak self] in self?.settle() }
    }
}
