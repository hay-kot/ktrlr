<!-- For site/docs/privacy.md, before "## The desktop app", in the release that adds push notifications (epic t-h7ee6jdh, P1 to P4).
Change "The iPhone app collects no data" there too, and check each line here against the relay as it was built. -->

### Notifications

Notifications are off until you turn them on. When they are on, your computer sends a note to a relay that the ktrlr author runs at cloud.ktrlr.app. The relay passes it to Apple, and Apple passes it to your iPhone.

- Your computer encrypts the text of the note. Your iPhone decrypts it. The relay and Apple cannot read it.
- The relay sees your computer's internet address and the time, and it handles the push address of your iPhone. It stores none of them.
- Apple sees the push address of your iPhone and the time.

To stop, turn notifications off in the app's **Settings** or in the iOS settings.
