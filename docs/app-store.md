# The App Store listing of the iPhone app

This page holds the text and the answers for App Store Connect, and the steps to submit. Copy from here, so the store and the repo say the same.

`mise run ios-archive` makes the build and `mise run ios-store-shots` makes the pictures. No recipe uploads anything. A line that starts with **Hayden** is a step or an answer that only the owner of the Apple account can give.

## App information

| Field | Value |
| --- | --- |
| Name | Ktrlr |
| Subtitle | Your coding agents, over SSH |
| Bundle ID | `app.ktrlr.ios` |
| SKU | `ktrlr-ios` |
| Primary language | English (U.S.) |
| Category | Developer Tools |
| Price | Free |
| Countries | Every country except France, until the French encryption declaration is filed |
| Privacy policy | https://ktrlr.app/privacy/ |
| Support | https://ktrlr.app/support/ |
| Marketing | https://ktrlr.app/ |
| Copyright | COPYRIGHT-LINE |
| Licence | Apple's standard licence agreement |

## Version 1.0

**Promotional text**

> See which of your coding agents needs you, and answer it from your iPhone.

**Description**

> Ktrlr shows the coding agents and terminals that run on your own computers.
>
> See which agent needs you. Answer its question, read the conversation with its changes, or open the terminal and type. Start a session, rename it or stop it from your iPhone.
>
> Read the feeds your agents post to: notes, releases, pull requests, charts and images.
>
> Turn on notifications to hear when an agent needs you while the app is closed. Your computer encrypts them, and only your iPhone can read them.
>
> Your iPhone connects straight to your computer over SSH, with a key that stays in the Secure Enclave. There is no account.
>
> You need a Mac or Linux computer that runs ktrlr, which is free and open source. No computer at hand? Open the demo and look around.

**Keywords**

> ssh,terminal,agent,developer,remote,shell,git,devops,console,session,code,cli,server

No other company's name goes in the name, the subtitle, the description or the keywords.

**What's new:** App Store Connect does not ask for this text for the first version.

## Pictures

`mise run ios-store-shots` takes six pictures on an iPhone 17 Pro Max simulator, at 1320 x 2868: five of the demo, and `5-pair.png` of the first run. App Store Connect makes the smaller sizes from them. The app is for iPhone only, so it needs no iPad pictures.

| File | Shows |
| --- | --- |
| `1-sessions.png` | The sessions, by computer and repository |
| `2-chat.png` | A chat with a diff |
| `3-needs-you.png` | The questions that wait |
| `4-terminal.png` | A terminal |
| `5-pair.png` | The ways to add a computer |
| `6-light.png` | The sessions in the light theme |

The demo's line "Demo. Nothing here is real." is on the five pictures of the demo, because it is on every page of the demo. A simulator has no camera, so `5-pair.png` does not show **Scan the code**. To show it, take that picture on a real iPhone with a 6.9-inch screen.

## App privacy

**Hayden** gives these answers in App Store Connect.

- Does the app collect data? **Yes**, one type: **Device ID**. Purpose: **App Functionality**. Linked to the person: **No**. Used for tracking: **No**.
- The Device ID is the push address that Apple gives the app. The app sends it to our relay only when the person turns on notifications. The relay does not store it, so this answer says more than Apple may ask for.
- The manifest in the app says the same. It gives a reason for user defaults (`CA92.1`) and for file information (`C617.1`).
## Age rating

**Hayden** answers the questionnaire. The expected result is 4+.

- Every content question (mature themes, medical or wellness, sexuality or nudity, violence, chance-based activities): **None** or **No**.
- Unrestricted web access: **No**. The app has no browser. Links open in Safari.
- User-generated content, social media, and messaging and chat: **No**. The conversations are with programs on the person's own computer.
- Shared location and advertising: **No**.
- Parental controls and age assurance: **No**.

## Export compliance

**Hayden** signs these answers. This is not legal advice.

- Does the app use encryption? **Yes.** `ITSAppUsesNonExemptEncryption` is `true` in the app.
- Which kind? **An industry standard algorithm that is not provided within the Apple operating system.** The app has its own SSH, with AES-GCM and AES-CTR, ChaCha20-Poly1305, curve25519, ML-KEM, sntrup761, ECDSA, Ed25519 and HMAC-SHA-2. It has no algorithm of its own.
- Will the app be available in France? **No**, for 1.0. Apple asks for the French encryption declaration only for an app that is on the App Store in France.

## Trader status and accessibility

**Hayden** answers both.

- Digital Services Act: each developer declares a trader status, also without a store page in the EU. For a trader, Apple shows an address, a phone number and a mail address on the store page there. A developer who is not a trader gives no contact details.
- Accessibility labels are optional. Leave them out for 1.0. The app has VoiceOver labels, large text and reduced motion, but nobody has checked the common tasks with each of them on a real iPhone.

## Review notes

Paste this text in **Notes**. Turn off **Sign-in required**. `mise run ios-store-shots` follows these steps on a new simulator, so change them together with `testTheStepsOfTheReviewNotes`.

