import XCTest
@testable import Kratos

final class GeminiTests: XCTestCase {
    func testRequestBody() throws {
        let turns: [[String: Any]] = [["role": "user", "parts": [["text": "hi"]]]]
        let body = GeminiClient.body(turns: turns, canAskPC: true)
        let data = try JSONSerialization.data(withJSONObject: body)
        let o = try XCTUnwrap(JSON.parse(data))
        XCTAssertNotNil(o["systemInstruction"])
        XCTAssertEqual((o["contents"] as? [Any])?.count, 1)
        let tools = try XCTUnwrap(o["tools"] as? [[String: Any]])
        let decls = try XCTUnwrap(tools[0]["functionDeclarations"] as? [[String: Any]])
        let names = decls.compactMap { $0["name"] as? String }
        XCTAssertTrue(names.contains("set_timer"))
        XCTAssertTrue(names.contains("ask_pc"))
        let without = GeminiClient.tools(canAskPC: false)
        XCTAssertFalse((without[0]["functionDeclarations"] as? [[String: Any]] ?? []).contains { $0["name"] as? String == "ask_pc" })
        XCTAssertFalse(GeminiClient.endpoint.contains("key="), "the key must travel in a header")
        XCTAssertTrue(GeminiClient.endpoint.hasSuffix(":generateContent"))
    }

    func testHistoryStartsWithTheUserAndSkipsErrors() async {
        await MainActor.run {
            let history = [
                ChatMessage(role: .assistant, text: "old answer"),
                ChatMessage(role: .user, text: "question"),
                ChatMessage(role: .assistant, text: "offline", isError: true),
                ChatMessage(role: .assistant, text: "for the PC", target: .pc),
                ChatMessage(role: .assistant, text: "answer"),
            ]
            let turns = Assistant.turns(history: history, text: "next")
            XCTAssertEqual(turns.compactMap { $0["role"] as? String }, ["user", "model", "user"])
        }
    }

    func testErrorsAreInPlainWords() {
        XCTAssertEqual(GeminiError.api(400, "API key not valid").errorDescription, "Gemini did not accept your key. Check it in Settings.")
        XCTAssertFalse(GeminiError.api(500, "boom").errorDescription?.contains("500") ?? true)
        XCTAssertFalse(LinkError.proto("hello").errorDescription?.contains("hello") ?? true)
    }

    func testParseText() throws {
        let json = #"{"candidates":[{"content":{"role":"model","parts":[{"text":"Hello there."}]}}]}"#
        let r = try GeminiClient.parse(Data(json.utf8))
        XCTAssertEqual(r.text, "Hello there.")
        XCTAssertTrue(r.calls.isEmpty)
    }

    func testParseFunctionCall() throws {
        let json = #"{"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"set_timer","args":{"seconds":300}},"thoughtSignature":"abc"}]}}]}"#
        let r = try GeminiClient.parse(Data(json.utf8))
        XCTAssertEqual(r.calls.count, 1)
        XCTAssertEqual(r.rawParts.first?["thoughtSignature"] as? String, "abc")
        XCTAssertEqual(GeminiClient.action(for: r.calls[0]), .timer(seconds: 300, label: ""))
    }

    func testParseErrors() {
        XCTAssertThrowsError(try GeminiClient.parse(Data(#"{"error":{"code":400,"message":"API key not valid"}}"#.utf8)))
        XCTAssertThrowsError(try GeminiClient.parse(Data(#"{"promptFeedback":{"blockReason":"SAFETY"}}"#.utf8)))
        XCTAssertThrowsError(try GeminiClient.parse(Data("nope".utf8)))
    }

    func testToolMapping() {
        func call(_ n: String, _ a: [String: Any]) -> PhoneAction? { GeminiClient.action(for: GeminiCall(name: n, args: a)) }
        XCTAssertEqual(call("torch", ["on": false]), .torch(false))
        XCTAssertEqual(call("set_alarm", ["hour": 6, "minute": 15]), .alarm(hour: 6, minute: 15, label: ""))
        XCTAssertNil(call("set_alarm", ["hour": 30, "minute": 0]))
        XCTAssertNil(call("open_url", ["url": "file:///etc/passwd"]))
        XCTAssertEqual(call("web_search", ["query": "cats"]), .search("cats"))
        XCTAssertNil(call("rm_rf", [:]))
    }
}
