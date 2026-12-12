//! What the table view asks `drive.table` and what it answers.

use serde_json::{Value, json};

/// One `drive.table` call: a window of the view, and the view's sort and filter.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ask {
    pub from: u64,
    pub count: u32,
    pub column: u32,
    pub columns: u32,
    pub cell_limit: Option<u32>,
    pub order: Order,
}

/// A sorted or filtered view of the table; the default is the file's order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Order {
    pub sort: Option<(u32, bool)>,
    pub filter: String,
}

impl Order {
    pub fn is_file_order(&self) -> bool {
        self.sort.is_none() && self.filter.is_empty()
    }
}

impl Ask {
    pub fn params(&self, project: &str, path: &str) -> Value {
        let mut params = json!({
            "project": project,
            "path": path,
            "from": self.from,
            "count": self.count,
            "column": self.column,
            "columns": self.columns,
        });
        if let Some(limit) = self.cell_limit {
            params["cell_limit"] = json!(limit);
        }
        if let Some((column, descending)) = self.order.sort {
            params["sort"] = json!(column);
            params["descending"] = json!(descending);
        }
        if !self.order.filter.is_empty() {
            params["filter"] = json!(self.order.filter);
        }
        params
    }
}

/// One row of a window: its number in the file and its cells, with the ones cut at the cell limit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub row: u64,
    pub cells: Vec<String>,
    pub cut: Vec<u32>,
}

/// What `drive.table` answers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reply {
    pub modified: String,
    pub size: u64,
    pub delimiter: String,
    pub header: Vec<String>,
    pub widths: Vec<u16>,
    pub rows: u64,
    pub complete: bool,
    pub indexed: u64,
    /// With a sort or filter: the view's rows and whether it is built.
    pub view: Option<(u64, bool)>,
    pub window: Vec<Row>,
}

impl Reply {
    pub fn from_json(v: &Value) -> Reply {
        let strings = |v: &Value| v.as_array().into_iter().flatten().map(|s| s.as_str().unwrap_or_default().to_owned()).collect::<Vec<_>>();
        Reply {
            modified: v["modified"].as_str().unwrap_or_default().to_owned(),
            size: v["size"].as_u64().unwrap_or_default(),
            delimiter: v["delimiter"].as_str().unwrap_or_default().to_owned(),
            header: strings(&v["header"]),
            widths: v["widths"].as_array().into_iter().flatten().map(|w| w.as_u64().unwrap_or(3) as u16).collect(),
            rows: v["rows"].as_u64().unwrap_or_default(),
            complete: v["complete"].as_bool().unwrap_or_default(),
            indexed: v["indexed"].as_u64().unwrap_or_default(),
            view: v.get("view").filter(|w| !w.is_null()).map(|w| (w["rows"].as_u64().unwrap_or_default(), w["ready"].as_bool().unwrap_or_default())),
            window: v["window"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| Row {
                    row: r["row"].as_u64().unwrap_or_default(),
                    cells: strings(&r["cells"]),
                    cut: r["cut"].as_array().into_iter().flatten().filter_map(|c| c.as_u64().map(|c| c as u32)).collect(),
                })
                .collect(),
        }
    }
}

/// Whether Drive shows the file at `path` as a table.
pub fn is_table(path: &str) -> bool {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    matches!(ext.as_deref(), Some("csv" | "tsv"))
}
