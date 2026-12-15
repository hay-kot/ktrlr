use std::collections::BTreeMap;

use serde::Deserialize;
use serde_yaml::{Mapping, Value};

use super::{BUILT_IN_FILES, Driver, VERSION, Variant, valid_name};
use crate::error::Error;

#[derive(Debug, Clone)]
pub struct Registry {
    drivers: BTreeMap<String, Resolved>,
}

#[derive(Debug, Clone)]
struct Resolved {
    driver: Driver,
    bases: Vec<String>,
    fields: Mapping,
}

#[derive(Deserialize)]
struct Document {
    version: u32,
    name: String,
    inherit: Option<String>,
    #[serde(flatten)]
    fields: Mapping,
}

struct Source<'a> {
    label: &'a str,
    parent: Option<String>,
    fields: Mapping,
}

impl Registry {
    /// Resolves the effective driver files on one machine. Each input is a source label and YAML text.
    /// Machine files override plugin files, which override built-ins. A duplicate in one layer is an error.
    pub fn load(plugins: &[(&str, &str)], machine: &[(&str, &str)]) -> Result<Self, Error> {
        let built_in: Vec<(String, &str)> = BUILT_IN_FILES.iter().map(|(name, text)| (format!("built-in {name}"), *text)).collect();
        let built_in: Vec<(&str, &str)> = built_in.iter().map(|(label, text)| (label.as_str(), *text)).collect();
        let mut sources = layer(&built_in)?;
        sources.extend(layer(plugins)?);
        sources.extend(layer(machine)?);
        let mut drivers = BTreeMap::new();
        for name in sources.keys() {
            resolve(name, &sources, &mut drivers, &mut Vec::new())?;
        }
        Ok(Self { drivers })
    }

    pub fn get(&self, name: &str) -> Option<&Driver> {
        self.drivers.get(name).map(|entry| &entry.driver)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Driver> {
        self.drivers.values().map(|entry| &entry.driver)
    }

    /// Returns ancestor names in nearest-first order, for settings that fall back through inheritance.
    pub fn bases(&self, name: &str) -> impl Iterator<Item = &str> {
        self.drivers.get(name).into_iter().flat_map(|entry| entry.bases.iter().map(String::as_str))
    }

    pub fn select(&self, name: &str) -> Result<(&Driver, Option<&Variant>), Error> {
        let (driver_name, variant_name) = name.split_once(':').map_or((name, None), |(driver, variant)| (driver, Some(variant)));
        let driver = self.get(driver_name).ok_or_else(|| Error::invalid(format!("unknown agent driver {driver_name:?}")))?;
        let variant = variant_name.map(|name| driver.variants.get(name).ok_or_else(|| Error::invalid(format!("agent driver {driver_name} has no variant {name:?}")))).transpose()?;
        Ok((driver, variant))
    }
}

fn layer<'a>(files: &[(&'a str, &str)]) -> Result<BTreeMap<String, Source<'a>>, Error> {
    let mut sources = BTreeMap::new();
    for &(label, yaml) in files {
        let doc: Document = serde_yaml::from_str(yaml).map_err(|e| Error::invalid(format!("{label}: agent driver: {e}")))?;
        if doc.version != VERSION || !valid_name(&doc.name) {
            return Err(Error::invalid(format!("{label}: agent driver requires version {VERSION} and a name with lowercase letters, digits, - or _")));
        }
        let source = Source { label, parent: doc.inherit, fields: doc.fields };
        if let Some(first) = sources.insert(doc.name.clone(), source) {
            return Err(Error::invalid(format!("{label}: duplicate agent driver {:?}; already defined by {}", doc.name, first.label)));
        }
    }
    Ok(sources)
}

