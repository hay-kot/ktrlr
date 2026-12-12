//! The table's speed and memory on generated files: `mise run table-bench` (all sizes) or
//! `mise run table-bench 1k,100k` (some). Fixtures are written to a temporary folder and removed after; none is committed.
//! Prints one Markdown table, the rows of the results doc (.hive/research/2026-12-11-csv-viewer-bench.md).

use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ktrlr_table::{Order, Sort, Table};

struct Fixture {
    name: &'static str,
    rows: u64,
    write: fn(&mut dyn Write, u64) -> std::io::Result<()>,
}

const FIXTURES: &[Fixture] = &[
    Fixture { name: "1k", rows: 1_000, write: plain },
    Fixture { name: "100k", rows: 100_000, write: plain },
    Fixture { name: "1M", rows: 1_000_000, write: plain },
    Fixture { name: "10M", rows: 10_000_000, write: plain },
    Fixture { name: "wide", rows: 20_000, write: wide },
    Fixture { name: "long", rows: 50_000, write: long },
    Fixture { name: "quoted", rows: 1_000_000, write: quoted },
];

fn main() {
    // cargo bench passes --bench; a filter is the first other argument, or KTRLR_TABLE_BENCH.
    let wanted: Option<String> = std::env::args().skip(1).find(|a| !a.starts_with('-')).or_else(|| std::env::var("KTRLR_TABLE_BENCH").ok()).filter(|w| !w.is_empty());
    let wanted: Option<Vec<String>> = wanted.map(|w| w.split(',').map(str::to_owned).collect());
    let dir = tempfile::tempdir().expect("a temporary folder");
    println!("| file | rows | cols | size | open | first window | full index | index MB/s | index mem | RSS growth | window (rand, mean) | jump to end | sort num | sort text | filter |");
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    for fixture in FIXTURES {
        if wanted.as_ref().is_some_and(|w| !w.iter().any(|n| n == fixture.name)) {
            continue;
        }
        let path = dir.path().join(format!("{}.csv", fixture.name));
        generate(&path, fixture);
        measure(fixture, &path);
        std::fs::remove_file(&path).ok();
    }
}

fn generate(path: &Path, fixture: &Fixture) {
    let file = std::fs::File::create(path).unwrap();
    let mut out = BufWriter::with_capacity(1 << 20, file);
    (fixture.write)(&mut out, fixture.rows).unwrap();
    out.flush().unwrap();
}

/// A small, fast, repeatable random source.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

const CITIES: [&str; 8] = ["Oslo", "Bergen", "Lisbon", "Porto", "Austin", "Denver", "Kyoto", "Osaka"];
const NAMES: [&str; 8] = ["Ann", "Bob", "Cid", "Dee", "Eve", "Fay", "Gus", "Hal"];

fn plain(out: &mut dyn Write, rows: u64) -> std::io::Result<()> {
    let mut rng = Rng(0x9E3779B97F4A7C15);
    writeln!(out, "id,name,city,amount,date,status,note")?;
    for i in 0..rows {
        let r = rng.next();
        writeln!(
            out,
            "{i},{} {},{},{}.{:02},2026-{:02}-{:02},{},\"note {}, ok\"",
            NAMES[(r & 7) as usize],
            NAMES[(r >> 3 & 7) as usize],
            CITIES[(r >> 6 & 7) as usize],
            r >> 9 & 0xFFFF,
            r >> 25 & 63,
            (r >> 31) % 12 + 1,
            (r >> 35) % 28 + 1,
            if r >> 40 & 1 == 0 { "open" } else { "closed" },
            r >> 41 & 0xFFF,
        )?;
    }
    Ok(())
}

fn wide(out: &mut dyn Write, rows: u64) -> std::io::Result<()> {
    let columns = 500;
    let header: Vec<String> = (0..columns).map(|c| format!("col{c}")).collect();
    writeln!(out, "{}", header.join(","))?;
    let mut rng = Rng(7);
    for _ in 0..rows {
        let cells: Vec<String> = (0..columns).map(|_| (rng.next() % 100_000).to_string()).collect();
        writeln!(out, "{}", cells.join(","))?;
    }
    Ok(())
}

