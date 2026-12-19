//! A sample of the UI thread's stack, taken by another thread while the UI thread is held, so a pause can say
//! where it was. macOS only: the sampler suspends the UI thread for a few microseconds, reads its registers and
//! walks its frame pointers, which Apple's arm64 and x86_64 ABIs always keep. Names come later, from `dladdr`,
//! after the UI thread runs again: the release binary keeps its symbol table.

/// Frames kept from the top of the stack. The bottom of a UI thread's stack is the run loop, which says nothing.
pub const DEPTH: usize = 64;

#[derive(Clone, Copy)]
pub struct Stack {
    pcs: [usize; DEPTH],
    len: usize,
}

impl Stack {
    #[cfg(any(target_os = "macos", test))]
    fn empty() -> Self {
        Stack { pcs: [0; DEPTH], len: 0 }
    }

    #[cfg(any(target_os = "macos", test))]
    fn push(&mut self, pc: usize) -> bool {
        let Some(slot) = self.pcs.get_mut(self.len) else { return false };
        *slot = pc;
        self.len += 1;
        true
    }

    pub fn frames(&self) -> &[usize] {
        &self.pcs[..self.len]
    }
}

/// Where the UI thread was over the samples of one pause.
#[derive(Debug, PartialEq)]
pub struct Held {
    pub samples: usize,
    /// Samples in which the UI thread waited for events, or was woken and waited for a CPU: the two look the same.
    pub idle: usize,
    /// Samples that show `stack`.
    pub same: usize,
    /// The busy stack seen most, top first (`a | b | c`), at most `frames` names. Empty when every sample was idle.
    pub stack: String,
}

/// Counts the idle samples and names the stack seen most among the others, the first one on a tie. Busy samples are
/// compared by function name: work in one function lands on a different instruction in each sample, while an idle
/// wait is the same to the byte, so a vote over addresses picks the idle wait over the work.
pub fn held_in(samples: &[Stack], frames: usize) -> Held {
    vote(
        samples
            .iter()
            .map(|stack| {
                let names = names(stack);
                (!idle(&names)).then(|| names[..names.len().min(frames)].join(" | "))
            })
            .collect(),
    )
}

/// `described` holds one entry per sample: its stack as a line, or None for an idle sample.
fn vote(described: Vec<Option<String>>) -> Held {
    let samples = described.len();
    let busy: Vec<String> = described.into_iter().flatten().collect();
    let mut best: Option<(&String, usize)> = None;
    for stack in &busy {
        let seen = busy.iter().filter(|other| *other == stack).count();
        if best.is_none_or(|(_, most)| seen > most) {
            best = Some((stack, seen));
        }
    }
    let (stack, same) = best.map_or((String::new(), 0), |(stack, same)| (stack.clone(), same));
    Held { samples, idle: samples - busy.len(), same, stack }
}

/// The frames of AppKit's wait for the next event, top first from the kernel call to `-[NSApplication run]`.
const WAIT_FOR_EVENTS: [&str; 12] = [
    "mach_msg",
    "__CFRunLoopServiceMachPort",
    "__CFRunLoopRun",
    "_CFRunLoopRunSpecific",
    "CFRunLoopRunSpecific",
    "RunCurrentEventLoopInMode",
    "ReceiveNextEventCommon",
    "_BlockUntilNextEventMatchingListInMode",
    "_DPSBlockUntilNextEventMatchingListInMode",
    "_DPSNextEvent",
    "-[NSApplication(NSEventRouting) _nextEventMatchingEventMask:",
    "-[NSApplication(NSEventRouting) nextEventMatchingMask:",
];

/// The top-level wait for events: every frame above `-[NSApplication run]` is AppKit's wait for the next event. A
/// nested run loop (a modal, a live resize, a menu, a call that spins one) has other frames between and is busy. A
/// macOS that renames a frame makes no sample idle, which reports as before rather than hiding work.
fn idle(names: &[String]) -> bool {
    let Some(run) = names.iter().position(|name| name == "-[NSApplication run]") else { return false };
    let above = &names[..run];
    above.iter().any(|name| name == "__CFRunLoopServiceMachPort") && above.iter().all(|name| WAIT_FOR_EVENTS.iter().any(|frame| name.starts_with(frame)))
}

