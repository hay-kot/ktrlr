//! OS (desktop) notifications: one function, one implementation per platform.
//! Never blocks the caller; delivery problems are logged and dropped, since
//! the in-app toast and sound already told the person.

pub fn send(title: &str, body: &str) {
    imp::send(title, body);
}

#[cfg(target_os = "macos")]
mod imp {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest, UNNotificationSound, UNUserNotificationCenter,
    };
    use std::sync::Once;
    use std::sync::atomic::{AtomicU64, Ordering};

    static AUTHORIZE: Once = Once::new();
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    pub fn send(title: &str, body: &str) {
        // UNUserNotificationCenter raises an exception in a process without a
        // bundle identifier (a bare `cargo run` binary).
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            tracing::debug!("desktop notification skipped: not running from an app bundle");
            return;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        AUTHORIZE.call_once(|| {
            let done = RcBlock::new(|granted: Bool, error: *mut NSError| {
                tracing::debug!(granted = granted.as_bool(), error = !error.is_null(), "notification authorization");
            });
            center.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound, &done);
        });
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        let id = format!("ktrlr-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&id), &content, None);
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

    pub fn send(title: &str, body: &str) {
        // The child is reaped on a thread so a slow notification daemon can't stall the UI.
        match Command::new("notify-send").arg("--app-name=ktrlr").arg("--").arg(title).arg(body)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
        {
            Ok(mut child) => {
                std::thread::spawn(move || _ = child.wait());
            }
            Err(e) => tracing::debug!("desktop notification skipped: notify-send: {e}"),
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod imp {
    pub fn send(_title: &str, _body: &str) {
        tracing::debug!("desktop notifications are not supported on this platform yet");
    }
}
