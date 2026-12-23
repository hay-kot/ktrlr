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

- Does the app collect data? **No, we do not collect data from this app.**
- The manifest in the app says the same: no tracking and no collected data. It gives a reason for user defaults (`CA92.1`) and for file information (`C617.1`).

Change this in the version that adds push notifications: Device ID, for App Functionality, not linked to the person and not used for tracking.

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

**Contact for the review:** REVIEW-CONTACT (a name, a phone number and a mail address). Type it in App Store Connect only, not in this public file.

## Publish the privacy and support pages

The app links to both pages, so they must be live before the review. The drafts are in `site/drafts`, and the site's normal build leaves them out. To see them, run `bun site/sync.mts --drafts` and build the site.

1. Put the contact address in place of `CONTACT-ADDRESS` in both files, and the date in place of `PUBLISH-DATE`.
2. **Hayden** reads the privacy policy.
3. Move both files to `site/docs`, take their names out of `draftPages` in `site/drafts.mts`, and add them to `nav` in `site/zensical.toml`. Remove their two lines from `site/.gitignore`, and change the privacy policy's path in `tests/no_herdr_analytics.rs`.
4. The next release deploys the site.

## Submit

1. **Hayden:** join the Apple Developer Program. Check that the team can register `app.ktrlr.ios`. The bundle ID cannot change after the first upload.
2. Publish the two pages (above).
3. **Hayden:** make the app record with the values on this page.
4. **Hayden:** record the pairing on a real iPhone, about a minute, and upload it as an unlisted video. Put its link in the review notes.
5. Write the team ID to `ios/.team` and run `mise run ios-archive`. It signs and exports `ios/build-archive/export/Ktrlr.ipa`.
6. **Hayden:** upload the file with Transporter or `xcrun altool`.
7. **Hayden:** install the build from TestFlight. Pair a real computer, lock and unlock the app, and check that Face ID asks once.
8. **Hayden:** fill in the version with the text, the pictures and the answers on this page. Submit it for review, with release by hand.
9. When the app is in the store, put its link in `site/docs/guides/remote-access.md` in place of the line that says it is not there yet, and update the first line of `ios/README.md`.

