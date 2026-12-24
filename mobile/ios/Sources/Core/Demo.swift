#if DEBUG
import UIKit

/// Fixed states for screenshot runs: `-demo -scene <name>`. Not part of a release build.
enum DemoScene: String {
    // Home
    case idle, listening, thinking, speaking, working, stopped, offline, chat, longreply, hindi, quote, unpaired
    // PC tab
    case pc, running, approval, linklost, longname, viewer, nopc
    // Settings
    case settings, permissions, unpair
    // Pairing
    case scan, denied, confirm, again
}

extension AppModel {
    static let demoPC = PairedPC(deviceId: "d-demo", key: "", hosts: ["192.168.1.20", "desktop.local"], port: 47815, name: "DESKTOP-KRATOS")

    var demoScene: DemoScene? { demo ? Self.scene(in: ProcessInfo.processInfo.arguments) : nil }

    private static func scene(in arguments: [String]) -> DemoScene {
        guard let i = arguments.firstIndex(of: "-scene"), arguments.indices.contains(i + 1) else { return .idle }
        return DemoScene(rawValue: arguments[i + 1]) ?? .idle
    }

    func seed(_ arguments: [String]) {
        let scene = Self.scene(in: arguments)
        settings.accent = arguments.contains("-violet") ? .violet : .cyan
        settings.spoken = true
        settings.language = scene == .hindi ? .hindi : .system
        settings.allowedOps = Set(DeviceActions.defaultOps)

        var state = PCState()
        state.name = Self.demoPC.name
        state.cpu = 23
        state.ram = 51
        state.battery = 80
        state.screen = true
        state.can = ["quote"]
        var pc = Self.demoPC
        var status = LinkManager.Status.connected
        var linked = true

        func say(_ lines: String...) {
            assistant.messages = lines.enumerated().map { ChatMessage(role: $0.offset % 2 == 0 ? .user : .assistant, text: $0.element) }
        }

        switch scene {
        case .idle: break
        case .listening: voice.seedDemo(listening: true, partial: "Set a timer for ten minutes")
        case .thinking:
            say("What should I pack for three days in Oslo in March?")
            assistant.seedDemo(busy: .phone)
        case .speaking:
            say("How far is the moon?", "About 384,400 kilometres on average. Light covers it in 1.3 seconds.")
            voice.seedDemo(speaking: true)
        case .working:
            assistant.target = .pc
            say("Open Chrome and find the cheapest flight to Oslo in March")
            assistant.messages[0].target = .pc
            state.mode = "executing"
            assistant.seedDemo(busy: .pc)
        case .stopped:
            say("Rename every photo from the trip", "Stopped.")
            assistant.seedDemo(stopped: true)
        case .offline:
            assistant.target = .pc
            status = .offline("Can't reach the PC. Check it is on and on the same Wi-Fi.")
        case .chat:
            say("timer 10 minutes", "Timer set for 10 min. You will get a notification, not a Clock timer.",
                "battery kitni hai", "Battery 82%, charging.")
        case .longreply:
            say("Explain how a heat pump works", Self.longReply)
        case .hindi:
            say("आज का मौसम कैसा रहेगा?", "आज दिन में हल्की धूप रहेगी और शाम को बारिश हो सकती है। छाता साथ रखें।",
                "दस मिनट का टाइमर लगाओ", "10 मिनट का टाइमर लग गया है।")
        case .quote: break
        case .unpaired: linked = false
        case .pc:
            assistant.pcReply = ChatMessage(role: .assistant, text: "Opened Chrome and searched for the gold price today.", target: .pc)
            link.events = [PCEvent(kind: "info", title: "Download finished", text: "The installer is in Downloads.")]
        case .running:
            state.mode = "executing"
            assistant.seedDemo(busy: .pc)
        case .approval:
            state.mode = "executing"
            state.pending = "Delete 3 files from Downloads, including report-final.docx"
        case .linklost: status = .offline("Can't reach the PC. Check it is on and on the same Wi-Fi.")
        case .longname: pc.name = "LIVING-ROOM-WORKSTATION-WITH-A-VERY-LONG-NAME-2"
        case .viewer: state.mode = "executing"
        case .nopc: linked = false
        case .settings, .permissions, .unpair: break
        case .scan, .denied: linked = false
        case .confirm, .again:
            linked = scene == .again
            link.pendingPairing = PairingLink(id: "p-demo", key: Data(count: 32), port: 47815, hosts: pc.hosts, name: pc.name)
        }
        if linked { link.seedDemo(pc, state: state, status: status, picture: Self.demoScreen()) }

        switch scene {
        case .pc, .running, .approval, .linklost, .longname, .viewer, .nopc: tab = .pc
        case .settings, .permissions, .unpair: tab = .settings
        case .scan, .denied, .confirm, .again: showPair = true
        default: break
        }
    }

