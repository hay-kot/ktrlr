import SwiftUI

struct LockAfterScreen: View {
    @Environment(AppLock.self) private var lock

    var body: some View {
        ChoicePage(
            title: "Lock after",
            footer: "Face ID or the passcode unlocks Ktrlr after this long in the background. It always asks on a fresh launch.",
            options: LockAfter.allCases.map { setting in
                ChoiceOption(id: setting.rawValue, title: setting.title, identifier: "lock-after-\(setting.rawValue)", isSelected: lock.lockAfter == setting) {
                    lock.lockAfter = setting
                }
            })
    }
}
