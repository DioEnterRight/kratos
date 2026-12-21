import XCTest
@testable import Kratos

final class IntentTests: XCTestCase {
    func testTable() {
        let table: [(String, PhoneAction?)] = [
            ("set a timer for 5 minutes", .timer(seconds: 300, label: "")),
            ("timer 10 min", .timer(seconds: 600, label: "")),
            ("start a timer for 1 hour 30 minutes", .timer(seconds: 5400, label: "")),
            ("five minute ka timer lagao", .timer(seconds: 300, label: "")),
            ("timer 45 seconds", .timer(seconds: 45, label: "")),
            ("set alarm for 7:30 am", .alarm(hour: 7, minute: 30, label: "")),
            ("alarm 6 pm", .alarm(hour: 18, minute: 0, label: "")),
            ("subah 7 baje alarm lagao", .alarm(hour: 7, minute: 0, label: "")),
            ("shaam 6 baje alarm", .alarm(hour: 18, minute: 0, label: "")),
            ("alarm 12 am", .alarm(hour: 0, minute: 0, label: "")),
            ("torch on", .torch(true)),
            ("turn off the flashlight", .torch(false)),
            ("torch chalu karo", .torch(true)),
            ("torch band karo", .torch(false)),
            ("battery kitni hai", .battery),
            ("what's my battery", .battery),
            ("brightness 50", .brightness(50)),
            ("set brightness to full", .brightness(100)),
            ("what time is it", .time),
            ("time kya hai", .time),
            ("kitne baje hain", .time),
            ("what's the date today", .date),
            ("aaj ki date kya hai", .date),
            ("call 98765 43210", .dial("9876543210")),
            ("dial +91 98765 43210", .dial("+919876543210")),
            ("open youtube", .openApp("youtube")),
            ("whatsapp kholo", .openApp("whatsapp")),
            ("open github.com", .openURL(URL(string: "https://github.com")!)),
            ("open google", .openURL(URL(string: "https://www.google.com")!)),
            ("search cute cats", .search("cute cats")),
            ("google swift concurrency", .search("swift concurrency")),
            ("weather dhundo", .search("weather")),
            ("tell me a joke", nil),
            ("open the pod bay doors", nil),
            ("alarm", nil),
            ("", nil),
        ]
        for (text, expected) in table {
            XCTAssertEqual(IntentParser.parse(text), expected, "“\(text)”")
        }
    }

    func testDurationSum() {
        XCTAssertEqual(IntentParser.durationSeconds("2 hours 15 minutes 10 seconds"), 8110)
        XCTAssertNil(IntentParser.durationSeconds("no number here"))
    }
}
