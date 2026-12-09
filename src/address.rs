//! App addresses of terminals and daemon items: `t7` or `local/t7` on this computer, `box/t7` on the machine `box`.

use crate::daemon::LOCAL_MACHINE;

/// The machine and the id of an address. The machine is `None` for this computer, whether the address is bare or names
/// `local`, because the view model, core and the document slots all mean this computer by `None`.
pub fn split(address: &str) -> (Option<&str>, &str) {
    match address.split_once('/') {
        Some((LOCAL_MACHINE, id)) => (None, id),
        Some((machine, id)) => (Some(machine), id),
        None => (None, address),
    }
}

/// The other machine an address is on, or `None` for this computer.
pub fn machine(address: &str) -> Option<&str> {
    split(address).0
}

/// The machine name a daemon op takes for an address: `local` for this computer.
pub fn machine_name(address: &str) -> &str {
    machine(address).unwrap_or(LOCAL_MACHINE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_address_is_on_this_computer() {
        assert_eq!(split("t7"), (None, "t7"));
        assert_eq!(machine_name("t7"), "local");
    }

    #[test]
    fn a_local_address_is_on_this_computer() {
        assert_eq!(split("local/t7"), (None, "t7"));
        assert_eq!(machine_name("local/t7"), "local");
    }

    #[test]
    fn a_remote_address_names_its_machine() {
        assert_eq!(split("box/t7"), (Some("box"), "t7"));
        assert_eq!(machine_name("box/t7"), "box");
        assert_eq!(split("box/a/b"), (Some("box"), "a/b"));
    }
}
