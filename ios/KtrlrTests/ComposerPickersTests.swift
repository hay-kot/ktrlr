import KtrlrCore
import XCTest

@testable import Ktrlr

final class ComposerPickersTests: XCTestCase {
    private func claude() -> ComposerPickers {
        var p = ComposerPickers()
        p.models = [ChatModel(value: "opus", label: "Opus 5.5"), ChatModel(value: "haiku", label: "Haiku 4")]
        p.modelValue = "opus"
        p.efforts = [ChatEffort(value: "low", label: "Low"), ChatEffort(value: "high", label: "High")]
        p.effort = "low"
        p.modes = [ChatMode(value: "default", label: "Default", hint: "", risky: false), ChatMode(value: "plan", label: "Plan", hint: "", risky: false)]
        p.mode = "default"
        return p
    }

    func testAnAgentWithNoListsHasNoChips() {
        let none = ComposerPickers()
        XCTAssertFalse(none.showsModel)
        XCTAssertFalse(none.showsMode)
        XCTAssertTrue(claude().showsModel)
        XCTAssertTrue(claude().showsMode)
    }

    func testPickingTheCurrentChoiceSendsNothing() {
        let p = claude()
        XCTAssertNil(p.modelToSend("opus"))
        XCTAssertEqual(p.modelToSend("haiku"), "haiku")
        XCTAssertNil(p.effortToSend("low"))
        XCTAssertEqual(p.effortToSend("high"), "high")
        XCTAssertNil(p.modeToSend("default"))
        XCTAssertEqual(p.modeToSend("plan"), "plan")
    }

    func testAnUnlistedCurrentModelChecksNothing() {
        var p = claude()
        p.modelValue = nil
        XCTAssertEqual(p.modelToSend("opus"), "opus")
    }
}
