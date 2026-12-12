//! `drive.table`: a window of a CSV or TSV file in Drive. The daemon of the machine that holds the file opens it with
//! `ktrlr_table` and keeps it open between calls, so a remote file loads ranged: only the asked window crosses the link.
//!
//! An open table is indexed on a thread of its own, and a sorted or filtered view is built on another once the index is
//! complete. Callers ask again while either runs (`complete`, `view.ready`); nothing is pushed. A table whose file
//! changed size or time is opened again, which stops its threads.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use ktrlr_ops::core::drive::{DriveTable, DriveTableIn, DriveTableOut, DriveTableRow, DriveTableView};
use ktrlr_proto::{ErrorKind, RpcError};
use ktrlr_table::{Order, Sort, Table};

use crate::drive::{error_at, local_project, root};
use crate::{Inner, Router, lock};

/// How many tables stay open. A table holds a file handle and its sparse index (about 2 MB per 10M rows).
const OPEN_TABLES: usize = 8;
/// How many sorted or filtered views each table keeps. A view holds 4 bytes per row it shows.
const VIEWS_PER_TABLE: usize = 4;
const DEFAULT_CELL_LIMIT: u32 = 200;
/// A reply stops adding rows past this many bytes of cell text, so no window answers with most of a file.
/// It always holds at least one row; callers go on from the row after its last.
const REPLY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Tables {
    open: Mutex<Vec<Open>>,
}

struct Open {
    full: PathBuf,
    stamp: (u64, Option<SystemTime>),
    table: Arc<Table>,
    stop: Arc<AtomicBool>,
    /// Why the background index stopped short, once it has.
    failed: Arc<Mutex<Option<String>>>,
    views: Vec<View>,
    used: Instant,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, PartialEq, Eq)]
struct ViewKey {
    sort: Option<Sort>,
    filter: Option<String>,
}

struct View {
    key: ViewKey,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<ViewState>>,
    used: Instant,
}

impl Drop for View {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone)]
enum ViewState {
    Building,
    Ready(Arc<Order>),
    Failed(String),
}

impl Tables {
    /// The open table for the file at `full`, opened (and its index started) when it is not open or its file changed.
    /// The open runs outside the lock: it reads the file, and a slow or changing file must not hold up other calls.
    fn table(&self, full: &Path, meta: &std::fs::Metadata) -> Result<Arc<Table>, RpcError> {
        let stamp = (meta.len(), meta.modified().ok());
        if let Some(table) = self.current(full, stamp)? {
            return Ok(table);
        }
        let tab = full.extension().is_some_and(|e| e.eq_ignore_ascii_case("tsv"));
        let table = Arc::new(Table::open(full, tab).map_err(table_error)?);
        let mut open = lock(&self.open);
        if let Some(entry) = open.iter_mut().find(|o| o.full == full && o.stamp == stamp) {
            entry.used = Instant::now();
            return Ok(entry.table.clone());
        }
        open.retain(|o| o.full != full);
        let stop = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(Mutex::new(None));
        if !table.progress().complete {
            let (table, stop, failed) = (table.clone(), stop.clone(), failed.clone());
            let shown = full.display().to_string();
            std::thread::Builder::new()
                .name("drive-table-index".into())
                .spawn(move || match table.index(&stop) {
                    Ok(_) | Err(ktrlr_table::Error::Cancelled) => {}
                    Err(e) => {
                        tracing::warn!(path = %ktrlr_proto::log::redact(&shown), error = %e, "drive table index failed");
                        *lock(&failed) = Some(e.to_string());
                    }
                })
                .map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot start the table index: {e}")))?;
        }
        if open.len() >= OPEN_TABLES {
            if let Some(oldest) = open.iter().enumerate().min_by_key(|(_, o)| o.used).map(|(i, _)| i) {
                open.remove(oldest);
            }
        }
        open.push(Open { full: full.to_owned(), stamp, table: table.clone(), stop, failed, views: Vec::new(), used: Instant::now() });
        Ok(table)
    }

    /// The open table for `full` when its file is unchanged. A table whose index failed is closed and reported, so
    /// the next call opens the file again.
    fn current(&self, full: &Path, stamp: (u64, Option<SystemTime>)) -> Result<Option<Arc<Table>>, RpcError> {
        let mut open = lock(&self.open);
        let Some(at) = open.iter().position(|o| o.full == full && o.stamp == stamp) else { return Ok(None) };
        let failed = lock(&open[at].failed).clone();
        if let Some(error) = failed {
            open.remove(at);
            return Err(RpcError::new(ErrorKind::Internal, format!("reading the table failed: {error}")));
        }
        open[at].used = Instant::now();
        Ok(Some(open[at].table.clone()))
    }