    private static let longReply = """
    A heat pump moves heat instead of making it, which is why it can deliver three or four times the energy it uses.

    A liquid called a refrigerant boils at a very low temperature. In the outdoor unit it takes up heat from the air, even \
    when that air is freezing, and turns into a gas.

    A compressor squeezes the gas. Squeezing raises its temperature well above the temperature of your rooms.

    Indoors the hot gas gives its heat to the air or to the water in your radiators and turns back into a liquid.

    A valve then lets the pressure drop, the liquid cools down again, and the cycle starts over.

    In summer the same machine can run the other way round and carry heat out of the house. It works best with large \
    radiators or underfloor heating, because those need less hot water, and with a well insulated building.

    The number to compare is the seasonal coefficient of performance. Above three is good, above four is very good.
    """

    /// Stand-in picture of a PC desktop.
    private static func demoScreen() -> UIImage {
        let size = CGSize(width: 1280, height: 720)
        return UIGraphicsImageRenderer(size: size).image { context in
            let space = CGColorSpaceCreateDeviceRGB()
            let sky = [UIColor(red: 0.05, green: 0.09, blue: 0.20, alpha: 1).cgColor, UIColor(red: 0.12, green: 0.24, blue: 0.40, alpha: 1).cgColor]
            if let gradient = CGGradient(colorsSpace: space, colors: sky as CFArray, locations: nil) {
                context.cgContext.drawLinearGradient(gradient, start: .zero, end: CGPoint(x: 1280, y: 720), options: [])
            }
            func write(_ text: String, _ x: CGFloat, _ y: CGFloat, _ points: CGFloat, _ white: CGFloat, _ weight: UIFont.Weight = .regular) {
                (text as NSString).draw(at: CGPoint(x: x, y: y), withAttributes: [
                    .font: UIFont.systemFont(ofSize: points, weight: weight), .foregroundColor: UIColor(white: white, alpha: 1),
                ])
            }
            func window(_ rect: CGRect, _ title: String) {
                UIColor(white: 0.13, alpha: 1).setFill()
                UIBezierPath(roundedRect: rect, cornerRadius: 10).fill()
                UIColor(white: 0.20, alpha: 1).setFill()
                UIBezierPath(roundedRect: CGRect(x: rect.minX, y: rect.minY, width: rect.width, height: 36),
                             byRoundingCorners: [.topLeft, .topRight], cornerRadii: CGSize(width: 10, height: 10)).fill()
                write(title, rect.minX + 16, rect.minY + 9, 15, 0.85, .medium)
            }
            window(CGRect(x: 90, y: 70, width: 620, height: 470), "Travel notes")
            write("Oslo, March", 118, 128, 30, 0.95, .semibold)
            for (i, line) in ["Flights: compare Friday and Saturday", "Hotel near the opera house", "Museum tickets are cheaper online",
                              "Pack: boots, gloves, rain jacket", "Tram pass for three days"].enumerated() {
                write("•  " + line, 118, 184 + CGFloat(i) * 38, 19, 0.75)
            }
            window(CGRect(x: 560, y: 190, width: 620, height: 430), "Flights to Oslo")
            for (i, row) in [("Fri 14 March   07:20", "€ 118"), ("Fri 14 March   12:45", "€ 96"), ("Sat 15 March   09:10", "€ 84"),
                             ("Sat 15 March   18:30", "€ 91")].enumerated() {
                let y = 250 + CGFloat(i) * 78
                UIColor(white: i == 2 ? 0.26 : 0.17, alpha: 1).setFill()
                UIBezierPath(roundedRect: CGRect(x: 584, y: y, width: 572, height: 62), cornerRadius: 10).fill()
                write(row.0, 606, y + 19, 19, 0.85)
                write(row.1, 1080, y + 18, 20, 0.98, .semibold)
            }
            UIColor(white: 0.08, alpha: 1).setFill()
            context.fill(CGRect(x: 0, y: 672, width: 1280, height: 48))
            for (i, tint) in [UIColor.systemBlue, .systemTeal, .systemIndigo, .systemGray].enumerated() {
                tint.setFill()
                UIBezierPath(roundedRect: CGRect(x: 548 + i * 48, y: 682, width: 28, height: 28), cornerRadius: 7).fill()
            }
            write("9:41", 1216, 686, 16, 0.85)
        }
    }
}
#endif
