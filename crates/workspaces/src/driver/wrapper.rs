use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use super::{expand, placeholders, valid_name};
use crate::error::Error;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Pass {
    #[default]
    Argv,
    String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Policy {
    Srt,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wrapper {
    pub name: String,
    pub argv: Vec<String>,
    #[serde(default)]
    pub pass: Pass,
    #[serde(default)]
    pub env_arg: Vec<String>,
    #[serde(default)]
    pub mount_arg: Vec<String>,
    #[serde(default)]
    pub image: Vec<String>,
    #[serde(default)]
    pub policy: Option<Policy>,
    #[serde(default)]
    pub allowed_domains: Vec<String>,
    #[serde(default)]
    pub allow_read: Vec<String>,
    #[serde(default)]
    pub allow_write: Vec<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Needs {
    pub workdir: String,
    pub read: BTreeSet<String>,
    pub write: BTreeSet<String>,
    /// Paths inside `write` that stay read-only.
    pub deny_write: BTreeSet<String>,
    pub sockets: BTreeSet<String>,
    pub env: BTreeSet<String>,
    pub domains: BTreeSet<String>,
}

impl Wrapper {
    pub fn parse(yaml: &str) -> Result<Self, Error> {
        let wrapper: Self = serde_yaml::from_str(yaml).map_err(|e| Error::invalid(format!("agent wrapper: {e}")))?;
        if !valid_name(&wrapper.name) {
            return Err(Error::invalid("agent wrapper name must use lowercase letters, digits, - and _"));
        }
        if wrapper.argv.first().is_none_or(|command| command.trim().is_empty() || !placeholders(command).is_empty()) {
            return Err(Error::invalid(format!("agent wrapper {} needs a literal executable as argv[0]", wrapper.name)));
        }
        for (key, words, allowed) in [
            ("argv", &wrapper.argv, &["workdir", "wrapper_config"][..]),
            ("env_arg", &wrapper.env_arg, &["name"][..]),
            ("mount_arg", &wrapper.mount_arg, &["path", "mode"][..]),
            ("image", &wrapper.image, &[][..]),
        ] {
            if let Some(placeholder) = words.iter().flat_map(|word| placeholders(word)).find(|p| !allowed.contains(p)) {
                return Err(Error::invalid(format!("agent wrapper {}: {key} does not accept {{{placeholder}}}", wrapper.name)));
            }
        }
        if let Some(path) = wrapper.allow_read.iter().chain(&wrapper.allow_write).find(|path| !path.starts_with('/') && !path.starts_with("~/")) {
            return Err(Error::invalid(format!("agent wrapper {}: allow_read and allow_write take absolute or ~/ paths, not {path:?}", wrapper.name)));
        }
        let config_slot = wrapper.argv.iter().any(|word| super::holds(std::slice::from_ref(word), "wrapper_config"));
        if config_slot != wrapper.policy.is_some() {
            return Err(Error::invalid(format!("agent wrapper {}: policy and {{wrapper_config}} must be used together", wrapper.name)));
        }
        if (!wrapper.env_arg.is_empty() && !super::holds(&wrapper.env_arg, "name")) || (!wrapper.mount_arg.is_empty() && !super::holds(&wrapper.mount_arg, "path")) {
            return Err(Error::invalid(format!("agent wrapper {}: env_arg and mount_arg need their name or path placeholders", wrapper.name)));
        }
        Ok(wrapper)
    }

    /// Builds launcher arguments without expanding shell text. String wrappers get the entire agent line as one argument.
    pub fn wrap(&self, line: &str, argv: &[String], needs: &Needs, config: Option<&str>) -> Result<Vec<String>, Error> {
        if self.policy.is_some() && config.is_none() {
            return Err(Error::invalid(format!("agent wrapper {} has no generated policy file", self.name)));
        }
        let mut words = group(&self.argv, &[("workdir", &needs.workdir), ("wrapper_config", config.unwrap_or_default())]);
        for name in &needs.env {
            words.extend(group(&self.env_arg, &[("name", name)]));
        }
        let mut mounts = BTreeMap::new();
        mounts.extend(needs.read.iter().map(|path| (path, "ro")));
        mounts.extend(needs.write.iter().chain(&needs.sockets).map(|path| (path, "rw")));
        // A mount point that does not exist would be created on the host.
        mounts.extend(needs.deny_write.iter().filter(|path| std::path::Path::new(path).exists()).map(|path| (path, "ro")));
        for (path, mode) in mounts {
            words.extend(group(&self.mount_arg, &[("path", path), ("mode", mode)]));
        }
        words.extend(self.image.iter().cloned());
        match self.pass {
            Pass::Argv => words.extend_from_slice(argv),
            Pass::String => words.push(line.to_owned()),
        }
        Ok(words)
    }
}

fn group(words: &[String], values: &[(&str, &str)]) -> Vec<String> {
    words.iter().map(|word| expand(word, values)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_and_argv_wrappers_keep_paths_and_command_arguments_intact() {
        let mut needs = Needs { workdir: "/work/a b".into(), ..Needs::default() };
        needs.read.insert("/opt/agent file".into());
        needs.write.insert(needs.workdir.clone());
        needs.env.insert("KTRLR_SESSION".into());
        let docker = Wrapper::parse("name: docker\nargv: [docker, run, -w, '{workdir}']\nimage: [project:test]\nmount_arg: [-v, '{path}:{path}:{mode}']\nenv_arg: [-e, '{name}']").unwrap();
        let line = "agent --prompt 'keep as one argument'";
        let argv = ["agent".into(), "--prompt".into(), "keep as one argument".into()];
        assert_eq!(
            docker.wrap(line, &argv, &needs, None).unwrap(),
            [
                "docker",
                "run",
                "-w",
                "/work/a b",
                "-e",
                "KTRLR_SESSION",
                "-v",
                "/opt/agent file:/opt/agent file:ro",
                "-v",
                "/work/a b:/work/a b:rw",
                "project:test",
                "agent",
                "--prompt",
                "keep as one argument"
            ]
        );
        let srt = Wrapper::parse("name: srt\nargv: [srt, --settings, '{wrapper_config}']\npass: string\npolicy: srt").unwrap();
        assert!(srt.wrap(line, &argv, &needs, None).is_err());
        assert_eq!(srt.wrap(line, &argv, &needs, Some("/tmp/a config.json")).unwrap(), ["srt", "--settings", "/tmp/a config.json", line]);
    }

    #[test]
    fn wrapper_files_refuse_unknown_placeholders_and_unbound_policies() {
        assert!(Wrapper::parse("name: srt\nargv: [srt, '{worktree}']").is_err());
        assert!(Wrapper::parse("name: srt\nargv: [srt]\npolicy: srt").is_err());
        assert!(Wrapper::parse("name: srt\nargv: [srt, '{wrapper_config}']").is_err());
        assert!(Wrapper::parse("name: srt\nargv: [srt]\nallow_read: [Library/Keychains]").is_err());
        assert!(Wrapper::parse("name: srt\nargv: [srt]\nallow_read: [~/Library/Keychains]\nallow_write: [/var/cache/x]").is_ok());
    }
}
