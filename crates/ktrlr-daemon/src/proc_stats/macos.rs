use std::mem::{size_of, zeroed};
use std::time::Duration;

use super::Reading;

pub(super) fn read(pid: u32) -> Option<Reading> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let task = task_info(pid)?;
    Some(Reading {
        name: name(pid),
        rss: task.pti_resident_size,
        footprint: footprint(pid),
        cpu: mach_time(task.pti_total_user.saturating_add(task.pti_total_system)),
        threads: u32::try_from(task.pti_threadnum).ok(),
        fds: fd_count(pid),
    })
}

fn task_info(pid: libc::c_int) -> Option<libc::proc_taskinfo> {
    let size = size_of::<libc::proc_taskinfo>() as libc::c_int;
    // SAFETY: proc_taskinfo is plain data, and proc_pidinfo writes at most `size` bytes into it.
    unsafe {
        let mut info: libc::proc_taskinfo = zeroed();
        (libc::proc_pidinfo(pid, libc::PROC_PIDTASKINFO, 0, std::ptr::addr_of_mut!(info).cast(), size) == size).then_some(info)
    }
}

fn footprint(pid: libc::c_int) -> Option<u64> {
    // SAFETY: rusage_info_v4 is plain data, and RUSAGE_INFO_V4 asks for exactly that struct.
    unsafe {
        let mut info: libc::rusage_info_v4 = zeroed();
        (libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, std::ptr::addr_of_mut!(info).cast()) == 0).then_some(info.ri_phys_footprint)
    }
}

fn name(pid: libc::c_int) -> String {
    let mut buf = [0u8; 256];
    // SAFETY: proc_name writes at most `buf.len()` bytes and returns how many.
    let len = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    usize::try_from(len).map(|len| String::from_utf8_lossy(&buf[..len.min(buf.len())]).into_owned()).unwrap_or_default()
}

fn fd_count(pid: libc::c_int) -> Option<u32> {
    let entry = size_of::<libc::proc_fdinfo>();
    // SAFETY: a null buffer asks for the size the list needs now.
    let needed = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    let needed = usize::try_from(needed).ok().filter(|n| *n > 0)?;
    // Room for files opened between the two calls.
    let mut list: Vec<libc::proc_fdinfo> = Vec::with_capacity(needed / entry + 32);
    let bytes = (list.capacity() * entry) as libc::c_int;
    // SAFETY: the buffer holds `bytes` bytes, and the call writes at most that many.
    let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, list.as_mut_ptr().cast(), bytes) };
    usize::try_from(written).ok().filter(|n| *n > 0).and_then(|n| u32::try_from(n / entry).ok())
}

/// `proc_taskinfo` counts CPU time in Mach absolute time units, which are not nanoseconds on Apple silicon.
fn mach_time(units: u64) -> Duration {
    static TIMEBASE: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
    let (numer, denom) = *TIMEBASE.get_or_init(|| {
        let mut info = TimebaseInfo { numer: 0, denom: 0 };
        // SAFETY: mach_timebase_info fills the struct it is given.
        let ok = unsafe { mach_timebase_info(&mut info) } == 0;
        if ok && info.denom != 0 { (u64::from(info.numer), u64::from(info.denom)) } else { (1, 1) }
    });
    Duration::from_nanos(u64::try_from(u128::from(units) * u128::from(numer) / u128::from(denom)).unwrap_or(u64::MAX))
}

// Declared here: libc's binding is deprecated in favour of the mach2 crate, which is not worth a dependency for one call.
#[repr(C)]
struct TimebaseInfo {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_timebase_info(info: *mut TimebaseInfo) -> libc::c_int;
}
