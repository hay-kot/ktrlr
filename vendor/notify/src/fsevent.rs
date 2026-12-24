//! Watcher implementation for Darwin's FSEvents API
//!
//! The FSEvents API provides a mechanism to notify clients about directories they ought to re-scan
//! in order to keep their internal data structures up-to-date with respect to the true state of
//! the file system. (For example, when files or directories are created, modified, or removed.) It
//! sends these notifications "in bulk", possibly notifying the client of changes to several
//! directories in a single callback.
//!
//! For more information see the [FSEvents API reference][ref].
//!
//! TODO: document event translation
//!
//! [ref]: https://developer.apple.com/library/mac/documentation/Darwin/Reference/FSEvents_Ref/

#![allow(non_upper_case_globals, dead_code)]

use crate::event::*;
use crate::{unbounded, Config, Error, EventHandler, RecursiveMode, Result, Sender, Watcher};
use fsevent_sys as fs;
use fsevent_sys::core_foundation as cf;
use std::collections::HashMap;
use std::ffi::CStr;
use std::fmt;
use std::os::raw;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

bitflags::bitflags! {
  #[repr(C)]
  #[derive(Debug)]
  struct StreamFlags: u32 {
    const NONE = fs::kFSEventStreamEventFlagNone;
    const MUST_SCAN_SUBDIRS = fs::kFSEventStreamEventFlagMustScanSubDirs;
    const USER_DROPPED = fs::kFSEventStreamEventFlagUserDropped;
    const KERNEL_DROPPED = fs::kFSEventStreamEventFlagKernelDropped;
    const IDS_WRAPPED = fs::kFSEventStreamEventFlagEventIdsWrapped;
    const HISTORY_DONE = fs::kFSEventStreamEventFlagHistoryDone;
    const ROOT_CHANGED = fs::kFSEventStreamEventFlagRootChanged;
    const MOUNT = fs::kFSEventStreamEventFlagMount;
    const UNMOUNT = fs::kFSEventStreamEventFlagUnmount;
    const ITEM_CREATED = fs::kFSEventStreamEventFlagItemCreated;
    const ITEM_REMOVED = fs::kFSEventStreamEventFlagItemRemoved;
    const INODE_META_MOD = fs::kFSEventStreamEventFlagItemInodeMetaMod;
    const ITEM_RENAMED = fs::kFSEventStreamEventFlagItemRenamed;
    const ITEM_MODIFIED = fs::kFSEventStreamEventFlagItemModified;
    const FINDER_INFO_MOD = fs::kFSEventStreamEventFlagItemFinderInfoMod;
    const ITEM_CHANGE_OWNER = fs::kFSEventStreamEventFlagItemChangeOwner;
    const ITEM_XATTR_MOD = fs::kFSEventStreamEventFlagItemXattrMod;
    const IS_FILE = fs::kFSEventStreamEventFlagItemIsFile;
    const IS_DIR = fs::kFSEventStreamEventFlagItemIsDir;
    const IS_SYMLINK = fs::kFSEventStreamEventFlagItemIsSymlink;
    const OWN_EVENT = fs::kFSEventStreamEventFlagOwnEvent;
    const IS_HARDLINK = fs::kFSEventStreamEventFlagItemIsHardlink;
    const IS_LAST_HARDLINK = fs::kFSEventStreamEventFlagItemIsLastHardlink;
    const ITEM_CLONED = fs::kFSEventStreamEventFlagItemCloned;
  }
}

/// FSEvents-based `Watcher` implementation
pub struct FsEventWatcher {
    paths: cf::CFMutableArrayRef,
    since_when: fs::FSEventStreamEventId,
    latency: cf::CFTimeInterval,
    flags: fs::FSEventStreamCreateFlags,
    event_handler: Arc<Mutex<dyn EventHandler>>,
    stream: Option<QueuedStream>,
    recursive_info: HashMap<PathBuf, bool>,
}

impl fmt::Debug for FsEventWatcher {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("FsEventWatcher")
            .field("paths", &self.paths)
            .field("since_when", &self.since_when)
            .field("latency", &self.latency)
            .field("flags", &self.flags)
            .field("event_handler", &Arc::as_ptr(&self.event_handler))
            .field("stream", &self.stream)
            .field("recursive_info", &self.recursive_info)
            .finish()
    }
}

