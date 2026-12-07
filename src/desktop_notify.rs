//! OS (desktop) notifications and the Dock's attention, one implementation per platform.
//! Never blocks the caller; delivery problems are logged and dropped, since
//! the in-app toast and sound already told the person.

/// Shows a notification for `key` (a terminal address). A later one for the
/// same key replaces it where the platform can, so an agent that blocks again
/// doesn't stack a second notification.
pub fn send(key: &str, title: &str, body: &str) {
    imp::send(key, title, body);
}

/// Takes back the notifications shown for `keys`: the person has seen those agents.
pub fn clear(keys: &[String]) {
    if !keys.is_empty() {
        imp::clear(keys);
    }
}

/// Asks for the person's attention once (the Dock icon bounces once on
/// macOS). Only for when the app isn't active: macOS ignores it otherwise.
pub fn attention() {
    imp::attention();
}

#[cfg(target_os = "macos")]
mod imp {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::runtime::Bool;
    use objc2_app_kit::{NSApplication, NSRequestUserAttentionType};
    use objc2_foundation::{NSArray, NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
        UNUserNotificationCenter,
    };
    use std::sync::Once;

    static AUTHORIZE: Once = Once::new();

    // UNUserNotificationCenter raises an exception in a process without a
    // bundle identifier (a bare `cargo run` binary).
    fn bundled() -> bool {
        NSBundle::mainBundle().bundleIdentifier().is_some()
    }

    /// One identifier per key and process: a repeat replaces the one shown.
    fn identifier(key: &str) -> objc2::rc::Retained<NSString> {
        NSString::from_str(&format!("ktrlr-{}-{key}", std::process::id()))
    }

    pub fn clear(keys: &[String]) {
        if !bundled() {
            return;
        }
        let ids: Vec<_> = keys.iter().map(|k| identifier(k)).collect();
        let refs: Vec<&NSString> = ids.iter().map(|i| &**i).collect();
        UNUserNotificationCenter::currentNotificationCenter()
            .removeDeliveredNotificationsWithIdentifiers(&NSArray::from_slice(&refs));
    }

    pub fn attention() {
        if let Some(mtm) = MainThreadMarker::new() {
            NSApplication::sharedApplication(mtm)
                .requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
        }
    }

    // No sound of its own: the app plays the chosen one, and a second would double it.
    pub fn send(key: &str, title: &str, body: &str) {
        if !bundled() {
            tracing::debug!("desktop notification skipped: not running from an app bundle");
            return;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        AUTHORIZE.call_once(|| {
            let done = RcBlock::new(|granted: Bool, error: *mut NSError| {
                tracing::debug!(
                    granted = granted.as_bool(),
                    error = !error.is_null(),
                    "notification authorization"
                );
            });
            center.requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert,
                &done,
            );
        });
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &identifier(key),
            &content,
            None,
        );
        let done = RcBlock::new(|error: *mut NSError| {
            if !error.is_null() {
                tracing::debug!("desktop notification was not delivered");
            }
        });
        center.addNotificationRequest_withCompletionHandler(&request, Some(&done));
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::process::{Command, Stdio};

    // notify-send can replace or close a notification only by the id it printed, so a repeat
    // for the same key stacks and `clear` takes nothing back.
    pub fn send(_key: &str, title: &str, body: &str) {
        // The child is reaped on a thread so a slow notification daemon can't stall the UI.
        match Command::new("notify-send")
            .arg("--app-name=ktrlr")
            .arg("--")
            .arg(title)
            .arg(body)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                std::thread::spawn(move || _ = child.wait());
            }
            Err(e) => tracing::debug!("desktop notification skipped: notify-send: {e}"),
        }
    }

    pub fn clear(_keys: &[String]) {}

    pub fn attention() {}
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod imp {
    pub fn send(_key: &str, _title: &str, _body: &str) {
        tracing::debug!("desktop notifications are not supported on this platform yet");
    }

    pub fn clear(_keys: &[String]) {}

    pub fn attention() {}
}
