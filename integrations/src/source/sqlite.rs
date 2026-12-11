use std::{collections::BTreeMap, io, path::Path, time::Duration};

use rusqlite::{
    Connection, OpenFlags, PrepFlags, Statement,
    config::DbConfig,
    hooks::{AuthAction, AuthContext, Authorization},
    types::ValueRef,
};

use crate::{BatchError, Client, ItemReport, Mapping, SourceValue};

use super::Batch;

/// Submit the rows of one parameterized, read-only SQLite query.
pub fn submit_sqlite(
    client: &Client,
    mapping: &Mapping,
    database: &Path,
    query: &str,
    parameters: &BTreeMap<String, String>,
    report: impl FnMut(ItemReport) -> io::Result<()>,
) -> Result<bool, BatchError> {
    if query.contains('\0') {
        return Err(BatchError::Query("query contains a NUL byte"));
    }
    let mut db = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(2))?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false)?;
    db.authorizer(Some(authorize_query))?;
    let mut statement = db.prepare_with_flags(query, PrepFlags::SQLITE_PREPARE_NO_VTAB)?;
    if !statement.readonly() || statement.column_count() == 0 {
        return Err(BatchError::Query("expected a read-only SELECT query"));
    }
    bind_parameters(&mut statement, parameters)?;
    let columns: Vec<_> = statement.column_names().collect();
    mapping.check_columns(columns.iter().copied())?;
    let index: BTreeMap<_, _> = columns
        .into_iter()
        .enumerate()
        .map(|(index, column)| (column.to_owned(), index))
        .collect();

    let mut rows = statement.raw_query();
    let mut batch = Batch::new(client, mapping, report);
    let mut ordinal = 0;
    while let Some(row) = rows.next()? {
        ordinal += 1;
        let get = |column: &str| {
            let value = row.get_ref(*index.get(column)?).ok()?;
            match value {
                ValueRef::Text(bytes) => std::str::from_utf8(bytes).ok().map(SourceValue::Text),
                ValueRef::Integer(value) => Some(SourceValue::Integer(value)),
                ValueRef::Real(value) => Some(SourceValue::Decimal(value)),
                ValueRef::Null | ValueRef::Blob(_) => None,
            }
        };
        batch.item(ordinal, get, None)?;
    }
    Ok(batch.all_admitted())
}

fn authorize_query(context: AuthContext<'_>) -> Authorization {
    match context.action {
        AuthAction::Select => Authorization::Allow,
        AuthAction::Read { table_name, .. }
            if context.database_name == Some("main") && !table_name.starts_with("sqlite_") =>
        {
            Authorization::Allow
        }
        AuthAction::Function {
            function_name:
                "abs" | "coalesce" | "count" | "ifnull" | "length" | "lower" | "max" | "min" | "nullif"
                | "round" | "substr" | "sum" | "trim" | "upper",
        } => Authorization::Allow,
        _ => Authorization::Deny,
    }
}

fn bind_parameters(
    statement: &mut Statement<'_>,
    parameters: &BTreeMap<String, String>,
) -> Result<(), BatchError> {
    if parameters.len() != statement.parameter_count() {
        return Err(BatchError::Query(
            "supply exactly the named query parameters",
        ));
    }
    for index in 1..=statement.parameter_count() {
        let name = statement
            .parameter_name(index)
            .and_then(|name| name.strip_prefix(':'))
            .ok_or(BatchError::Query("use named parameters in the form :name"))?;
        let value = parameters.get(name).ok_or(BatchError::Query(
            "supply exactly the named query parameters",
        ))?;
        statement.raw_bind_parameter(index, value)?;
    }
    Ok(())
}