fn resolve(name: &str, sources: &BTreeMap<String, Source<'_>>, drivers: &mut BTreeMap<String, Resolved>, stack: &mut Vec<String>) -> Result<(), Error> {
    if drivers.contains_key(name) {
        return Ok(());
    }
    if let Some(first) = stack.iter().position(|entry| entry == name) {
        let cycle = stack[first..].iter().map(String::as_str).chain([name]).collect::<Vec<_>>().join(" -> ");
        return Err(Error::invalid(format!("agent driver inheritance cycle: {cycle}")));
    }
    let source = &sources[name];
    stack.push(name.to_owned());
    let (mut fields, bases) = if let Some(parent) = &source.parent {
        if !sources.contains_key(parent) {
            return Err(Error::invalid(format!("{}: agent driver {name} inherits unknown driver {parent:?}", source.label)));
        }
        resolve(parent, sources, drivers, stack)?;
        let resolved = &drivers[parent];
        (resolved.fields.clone(), std::iter::once(parent.clone()).chain(resolved.bases.iter().cloned()).collect())
    } else {
        (Mapping::new(), Vec::new())
    };
    overlay(&mut fields, &source.fields);
    fields.insert(Value::from("version"), Value::from(VERSION));
    fields.insert(Value::from("name"), Value::from(name));
    let at_source = |error: &dyn std::fmt::Display| Error::invalid(format!("{}: agent driver {name}: {error}", source.label));
    let driver: Driver = serde_yaml::from_value(Value::Mapping(fields.clone())).map_err(|e| at_source(&e))?;
    driver.check().map_err(|e| at_source(&e))?;
    drivers.insert(name.to_owned(), Resolved { driver, bases, fields });
    stack.pop();
    Ok(())
}

fn overlay(base: &mut Mapping, overrides: &Mapping) {
    for (key, value) in overrides {
        match (base.get_mut(key), value) {
            (Some(Value::Mapping(base)), Value::Mapping(overrides)) => overlay(base, overrides),
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::{Conversation, Integration, Launch};

    #[test]
    fn machine_files_override_plugins_and_children_keep_unmodified_driver_fields() {
        let plugins =
            [("plugin/base.yaml", "version: 1\nname: work\ninherit: claude\ncommand: plugin-claude"), ("plugin/child.yaml", "version: 1\nname: quiet\ninherit: work\npermissions: { full: [] }")];
        let machine = [("machine/work.yaml", "version: 1\nname: work\ninherit: claude\ncommand: /opt/Work Agent\nenv: { WORK: 'yes' }\nvariants: { fast: { flags: ['--model', 'small model'] } }")];
        let registry = Registry::load(&plugins, &machine).unwrap();
        let (driver, variant) = registry.select("quiet:fast").unwrap();
        assert_eq!(driver.command, "/opt/Work Agent");
        assert_eq!(driver.integration, Integration::Claude);
        assert_eq!(driver.env["WORK"], "yes");
        assert_eq!(driver.session.resume, ["--resume", "{session_id}"]);
        assert_eq!(driver.permission("full"), Some([].as_slice()));
        assert!(driver.permission("auto").is_some());
        assert_eq!(variant.unwrap().flags, ["--model", "small model"]);
        let built = Launch {
            env: BTreeMap::from([("WORK".to_owned(), "override".to_owned())]),
            flags: &["--verbose".to_owned()],
            permission: Some("auto"),
            conversation: Conversation::Resume("conversation"),
            ..Launch::default()
        }
        .build_variant(driver, variant)
        .unwrap();
        assert_eq!(built.env["WORK"], "override");
        assert_eq!(built.argv(), ["/opt/Work Agent", "--verbose", "--model", "small model", "--permission-mode", "acceptEdits", "--resume", "conversation"]);
        assert_eq!(registry.bases("quiet").collect::<Vec<_>>(), ["work", "claude"]);
        assert!(registry.select("quiet:missing").is_err());
    }

    #[test]
    fn an_independent_driver_can_be_terminal_only() {
        let registry = Registry::load(&[], &[("custom.yaml", "version: 1\nname: custom\ncommand: custom-cli\nintegration: none")]).unwrap();
        assert_eq!(registry.get("custom").unwrap().integration, Integration::None);
        assert!(registry.bases("custom").next().is_none());
    }

    #[test]
    fn invalid_effective_configs_report_the_source_or_inheritance_chain() {
        let base = "version: 1\nname: local-cli\ncommand: local-cli";
        for (files, expected) in [
            (vec![("one.yaml", base), ("two.yaml", base)], "two.yaml: duplicate agent driver"),
            (vec![("one.yaml", "version: 1\nname: a\ninherit: b")], "one.yaml: agent driver a inherits unknown driver"),
            (vec![("one.yaml", "version: 1\nname: a\ninherit: b"), ("two.yaml", "version: 1\nname: b\ninherit: a")], "a -> b -> a"),
            (vec![("one.yaml", "version: 1\nname: a\ninherit: claude\nlettrs: []")], "unknown field `lettrs`"),
            (vec![("one.yaml", "version: 1\nname: a\ninherit: claude\nmcp: { file: ../mcp.json }")], "mcp.file must be a relative workspace path"),
        ] {
            let message = Registry::load(&[], &files).unwrap_err().to_string();
            assert!(message.contains(expected), "{message}");
        }
    }
}