// CFMutableArrayRef is a type alias to *mut libc::c_void, so FsEventWatcher is not Send/Sync
// automatically. It's Send because the pointer is not used in other threads.
unsafe impl Send for FsEventWatcher {}

// It's Sync because all methods that change the mutable state use `&mut self`.
unsafe impl Sync for FsEventWatcher {}

fn translate_flags(flags: StreamFlags, precise: bool) -> Vec<Event> {
    let mut evs = Vec::new();

    // «Denotes a sentinel event sent to mark the end of the "historical" events
    // sent as a result of specifying a `sinceWhen` value in the FSEvents.Create
    // call that created this event stream. After invoking the client's callback
    // with all the "historical" events that occurred before now, the client's
    // callback will be invoked with an event where the HistoryDone flag is set.
    // The client should ignore the path supplied in this callback.»
    // — https://www.mbsplugins.eu/FSEventsNextEvent.shtml
    //
    // As a result, we just stop processing here and return an empty vec, which
    // will ignore this completely and not emit any Events whatsoever.
    if flags.contains(StreamFlags::HISTORY_DONE) {
        return evs;
    }

    // FSEvents provides two possible hints as to why events were dropped,
    // however documentation on what those mean is scant, so we just pass them
    // through in the info attr field. The intent is clear enough, and the
    // additional information is provided if the user wants it.
    if flags.contains(StreamFlags::MUST_SCAN_SUBDIRS) {
        let e = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        evs.push(if flags.contains(StreamFlags::USER_DROPPED) {
            e.set_info("rescan: user dropped")
        } else if flags.contains(StreamFlags::KERNEL_DROPPED) {
            e.set_info("rescan: kernel dropped")
        } else {
            e
        });
    }

    // In imprecise mode, let's not even bother parsing the kind of the event
    // except for the above very special events.
    if !precise {
        evs.push(Event::new(EventKind::Any));
        return evs;
    }

    // This is most likely a rename or a removal. We assume rename but may want
    // to figure out if it was a removal some way later (TODO). To denote the
    // special nature of the event, we add an info string.
    if flags.contains(StreamFlags::ROOT_CHANGED) {
        evs.push(
            Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)))
                .set_info("root changed"),
        );
    }

    // A path was mounted at the event path; we treat that as a create.
    if flags.contains(StreamFlags::MOUNT) {
        evs.push(Event::new(EventKind::Create(CreateKind::Other)).set_info("mount"));
    }

    // A path was unmounted at the event path; we treat that as a remove.
    if flags.contains(StreamFlags::UNMOUNT) {
        evs.push(Event::new(EventKind::Remove(RemoveKind::Other)).set_info("mount"));
    }

    if flags.contains(StreamFlags::ITEM_CREATED) {
        evs.push(if flags.contains(StreamFlags::IS_DIR) {
            Event::new(EventKind::Create(CreateKind::Folder))
        } else if flags.contains(StreamFlags::IS_FILE) {
            Event::new(EventKind::Create(CreateKind::File))
        } else {
            let e = Event::new(EventKind::Create(CreateKind::Other));
            if flags.contains(StreamFlags::IS_SYMLINK) {
                e.set_info("is: symlink")
            } else if flags.contains(StreamFlags::IS_HARDLINK) {
                e.set_info("is: hardlink")
            } else if flags.contains(StreamFlags::ITEM_CLONED) {
                e.set_info("is: clone")
            } else {
                Event::new(EventKind::Create(CreateKind::Any))
            }
        });
    }

    if flags.contains(StreamFlags::ITEM_REMOVED) {
        evs.push(if flags.contains(StreamFlags::IS_DIR) {
            Event::new(EventKind::Remove(RemoveKind::Folder))
        } else if flags.contains(StreamFlags::IS_FILE) {
            Event::new(EventKind::Remove(RemoveKind::File))
        } else {
            let e = Event::new(EventKind::Remove(RemoveKind::Other));
            if flags.contains(StreamFlags::IS_SYMLINK) {
                e.set_info("is: symlink")
            } else if flags.contains(StreamFlags::IS_HARDLINK) {
                e.set_info("is: hardlink")
            } else if flags.contains(StreamFlags::ITEM_CLONED) {
                e.set_info("is: clone")
            } else {
                Event::new(EventKind::Remove(RemoveKind::Any))
            }
        });
    }

    // FSEvents provides no mechanism to associate the old and new sides of a
    // rename event.
    if flags.contains(StreamFlags::ITEM_RENAMED) {
        evs.push(Event::new(EventKind::Modify(ModifyKind::Name(
            RenameMode::Any,
        ))));
    }

    // This is only described as "metadata changed", but it may be that it's
    // only emitted for some more precise subset of events... if so, will need
    // amending, but for now we have an Any-shaped bucket to put it in.
    if flags.contains(StreamFlags::INODE_META_MOD) {
        evs.push(Event::new(EventKind::Modify(ModifyKind::Metadata(
            MetadataKind::Any,
        ))));
    }

    if flags.contains(StreamFlags::FINDER_INFO_MOD) {
        evs.push(
            Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Other)))
                .set_info("meta: finder info"),
        );
    }

    if flags.contains(StreamFlags::ITEM_CHANGE_OWNER) {
        evs.push(Event::new(EventKind::Modify(ModifyKind::Metadata(
            MetadataKind::Ownership,
        ))));
    }

    if flags.contains(StreamFlags::ITEM_XATTR_MOD) {
        evs.push(Event::new(EventKind::Modify(ModifyKind::Metadata(
            MetadataKind::Extended,
        ))));
    }

    // This is specifically described as a data change, which we take to mean
    // is a content change.
    if flags.contains(StreamFlags::ITEM_MODIFIED) {
        evs.push(Event::new(EventKind::Modify(ModifyKind::Data(
            DataChange::Content,
        ))));
    }

    if flags.contains(StreamFlags::OWN_EVENT) {
        for ev in &mut evs {
            *ev = std::mem::take(ev).set_process_id(std::process::id());
        }
    }

    evs
}

