//! Which build this is. A dev build (not made by `scripts/package`) names the session that built it and
//! the short commit, so its window reads apart from the installed app (t-tbho00ml). `build.rs` stamps both.

/// A dev build's stamp; None for a release build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dev {
    pub session: Option<&'static str>,
    pub commit: Option<&'static str>,
}

pub fn dev() -> Option<Dev> {
    option_env!("KTRLR_APP_RELEASE").is_none().then_some(Dev {
        session: option_env!("KTRLR_BUILD_SESSION"),
        commit: option_env!("KTRLR_BUILD_COMMIT"),
    })
}

impl Dev {
    /// "dev · ktrlr-pages · 93f90b8": what the title, the header chip and `--version` show.
    pub fn label(&self) -> String {
        std::iter::once("dev")
            .chain(self.session)
            .chain(self.commit)
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// The window's title: a mod's (or "Ktrlr"), with the stamp after it in a dev build, so a mod that names
/// the window never hides that it is one: "Ktrlr (dev · ktrlr-pages · 93f90b8)".
pub fn window_title(title: Option<&str>) -> String {
    stamped(title.unwrap_or("Ktrlr"), dev())
}

fn stamped(title: &str, dev: Option<Dev>) -> String {
    dev.map_or_else(|| title.to_owned(), |d| format!("{title} ({})", d.label()))
}

/// What a dev build sets before anything reads it, so a bare `target/debug/ktrlr` never shares the installed
/// app's home, daemon, control socket or core session: without this it attaches to the installed daemon,
/// or raises the installed window and exits. Each variable already set wins (scripts, tests, the sandbox).
pub fn dev_env(
    dev: bool,
    set: impl Fn(&str) -> bool,
    config_home: &std::path::Path,
) -> Vec<(&'static str, std::ffi::OsString)> {
    if !dev {
        return Vec::new();
    }
    [
        (
            "KTRLR_APP_HOME",
            config_home.join("ktrlr-dev").into_os_string(),
        ),
        ("KTRLR_HC_SESSION", "ktrlr-dev".into()),
    ]
    .into_iter()
    .filter(|(key, _)| !set(key))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_dev_build_gets_its_own_home_and_core_session() {
        let config = std::path::Path::new("/Users/h/.config");
        let none = |_: &str| false;
        assert_eq!(
            dev_env(true, none, config),
            [
                ("KTRLR_APP_HOME", config.join("ktrlr-dev").into()),
                ("KTRLR_HC_SESSION", "ktrlr-dev".into())
            ]
        );
        assert_eq!(
            dev_env(true, |k| k == "KTRLR_APP_HOME", config),
            [("KTRLR_HC_SESSION", "ktrlr-dev".into())],
            "a scratch home stays"
        );
        assert!(dev_env(true, |_| true, config).is_empty());
        assert!(
            dev_env(false, none, config).is_empty(),
            "a release build keeps the real home"
        );
    }

    #[test]
    fn a_dev_label_names_what_it_knows() {
        assert_eq!(
            Dev {
                session: Some("ktrlr-pages"),
                commit: Some("93f90b8")
            }
            .label(),
            "dev · ktrlr-pages · 93f90b8"
        );
        assert_eq!(
            Dev {
                session: None,
                commit: Some("93f90b8")
            }
            .label(),
            "dev · 93f90b8"
        );
        assert_eq!(
            Dev {
                session: None,
                commit: None
            }
            .label(),
            "dev"
        );
    }

    #[test]
    fn a_test_build_is_a_dev_build_with_a_commit() {
        let dev = dev().expect("cargo test builds are not release builds");
        assert!(dev.commit.is_some_and(|c| c.len() >= 7), "{dev:?}");
        assert!(window_title(None).starts_with("Ktrlr (dev"));
    }

    #[test]
    fn a_release_title_is_unchanged_and_a_dev_title_keeps_the_mods_name() {
        let dev = Dev {
            session: Some("ktrlr-pages"),
            commit: Some("93f90b8"),
        };
        assert_eq!(stamped("Ktrlr", None), "Ktrlr");
        assert_eq!(stamped("acorn", None), "acorn");
        assert_eq!(
            stamped("acorn", Some(dev)),
            "acorn (dev · ktrlr-pages · 93f90b8)"
        );
    }
}