/// The stack's function names, top first. A frame repeated in a row shows once.
fn names(stack: &Stack) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (i, pc) in stack.frames().iter().enumerate() {
        // A return address points after its call, which may already be the next function.
        let name = name_of(if i == 0 { *pc } else { pc.saturating_sub(1) });
        if names.last() != Some(&name) {
            names.push(name);
        }
    }
    names
}

/// A demangled name without hashes or generic arguments (`<Vec<u8>>::push::<u8>` reads `<Vec>::push`), cut at
/// `NAME_LIMIT` characters.
#[cfg(target_os = "macos")]
fn short_name(raw: &str) -> String {
    const NAME_LIMIT: usize = 120;
    let demangled = format!("{:#}", rustc_demangle::demangle(raw));
    let mut out = String::with_capacity(demangled.len());
    // Brackets that are kept: a qualified path's `<Type as Trait>`. Any inside one, and a turbofish, are dropped whole.
    let mut kept = 0usize;
    let mut dropped = 0usize;
    let mut rest = demangled.as_str();
    while let Some(c) = rest.chars().next() {
        if dropped == 0 && rest.starts_with("::<") {
            dropped = 1;
            rest = &rest[3..];
            continue;
        }
        rest = &rest[c.len_utf8()..];
        match c {
            '<' if dropped > 0 || kept > 0 => dropped += 1,
            '<' => {
                kept = 1;
                out.push(c);
            }
            '>' if dropped > 0 => dropped -= 1,
            '>' if kept > 0 => {
                kept = 0;
                out.push(c);
            }
            _ if dropped == 0 => out.push(c),
            _ => {}
        }
    }
    if out.chars().count() > NAME_LIMIT {
        out = out.chars().take(NAME_LIMIT).collect();
    }
    out
}

#[cfg(target_os = "macos")]
pub use mac::{remember_ui_thread, sample};

#[cfg(target_os = "macos")]
use mac::name_of;

#[cfg(not(target_os = "macos"))]
pub fn remember_ui_thread() {}

#[cfg(not(target_os = "macos"))]
pub fn sample() -> Option<Stack> {
    None
}