#[derive(Clone)]
struct StreamContextInfo {
    /// HERDR: which of the `LiveStreams` it is.
    number: usize,
    event_handler: Arc<Mutex<dyn EventHandler>>,
    recursive_info: HashMap<PathBuf, bool>,
}

impl StreamContextInfo {
    /// Tells the handler that it missed events, as FSEvents does when a stream registers with a new fseventsd.
    fn send_rescan(&self) {
        for path in self.recursive_info.keys() {
            for event in translate_flags(StreamFlags::MUST_SCAN_SUBDIRS | StreamFlags::KERNEL_DROPPED, true) {
                let mut event_handler = self.event_handler.lock().expect("lock not to be poisoned");
                event_handler.handle_event(Ok(event.add_path(path.clone())));
            }
        }
    }
}

// Free the context when the stream created by `FSEventStreamCreate` is released.
extern "C" fn release_context(info: *const libc::c_void) {
    // Safety:
    // - The [documentation] for `FSEventStreamContext` states that `release` is only
    //   called when the stream is deallocated, so it is safe to convert `info` back into a
    //   box and drop it.
    //
    // [docs]: https://developer.apple.com/documentation/coreservices/fseventstreamcontext?language=objc
    unsafe {
        drop(Box::from_raw(
            info as *const StreamContextInfo as *mut StreamContextInfo,
        ));
    }
}

#[allow(non_camel_case_types)]
type dispatch_queue_t = *mut raw::c_void;

extern "C" {
    fn dispatch_queue_create(label: *const raw::c_char, attr: *const raw::c_void) -> dispatch_queue_t;
    fn dispatch_sync_f(queue: dispatch_queue_t, context: *mut raw::c_void, work: extern "C" fn(*mut raw::c_void));
    fn dispatch_async_f(queue: dispatch_queue_t, context: *mut raw::c_void, work: extern "C" fn(*mut raw::c_void));
    fn dispatch_after_f(when: u64, queue: dispatch_queue_t, context: *mut raw::c_void, work: extern "C" fn(*mut raw::c_void));
    fn dispatch_time(base: u64, nanoseconds: i64) -> u64;
    fn FSEventStreamSetDispatchQueue(stream: fs::FSEventStreamRef, queue: dispatch_queue_t);
}

