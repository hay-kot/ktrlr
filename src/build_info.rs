//! Which build this is. A dev build (not made by `scripts/package`) names the session that built it and
//! the short commit, so its window reads apart from the installed app (t-tbho00ml). `build.rs` stamps both.

/// A dev build's stamp; None for a release build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dev {
    pub session: Option<&'static str>,
    pub commit: Option<&'static str>,
}

pub fn dev() -> Option<Dev> {
    option_env!("KTRLR_APP_RELEASE").is_none().then_some(Dev { session: option_env!("KTRLR_BUILD_SESSION"), commit: option_env!("KTRLR_BUILD_COMMIT") })
}

impl Dev {
    /// "dev · ktrlr-pages · 93f90b8": what the title, the header chip and `--version` show.
    pub fn label(&self) -> String {
        std::iter::once("dev").chain(self.session).chain(self.commit).collect::<Vec<_>>().join(" · ")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dev_label_names_what_it_knows() {
        assert_eq!(Dev { session: Some("ktrlr-pages"), commit: Some("93f90b8") }.label(), "dev · ktrlr-pages · 93f90b8");
        assert_eq!(Dev { session: None, commit: Some("93f90b8") }.label(), "dev · 93f90b8");
        assert_eq!(Dev { session: None, commit: None }.label(), "dev");
    }

    #[test]
    fn a_test_build_is_a_dev_build_with_a_commit() {
        let dev = dev().expect("cargo test builds are not release builds");
        assert!(dev.commit.is_some_and(|c| c.len() >= 7), "{dev:?}");
        assert!(window_title(None).starts_with("Ktrlr (dev"));
    }

    #[test]
    fn a_release_title_is_unchanged_and_a_dev_title_keeps_the_mods_name() {
        let dev = Dev { session: Some("ktrlr-pages"), commit: Some("93f90b8") };
        assert_eq!(stamped("Ktrlr", None), "Ktrlr");
        assert_eq!(stamped("acorn", None), "acorn");
        assert_eq!(stamped("acorn", Some(dev)), "acorn (dev · ktrlr-pages · 93f90b8)");
    }
}
