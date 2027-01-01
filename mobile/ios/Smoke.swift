import XCTest

final class Smoke: XCTestCase {
    private let app = XCUIApplication()

    override func setUp() {
        continueAfterFailure = false
    }

    func testNativeConnectionFormHandsOffToHexu() {
        app.launchArguments = ["-endpoint", "ws://127.0.0.1:17677/ws"]
        app.launch()
        let connect = app.buttons["Connect"]
        XCTAssertTrue(connect.waitForExistence(timeout: 12))
        connect.tap()
        XCTAssertTrue(connect.waitForNonExistence(timeout: 5))
    }

    func testClearAndEnterAddress() {
        app.launchArguments = ["-endpoint", "ws://127.0.0.1:17677/ws"]
        app.launch()
        let clear = app.buttons["Clear address"]
        XCTAssertTrue(clear.waitForExistence(timeout: 12))
        clear.tap()
        XCTAssertFalse(app.buttons["Connect"].isEnabled)
        let field = app.textFields.firstMatch
        field.typeText("wss://example.org/ws\n")
        let password = app.secureTextFields.firstMatch
        password.typeText("test")
        XCTAssertTrue(app.buttons["Connect"].isEnabled)
        XCTAssertEqual(field.value as? String, "wss://example.org/ws")
    }

    func testInvalidPairingLinkStaysInTheForm() {
        app.launchArguments = ["-endpoint", "https://app.paseo.sh/#offer=invalid"]
        app.launch()
        let connect = app.buttons["Connect"]
        XCTAssertTrue(connect.waitForExistence(timeout: 12))
        connect.tap()
        XCTAssertTrue(app.staticTexts["Enter a WebSocket URL or a valid Paseo pairing link"].waitForExistence(timeout: 5))
    }
}