/// HERDR: the serial queue of every stream in the process, in place of a run loop thread per stream.
///
/// When fseventsd goes away, FSEvents registers each stream with the new one and waits for its answer. For a run loop's
/// stream, CoreFoundation runs that on the main queue, whichever thread's run loop has the stream. That froze an app's window
/// until fseventsd answered, and in a process whose main thread runs no loop the watches never came back.
///
/// One queue, not one per stream: each registration frees and looks up the process's one port to fseventsd, so two at a time
/// break each other, and a stream whose registration fails stays silent for good.
fn queue() -> dispatch_queue_t {
    static QUEUE: OnceLock<usize> = OnceLock::new();
    let label = b"notify-rs fsevents\0";
    *QUEUE.get_or_init(|| unsafe { dispatch_queue_create(label.as_ptr() as *const raw::c_char, ptr::null()) as usize }) as dispatch_queue_t
}

/// A stream that started. Its number outlives the `FSEventStreamRef`, which changes when the stream is made again.
#[derive(Debug)]
struct QueuedStream(usize);

impl QueuedStream {
    /// Starts `stream`, which must not be scheduled yet. It waits for fseventsd here and not on the queue, so starts from
    /// several threads run together and hold up no other stream's events. Such a start can lose the port to a registration
    /// that runs on the queue at the same time, so one that fails is tried once more there. Not for a handler to call: it
    /// would wait for the queue it runs on.
    fn start(stream: LiveStream) -> Result<Self> {
        if stream.stream.is_null() {
            return Err(Error::generic("FSEventStreamCreate failed"));
        }
        unsafe { FSEventStreamSetDispatchQueue(stream.stream, queue()) };
        if unsafe { fs::FSEventStreamStart(stream.stream) } == 0 && !Self::start_on_queue(stream.stream) {
            on_queue(move || stream.end());
            return Err(Error::generic("FSEventStreamStart failed"));
        }
        let queued = QueuedStream(stream.number);
        let stream = LiveStream { heard: Instant::now(), ..stream };
        on_queue(move || LiveStreams::with(|streams| streams.add(stream)));
        Ok(queued)
    }

    fn start_on_queue(stream: fs::FSEventStreamRef) -> bool {
        struct Start(fs::FSEventStreamRef, bool);
        extern "C" fn start(work: *mut raw::c_void) {
            let work = unsafe { &mut *(work as *mut Start) };
            work.1 = unsafe { fs::FSEventStreamStart(work.0) } != 0;
        }
        let mut work = Start(stream, false);
        unsafe { dispatch_sync_f(queue(), &mut work as *mut Start as *mut raw::c_void, start) };
        work.1
    }
}

impl Drop for QueuedStream {
    /// Ends the stream on the queue, where no event or registration of it can run meanwhile, and does not wait for that: the
    /// queue can be waiting for fseventsd, or for a lock in another watcher's handler. So the handler can still get an event
    /// just after this.
    fn drop(&mut self) {
        let number = self.0;
        on_queue(move || {
            if let Some(stream) = LiveStreams::with(|streams| streams.remove(number)) {
                stream.end();
            }
        });
    }
}

/// Runs `work` on the queue, after what waits there now.
fn on_queue<F: FnOnce() + Send + 'static>(work: F) {
    extern "C" fn run<F: FnOnce()>(work: *mut raw::c_void) {
        let work = unsafe { Box::from_raw(work as *mut F) };
        work();
    }
    unsafe { dispatch_async_f(queue(), Box::into_raw(Box::new(work)) as *mut raw::c_void, run::<F>) };
}

/// HERDR: what it takes to make a stream again.
struct LiveStream {
    number: usize,
    stream: fs::FSEventStreamRef,
    /// Owned by `stream`.
    info: *const StreamContextInfo,
    latency: cf::CFTimeInterval,
    flags: fs::FSEventStreamCreateFlags,
    /// When it last registered with fseventsd, as far as anyone here can tell.
    heard: Instant,
}

// Safety: `QueuedStream::start` hands it to the queue, and only the queue uses it from then on.
unsafe impl Send for LiveStream {}

