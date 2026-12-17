import XCTest
@testable import Airglide

final class Adapters: XCTestCase {
    private let output = #"{"action":"point","x":0.5,"y":0.2,"message":"Here"}"#
    private let frame = Data([1, 2, 3])

    private func client(_ provider: Provider) throws -> Client {
        try Client(Settings(provider: provider, endpoint: provider.endpoint, model: "vision"), key: "example")
    }

    private func check(_ provider: Provider, _ payload: [String: Any], auth: String, image: String) throws {
        let adapter = try client(provider)
        let request = try adapter.request(prompt: "read this", jpeg: frame)
        XCTAssertNotNil(request.value(forHTTPHeaderField: auth))
        let body = try XCTUnwrap(request.httpBody)
        let wire = String(decoding: body, as: UTF8.self)
        XCTAssertTrue(wire.contains(image))
        XCTAssertTrue(wire.contains(frame.base64EncodedString()))
        XCTAssertTrue(wire.contains("read this"))
        let action = try adapter.decode(JSONSerialization.data(withJSONObject: payload))
        XCTAssertEqual(action, Action(action: .point, x: 0.5, y: 0.2, message: "Here"))
    }

    func testChat() throws {
        try check(.chat, ["choices": [["message": ["content": output]]]], auth: "Authorization", image: "image_url")
    }

    func testAnthropic() throws {
        try check(.anthropic, ["content": [["type": "thinking", "text": "ignore"], ["type": "text", "text": output]]],
                  auth: "x-api-key", image: "media_type")
    }

    func testGemini() throws {
        try check(.gemini, ["candidates": [["content": ["parts": [["text": output]]]]]], auth: "x-goog-api-key", image: "inlineData")
        let request = try client(.gemini).request(prompt: "read", jpeg: frame)
        XCTAssertTrue(request.url!.path.hasSuffix("/vision:generateContent"))
    }

    func testCustom() throws {
        var config = Settings(provider: .custom, endpoint: "http://127.0.0.1:1234/step")
        config.responsePath = "results.0.actionObject"
        config.template = #"{"parts":["$prompt",{"input":"$jpeg"}]}"#
        let adapter = try Client(config, key: "")
        let prompt = "\"$jpeg\" \n新"
        let request = try adapter.request(prompt: prompt, jpeg: frame)
        let dict = try JSONSerialization.jsonObject(with: request.httpBody!) as! [String: [Any]]
        XCTAssertEqual(dict["parts"]?.first as? String, prompt)
        XCTAssertNil(request.value(forHTTPHeaderField: "Authorization"))
        let response = Data("{\"results\":[{\"actionObject\":\(output)}]}".utf8)
        XCTAssertEqual(try adapter.decode(response).message, "Here")
        XCTAssertThrowsError(try adapter.decode(Data("{}".utf8)))
    }