fn long(out: &mut dyn Write, rows: u64) -> std::io::Result<()> {
    writeln!(out, "id,title,body")?;
    let mut rng = Rng(11);
    for i in 0..rows {
        let words = 200 + rng.next() % 800;
        let body: Vec<&str> = (0..words).map(|_| NAMES[(rng.next() & 7) as usize]).collect();
        writeln!(out, "{i},title {i},{}", body.join(" "))?;
    }
    Ok(())
}

fn quoted(out: &mut dyn Write, rows: u64) -> std::io::Result<()> {
    writeln!(out, "id,comment,author")?;
    let mut rng = Rng(13);
    for i in 0..rows {
        let r = rng.next();
        writeln!(out, "{i},\"line one, {}\nline \"\"two\"\"\n{}\",\"{}\"", r % 1000, CITIES[(r >> 10 & 7) as usize], NAMES[(r >> 13 & 7) as usize])?;
    }
    Ok(())
}

fn rss_kb() -> u64 {
    let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output();
    out.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(0)
}

fn ms(d: Duration) -> String {
    let ms = d.as_secs_f64() * 1000.0;
    if ms < 10.0 {
        format!("{ms:.2} ms")
    } else if ms < 10_000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.1} s", ms / 1000.0)
    }
}

fn bytes(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.2} GB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.1} KB", n as f64 / 1024.0),
        n => format!("{n} B"),
    }
}

/// The window the app asks for on a tall screen: 100 rows by 40 columns, cells cut at 200 characters.
const WINDOW_ROWS: usize = 100;
const WINDOW_COLS: usize = 40;
const CELL_LIMIT: usize = 200;

fn measure(fixture: &Fixture, path: &PathBuf) {
    let size = std::fs::metadata(path).unwrap().len();
    let rss_before = rss_kb();
    let started = Instant::now();
    let table = Table::open(path, false).unwrap();
    let opened = started.elapsed();
    let first = table.rows(0, WINDOW_ROWS, 0..WINDOW_COLS, CELL_LIMIT).unwrap();
    let first_window = started.elapsed();
    assert!(!first.is_empty());
    let no = AtomicBool::new(false);
    let indexing = Instant::now();
    let progress = table.index(&no).unwrap();
    let indexed = indexing.elapsed();
    assert_eq!(progress.rows, fixture.rows, "{}", fixture.name);
    let rss_growth = rss_kb().saturating_sub(rss_before) * 1024;

    let mut rng = Rng(42);
    let samples = 200;
    let windows = Instant::now();
    for _ in 0..samples {
        let from = rng.next() % progress.rows.saturating_sub(WINDOW_ROWS as u64).max(1);
        let col = (rng.next() as usize) % table.columns().saturating_sub(WINDOW_COLS).max(1);
        table.rows(from, WINDOW_ROWS, col..col + WINDOW_COLS, CELL_LIMIT).unwrap();
    }
    let window_mean = windows.elapsed() / samples;
    let end = Instant::now();
    let last = table.rows(progress.rows.saturating_sub(WINDOW_ROWS as u64), WINDOW_ROWS, 0..WINDOW_COLS, CELL_LIMIT).unwrap();
    let jump = end.elapsed();
    assert_eq!(last.last().map(|r| r.row), Some(progress.rows - 1));

    let timed = |sort: Option<Sort>, filter: Option<&str>| {
        let at = Instant::now();
        let order = Order::build(&table, sort, filter, &no).unwrap();
        (at.elapsed(), order.len())
    };
    // Column 3 is a number in the plain files, column 1 text; the others have their own.
    let (num_col, text_col) = match fixture.name {
        "wide" => (7, 0),
        "long" | "quoted" => (0, 1),
        _ => (3, 1),
    };
    let (sort_num, _) = timed(Some(Sort { column: num_col, descending: false }), None);
    let (sort_text, _) = timed(Some(Sort { column: text_col, descending: true }), None);
    let (filter, matched) = timed(None, Some("oslo"));
    println!(
        "| {} | {} | {} | {} | {} | {} | {} | {:.0} | {} | {} | {} | {} | {} | {} | {} ({matched} rows) |",
        fixture.name,
        progress.rows,
        table.columns(),
        bytes(size),
        ms(opened),
        ms(first_window),
        ms(indexed),
        size as f64 / (1 << 20) as f64 / indexed.as_secs_f64().max(1e-9),
        bytes(table.index_bytes() as u64),
        bytes(rss_growth),
        ms(window_mean),
        ms(jump),
        ms(sort_num),
        ms(sort_text),
        ms(filter),
    );
}