impl LiveStream {
    fn create(
        paths: cf::CFArrayRef,
        info: StreamContextInfo,
        since_when: fs::FSEventStreamEventId,
        latency: cf::CFTimeInterval,
        flags: fs::FSEventStreamCreateFlags,
    ) -> Self {
        let number = info.number;
        // The stream owns the context and frees it when it is released. This means we will leak the context if we panic
        // before reaching `FSEventStreamRelease`.
        let info = Box::into_raw(Box::new(info));
        let stream_context = fs::FSEventStreamContext {
            version: 0,
            info: info as *mut libc::c_void,
            retain: None,
            release: Some(release_context),
            copy_description: None,
        };
        let stream = unsafe { fs::FSEventStreamCreate(cf::kCFAllocatorDefault, callback, &stream_context, paths, since_when, latency, flags) };
        LiveStream { number, stream, info, latency, flags, heard: Instant::now() }
    }

    /// Only on the queue, where a start cannot run beside another registration.
    fn started(self) -> Option<Self> {
        if self.stream.is_null() {
            return None;
        }
        unsafe { FSEventStreamSetDispatchQueue(self.stream, queue()) };
        if unsafe { fs::FSEventStreamStart(self.stream) } == 0 {
            self.end();
            return None;
        }
        Some(self)
    }

    /// Only on the queue.
    fn end(self) {
        unsafe {
            fs::FSEventStreamStop(self.stream);
            fs::FSEventStreamInvalidate(self.stream);
            fs::FSEventStreamRelease(self.stream);
        }
    }

    /// Puts a new stream in place of this one, only on the queue. False when that one does not start: this one then stays.
    fn make_again(&mut self) -> bool {
        let info = unsafe { &*self.info }.clone();
        let paths = unsafe { fs::FSEventStreamCopyPathsBeingWatched(self.stream) };
        let new = Self::create(paths, info, fs::kFSEventStreamEventIdSinceNow, self.latency, self.flags).started();
        unsafe { cf::CFRelease(paths) };
        let made = new.is_some();
        if let Some(new) = new {
            std::mem::replace(self, new).end();
        }
        made
    }
}

/// HERDR: every started stream of the process, used only on the queue.
///
/// When fseventsd dies while a stream registers with it, FSEvents does not try again and tells nobody. The other streams
/// register one after the other and each hears that it missed events, so a stream that did not hear it by then is lost, and
/// is made again.
struct LiveStreams {
    streams: Vec<LiveStream>,
    /// When the first and the last stream heard of the latest restart.
    restart: Option<(Instant, Instant)>,
    /// Whether all streams that will hear of that restart have. The next one that hears then hears of another restart. The time
    /// since the last one does not tell that: a slow fseventsd can take longer than `SETTLED` for each stream.
    settled: bool,
    checking: bool,
    /// Whether the stream that nobody watches with was started.
    kept: bool,
}

/// How long no stream may hear of a restart until all that will have heard of it.
const SETTLED: Duration = Duration::from_secs(2);

/// A folder where nothing ever happens.
const QUIET_FOLDER: &str = "/private/var/empty";

