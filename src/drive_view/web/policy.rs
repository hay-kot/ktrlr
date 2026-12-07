//! Where a navigation in a Drive web view may go. The page runs scripts of its own, so every
//! navigation it starts is checked against the document shown; the table is in
//! `.hive/plans/2026-12-05-drive-html-webview.md`.

use super::serve;

pub struct Nav<'a> {
    pub url: &'a str,
    /// The navigation targets the page's main frame (not a subframe, not a new window).
    pub main_frame: bool,
    /// The navigation opens a new window: a `target=_blank` link, `window.open`.
    pub new_window: bool,
    /// A person's click on a link started it, not a script or a redirect.
    pub link_activated: bool,
}

#[derive(Debug, PartialEq)]
pub enum Decision {
    Allow,
    Deny,
    OpenInBrowser(String),
    /// A document of the same project, by its path.
    OpenDocument(String),
}

/// What to do with `nav` while the page shows the document at `shown`.
pub fn decide(nav: &Nav, shown: &str) -> Decision {
    let scheme = nav
        .url
        .split_once(':')
        .map_or("", |(scheme, _)| scheme)
        .to_ascii_lowercase();
    let external = matches!(scheme.as_str(), "https" | "http" | "mailto");
    if external && nav.link_activated && (nav.main_frame || nav.new_window) {
        return Decision::OpenInBrowser(nav.url.to_owned());
    }
    if nav.new_window || !nav.main_frame {
        return Decision::Deny;
    }
    if scheme == serve::SCHEME {
        return match serve::document_path(nav.url) {
            Some(path) if path == shown => Decision::Allow,
            Some(path) if nav.link_activated && is_document(&path) => Decision::OpenDocument(path),
            _ => Decision::Deny,
        };
    }
    if nav.url.eq_ignore_ascii_case("about:blank") {
        return Decision::Allow;
    }
    Decision::Deny
}

fn is_document(path: &str) -> bool {
    let extension = path
        .rsplit_once('.')
        .map_or("", |(_, extension)| extension)
        .to_ascii_lowercase();
    matches!(extension.as_str(), "md" | "markdown" | "html" | "htm")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOWN: &str = "plans/x.html";

    fn main_frame(url: &str, link_activated: bool) -> Decision {
        decide(
            &Nav {
                url,
                main_frame: true,
                new_window: false,
                link_activated,
            },
            SHOWN,
        )
    }

    #[test]
    fn the_shown_document_loads_reloads_and_jumps_to_a_fragment() {
        assert_eq!(
            main_frame("ktrlr-drive://doc/plans/x.html", false),
            Decision::Allow
        );
        assert_eq!(
            main_frame("ktrlr-drive://doc/plans/x.html#section", true),
            Decision::Allow
        );
        assert_eq!(
            main_frame("ktrlr-drive://doc/plans/x.html?reload=1", false),
            Decision::Allow
        );
    }

    #[test]
    fn a_link_to_another_document_of_the_project_opens_in_the_pane() {
        for path in [
            "plans/other.md",
            "plans/other.markdown",
            "y.html",
            "plans/z.HTM",
            "my%20notes/a.md",
        ] {
            let url = format!("ktrlr-drive://doc/{path}");
            assert!(
                matches!(main_frame(&url, true), Decision::OpenDocument(_)),
                "{url}"
            );
        }
        assert_eq!(
            main_frame("ktrlr-drive://doc/my%20notes/a.md", true),
            Decision::OpenDocument("my notes/a.md".into())
        );
        assert_eq!(
            main_frame("ktrlr-drive://doc/plans/other.md", false),
            Decision::Deny,
            "a script does not switch documents"
        );
    }

    #[test]
    fn other_files_of_the_project_and_other_hosts_are_denied() {
        assert_eq!(
            main_frame("ktrlr-drive://doc/plans/img/a.png", true),
            Decision::Deny
        );
        assert_eq!(
            main_frame("ktrlr-drive://doc/plans/data.json", false),
            Decision::Deny
        );
        assert_eq!(
            main_frame("ktrlr-drive://bundle/mermaid.js", true),
            Decision::Deny
        );
    }

    #[test]
    fn a_click_on_an_external_link_goes_to_the_system_browser() {
        for url in [
            "https://example.com/a",
            "http://example.com",
            "mailto:hay@example.com",
            "HTTPS://example.com",
        ] {
            assert_eq!(
                main_frame(url, true),
                Decision::OpenInBrowser(url.into()),
                "{url}"
            );
            let new_window = decide(
                &Nav {
                    url,
                    main_frame: false,
                    new_window: true,
                    link_activated: true,
                },
                SHOWN,
            );
            assert_eq!(
                new_window,
                Decision::OpenInBrowser(url.into()),
                "{url} in a new window"
            );
        }
    }

    #[test]
    fn a_script_cannot_send_the_page_anywhere() {
        for url in ["https://example.com", "http://example.com", "mailto:a@b.c"] {
            assert_eq!(main_frame(url, false), Decision::Deny, "{url}");
            let window_open = decide(
                &Nav {
                    url,
                    main_frame: false,
                    new_window: true,
                    link_activated: false,
                },
                SHOWN,
            );
            assert_eq!(window_open, Decision::Deny, "{url} from window.open");
        }
    }

    #[test]
    fn everything_else_is_denied() {
        for url in [
            "file:///etc/hosts",
            "data:text/html,<p>x",
            "blob:ktrlr-drive://doc/1",
            "javascript:alert(1)",
            "ftp://example.com",
            "x-apple.systempreferences:",
            "tel:123",
            "",
        ] {
            assert_eq!(main_frame(url, true), Decision::Deny, "{url}");
            assert_eq!(main_frame(url, false), Decision::Deny, "{url}");
        }
    }

    #[test]
    fn a_subframe_and_a_new_window_get_nothing_of_the_project() {
        let sub = |url| {
            decide(
                &Nav {
                    url,
                    main_frame: false,
                    new_window: false,
                    link_activated: true,
                },
                SHOWN,
            )
        };
        assert_eq!(sub("ktrlr-drive://doc/plans/x.html"), Decision::Deny);
        assert_eq!(sub("ktrlr-drive://doc/plans/other.md"), Decision::Deny);
        assert_eq!(sub("about:blank"), Decision::Deny);
        let window = decide(
            &Nav {
                url: "ktrlr-drive://doc/plans/other.md",
                main_frame: false,
                new_window: true,
                link_activated: true,
            },
            SHOWN,
        );
        assert_eq!(window, Decision::Deny);
    }

    #[test]
    fn the_blank_page_before_the_first_load_is_allowed() {
        assert_eq!(main_frame("about:blank", false), Decision::Allow);
        assert_eq!(main_frame("about:srcdoc", false), Decision::Deny);
    }
}
