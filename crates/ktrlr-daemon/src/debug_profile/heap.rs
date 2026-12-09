//! Reads macOS `vmmap --summary` and `heap` into a memory summary.
//!
//! Without MallocStackLogging at launch `heap` cannot name the code behind an allocation, and Rust allocations have no
//! class: what is left are their sizes, which still tell many small nodes from a few large buffers.

#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct HeapSummary {
    pub footprint: Option<u64>,
    pub footprint_peak: Option<u64>,
    /// Region types by dirty plus swapped bytes, most first.
    pub regions: Vec<Region>,
    pub malloc_count: Option<u64>,
    pub malloc_bytes: Option<u64>,
    /// Allocation sizes by the bytes they hold, most first.
    pub sizes: Vec<SizeClass>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Region {
    pub kind: String,
    pub resident: u64,
    pub dirty: u64,
    pub swapped: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct SizeClass {
    /// Bytes per allocation, as `heap` rounds them.
    pub size: u64,
    pub count: u64,
}

pub(super) fn summary(vmmap: &str, heap: &str, top: usize) -> HeapSummary {
    let mut summary =
        HeapSummary { footprint: labelled(vmmap, "Physical footprint:"), footprint_peak: labelled(vmmap, "Physical footprint (peak):"), regions: regions(vmmap), ..HeapSummary::default() };
    summary.regions.truncate(top);
    if let Some(line) = heap.lines().find(|l| l.starts_with("All zones:") && l.contains(" bytes)")) {
        let numbers: Vec<u64> = line.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect();
        if let [count, bytes] = numbers[..] {
            summary.malloc_count = Some(count);
            summary.malloc_bytes = Some(bytes);
        }
    }
    if let Some(line) = heap.lines().find(|l| l.starts_with("All zones:") && l.contains("Sizes:")) {
        let mut sizes: Vec<SizeClass> = line.split_once("Sizes:").map(|(_, s)| s).unwrap_or("").split_whitespace().filter_map(size_class).collect();
        sizes.sort_by(|a, b| (b.size * b.count).cmp(&(a.size * a.count)));
        sizes.truncate(top);
        summary.sizes = sizes;
    }
    summary
}

/// `Physical footprint:         37.7M`.
fn labelled(text: &str, label: &str) -> Option<u64> {
    text.lines().find_map(|l| l.strip_prefix(label)).and_then(|v| bytes(v.trim()))
}

/// Seven size columns and the region count.
const COLUMNS: usize = 8;

/// The rows between the `===` rule and `TOTAL`: a name, then VIRTUAL, RESIDENT, DIRTY, SWAPPED and more sizes.
fn regions(vmmap: &str) -> Vec<Region> {
    let mut rows: Vec<Region> = vmmap
        .lines()
        .skip_while(|l| !l.starts_with("==========="))
        .skip(1)
        .take_while(|l| !l.starts_with("TOTAL") && !l.trim().is_empty())
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let first_number = words.iter().position(|w| bytes(w).is_some())?;
            let run = words[first_number..].iter().take_while(|w| bytes(w).is_some()).count();
            // A name can end in a number (`Memory Tag 22`): the row ends in seven sizes and a count, so earlier numbers are the name's.
            let first_size = first_number + run.checked_sub(COLUMNS)?;
            let sizes: Vec<u64> = words[first_size..first_size + COLUMNS].iter().filter_map(|w| bytes(w)).collect();
            let [_virtual, resident, dirty, swapped, ..] = sizes[..] else { return None };
            Some(Region { kind: words[..first_size].join(" "), resident, dirty, swapped })
        })
        .collect();
    rows.sort_by(|a, b| (b.dirty + b.swapped).cmp(&(a.dirty + a.swapped)).then_with(|| a.kind.cmp(&b.kind)));
    rows
}

/// `37.7M`, `1321K`, `824`, `2.5KB`, `16`.
fn bytes(text: &str) -> Option<u64> {
    let text = text.trim_end_matches('B');
    let (number, unit) = match text.char_indices().last()? {
        (at, 'K') => (&text[..at], 1u64 << 10),
        (at, 'M') => (&text[..at], 1 << 20),
        (at, 'G') => (&text[..at], 1 << 30),
        _ => (text, 1),
    };
    let value: f64 = number.parse().ok()?;
    (value >= 0.0).then(|| (value * unit as f64).round() as u64)
}

/// `5KB[1482]` or `16[47946]`.
fn size_class(word: &str) -> Option<SizeClass> {
    let (size, count) = word.strip_suffix(']')?.split_once('[')?;
    Some(SizeClass { size: bytes(size)?, count: count.parse().ok()? })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VMMAP: &str = "\
Physical footprint:         37.7M
Physical footprint (peak):  45.5M

REGION TYPE                        SIZE     SIZE     SIZE     SIZE     SIZE     SIZE     SIZE    COUNT (non-coalesced)
===========                     ======= ========    =====  ======= ========   ======    =====  =======
MALLOC guard page                 3888K       0K       0K       0K       0K       0K       0K        4
MALLOC_SMALL                      76.0M    28.8M    26.7M    11.0M       0K       0K       0K       19         see MALLOC ZONE table below
Stack                             89.9M     912K     912K     176K       0K       0K       0K       46
Memory Tag 22                     64.0M      16K      16K       0K       0K       0K       0K        1
__TEXT                           316.0M   200.8M       0K       0K       0K       0K       0K      348
TOTAL                              1.3G   527.8M    37.7M       0K       0K      16K       0K     2040
";

    const HEAP: &str = "\
Process 77162: 1 zone
All zones: 50 nodes malloced - Sizes: 5KB[10] 16[30] 128[10]
All zones: 50 nodes (53000 bytes)
";

    #[test]
    fn regions_rank_by_dirty_and_swapped_memory() {
        let summary = summary(VMMAP, HEAP, 2);
        assert_eq!(summary.footprint, Some((37.7 * 1048576.0_f64).round() as u64));
        assert_eq!(summary.footprint_peak, Some((45.5 * 1048576.0_f64).round() as u64));
        let kinds: Vec<&str> = summary.regions.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(kinds, vec!["MALLOC_SMALL", "Stack"]);
        assert_eq!(summary.regions[1], Region { kind: "Stack".into(), resident: 912 << 10, dirty: 912 << 10, swapped: 176 << 10 });
        let all = super::summary(VMMAP, HEAP, 10);
        assert!(all.regions.contains(&Region { kind: "Memory Tag 22".into(), resident: 16 << 10, dirty: 16 << 10, swapped: 0 }), "{:?}", all.regions);
    }

    #[test]
    fn allocation_sizes_rank_by_the_bytes_they_hold() {
        let summary = summary(VMMAP, HEAP, 10);
        assert_eq!((summary.malloc_count, summary.malloc_bytes), (Some(50), Some(53000)));
        assert_eq!(summary.sizes, vec![SizeClass { size: 5120, count: 10 }, SizeClass { size: 128, count: 10 }, SizeClass { size: 16, count: 30 }]);
    }

    #[test]
    fn unreadable_output_gives_an_empty_summary() {
        assert_eq!(summary("vmmap cannot examine process", "", 5), HeapSummary::default());
    }
}