    func testInvalidResponses() throws {
        let adapter = try client(.chat)
        let incomplete: [String: Any] = ["choices": [["finish_reason": "length", "message": ["content": output]]]]
        XCTAssertThrowsError(try adapter.decode(JSONSerialization.data(withJSONObject: incomplete)))
        XCTAssertThrowsError(try client(.custom).decode(Data(#"{"action":"other"}"#.utf8)))
        XCTAssertThrowsError(try client(.custom).decode(Data(#"{"action":"click","x":44,"y":32}"#.utf8)))
        XCTAssertThrowsError(try client(.custom).decode(Data("null".utf8)))
    }

    func testEndpointRestrictions() {
        for endpoint in ["http://remote.example/api", "file:///test", "https://user:pass@host.test"] {
            XCTAssertThrowsError(try Settings(provider: .custom, endpoint: endpoint).url())
        }
    }

    func testChatWithoutScreenPermission() throws {
        let prompt = try Client.instruction(prompt: "Hello", previous: [], history: [], control: true,
                                            workspace: "Private window", hasImage: false)
        XCTAssertFalse(prompt.contains("Private window"))
        XCTAssertFalse(prompt.contains("propose one click"))
        for provider in [Provider.chat, .anthropic, .gemini, .custom] {
            let request = try client(provider).request(prompt: prompt, jpeg: Data())
            let wire = String(decoding: try XCTUnwrap(request.httpBody), as: UTF8.self)
            XCTAssertTrue(wire.contains("Hello"))
            for marker in ["image_url", "media_type", "inlineData", "base64,"] {
                XCTAssertFalse(wire.contains(marker))
            }
        }
    }

    func testLocalCalculationWithoutAccessibility() throws {
        XCTAssertEqual(try Calculator.evaluate("84 * 36"), "84*36 = 3024")
        XCTAssertEqual(try Calculator.evaluate("5-3*4+1/2"), "5-3*4+1/2 = -6.5")
        XCTAssertThrowsError(try Calculator.evaluate("1/0"))
        XCTAssertThrowsError(try Calculator.evaluate("not arithmetic"))
        XCTAssertEqual(MacCommand.direct("Write a note saying See You!")?.text, "See You!")
    }

    func testTextOnlyPlanner() throws {
        let request = try client(.tools).request(prompt: "Summarize", jpeg: frame)
        let wire = String(decoding: try XCTUnwrap(request.httpBody), as: UTF8.self)
        XCTAssertTrue(wire.contains("Summarize"))
        XCTAssertFalse(wire.contains("image_url"))
    }

    func testChartEditsReuseData() throws {
        let bar = MacCommand(action: .bar, title: "Attendance", labels: ["May","June"], values: [32,45])
        let source = try ChartData(bar, previous: nil)
        let donut = try ChartData(MacCommand(action: .donut), previous: source)
        XCTAssertEqual(donut.values, source.values)
        XCTAssertEqual(donut.title, source.title)
        XCTAssertThrowsError(try ChartData(MacCommand(action: .bar, values: [1]), previous: source))
        XCTAssertThrowsError(try ChartData(MacCommand(action: .bar, values: [-2, 7]), previous: source))
    }

    func testChartChangesKeepTheDataAndNameTheKind() throws {
        var chart = try ChartData(MacCommand(action: .bar, title: "Attendance", labels: ["May", "June"], values: [32, 45]),
                                  previous: nil)
        XCTAssertEqual(chart.name, "Bar chart")
        XCTAssertEqual(chart.previewReply, "Opened a bar chart of Attendance in Preview")
        let steps: [(words: String, kind: MacCommand.Kind, name: String, reply: String)] = [
            ("Make it a pie chart", .pie, "Pie chart", "Opened a pie chart of Attendance in Preview"),
            ("Make it a donut", .donut, "Donut chart", "Opened a donut chart of Attendance in Preview"),
            ("Make it a pi chart", .pie, "Pie chart", "Opened a pie chart of Attendance in Preview"),
            ("Back to a bar chart", .bar, "Bar chart", "Opened a bar chart of Attendance in Preview")
        ]
        for step in steps {
            chart = try ChartData(try XCTUnwrap(MacCommand.direct(step.words), step.words), previous: chart)
            XCTAssertEqual(chart.action, step.kind, step.words)
            XCTAssertEqual(chart.name, step.name, step.words)
            XCTAssertEqual(chart.previewReply, step.reply, step.words)
            XCTAssertEqual(chart.title, "Attendance", step.words)
            XCTAssertEqual(chart.labels, ["May", "June"], step.words)
            XCTAssertEqual(chart.values, [32, 45], step.words)
        }
    }

    func testPlannerTellsAPieFromADonut() throws {
        XCTAssertTrue(MacCommand.instructions.contains(#"Pie chart: {"action":"pie","#))
        XCTAssertTrue(MacCommand.instructions.contains(#"Donut chart: {"action":"donut","#))
        XCTAssertFalse(MacCommand.instructions.lowercased().contains("donut or pie"))

        // Commands and charts recorded before pies existed still decode as donuts.
        let recorded = Data(#"{"action":"donut","title":"Visits","labels":["North","South"],"values":[80,20]}"#.utf8)
        let donut = try JSONDecoder().decode(MacCommand.self, from: recorded)
        XCTAssertEqual(donut.action, .donut)
        XCTAssertEqual(try JSONDecoder().decode(ChartData.self, from: recorded).name, "Donut chart")
        let pieAnswer = try JSONDecoder().decode(MacCommand.self, from: Data(#"{"action":"pie","title":"Visits"}"#.utf8))
        XCTAssertEqual(pieAnswer.action, .pie)
        let encoded = try JSONEncoder().encode(pieAnswer)
        XCTAssertEqual(try JSONDecoder().decode(MacCommand.self, from: encoded).action, .pie)

        // A model that still answers a donut for words that ask for a pie draws a pie with the same data.
        let pie = donut.roundChart(named: "Show visits as a pie chart: North 80, South 20")
        XCTAssertEqual(pie.action, .pie)
        XCTAssertEqual(pie.title, "Visits")
        XCTAssertEqual(pie.labels, ["North", "South"])
        XCTAssertEqual(pie.values, [80, 20])
        XCTAssertEqual(donut.roundChart(named: "make it a pi chart").action, .pie)
        XCTAssertEqual(donut.roundChart(named: "Make it a pie").action, .pie)
        XCTAssertEqual(pieAnswer.roundChart(named: "Make it a doughnut").action, .donut)
        // Words that name a donut, both kinds or neither leave the model's answer as it is.
        XCTAssertEqual(donut.roundChart(named: "Make a donut chart of visits").action, .donut)
        XCTAssertEqual(donut.roundChart(named: "Chart the visits").action, .donut)
        XCTAssertEqual(donut.roundChart(named: "Not a pie, a donut").action, .donut)
        XCTAssertEqual(pieAnswer.roundChart(named: "Chart the visits").action, .pie)
        XCTAssertEqual(MacCommand(action: .bar).roundChart(named: "Make it a pie chart").action, .bar)
        XCTAssertEqual(MacCommand(action: .answer, text: "Pie").roundChart(named: "What is a pie chart?").action, .answer)
    }

    @MainActor
    func testPlannerOpensAppsInsteadOfWritingADocument() throws {
        XCTAssertTrue(MacCommand.instructions.contains(#""action":"open""#))
        let command = try JSONDecoder().decode(MacCommand.self, from: Data(#"{"action":"open","text":"Calculator"}"#.utf8))
        XCTAssertEqual(command.action, .open)
        let calculator = AppEntry(name: "Calculator", bundle: "com.apple.calculator",
                                  url: URL(fileURLWithPath: "/System/Applications/Calculator.app"),
                                  aliases: ["calc"], isInstalled: true)
        let catalog = AppCatalog.merged(installed: [calculator], running: [], known: AppCatalog.builtInKnown)
        XCTAssertEqual(try MacTools.app("Calculator", catalog: catalog).bundle, "com.apple.calculator")
        XCTAssertEqual(try MacTools.app("calculator.app", catalog: catalog).bundle, "com.apple.calculator")
        XCTAssertThrowsError(try MacTools.app(" ", catalog: catalog))
    }

    @MainActor
    func testCalculatorAllowsOnlyArithmetic() throws {
        XCTAssertEqual(try MacTools.expression("97 * 12"), "97*12")
        XCTAssertThrowsError(try MacTools.expression("1+2=3"))
        XCTAssertThrowsError(try MacTools.expression("open"))
    }

    func testMotionEndsAtTarget() {
        let flight = Flight(origin: CGPoint(x: 800, y: 50), target: CGPoint(x: 220, y: 750))
        XCTAssertEqual(flight.point(0), flight.origin)
        XCTAssertEqual(flight.point(1), flight.target)
        XCTAssertLessThan(flight.point(0.5).y, 400)
    }
}
