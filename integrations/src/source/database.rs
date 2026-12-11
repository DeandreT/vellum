use std::{collections::BTreeMap, io};

use crate::{BatchError, Client, ItemReport, Mapping, SourceValue};

use super::Batch;

#[cfg(target_os = "linux")]
mod odbc;
#[cfg(windows)]
mod oledb;

const MAX_ROWS: usize = 1024;
const MAX_COLUMNS: usize = 128;
const MAX_CELL_BYTES: usize = 64 * 1024;
const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;

/// A fixed equality lookup against an operator-approved database view.
///
/// Define joins and computed columns in the view. The command accepts only
/// unquoted identifiers and always binds the lookup key as a text parameter.
#[derive(Debug)]
pub struct ReadCommand {
    relation: String,
    key_column: String,
    key: String,
}

impl ReadCommand {
    pub fn new(relation: &str, key_column: &str, key: &str) -> Result<Self, BatchError> {
        fn identifier(name: &str) -> bool {
            name.len() <= 128
                && name.as_bytes().split_first().is_some_and(|(&first, rest)| {
                    (first == b'_' || first.is_ascii_alphabetic())
                        && rest
                            .iter()
                            .all(|&byte| byte == b'_' || byte.is_ascii_alphanumeric())
                })
        }
        let mut parts = relation.split('.');
        if !parts.next().is_some_and(identifier)
            || parts.next().is_some_and(|name| !identifier(name))
            || parts.next().is_some()
            || !identifier(key_column)
        {
            return Err(error("expected an unquoted [schema.]view and key column"));
        }
        if key.is_empty()
            || key.len() > 256
            || key.trim() != key
            || key.chars().any(char::is_control)
        {
            return Err(error(
                "expected a nonempty text lookup key of at most 256 bytes",
            ));
        }
        Ok(Self {
            relation: relation.into(),
            key_column: key_column.into(),
            key: key.into(),
        })
    }

    #[cfg(target_os = "linux")]
    fn sql(&self) -> String {
        format!(
            "SELECT * FROM {} WHERE {} = ?",
            self.relation, self.key_column
        )
    }
}

/// Read from a configured Unix ODBC DSN with a SELECT-only database principal.
pub fn submit_odbc(
    client: &Client,
    mapping: &Mapping,
    dsn: &str,
    command: &ReadCommand,
    report: impl FnMut(ItemReport) -> io::Result<()>,
) -> Result<bool, BatchError> {
    #[cfg(target_os = "linux")]
    {
        odbc::read(dsn, command, mapping)?.submit(client, mapping, report)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (client, mapping, dsn, command, report);
        Err(error("this ODBC profile requires Linux and unixODBC"))
    }
}

/// Read through the native Windows SQL Server OLE DB bridge.
pub fn submit_oledb(
    client: &Client,
    mapping: &Mapping,
    server: &str,
    catalog: &str,
    command: &ReadCommand,
    report: impl FnMut(ItemReport) -> io::Result<()>,
) -> Result<bool, BatchError> {
    #[cfg(windows)]
    {
        oledb::read(server, catalog, command, mapping)?.submit(client, mapping, report)
    }
    #[cfg(not(windows))]
    {
        let _ = (client, mapping, server, catalog, command, report);
        Err(error(
            "the SQL Server OLE DB profile requires native Windows",
        ))
    }
}

fn error(message: impl Into<String>) -> BatchError {
    BatchError::DatabaseLookup(message.into())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Value {
    Text(String),
    Date(String),
    Integer(i64),
    Decimal(f64),
    Boolean(bool),
}

impl Value {
    fn source(&self) -> SourceValue<'_> {
        match self {
            Self::Text(text) => SourceValue::Text(text),
            Self::Date(date) => SourceValue::Date(date),
            Self::Integer(value) => SourceValue::Integer(*value),
            Self::Decimal(value) => SourceValue::Decimal(*value),
            Self::Boolean(value) => SourceValue::Boolean(*value),
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    values: Vec<Option<Value>>,
    issue: Option<String>,
}

/// A bounded lookup is read and its transaction ended before posting jobs.
/// Connection/fetch/close failures therefore cannot partially admit a lookup.
struct Snapshot {
    columns: BTreeMap<String, usize>,
    key: usize,
    rows: Vec<Row>,
    text_bytes: usize,
}

impl Snapshot {
    fn new(
        columns: Vec<String>,
        command: &ReadCommand,
        mapping: &Mapping,
    ) -> Result<Self, BatchError> {
        if columns.is_empty() || columns.len() > MAX_COLUMNS {
            return Err(error("lookup result must contain 1 to 128 columns"));
        }
        mapping.check_columns(columns.iter().map(String::as_str))?;
        let columns: BTreeMap<_, _> = columns
            .into_iter()
            .enumerate()
            .map(|(i, name)| (name, i))
            .collect();
        let key = *columns
            .get(&command.key_column)
            .ok_or_else(|| error("lookup key column is absent from the result"))?;
        Ok(Self {
            columns,
            key,
            rows: Vec::new(),
            text_bytes: 0,
        })
    }

    fn push(&mut self, command: &ReadCommand, mut row: Row) -> Result<(), BatchError> {
        if row.values.len() != self.columns.len() {
            return Err(error("lookup result row does not match its metadata"));
        }
        if self.rows.len() == MAX_ROWS {
            return Err(error("lookup exceeded 1024 rows"));
        }
        for value in &row.values {
            if let Some(Value::Text(text)) = value {
                if text.len() > MAX_CELL_BYTES {
                    return Err(error("lookup returned text wider than 64 KiB"));
                }
                self.text_bytes += text.len();
            }
        }
        if self.text_bytes > MAX_SNAPSHOT_BYTES {
            return Err(error("lookup exceeded 16 MiB of text"));
        }
        // SQL collations and fixed-width coercions can match a different key.
        // Do not let a case-insensitive or numeric comparison admit that row.
        if !matches!(&row.values[self.key], Some(Value::Text(key)) if *key == command.key) {
            row.issue = Some("database lookup key did not match the requested text exactly".into());
        }
        self.rows.push(row);
        Ok(())
    }

    fn submit(
        self,
        client: &Client,
        mapping: &Mapping,
        report: impl FnMut(ItemReport) -> io::Result<()>,
    ) -> Result<bool, BatchError> {
        if self.rows.is_empty() {
            return Err(error("lookup returned no rows"));
        }

        let item_key = self.columns[mapping.item_key_column()];
        let mut counts = BTreeMap::new();
        for row in &self.rows {
            if let Some(Value::Text(id)) = &row.values[item_key] {
                *counts.entry(id.as_str()).or_insert(0) += 1;
            }
        }

        let mut batch = Batch::new(client, mapping, report);
        for (index, row) in self.rows.iter().enumerate() {
            let get = |name: &str| {
                row.values[*self.columns.get(name)?]
                    .as_ref()
                    .map(Value::source)
            };
            let duplicate = match &row.values[item_key] {
                Some(Value::Text(id)) if counts[id.as_str()] > 1 => {
                    Some("duplicate item identifier in database lookup")
                }
                _ => None,
            };
            batch.item(index as u64 + 1, get, row.issue.as_deref().or(duplicate))?;
        }
        Ok(batch.all_admitted())
    }
}
