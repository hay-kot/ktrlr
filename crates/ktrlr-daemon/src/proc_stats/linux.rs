use std::time::Duration;

use super::Reading;

pub(super) fn read(pid: u32) -> Option<Reading> {
    let dir = format!("/proc/{pid}");
    let status = std::fs::read_to_string(format!("{dir}/status")).ok()?;
    let stat = std::fs::read_to_string(format!("{dir}/stat")).ok()?;
    let field = |key: &str| status.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(':')).map(str::trim);
    let kib = |key: &str| field(key).and_then(|v| v.trim_end_matches("kB").trim().parse::<u64>().ok());
    Some(Reading {
        name: std::fs::read_to_string(format!("{dir}/comm")).map(|n| n.trim().to_owned()).unwrap_or_default(),
        rss: kib("VmRSS")? * 1024,
        footprint: None,
        cpu: cpu_time(&stat)?,
        threads: field("Threads").and_then(|v| v.parse().ok()),
        fds: std::fs::read_dir(format!("{dir}/fd")).ok().map(|entries| entries.count() as u32),
    })
}

/// utime and stime, fields 14 and 15 of `stat`, in clock ticks. The command name before them is in parentheses and may hold spaces.
fn cpu_time(stat: &str) -> Option<Duration> {
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace().skip(11);
    let ticks = fields.next()?.parse::<u64>().ok()? + fields.next()?.parse::<u64>().ok()?;
    // SAFETY: sysconf only reads a system value.
    let per_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok().filter(|t| *t > 0)?;
    Some(Duration::from_nanos(ticks.saturating_mul(1_000_000_000 / per_second)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_time_skips_a_name_with_spaces_and_parentheses() {
        let stat = "42 (a (b) c) S 1 42 42 0 -1 4194304 100 0 0 0 250 50 0 0 20 0 3 0 100 1000 200";
        let ticks = 300 * (1_000_000_000 / u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).unwrap());
        assert_eq!(cpu_time(stat), Some(Duration::from_nanos(ticks)));
    }
}
