use std::io::Write;
use std::sync::atomic::AtomicBool;

use super::*;

fn file_with(bytes: &[u8]) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(bytes).unwrap();
    file.flush().unwrap();
    file
}

fn all_fields(row: &[u8], delimiter: u8) -> Vec<String> {
    let mut out = Vec::new();
    fields(row, delimiter, |_, f| out.push(String::from_utf8_lossy(&f).into_owned()));
    out
}

/// Every data row of the table, read the slow way: one window per row.
fn every_row(table: &Table) -> Vec<Vec<String>> {
    let rows = table.progress().rows;
    (0..rows).map(|r| table.rows(r, 1, 0..usize::MAX, usize::MAX).unwrap().remove(0).cells).collect()
}

fn indexed(bytes: &[u8], head: usize, chunk: usize) -> Table {
    let file = file_with(bytes);
    let table = Table::open_reading(file.path(), false, head).unwrap();
    table.index_in_chunks(&AtomicBool::new(false), chunk).unwrap();
    table
}

#[test]
fn fields_unquote_escape_and_keep_delimiters_and_newlines_inside_quotes() {
    assert_eq!(all_fields(b"a,b,,c,", b','), ["a", "b", "", "c", ""]);
    assert_eq!(all_fields(br#""x,y","say ""hi""",z"#, b','), ["x,y", r#"say "hi""#, "z"]);
    assert_eq!(all_fields(b"\"two\nlines\",end", b','), ["two\nlines", "end"]);
    assert_eq!(all_fields(br#""open,never closed"#, b','), ["open,never closed"]);
    assert_eq!(all_fields(br#""quoted"tail,next"#, b','), ["quotedtail", "next"]);
    assert_eq!(all_fields(b"", b','), [""]);
    assert_eq!(all_fields(b"a\tb", b'\t'), ["a", "b"]);
    assert_eq!(field_at(b"a,\"b,c\",d", b',', 1).as_deref(), Some(&b"b,c"[..]));
    assert_eq!(field_at(b"a,b", b',', 5), None);
}

#[test]
fn the_scan_ends_rows_only_outside_quotes_and_carries_its_state_across_buffers() {
    let text = b"a,\"x\ny\"\nb,c\n";
    let mut scan = Scan::new(b',');
    assert_eq!(scan.row_end(text, 0, 0), Some(7));
    let mut scan = Scan::new(b',');
    assert_eq!(scan.row_end(&text[..5], 0, 0), None, "the buffer ends inside quotes");
    assert_eq!(scan.row_end(text, 0, 5), Some(7), "the next call goes on inside quotes");
}

#[test]
fn sniff_reads_the_delimiter_and_the_byte_order_mark() {
    assert_eq!(sniff(b"a,b,c\n1,2,3\n", false).unwrap(), Format { delimiter: b',', bom: 0 });
    assert_eq!(sniff(b"a\tb\n1\t2\n", false).unwrap().delimiter, b'\t');
    assert_eq!(sniff(b"name;price\nx;1,5\ny;2,25\n", false).unwrap().delimiter, b';', "a decimal comma does not beat a consistent semicolon");
    assert_eq!(sniff(b"a|b\n1|2\n", false).unwrap().delimiter, b'|');
    assert_eq!(sniff(b"\xEF\xBB\xBFa,b\n1,2\n", false).unwrap(), Format { delimiter: b',', bom: 3 });
    assert_eq!(sniff(b"one column\nx\n", false).unwrap().delimiter, b',', "nothing splits: comma");
    assert_eq!(sniff(b"a,b\tc\n1,2\t3\n", true).unwrap().delimiter, b'\t', "a .tsv prefers tab");
    assert_eq!(sniff(b"\xFF\xFEa\0", false), Err(SniffError::Utf16));
    assert_eq!(sniff(b"PK\x03\x04\0\0", false), Err(SniffError::Binary));
}

#[test]
fn open_reads_the_header_and_widths_and_the_bom_is_not_part_of_the_first_name() {
    let file = file_with(b"\xEF\xBB\xBFid,name,notes\r\n1,Ann,short\r\n2,Bob,\"a much longer note\"\r\n");
    let table = Table::open(file.path(), false).unwrap();
    assert_eq!(table.header(), ["id", "name", "notes"]);
    assert_eq!(table.progress(), Progress { rows: 2, bytes: table.size(), complete: true }, "a small file is whole after open");
    assert_eq!(table.widths(), [3, 4, 18]);
    assert_eq!(every_row(&table), [vec!["1", "Ann", "short"], vec!["2", "Bob", "a much longer note"]], "CR is not part of the last cell");
}

/// Rows with every quoting case, some longer than the buffers.
fn awkward_rows(count: usize) -> (Vec<u8>, Vec<Vec<String>>) {
    let mut text = b"id,text,more\n".to_vec();
    let mut want = Vec::new();
    for i in 0..count {
        let (cell, raw) = match i % 6 {
            0 => (format!("plain {i}"), format!("plain {i}")),
            1 => (format!("comma, {i}"), format!("\"comma, {i}\"")),
            2 => (format!("two\nlines {i}"), format!("\"two\nlines {i}\"")),
            3 => (format!("say \"{i}\""), format!("\"say \"\"{i}\"\"\"")),
            4 => ("x".repeat(300 + i), "x".repeat(300 + i)),
            _ => (String::new(), String::new()),
        };
        text.extend_from_slice(format!("{i},{raw},end{i}\n").as_bytes());
        want.push(vec![i.to_string(), cell, format!("end{i}")]);
    }
    (text, want)
}

#[test]
fn every_row_reads_back_whatever_the_head_and_chunk_sizes() {
    let (text, want) = awkward_rows(500);
    for (head, chunk) in [(1 << 20, 1 << 20), (7, 5), (64, 3), (1000, 257), (5000, 4096)] {
        let table = indexed(&text, head, chunk);
        assert_eq!(table.header(), ["id", "text", "more"]);
        assert!(table.progress().complete);
        assert_eq!(every_row(&table), want, "head {head}, chunk {chunk}");
    }
}

#[test]
fn a_last_row_without_a_newline_counts_and_a_final_newline_adds_none() {
    let table = indexed(b"a,b\n1,2\n3,4", 4, 3);
    assert_eq!(every_row(&table), [vec!["1", "2"], vec!["3", "4"]]);
    let table = indexed(b"a,b\n1,2\n", 4, 3);
    assert_eq!(table.progress().rows, 1);
    let table = indexed(b"", 4, 3);
    assert_eq!((table.progress().rows, table.columns()), (0, 0));
    let table = indexed(b"only,a,header", 4, 3);
    assert_eq!((table.progress().rows, table.header().len()), (0, 3));
}

#[test]
fn a_window_takes_its_columns_and_cuts_long_cells() {
    let table = indexed(b"a,b,c,d\n1,22,333,4444\n5,66,777,8888\n", 1 << 20, 1 << 20);
    let rows = table.rows(1, 5, 1..3, 2).unwrap();
    assert_eq!(rows, [Row { row: 1, cells: vec!["66".into(), "77".into()], cut: vec![1] }], "count stops at the last row");
    assert!(table.rows(2, 5, 0..4, 10).unwrap().is_empty(), "past the end");
}

#[test]
fn rows_at_answers_in_the_asked_order() {
    let (text, want) = awkward_rows(400);
    let table = indexed(&text, 1 << 20, 1 << 20);
    let wanted = [399, 0, 200, 64, 63, 65, 1];
    let rows = table.rows_at(&wanted, 0..3, usize::MAX).unwrap();
    assert_eq!(rows.iter().map(|r| r.row).collect::<Vec<_>>(), wanted);
    for row in rows {
        assert_eq!(row.cells, want[row.row as usize]);
    }
}

#[test]
fn the_sparse_index_keeps_one_offset_per_stride() {
    let mut text = b"n\n".to_vec();
    for i in 0..10_000 {
        text.extend_from_slice(format!("{i}\n").as_bytes());
    }
    let table = indexed(&text, 100, 1 << 12);
    assert_eq!(table.progress().rows, 10_000);
    assert!(table.index_bytes() <= (10_001 / STRIDE as usize + 1) * 8 * 2, "{} bytes", table.index_bytes());
    assert_eq!(table.rows(9_999, 1, 0..1, 10).unwrap()[0].cells, ["9999"]);
}

#[test]
fn a_cancelled_index_stops() {
    let (text, _) = awkward_rows(2000);
    let file = file_with(&text);
    let table = Table::open_reading(file.path(), false, 100).unwrap();
    assert!(matches!(table.index_in_chunks(&AtomicBool::new(true), 64), Err(Error::Cancelled)));
    assert!(!table.progress().complete);
}

#[test]
fn an_order_sorts_numbers_as_numbers_text_folded_and_empty_cells_last() {
    let table = indexed(b"n,t\n10,b\n9,\n,A\n-1.5,c\n", 1 << 20, 1 << 20);
    let no = AtomicBool::new(false);
    let by = |column, descending| Order::build(&table, Some(Sort { column, descending }), None, &no).unwrap().slice(0, 10);
    assert_eq!(by(0, false), [3, 1, 0, 2], "numbers, the empty cell last");
    assert_eq!(by(0, true), [0, 1, 3, 2], "descending keeps the empty cell last");
    assert_eq!(by(1, false), [2, 0, 3, 1], "text with case folded");
}

#[test]
fn an_order_filters_rows_by_text_and_sorts_what_is_left() {
    let table = indexed(b"name,city\nAnn,Oslo\nBob,Bergen\nCid,oslo\n", 1 << 20, 1 << 20);
    let no = AtomicBool::new(false);
    let order = Order::build(&table, Some(Sort { column: 0, descending: true }), Some("OSLO"), &no).unwrap();
    assert_eq!(order.slice(0, 10), [2, 0]);
    assert!(Order::build(&table, None, Some("nowhere"), &no).unwrap().is_empty());
    assert_eq!(Order::build(&table, None, None, &no).unwrap().slice(1, 1), [1]);
}

#[test]
fn a_utf16_file_does_not_open() {
    let file = file_with(b"\xFF\xFEa\0,\0b\0");
    assert!(matches!(Table::open(file.path(), false), Err(Error::Sniff(SniffError::Utf16))));
}

#[test]
fn bench_shaped_rows_sort_by_each_column_and_filter() {
    let mut text = String::from("order_id,customer,city,quantity,unit_price,total,status,ordered_at,note\n");
    let notes = ["", "Gift wrap", "\"Leave at the \"\"back\"\" door\"", "\"Call first,\nthen deliver\""];
    for i in 0..5000u32 {
        let q = i % 12 + 1;
        text.push_str(&format!("{},Ann Berg,Oslo,{q},{}.{:02},{}.50,paid,2026-01-02,{}\n", 100000 + i, i % 400, i % 100, q * 3, notes[(i % 4) as usize]));
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.csv");
    std::fs::write(&path, &text).unwrap();
    let table = Table::open(&path, false).unwrap();
    table.index(&AtomicBool::new(false)).unwrap();
    assert_eq!(table.progress().rows, 5000);
    for column in 0..9 {
        for descending in [false, true] {
            let order = Order::build(&table, Some(Sort { column, descending }), None, &AtomicBool::new(false)).unwrap();
            assert_eq!(order.len(), 5000, "column {column}");
        }
    }
    let kept = Order::build(&table, None, Some("Gift"), &AtomicBool::new(false)).unwrap();
    assert_eq!(kept.len(), 1250);
}

#[test]
fn a_column_that_turns_to_text_after_numbers_sorts_every_row_as_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.csv");
    std::fs::write(&path, "id,v\n0,10\n1,9\n2,b\n3,a\n4,100\n").unwrap();
    let table = Table::open(&path, false).unwrap();
    table.index(&AtomicBool::new(false)).unwrap();
    let order = Order::build(&table, Some(Sort { column: 1, descending: false }), None, &AtomicBool::new(false)).unwrap();
    assert_eq!(order.slice(0, 10), vec![0, 4, 1, 3, 2], "text order: 10, 100, 9, a, b");
    let kept = Order::build(&table, Some(Sort { column: 1, descending: true }), Some("0"), &AtomicBool::new(false)).unwrap();
    assert_eq!(kept.slice(0, 10), vec![4, 0], "rows with a 0, numbers descending");
}

#[test]
fn a_quote_inside_a_field_is_text_and_an_escaped_quote_split_by_the_buffer_stays_quoted() {
    let text = b"1,12\" ruler,3\n2,b,c\n";
    assert_eq!(Scan::new(b',').row_end(text, 0, 0), Some(13), "the inch mark opens no quotes");
    let text = b"\"a\"\"\nb\",c\nnext\n";
    let mut scan = Scan::new(b',');
    assert_eq!(scan.row_end(&text[..3], 0, 0), None, "the buffer ends right after a quote");
    assert_eq!(scan.row_end(text, 0, 3), Some(9), "the quote after it is an escaped one, so the newline is inside");
}

#[test]
fn an_unclosed_quote_ends_its_row_at_the_first_newline_past_the_longest_row() {
    let mut text = b"\"never closed\n".to_vec();
    text.resize(MAX_ROW + 10, b'x');
    text.extend_from_slice(b"\nnext,row\n");
    let mut scan = Scan::new(b',');
    assert_eq!(scan.row_end(&text, 0, 0), Some(MAX_ROW + 10));
    let mut scan = Scan::new(b',');
    let half = MAX_ROW / 2;
    assert_eq!(scan.row_end(&text[..half], 0, 0), None);
    assert_eq!(scan.row_end(&text, 0, half), Some(MAX_ROW + 10), "the same end when read in two parts");
}

#[test]
fn a_table_reads_stray_quotes_as_text_and_rows_at_skips_what_it_does_not_want() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.csv");
    let mut text = String::from("id,size\n");
    for i in 0..1000 {
        text.push_str(&format!("{i},{i}\" ruler\n"));
    }
    std::fs::write(&path, &text).unwrap();
    let table = Table::open(&path, false).unwrap();
    table.index(&AtomicBool::new(false)).unwrap();
    assert_eq!(table.progress().rows, 1000);
    let rows = table.rows_at(&[999, 0, 500, 501, 5000], 0..2, 50).unwrap();
    let got: Vec<(u64, String)> = rows.iter().map(|r| (r.row, r.cells[1].clone())).collect();
    assert_eq!(got, vec![(999, "999\" ruler".into()), (0, "0\" ruler".into()), (500, "500\" ruler".into()), (501, "501\" ruler".into())]);
}

#[test]
fn a_cell_is_cut_before_its_whole_text_is_decoded() {
    let (text, cut) = super::cell_text("é".repeat(1000).as_bytes(), 3);
    assert_eq!((text.as_str(), cut), ("ééé", true));
}
