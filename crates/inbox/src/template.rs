//! Templates for the text fields of actions and workflow nodes: minijinja (Jinja2 syntax) over a JSON context.
//!
//! `{{ item.url }}` prints a value, `{{ session.pr.url or session.repo.web_url }}` falls back, `{% if inputs.notes %}...{% endif %}`
//! branches, and filters such as `urlencode`, `tojson`, `lower` and `default` format. A template is text the person (or their agent)
//! wrote, so it is trusted; the values it prints are not, which is why no shell `command` is ever a template.
//!
//! Printing a value that does not exist is an error ("undefined value: `item.ulr` is undefined"), so a typo shows instead of
//! rendering empty. `or`, `if` and `default` still test a missing value as false. A null prints empty, a bool as `true` or `false`,
//! and a list or map as JSON. A render has a fuel budget, so a runaway loop ends with an error instead of holding the daemon.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use minijinja::value::{Serde, ValueKind};
use minijinja::{Environment, Error, Output, State, UndefinedBehavior, Value};

/// Instructions one render may run. A template that prints a few fields uses well under a hundred.
const FUEL: u64 = 50_000;

static ENV: LazyLock<Environment<'static>> = LazyLock::new(|| {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::SemiStrict);
    env.set_fuel(Some(FUEL));
    env.set_formatter(format_value);
    env
});

fn format_value(out: &mut Output, state: &mut State, value: &Value) -> Result<(), Error> {
    match value.kind() {
        ValueKind::None => Ok(()),
        ValueKind::Bool => out.write_str(if value.is_true() { "true" } else { "false" }).map_err(Error::from),
        ValueKind::Seq | ValueKind::Map => {
            let json = serde_json::to_string(value).map_err(|e| Error::new(minijinja::ErrorKind::BadSerialization, e.to_string()))?;
            out.write_str(&json).map_err(Error::from)
        }
        _ => minijinja::escape_formatter(out, state, value),
    }
}

/// Checks that `template` parses, for a config file to refuse a broken one when it loads.
pub fn check(template: &str) -> Result<(), String> {
    ENV.template_from_str(template).map(|_| ()).map_err(|error| describe(&error))
}

/// The dotted paths `template` reads from its context, such as `inputs.repo` and `item.url`, wherever they appear: printed,
/// in a condition or through a filter. A name the template sets itself (`{% set x = ... %}`, a loop variable) is left out.
pub fn variables(template: &str) -> Result<BTreeSet<String>, String> {
    let parsed = ENV.template_from_str(template).map_err(|error| describe(&error))?;
    Ok(parsed.undeclared_variables(true).into_iter().collect())
}

/// Renders `template` over `context`. Errors name the problem and where it is, such as an undefined value or a syntax error.
pub fn render(template: &str, context: &serde_json::Value) -> Result<String, String> {
    ENV.render_str(template, Value::from(Serde(context))).map_err(|error| describe(&error))
}

fn describe(error: &Error) -> String {
    error.to_string().replace("(in <string>:", "(line ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn context() -> serde_json::Value {
        json!({
            "repo": "acme/app", "num": 7, "a": {"b": "deep"}, "labels": ["bug", "ui"], "gone": null, "open": true, "obj": {"x": 1},
            "session": {"pr": null, "repo": {"web_url": "https://github.com/acme/app"}},
            "inputs": {"method": "", "notes": "look"},
        })
    }

    #[test]
    fn a_template_prints_paths_from_the_context() {
        for (template, expect) in [
            ("{{repo}} #{{num}}", "acme/app #7"),
            ("{{ repo }}", "acme/app"),
            ("{{a.b}}", "deep"),
            ("{{labels.1}}", "ui"),
            ("{{ labels[0] }}", "bug"),
            ("[{{gone}}]", "[]"),
            ("{{open}} {{obj}} {{labels}}", "true {\"x\":1} [\"bug\",\"ui\"]"),
            ("no braces", "no braces"),
            ("{{ labels | join(', ') }}", "bug, ui"),
        ] {
            assert_eq!(render(template, &context()).as_deref(), Ok(expect), "{template}");
        }
    }

    #[test]
    fn a_missing_value_falls_back_with_or_if_and_default() {
        for (template, expect) in [
            ("{{ session.pr.url or session.repo.web_url }}", "https://github.com/acme/app"),
            ("{{ missing or 'x' }}", "x"),
            ("{{ inputs.method or 'squash' }}", "squash"),
            ("{% if missing %}y{% else %}n{% endif %}", "n"),
            ("{{ missing | default('d') }}", "d"),
            ("{{ 'a b&c' | urlencode }}", "a%20b%26c"),
            ("{{ obj | tojson }}", "{\"x\": 1}"),
        ] {
            assert_eq!(render(template, &context()).as_deref(), Ok(expect), "{template}");
        }
    }

    #[test]
    fn printing_a_missing_value_is_an_error_that_names_it() {
        let error = render("{{ repo.ulr }}", &context()).unwrap_err();
        assert!(error.contains("repo.ulr"), "{error}");
        let error = render("{{ labels.5 }}", &context()).unwrap_err();
        assert!(error.contains("undefined"), "{error}");
    }

    #[test]
    fn a_broken_template_fails_its_check_and_a_good_one_passes() {
        for broken in ["{{repo}", "{{ repo", "{% if x %}", "{{}}"] {
            assert!(check(broken).is_err(), "{broken}");
        }
        assert_eq!(check("{{ item.url }} {% if x %}y{% endif %}"), Ok(()));
        assert_eq!(check("plain text"), Ok(()));
    }

    #[test]
    fn variables_lists_the_paths_a_template_reads() {
        let read = variables("{{ inputs.repo }} {% if inputs.notes %}{{ item.url | upper }}{% endif %}{% set x = 1 %}{{ x }}").unwrap();
        assert_eq!(read.into_iter().collect::<Vec<_>>(), ["inputs.notes", "inputs.repo", "item.url"]);
        assert!(variables("{{ x").is_err());
    }

    #[test]
    fn a_runaway_loop_runs_out_of_fuel() {
        let error = render("{% for i in range(1000) %}{% for j in range(1000) %}x{% endfor %}{% endfor %}", &context()).unwrap_err();
        assert!(error.contains("fuel"), "{error}");
    }
}