> Ktrlr is a native SSH client for the user's own computers. It needs no account.
>
> To review it without a computer:
> 1. Open the app and tap "Try the demo".
> 2. Tap the session "dark-mode" to read a chat. Type a message and send it. The demo answers.
> 3. Go back and tap the session "import-from-url". Tap "Allow" to answer its question.
> 4. Go back. Under "Terminals", tap the terminal. Type "help" and press return.
> 5. Tap "Leave" at the top to end the demo.
>
> The demo runs inside the app on made-up data and uses no network.
>
> With a real computer, the app connects over SSH to ktrlr, a free open source program that the user installs. Programs run on that computer. The app downloads and runs no code. This video shows the pairing on a real iPhone: VIDEO-LINK
>
> The app asks for the camera only to scan a pairing code, and for Face ID to unlock the app and to use its SSH key.
>
> Notifications are optional and off at first. The app offers them only when a real computer is connected, so the demo does not ask. They are time sensitive because an agent stops its work until the person answers. The text is encrypted between the user's computer and the iPhone.

**Contact for the review:** REVIEW-CONTACT (a name, a phone number and a mail address). Type it in App Store Connect only, not in this public file.

## Publish the privacy and support pages

The app links to both pages, so they must be live before the review. The drafts are in `site/drafts`, and the site's normal build leaves them out. To see them, run `bun site/sync.mts --drafts` and build the site.

1. Put the contact address in place of `CONTACT-ADDRESS` in both files, and the date in place of `PUBLISH-DATE`.
2. **Hayden** reads the privacy policy.
3. Move both files to `site/docs`, take their names out of `draftPages` in `site/drafts.mts`, and add them to `nav` in `site/zensical.toml`. Remove their two lines from `site/.gitignore`, and change the privacy policy's path in `tests/no_herdr_analytics.rs`.
4. The next release deploys the site.

## Set up push

The app's notifications need Apple's key on our relay. Do these steps in order, before the first signed build. **Hayden** does steps 1 to 4.

1. Join the paid Apple Developer Program. A free team cannot sign push. Check that the team can register `app.ktrlr.ios` and `app.ktrlr.ios.push`.
2. In **Certificates, Identifiers & Profiles > Identifiers**, register `app.ktrlr.ios`. Turn on **Push Notifications** and **Time Sensitive Notifications**. Register `app.ktrlr.ios.push` for the notification extension. It needs neither.
3. In **Keys**, make a key with the **Apple Push Notifications service** for sandbox and production, limited to the topic `app.ktrlr.ios`. Note its key ID and the team ID. Download the `.p8` file, which Apple offers once. Keep it out of this repo.
4. Update `ktrlr-cloud` on the server first, because an older one does not start with `push` in `cloud.json`. Point `cloud.ktrlr.app` at it. Then follow [iPhone push](cloud-deploy.md#iphone-push) for the key and `cloud.json`. Its `curl` check answers `410` when Apple takes the key. Run it for `sandbox` and for `production`.
5. Test a real push. The hub needs a `ktrl` that has `ktrl push`.
    1. Write the team ID to `ios/.team` and run `KTRLR_IOS_PUSH=1 mise run ios-device` with the iPhone connected.
    2. On the iPhone, connect the hub and turn on **Settings > Notifications**. The line under it names the hub when the iPhone is registered.
    3. On the hub, run `ktrl push list`, then `ktrl push test <device>` with the app closed. The answer has `"sent": true`. The notification must say "Test notification". If it says "An agent needs you", the extension did not open the note: that is the relay's own text.
    4. Close the app and lock the iPhone. Let an agent ask a question, and leave the desktop app alone for 2 minutes. Tap the notification. After the unlock, the app opens the question.
    5. Turn on **Show the question** and let an agent ask again. The question shows on the lock screen.
    6. Answer on the iPhone. The badge goes down, and the notification goes away.
    7. Check a lost link with a linked computer, if you have one. Let an agent in a terminal there ask, and wait for the notification. Take that computer off the network for 2 minutes, then put it back. No second notification comes, and the first one stays until you answer.
    8. Turn notifications off in the app. `ktrl push list` no longer shows the iPhone.

A build from TestFlight uses `production`. Repeat step 5 with it before you submit.

## Submit

1. **Hayden:** set up push (above). The bundle ID cannot change after the first upload.
2. Publish the two pages (above).
3. **Hayden:** make the app record with the values on this page.
4. **Hayden:** record the pairing on a real iPhone, about a minute, and upload it as an unlisted video. Put its link in the review notes.
5. Write the team ID to `ios/.team` and run `mise run ios-archive`. It signs and exports `ios/build-archive/export/Ktrlr.ipa`.
6. **Hayden:** upload the file with Transporter or `xcrun altool`.
7. **Hayden:** install the build from TestFlight. Pair a real computer, lock and unlock the app, and check that Face ID asks once. Test a real push (step 5 of Set up push).
8. **Hayden:** fill in the version with the text, the pictures and the answers on this page. Submit it for review, with release by hand.
9. When the app is in the store, put its link in `site/docs/guides/remote-access.md` in place of the line that says it is not there yet, and update the first line of `ios/README.md`.

