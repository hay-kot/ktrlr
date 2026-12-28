import SwiftUI

extension URL {
    /// A link somebody wrote into a card, a question or a reply. nil for text that is no link, and for Ktrlr's own links: an agent can
    /// write one, and only something outside the app may open Add a device.
    init?(written text: String) {
        guard let url = URL(string: text), url.scheme != nil, !url.isKtrlrLink else { return nil }
        self = url
    }

    /// The scheme is compared without case, as iOS does when it picks the app that opens a link.
    var isKtrlrLink: Bool { scheme?.lowercased() == "ktrlr" }

    /// The pairing code of a link that opened the app.
    var pairingCode: String? {
        isKtrlrLink && host()?.lowercased() == "pair" ? absoluteString : nil
    }
}

extension View {
    /// Nothing under this view can open one of Ktrlr's own links. A link from the Camera app or a message does not pass here: the system
    /// hands it to `onOpenURL`.
    func refusesKtrlrLinks() -> some View {
        environment(\.openURL, OpenURLAction { $0.isKtrlrLink ? .discarded : .systemAction })
    }
}
