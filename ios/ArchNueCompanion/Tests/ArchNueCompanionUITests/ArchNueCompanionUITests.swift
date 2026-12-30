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
    func testArchNueAndSettingsEndToEndFlow() async throws {
        let app = XCUIApplication()
        app.launchArguments = ["-ui-test"]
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

        // 4. Switch to Nue tab and verify floating pill + chat
        app.tabBars.buttons["Nue"].tap()
        let pill = app.otherElements["nue.floatingPill"]
        let micButton = app.buttons["nue.micButton"]
        XCTAssertTrue(pill.waitForExistence(timeout: 5) || micButton.waitForExistence(timeout: 5))
        captureScreenshot(named: "04-nue-floating-pill", app: app)

        let nueInput = app.textFields["nue.composerField"]
        if nueInput.waitForExistence(timeout: 4) {
            nueInput.tap()
            nueInput.typeText("Who are you?")
            app.buttons["nue.sendButton"].tap()
            captureScreenshot(named: "05-nue-reply", app: app)
        }

        // 5. Switch to Settings and verify Keychain status & controls
        app.tabBars.buttons["Settings"].tap()
        let keychainStatus = app.staticTexts["settings.keychainStatusLabel"]
        XCTAssertTrue(keychainStatus.waitForExistence(timeout: 5))
        captureScreenshot(named: "06-settings", app: app)
    }
}