impl LiveStreams {
    fn with<T>(work: impl FnOnce(&mut Self) -> T) -> T {
        static STREAMS: Mutex<LiveStreams> = Mutex::new(LiveStreams { streams: Vec::new(), restart: None, settled: false, checking: false, kept: false });
        work(&mut STREAMS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    fn add(&mut self, stream: LiveStream) {
        self.streams.push(stream);
        if !self.kept {
            self.kept = self.keep_one();
        }
    }

    /// Starts a stream that lives as long as the process. FSEvents drops its port to a dead fseventsd only when a stream
    /// hears of the death. In a process with none, every later start fails on that port.
    fn keep_one(&mut self) -> bool {
        let info = StreamContextInfo {
            number: next_number(),
            event_handler: Arc::new(Mutex::new(|_: Result<Event>| {})),
            recursive_info: HashMap::new(),
        };
        let mut err: cf::CFErrorRef = ptr::null_mut();
        let stream = unsafe {
            let folder = cf::str_path_to_cfstring_ref(QUIET_FOLDER, &mut err);
            if folder.is_null() {
                cf::CFRelease(err as cf::CFRef);
                return false;
            }
            let paths = cf::CFArrayCreateMutable(cf::kCFAllocatorDefault, 0, &cf::kCFTypeArrayCallBacks);
            cf::CFArrayAppendValue(paths, folder);
            cf::CFRelease(folder);
            let stream = LiveStream::create(paths, info, fs::kFSEventStreamEventIdSinceNow, 0.0, fs::kFSEventStreamCreateFlagNone);
            cf::CFRelease(paths);
            stream
        };
        let stream = stream.started();
        let kept = stream.is_some();
        self.streams.extend(stream);
        kept
    }

    fn remove(&mut self, number: usize) -> Option<LiveStream> {
        let at = self.streams.iter().position(|stream| stream.number == number)?;
        Some(self.streams.swap_remove(at))
    }

    /// The stream `number` registered with a new fseventsd.
    fn registered_again(&mut self, number: usize) {
        let now = Instant::now();
        let first = self.restart.filter(|_| !self.settled).map_or(now, |(first, _)| first);
        self.restart = Some((first, now));
        self.settled = false;
        if let Some(stream) = self.streams.iter_mut().find(|stream| stream.number == number) {
            stream.heard = now;
        }
        self.check_after(SETTLED);
    }

    fn check_after(&mut self, wait: Duration) {
        extern "C" fn check(_: *mut raw::c_void) {
            // The handlers run without the lock: one can hold the last reference to something that takes long to drop.
            for info in LiveStreams::with(LiveStreams::make_lost_again) {
                info.send_rescan();
            }
        }
        if !std::mem::replace(&mut self.checking, true) {
            unsafe { dispatch_after_f(dispatch_time(0, wait.as_nanos() as i64), queue(), ptr::null_mut(), check) };
        }
    }

    /// Makes the streams again that did not hear of the latest restart, and returns what they report to.
    fn make_lost_again(&mut self) -> Vec<StreamContextInfo> {
        self.checking = false;
        let Some((first, last)) = self.restart else {
            return Vec::new();
        };
        let quiet = last.elapsed();
        if quiet < SETTLED {
            self.check_after(SETTLED - quiet);
            return Vec::new();
        }
        self.settled = true;
        let mut made = Vec::new();
        let mut failed = false;
        for stream in self.streams.iter_mut().filter(|stream| stream.heard < first) {
            if stream.make_again() {
                made.push(unsafe { &*stream.info }.clone());
            } else {
                failed = true;
            }
        }
        if failed {
            self.check_after(SETTLED);
        }
        made
    }
}

fn next_number() -> usize {
    static NUMBER: AtomicUsize = AtomicUsize::new(0);
    NUMBER.fetch_add(1, Ordering::Relaxed)
}

impl FsEventWatcher {
    fn from_event_handler(event_handler: Arc<Mutex<dyn EventHandler>>) -> Result<Self> {
        Ok(FsEventWatcher {
            paths: unsafe {
                cf::CFArrayCreateMutable(cf::kCFAllocatorDefault, 0, &cf::kCFTypeArrayCallBacks)
            },
            since_when: fs::kFSEventStreamEventIdSinceNow,
            latency: 0.0,
            flags: fs::kFSEventStreamCreateFlagFileEvents | fs::kFSEventStreamCreateFlagNoDefer,
            event_handler,
            stream: None,
            recursive_info: HashMap::new(),
        })
    }

    fn watch_inner(&mut self, path: &Path, recursive_mode: RecursiveMode) -> Result<()> {
        self.stop();
        let added = self.append_path(path, recursive_mode);
        // Also when the path was refused: the paths added before it need their stream again.
        let started = self.run();
        // HERDR: a caller must know that its stream did not start, or it relies on a watch that never reports.
        added.and(started)
    }

    fn unwatch_inner(&mut self, path: &Path) -> Result<()> {
        self.stop();
        let result = self.remove_path(path);
        // ignore return error: may be empty path list
        let _ = self.run();
        result
    }

    #[inline]
    fn is_running(&self) -> bool {
        self.stream.is_some()
    }

    fn stop(&mut self) {
        self.stream = None;
    }

    fn remove_path(&mut self, path: &Path) -> Result<()> {
        let str_path = path.to_str().unwrap();
        unsafe {
            let mut err: cf::CFErrorRef = ptr::null_mut();
            let cf_path = cf::str_path_to_cfstring_ref(str_path, &mut err);
            if cf_path.is_null() {
                cf::CFRelease(err as cf::CFRef);
                return Err(Error::watch_not_found().add_path(path.into()));
            }

            let mut to_remove = Vec::new();
            for idx in 0..cf::CFArrayGetCount(self.paths) {
                let item = cf::CFArrayGetValueAtIndex(self.paths, idx);
                if cf::CFStringCompare(item, cf_path, cf::kCFCompareCaseInsensitive)
                    == cf::kCFCompareEqualTo
                {
                    to_remove.push(idx);
                }
            }

            cf::CFRelease(cf_path);

            for idx in to_remove.iter().rev() {
                cf::CFArrayRemoveValueAtIndex(self.paths, *idx);
            }
        }
        let p = if let Ok(canonicalized_path) = path.canonicalize() {
            canonicalized_path
        } else {
            path.to_owned()
        };
        match self.recursive_info.remove(&p) {
            Some(_) => Ok(()),
            None => Err(Error::watch_not_found()),
        }
    }

    // https://github.com/thibaudgg/rb-fsevent/blob/master/ext/fsevent_watch/main.c
    fn append_path(&mut self, path: &Path, recursive_mode: RecursiveMode) -> Result<()> {
        if !path.exists() {
            return Err(Error::path_not_found().add_path(path.into()));
        }
        let canonical_path = path.to_path_buf().canonicalize()?;
        let str_path = path.to_str().unwrap();
        unsafe {
            let mut err: cf::CFErrorRef = ptr::null_mut();
            let cf_path = cf::str_path_to_cfstring_ref(str_path, &mut err);
            if cf_path.is_null() {
                // Most likely the directory was deleted, or permissions changed,
                // while the above code was running.
                cf::CFRelease(err as cf::CFRef);
                return Err(Error::path_not_found().add_path(path.into()));
            }
            cf::CFArrayAppendValue(self.paths, cf_path);
            cf::CFRelease(cf_path);
        }
        self.recursive_info
            .insert(canonical_path, recursive_mode.is_recursive());
        Ok(())
    }

    fn run(&mut self) -> Result<()> {
        if unsafe { cf::CFArrayGetCount(self.paths) } == 0 {
            // TODO: Reconstruct and add paths to error
            return Err(Error::path_not_found());
        }

        // We need to associate the stream context with our callback in order to propagate events
        // to the rest of the system. This will be owned by the stream, and will be freed when the
        // stream is closed.
        let info = StreamContextInfo {
            number: next_number(),
            event_handler: self.event_handler.clone(),
            recursive_info: self.recursive_info.clone(),
        };
        let stream = LiveStream::create(self.paths, info, self.since_when, self.latency, self.flags);

        let started = QueuedStream::start(stream);
        if let Err(e) = &started {
            log::warn!("no file events for this watch: {}", e);
        }
        self.stream = Some(started?);

        Ok(())
    }

    fn configure_raw_mode(&mut self, _config: Config, tx: Sender<Result<bool>>) {
        tx.send(Ok(false))
            .expect("configuration channel disconnect");
    }
}

extern "C" fn callback(
    stream_ref: fs::FSEventStreamRef,
    info: *mut libc::c_void,
    num_events: libc::size_t,                        // size_t numEvents
    event_paths: *mut libc::c_void,                  // void *eventPaths
    event_flags: *const fs::FSEventStreamEventFlags, // const FSEventStreamEventFlags eventFlags[]
    event_ids: *const fs::FSEventStreamEventId,      // const FSEventStreamEventId eventIds[]
) {
    unsafe {
        callback_impl(
            stream_ref,
            info,
            num_events,
            event_paths,
            event_flags,
            event_ids,
        )
    }
}

unsafe fn callback_impl(
    _stream_ref: fs::FSEventStreamRef,
    info: *mut libc::c_void,
    num_events: libc::size_t,                        // size_t numEvents
    event_paths: *mut libc::c_void,                  // void *eventPaths
    event_flags: *const fs::FSEventStreamEventFlags, // const FSEventStreamEventFlags eventFlags[]
    event_ids: *const fs::FSEventStreamEventId,      // const FSEventStreamEventId eventIds[]
) {
    let event_paths = event_paths as *const *const libc::c_char;
    let info = info as *const StreamContextInfo;
    let event_handler = &(*info).event_handler;

    for p in 0..num_events {
        let path = CStr::from_ptr(*event_paths.add(p))
            .to_str()
            .expect("Invalid UTF8 string.");
        let path = PathBuf::from(path);

        let flag = *event_flags.add(p);
        let flag = StreamFlags::from_bits(flag).unwrap_or_else(|| {
            panic!("Unable to decode StreamFlags: {}", flag);
        });

        // HERDR: FSEvents makes this event up, with the id 0, when the stream registered with a new fseventsd. That one for
        // events that were really dropped always has another id is an assumption that nobody checked. If it is wrong, such a
        // drop counts as a restart: the streams that did not get it are made again, and their handlers rescan once more.
        if flag.contains(StreamFlags::MUST_SCAN_SUBDIRS | StreamFlags::KERNEL_DROPPED) && *event_ids.add(p) == 0 {
            LiveStreams::with(|streams| streams.registered_again((*info).number));
        }

        let mut handle_event = false;
        for (p, r) in &(*info).recursive_info {
            if path.starts_with(p) {
                if *r || &path == p {
                    handle_event = true;
                    break;
                } else if let Some(parent_path) = path.parent() {
                    if parent_path == p {
                        handle_event = true;
                        break;
                    }
                }
            }
        }

        if !handle_event {
            continue;
        }

        log::trace!("FSEvent: path = `{}`, flag = {:?}", path.display(), flag);

        for ev in translate_flags(flag, true).into_iter() {
            // TODO: precise
            let ev = ev.add_path(path.clone());
            let mut event_handler = event_handler.lock().expect("lock not to be poisoned");
            event_handler.handle_event(Ok(ev));
        }
    }
}

impl Watcher for FsEventWatcher {
    /// Create a new watcher.
    fn new<F: EventHandler>(event_handler: F, _config: Config) -> Result<Self> {
        Self::from_event_handler(Arc::new(Mutex::new(event_handler)))
    }

    fn watch(&mut self, path: &Path, recursive_mode: RecursiveMode) -> Result<()> {
        self.watch_inner(path, recursive_mode)
    }

    fn unwatch(&mut self, path: &Path) -> Result<()> {
        self.unwatch_inner(path)
    }

    fn configure(&mut self, config: Config) -> Result<bool> {
        let (tx, rx) = unbounded();
        self.configure_raw_mode(config, tx);
        rx.recv()?
    }

    fn kind() -> crate::WatcherKind {
        crate::WatcherKind::Fsevent
    }
}

impl Drop for FsEventWatcher {
    fn drop(&mut self) {
        self.stop();
        unsafe {
            cf::CFRelease(self.paths);
        }
    }
}

#[test]
fn test_fsevent_watcher_drop() {
    use super::*;
    use std::{thread, time::Duration};

    let dir = tempfile::tempdir().unwrap();

    let (tx, rx) = std::sync::mpsc::channel();

    {
        let mut watcher = FsEventWatcher::new(tx, Default::default()).unwrap();
        watcher.watch(dir.path(), RecursiveMode::Recursive).unwrap();
        thread::sleep(Duration::from_millis(2000));
        println!("is running -> {}", watcher.is_running());

        thread::sleep(Duration::from_millis(1000));
        watcher.unwatch(dir.path()).unwrap();
        println!("is running -> {}", watcher.is_running());
    }

    thread::sleep(Duration::from_millis(1000));

    for res in rx {
        let e = res.unwrap();
        println!("debug => {:?} {:?}", e.kind, e.paths);
    }

    println!("in test: {} works", file!());
}

#[test]
fn test_steam_context_info_send_and_sync() {
    fn check_send<T: Send + Sync>() {}
    check_send::<StreamContextInfo>();
}
