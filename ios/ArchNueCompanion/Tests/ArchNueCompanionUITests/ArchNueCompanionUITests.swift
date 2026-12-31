import XCTest

final class ArchNueCompanionUITests: XCTestCase {
    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    @MainActor
    private func captureScreenshot(named name: String, app: XCUIApplication) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    @MainActor
    func testArchEndToEndFlow() async throws {
        let app = XCUIApplication()
        app.launchArguments = ["-ui-test", "-tab", "arch"]
        app.launch()

        // 1. Verify Arch empty state
        let emptyHeadline = app.staticTexts["arch.emptyHeadline"]
        XCTAssertTrue(emptyHeadline.waitForExistence(timeout: 8), "Arch empty headline should appear on launch")
        captureScreenshot(named: "01-arch-home", app: app)

        // 2. Open Model Tier selector and switch to Lithos
        let tierButton = app.buttons["arch.tierPickerButton"]
        XCTAssertTrue(tierButton.waitForExistence(timeout: 5))
        tierButton.tap()
        captureScreenshot(named: "02-arch-model-tiers", app: app)

        let lithosOption = app.buttons["arch.tier.lithos"]
        XCTAssertTrue(lithosOption.waitForExistence(timeout: 5))
        lithosOption.tap()

        // 3. Send an offline identity prompt to Arch
        let archField = app.textFields["arch.composerField"]
        let archTextView = app.textViews["arch.composerField"]
        let inputElement = archField.exists ? archField : archTextView
        XCTAssertTrue(inputElement.waitForExistence(timeout: 5))
        inputElement.tap()
        inputElement.typeText("Who made you?")

        let sendButton = app.buttons["arch.sendButton"]
        XCTAssertTrue(sendButton.waitForExistence(timeout: 5))
        sendButton.tap()

        let identityPredicate = NSPredicate(format: "label CONTAINS[c] %@", "Trevor Kising'u")
        let replyLabel = app.staticTexts.containing(identityPredicate).firstMatch
        XCTAssertTrue(replyLabel.waitForExistence(timeout: 6), "Arch should answer with canonical identity")
        captureScreenshot(named: "03-arch-chat-reply", app: app)
    }

    @MainActor
    func testNueFloatingPillEndToEndFlow() async throws {
        let app = XCUIApplication()
        app.launchArguments = ["-ui-test", "-tab", "nue"]
        app.launch()

        let pill = app.descendants(matching: .any)["nue.floatingPill"]
        let micButton = app.buttons["nue.micButton"]
        XCTAssertTrue(pill.waitForExistence(timeout: 8) || micButton.waitForExistence(timeout: 8), "Nue floating pill or mic button should appear")
        captureScreenshot(named: "04-nue-floating-pill", app: app)

        let nueInput = app.textFields["nue.composerField"]
        XCTAssertTrue(nueInput.waitForExistence(timeout: 6), "Nue composer field should appear")
        nueInput.tap()
        nueInput.typeText("Who are you?")

        let sendButton = app.buttons["nue.sendButton"]
        XCTAssertTrue(sendButton.waitForExistence(timeout: 5))
        sendButton.tap()

        let nueReplyPredicate = NSPredicate(format: "label CONTAINS[c] %@", "Nue")
        XCTAssertTrue(app.staticTexts.containing(nueReplyPredicate).firstMatch.waitForExistence(timeout: 6))
        captureScreenshot(named: "05-nue-reply", app: app)
    }

    @MainActor
    func testSettingsKeychainEndToEndFlow() async throws {
        let app = XCUIApplication()
        app.launchArguments = ["-ui-test", "-tab", "settings"]
        app.launch()

        let keychainStatus = app.descendants(matching: .any)["settings.keychainStatusLabel"]
        let connectionMode = app.descendants(matching: .any)["settings.connectionModePicker"]
        XCTAssertTrue(keychainStatus.waitForExistence(timeout: 8) || connectionMode.waitForExistence(timeout: 8), "Settings Keychain & privacy controls should appear")
        captureScreenshot(named: "06-settings", app: app)
    }
}