#[cfg(not(target_os = "macos"))]
fn name_of(pc: usize) -> String {
    format!("{pc:#x}")
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{CStr, c_void};
    use std::sync::OnceLock;

    use mach2::kern_return::KERN_SUCCESS;
    use mach2::mach_types::thread_act_t;
    use mach2::thread_act::{thread_get_state, thread_resume, thread_suspend};

    use super::{Stack, short_name};

    struct Thread {
        port: thread_act_t,
        /// The stack's highest address: frames sit between the stack pointer and here.
        top: usize,
    }

    static UI: OnceLock<Thread> = OnceLock::new();

    /// Call once, on the UI thread.
    pub fn remember_ui_thread() {
        // SAFETY: pthread_self is always valid for the calling thread, and the three calls only read its record.
        let thread = unsafe {
            let me = libc::pthread_self();
            Thread { port: libc::pthread_mach_thread_np(me), top: libc::pthread_get_stackaddr_np(me) as usize }
        };
        let _ = UI.set(thread);
    }

    /// Resumes the thread on every return path: a UI thread left suspended is a frozen app. The walk must not panic
    /// either, since the panic hook allocates while the UI thread may hold the allocator's lock.
    struct Suspended(thread_act_t);

    impl Drop for Suspended {
        fn drop(&mut self) {
            // SAFETY: the port names a thread of this process that this guard suspended once.
            unsafe { thread_resume(self.0) };
        }
    }

    /// Takes the UI thread's stack. Between suspend and resume nothing allocates, locks or logs: the UI thread may
    /// hold the allocator's or the logger's lock.
    pub fn sample() -> Option<Stack> {
        let ui = UI.get()?;
        let mut stack = Stack::empty();
        // SAFETY: the port names the UI thread, which lives as long as the app.
        if unsafe { thread_suspend(ui.port) } != KERN_SUCCESS {
            return None;
        }
        let suspended = Suspended(ui.port);
        let walked = walk(ui, &mut stack);
        drop(suspended);
        walked.then_some(stack)
    }

    #[cfg(target_arch = "aarch64")]
    fn registers(port: thread_act_t) -> Option<(usize, Option<usize>, usize, usize)> {
        use mach2::structs::arm_thread_state64_t;
        use mach2::thread_status::ARM_THREAD_STATE64;
        let mut state = arm_thread_state64_t::new();
        let mut count = arm_thread_state64_t::count();
        // SAFETY: the buffer is the flavor's struct and count is its size in words.
        let rc = unsafe { thread_get_state(port, ARM_THREAD_STATE64, (&mut state as *mut arm_thread_state64_t).cast(), &mut count) };
        (rc == KERN_SUCCESS).then(|| (code(state.__pc as usize), Some(code(state.__lr as usize)), state.__fp as usize, state.__sp as usize))
    }

    #[cfg(target_arch = "x86_64")]
    fn registers(port: thread_act_t) -> Option<(usize, Option<usize>, usize, usize)> {
        use mach2::structs::x86_thread_state64_t;
        use mach2::thread_status::x86_THREAD_STATE64;
        let mut state = x86_thread_state64_t::new();
        let mut count = x86_thread_state64_t::count();
        // SAFETY: the buffer is the flavor's struct and count is its size in words.
        let rc = unsafe { thread_get_state(port, x86_THREAD_STATE64, (&mut state as *mut x86_thread_state64_t).cast(), &mut count) };
        (rc == KERN_SUCCESS).then_some((state.__rip as usize, None, state.__rbp as usize, state.__rsp as usize))
    }

    /// System code signs its saved return addresses (arm64e pointer authentication); the signature sits above the
    /// 47 address bits macOS gives a process.
    fn code(address: usize) -> usize {
        if cfg!(target_arch = "aarch64") { address & ((1 << 47) - 1) } else { address }
    }

    fn walk(ui: &Thread, stack: &mut Stack) -> bool {
        let Some((pc, link, mut fp, sp)) = registers(ui.port) else { return false };
        stack.push(pc);
        let mut first = true;
        // Each frame record is [caller's frame, return address], and frames sit ever higher on the stack.
        while fp >= sp && fp % 8 == 0 && fp.checked_add(16).is_some_and(|end| end <= ui.top) {
            // SAFETY: fp lies between the suspended thread's stack pointer and the top of its stack, all mapped.
            let (next, ret) = unsafe { (std::ptr::read_volatile(fp as *const usize), std::ptr::read_volatile((fp + 8) as *const usize)) };
            let ret = code(ret);
            // A leaf that saved no frame of its own (a system call stub) is known only by the link register.
            if std::mem::take(&mut first)
                && let Some(link) = link.filter(|&link| link != 0 && link != ret)
                && !stack.push(link)
            {
                break;
            }
            if ret == 0 || !stack.push(ret) || next <= fp {
                break;
            }
            fp = next;
        }
        true
    }

    pub(super) fn name_of(pc: usize) -> String {
        // SAFETY: Dl_info is plain data; dladdr fills it or returns 0, and its strings live as long as the image.
        unsafe {
            let mut info: libc::Dl_info = std::mem::zeroed();
            if libc::dladdr(pc as *const c_void, &mut info) == 0 {
                return format!("{pc:#x}");
            }
            if !info.dli_sname.is_null() {
                return short_name(&CStr::from_ptr(info.dli_sname).to_string_lossy());
            }
            let image = if info.dli_fname.is_null() { "?".into() } else { CStr::from_ptr(info.dli_fname).to_string_lossy() };
            // The file name only: an image's folder can name the person.
            let image = image.rsplit('/').next().unwrap_or("?").to_owned();
            format!("{image}+{:#x}", pc.saturating_sub(info.dli_fbase as usize))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn busy_samples_vote_by_name_and_idle_samples_are_counted() {
        let (a, b) = (Some("a | run".to_owned()), Some("b | run".to_owned()));
        assert_eq!(vote(vec![None, b.clone(), None, a.clone(), a.clone(), None]), Held { samples: 6, idle: 3, same: 2, stack: "a | run".into() });
        assert_eq!(vote(vec![a.clone(), b.clone()]), Held { samples: 2, idle: 0, same: 1, stack: "a | run".into() }, "the first breaks a tie");
        assert_eq!(vote(vec![None, None]), Held { samples: 2, idle: 2, same: 0, stack: String::new() });
        assert_eq!(vote(Vec::new()), Held { samples: 0, idle: 0, same: 0, stack: String::new() });
    }

    #[test]
    fn only_the_top_level_wait_for_events_is_idle() {
        let run_loop = [
            "mach_msg2_trap",
            "mach_msg2_internal",
            "mach_msg_overwrite",
            "mach_msg",
            "__CFRunLoopServiceMachPort",
            "__CFRunLoopRun",
            "_CFRunLoopRunSpecificWithOptions",
            "RunCurrentEventLoopInMode",
            "ReceiveNextEventCommon",
            "_BlockUntilNextEventMatchingListInMode",
            "_DPSBlockUntilNextEventMatchingListInMode",
            "_DPSNextEvent",
            "-[NSApplication(NSEventRouting) _nextEventMatchingEventMask:untilDate:inMode:dequeue:]",
            "-[NSApplication(NSEventRouting) nextEventMatchingMask:untilDate:inMode:dequeue:]",
        ];
        let top = [&run_loop[..], &["-[NSApplication run]", "<gpui_macos::platform::MacPlatform as gpui::platform::Platform>::run", "ktrlr::main", "main"]].concat();
        assert!(idle(&named(&top)), "the stack of the pause lines after an update");
        let resize = [&run_loop[..], &["-[NSWindow(NSWindowResizing) _resizeWithEvent:]", "-[NSWindow sendEvent:]", "-[NSApplication sendEvent:]", "-[NSApplication run]"]].concat();
        assert!(!idle(&named(&resize)), "a live resize spins a run loop of its own");
        let nested = [&run_loop[..], &["-[NSApplication runModalForWindow:]", "ktrlr::dialog::open", "__CFRUNLOOP_IS_SERVICING_THE_MAIN_DISPATCH_QUEUE__", "-[NSApplication run]"]].concat();
        assert!(!idle(&named(&nested)));
        assert!(!idle(&named(&["ktrlr::terminal::TerminalView::ingest", "-[NSApplication run]"])));
        assert!(!idle(&named(&run_loop)), "a wait outside NSApplication's run is no wait for events");
    }

    #[test]
    fn a_full_stack_takes_no_more_frames() {
        let mut full = Stack::empty();
        for pc in 0..DEPTH {
            assert!(full.push(pc));
        }
        assert!(!full.push(1));
        assert_eq!(full.frames().len(), DEPTH);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn names_lose_their_hashes_and_generic_arguments() {
        assert_eq!(short_name("_ZN4core3ptr13drop_in_place17h0123456789abcdefE"), "core::ptr::drop_in_place");
        assert_eq!(short_name("-[CAMetalLayer nextDrawable]"), "-[CAMetalLayer nextDrawable]");
        assert_eq!(short_name("<alloc::vec::Vec<T>>::push::<u8>"), "<alloc::vec::Vec>::push");
        assert_eq!(short_name("<std::thread::local::LocalKey<Cell<Option<u8>>>>::try_with"), "<std::thread::local::LocalKey>::try_with");
        assert_eq!(short_name("<gpui::Window as gpui::Draw<A>>::draw::{closure#0}"), "<gpui::Window as gpui::Draw>::draw::{closure#0}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_sample_of_a_held_thread_names_where_it_waits() {
        use std::sync::mpsc;
        let (ready, started) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        let (done, finished) = mpsc::channel();
        // The "UI thread" here is any thread that remembers itself and then blocks.
        std::thread::spawn(move || {
            remember_ui_thread();
            ready.send(()).unwrap();
            hold_here(&held);
            done.send(()).unwrap();
        });
        started.recv().unwrap();
        // The thread blocks in hold_here soon after it says it is ready; the deadline only stops a broken walk.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut seen = String::new();
        while !seen.contains("hold_here") && std::time::Instant::now() < deadline {
            if let Some(stack) = sample() {
                seen = held_in(&[stack], 40).stack;
            }
            std::thread::yield_now();
        }
        release.send(()).unwrap();
        finished.recv().unwrap();
        assert!(seen.contains("hold_here"), "{seen}");
    }

    #[inline(never)]
    fn hold_here(held: &std::sync::mpsc::Receiver<()>) {
        let _ = held.recv();
        std::hint::black_box(());
    }
}