    /// The view of `table`, its build started when it is new and the table's index is complete. None while the index
    /// runs, or when `table` is no longer the open one (its file changed): a view of another table must not answer.
    fn view(&self, full: &Path, table: &Arc<Table>, key: ViewKey) -> Option<ViewState> {
        let mut open = lock(&self.open);
        let entry = open.iter_mut().find(|o| o.full == full && Arc::ptr_eq(&o.table, table))?;
        if let Some(view) = entry.views.iter_mut().find(|v| v.key == key) {
            view.used = Instant::now();
            return Some(lock(&view.state).clone());
        }
        if !entry.table.progress().complete {
            return None;
        }
        if entry.views.len() >= VIEWS_PER_TABLE {
            if let Some(oldest) = entry.views.iter().enumerate().min_by_key(|(_, v)| v.used).map(|(i, _)| i) {
                entry.views.remove(oldest);
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(ViewState::Building));
        let (table, built, stopped, wanted) = (entry.table.clone(), state.clone(), stop.clone(), key.clone());
        let started = std::thread::Builder::new().name("drive-table-view".into()).spawn(move || {
            // A panic must still end the build, or callers would wait on a view that never comes.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Order::build(&table, wanted.sort, wanted.filter.as_deref(), &stopped)));
            *lock(&built) = match result {
                Ok(Ok(order)) => ViewState::Ready(Arc::new(order)),
                Ok(Err(e)) => ViewState::Failed(e.to_string()),
                Err(panic) => {
                    ViewState::Failed(panic.downcast_ref::<String>().cloned().or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned())).unwrap_or_else(|| "the view's build stopped".into()))
                }
            };
        });
        if let Err(e) = started {
            return Some(ViewState::Failed(format!("cannot start the view: {e}")));
        }
        entry.views.push(View { key, stop, state, used: Instant::now() });
        Some(ViewState::Building)
    }
}

fn table_error(error: ktrlr_table::Error) -> RpcError {
    match error {
        ktrlr_table::Error::Sniff(e) => RpcError::new(ErrorKind::Invalid, e.to_string()).hint("drive.table reads UTF-8 CSV and TSV text"),
        e @ ktrlr_table::Error::TooManyRows(_) => RpcError::new(ErrorKind::Invalid, e.to_string()),
        ktrlr_table::Error::Io(e) if e.kind() == std::io::ErrorKind::NotFound => RpcError::new(ErrorKind::NotFound, e.to_string()),
        other => RpcError::new(ErrorKind::Internal, other.to_string()),
    }
}

/// The first rows whose cells fit `REPLY_BYTES`, and always the first row.
fn within_budget(mut rows: Vec<ktrlr_table::Row>) -> Vec<ktrlr_table::Row> {
    let mut bytes = 0;
    let keep = rows
        .iter()
        .position(|r| {
            bytes += r.cells.iter().map(String::len).sum::<usize>();
            bytes > REPLY_BYTES
        })
        .map_or(rows.len(), |over| over.max(1));
    rows.truncate(keep);
    rows
}

fn rows_out(rows: Vec<ktrlr_table::Row>) -> Vec<DriveTableRow> {
    rows.into_iter().map(|r| DriveTableRow { row: r.row, cells: r.cells, cut: r.cut.into_iter().map(|c| c as u32).collect() }).collect()
}

fn table(inner: &Arc<Inner>, input: DriveTableIn) -> Result<DriveTableOut, RpcError> {
    let project = local_project(&input.project)?;
    let (full, meta, modified) = root(inner).file_at(project, &input.path).map_err(error_at(project, &input.path))?;
    let table = inner.drive_tables.table(&full, &meta)?;
    let start = input.column as usize;
    let columns = start..start + input.columns as usize;
    let limit = input.cell_limit.unwrap_or(DEFAULT_CELL_LIMIT) as usize;
    let count = input.count as usize;
    let (view, window) = if input.viewed() {
        let key = ViewKey { sort: input.sort.map(|c| Sort { column: c as usize, descending: input.descending }), filter: input.filter.clone().filter(|f| !f.is_empty()) };
        match inner.drive_tables.view(&full, &table, key) {
            None | Some(ViewState::Building) => (Some(DriveTableView { rows: 0, ready: false }), Vec::new()),
            Some(ViewState::Failed(e)) => return Err(RpcError::new(ErrorKind::Internal, format!("the view failed: {e}"))),
            Some(ViewState::Ready(order)) => {
                let rows = table.rows_at(&order.slice(input.from, count), columns, limit).map_err(table_error)?;
                (Some(DriveTableView { rows: order.len() as u64, ready: true }), within_budget(rows))
            }
        }
    } else {
        (None, within_budget(table.rows(input.from, count, columns, limit).map_err(table_error)?))
    };
    // The progress read after the window: a window can hold rows indexed after the first read.
    let progress = table.progress();
    Ok(DriveTableOut {
        project: input.project,
        path: input.path,
        modified,
        size: table.size(),
        delimiter: table.format().delimiter_name().to_owned(),
        header: table.header().to_vec(),
        widths: table.widths().to_vec(),
        rows: progress.rows,
        complete: progress.complete,
        indexed: progress.bytes,
        view,
        window: rows_out(window),
    })
}

pub fn drive_table_handlers(router: &mut Router) {
    router.bind_free::<DriveTable>(|inner, _, input| table(inner, input));
}
