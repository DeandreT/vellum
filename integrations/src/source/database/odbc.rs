//! Minimal unixODBC 3 ABI. Handles borrow their driver manager; statements
//! also borrow their connection. All pointers passed to the driver refer to
//! live buffers of the documented size (including the bound input parameter).
#![allow(unsafe_code)]

use std::{
    collections::BTreeSet,
    ffi::c_void,
    mem::size_of_val,
    ptr::{self, NonNull},
};

use libloading::Library;

use crate::{BatchError, Mapping};

use super::{MAX_CELL_BYTES, MAX_COLUMNS, ReadCommand, Row, Snapshot, Value, error};

type Raw = *mut c_void;
type Return = i16;
const ENV: i16 = 1;
const DBC: i16 = 2;
const STMT: i16 = 3;
const SUCCESS: Return = 0;
const INFO: Return = 1;
const NO_DATA: Return = 100;
const NULL_DATA: isize = -1;
const ATTR_ODBC_VERSION: i32 = 200;
const ATTR_ACCESS_MODE: i32 = 101;
const ATTR_AUTOCOMMIT: i32 = 102;
const ATTR_LOGIN_TIMEOUT: i32 = 103;
const ATTR_QUERY_TIMEOUT: i32 = 0;
const DATA_SOURCE_READ_ONLY: u16 = 25;
const MODE_READ_ONLY: u32 = 1;
const C_WCHAR: i16 = -8;
const C_SBIGINT: i16 = -25;
const C_DOUBLE: i16 = 8;
const C_BIT: i16 = -7;
const C_TYPE_DATE: i16 = 91;
const SQL_WVARCHAR: i16 = -9;

// Signatures follow unixODBC sql.h, sqlext.h and sqlucode.h, including
// pointer-sized SQLLEN/SQLULEN and 16-bit SQLWCHAR.
struct Api {
    _library: Library,
    alloc: unsafe extern "C" fn(i16, Raw, *mut Raw) -> Return,
    free: unsafe extern "C" fn(i16, Raw) -> Return,
    set_env: unsafe extern "C" fn(Raw, i32, Raw, i32) -> Return,
    set_conn: unsafe extern "C" fn(Raw, i32, Raw, i32) -> Return,
    get_info: unsafe extern "C" fn(Raw, u16, Raw, i16, *mut i16) -> Return,
    connect: unsafe extern "C" fn(Raw, *const u16, i16, *const u16, i16, *const u16, i16) -> Return,
    disconnect: unsafe extern "C" fn(Raw) -> Return,
    end_tran: unsafe extern "C" fn(i16, Raw, i16) -> Return,
    set_stmt: unsafe extern "C" fn(Raw, i32, Raw, i32) -> Return,
    prepare: unsafe extern "C" fn(Raw, *const u16, i32) -> Return,
    bind:
        unsafe extern "C" fn(Raw, u16, i16, i16, i16, usize, i16, Raw, isize, *mut isize) -> Return,
    execute: unsafe extern "C" fn(Raw) -> Return,
    column_count: unsafe extern "C" fn(Raw, *mut i16) -> Return,
    describe: unsafe extern "C" fn(
        Raw,
        u16,
        *mut u16,
        i16,
        *mut i16,
        *mut i16,
        *mut usize,
        *mut i16,
        *mut i16,
    ) -> Return,
    fetch: unsafe extern "C" fn(Raw) -> Return,
    get_data: unsafe extern "C" fn(Raw, u16, i16, Raw, isize, *mut isize) -> Return,
    diag: unsafe extern "C" fn(i16, Raw, i16, *mut u8, *mut i32, *mut u8, i16, *mut i16) -> Return,
}

impl Api {
    fn load() -> Result<Self, BatchError> {
        // SAFETY: use the installed unixODBC SONAME and the exact signatures
        // above; hold the module open for as long as any function can be called.
        unsafe {
            let library = Library::new("libodbc.so.2")
                .map_err(|_| error("unixODBC driver manager libodbc.so.2 is unavailable"))?;
            macro_rules! symbol {
                ($name:literal) => {
                    *library
                        .get(concat!($name, "\0").as_bytes())
                        .map_err(|_| error(concat!("unixODBC does not provide ", $name)))?
                };
            }
            Ok(Self {
                alloc: symbol!("SQLAllocHandle"),
                free: symbol!("SQLFreeHandle"),
                set_env: symbol!("SQLSetEnvAttr"),
                set_conn: symbol!("SQLSetConnectAttr"),
                get_info: symbol!("SQLGetInfo"),
                connect: symbol!("SQLConnectW"),
                disconnect: symbol!("SQLDisconnect"),
                end_tran: symbol!("SQLEndTran"),
                set_stmt: symbol!("SQLSetStmtAttr"),
                prepare: symbol!("SQLPrepareW"),
                bind: symbol!("SQLBindParameter"),
                execute: symbol!("SQLExecute"),
                column_count: symbol!("SQLNumResultCols"),
                describe: symbol!("SQLDescribeColW"),
                fetch: symbol!("SQLFetch"),
                get_data: symbol!("SQLGetData"),
                diag: symbol!("SQLGetDiagRec"),
                _library: library,
            })
        }
    }
}

struct Handle<'a> {
    api: &'a Api,
    kind: i16,
    raw: NonNull<c_void>,
}

impl<'a> Handle<'a> {
    fn allocate(api: &'a Api, kind: i16, parent: Option<&'a Self>) -> Result<Self, BatchError> {
        let mut raw = ptr::null_mut();
        // SAFETY: this is the specified parent handle kind, or null for ENV.
        let result =
            unsafe { (api.alloc)(kind, parent.map_or(ptr::null_mut(), Self::raw), &mut raw) };
        if !matches!(result, SUCCESS | INFO) {
            return Err(parent.map_or_else(
                || error("cannot allocate ODBC environment"),
                |parent| parent.failure("allocate ODBC handle"),
            ));
        }
        Ok(Self {
            api,
            kind,
            raw: NonNull::new(raw).ok_or_else(|| error("ODBC returned an empty handle"))?,
        })
    }

    fn raw(&self) -> Raw {
        self.raw.as_ptr()
    }

    fn state(&self) -> Option<String> {
        let mut state = [0; 6];
        // SAFETY: the state buffer holds five SQLSTATE bytes plus NUL. A null
        // message buffer is legal; omit driver messages containing DSN details.
        let result = unsafe {
            (self.api.diag)(
                self.kind,
                self.raw(),
                1,
                state.as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
            )
        };
        if matches!(result, SUCCESS | INFO) && state[..5].iter().all(u8::is_ascii_alphanumeric) {
            Some(String::from_utf8_lossy(&state[..5]).into_owned())
        } else {
            None
        }
    }

    fn failure(&self, operation: &str) -> BatchError {
        error(format!(
            "ODBC could not {operation} (SQLSTATE {})",
            self.state().as_deref().unwrap_or("unavailable")
        ))
    }

    fn check(&self, result: Return, operation: &str) -> Result<(), BatchError> {
        if result == SUCCESS {
            Ok(())
        } else {
            Err(self.failure(operation))
        }
    }
}

impl Drop for Handle<'_> {
    fn drop(&mut self) {
        // SAFETY: this is the uniquely owned native handle and its live API.
        unsafe { (self.api.free)(self.kind, self.raw()) };
    }
}

struct Connection<'a>(Handle<'a>);

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        let handle = &self.0;
        // SAFETY: the connection is live and all its statements are gone.
        unsafe {
            (handle.api.end_tran)(DBC, handle.raw(), 1); // SQL_ROLLBACK
            (handle.api.disconnect)(handle.raw());
        }
    }
}

pub(super) fn read(
    dsn: &str,
    command: &ReadCommand,
    mapping: &Mapping,
) -> Result<Snapshot, BatchError> {
    if dsn.is_empty()
        || dsn.len() > 32
        || dsn.trim() != dsn
        || !dsn
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b" _-".contains(&byte))
    {
        return Err(error(
            "expected a configured ODBC DSN name (not a connection string)",
        ));
    }
    let api = Api::load()?;
    let env = Handle::allocate(&api, ENV, None)?;
    // SAFETY: the *_ATTR constants take a numeric value encoded in a
    // SQLPOINTER, and the supplied handles have the required native kinds.
    unsafe {
        env.check(
            (api.set_env)(env.raw(), ATTR_ODBC_VERSION, 3 as Raw, 0),
            "set ODBC 3 mode",
        )?;
    }
    let conn = Handle::allocate(&api, DBC, Some(&env))?;
    let name: Vec<u16> = dsn.encode_utf16().collect();
    // SAFETY: the DSN buffer is sized in SQLWCHARs and null credentials tell
    // the manager to use the configured DSN's authentication.
    unsafe {
        conn.check(
            (api.set_conn)(conn.raw(), ATTR_ACCESS_MODE, MODE_READ_ONLY as Raw, 0),
            "request read-only access",
        )?;
        conn.check(
            (api.set_conn)(conn.raw(), ATTR_LOGIN_TIMEOUT, 5 as Raw, 0),
            "set login timeout",
        )?;
        let result = (api.connect)(
            conn.raw(),
            name.as_ptr(),
            name.len() as i16,
            ptr::null(),
            0,
            ptr::null(),
            0,
        );
        // Connection warnings may report that the driver ignored read-only mode.
        // Arrange cleanup even for a connection opened with a warning.
        if !matches!(result, SUCCESS | INFO) {
            return Err(conn.failure("connect"));
        }
        let conn = Connection(conn);
        conn.0.check(result, "connect without driver warnings")?;
        let handle = &conn.0;
        // psqlODBC and other drivers can ignore SQL_ATTR_ACCESS_MODE. Require
        // the connected DSN itself to advertise its configured read-only mode.
        let mut read_only = [0_u8; 2];
        let mut length = 0;
        handle.check(
            (api.get_info)(
                handle.raw(),
                DATA_SOURCE_READ_ONLY,
                read_only.as_mut_ptr().cast(),
                read_only.len() as i16,
                &mut length,
            ),
            "verify read-only access",
        )?;
        if length != 1 || read_only[0] != b'Y' {
            return Err(error("ODBC data source is not configured read-only"));
        }
        handle.check(
            (api.set_conn)(handle.raw(), ATTR_AUTOCOMMIT, ptr::null_mut(), 0),
            "disable autocommit",
        )?;
        let snapshot = lookup(handle, command, mapping)?;
        handle.check((api.end_tran)(DBC, handle.raw(), 1), "end read transaction")?;
        Ok(snapshot)
    }
}

fn lookup(
    connection: &Handle<'_>,
    command: &ReadCommand,
    mapping: &Mapping,
) -> Result<Snapshot, BatchError> {
    let mut key: Vec<u16> = command.key.encode_utf16().collect();
    let mut key_bytes = size_of_val(key.as_slice()) as isize;
    // Keep bound storage alive until after the statement is freed.
    let stmt = Handle::allocate(connection.api, STMT, Some(connection))?;
    let api = stmt.api;
    let sql: Vec<u16> = command.sql().encode_utf16().collect();
    // SAFETY: SQL and key lengths are bounded by ReadCommand; the statement
    // borrows the connection and is freed before its bound input buffers.
    unsafe {
        stmt.check(
            (api.set_stmt)(stmt.raw(), ATTR_QUERY_TIMEOUT, 15 as Raw, 0),
            "set query timeout",
        )?;
        stmt.check(
            (api.prepare)(stmt.raw(), sql.as_ptr(), sql.len() as i32),
            "prepare fixed lookup",
        )?;
        stmt.check(
            (api.bind)(
                stmt.raw(),
                1,
                1,
                C_WCHAR,
                SQL_WVARCHAR,
                key.len(),
                0,
                key.as_mut_ptr().cast(),
                key_bytes,
                &mut key_bytes,
            ),
            "bind the text lookup key",
        )?;
        stmt.check((api.execute)(stmt.raw()), "execute lookup")?;
    }
    let (columns, types) = describe(&stmt)?;
    let needed: BTreeSet<_> = mapping
        .columns()
        .chain(std::iter::once(command.key_column.as_str()))
        .collect();
    let used: Vec<_> = columns
        .iter()
        .map(|name| needed.contains(name.as_str()))
        .collect();
    let mut snapshot = Snapshot::new(columns, command, mapping)?;
    let mut text = vec![0_u16; MAX_CELL_BYTES + 1];
    loop {
        // SAFETY: the prepared statement owns the active result set.
        let result = unsafe { (api.fetch)(stmt.raw()) };
        if result == NO_DATA {
            return Ok(snapshot);
        }
        stmt.check(result, "fetch lookup row")?;
        let mut row = Row {
            values: Vec::with_capacity(types.len()),
            issue: None,
        };
        for (index, (&kind, &used)) in types.iter().zip(&used).enumerate() {
            if !used {
                row.values.push(None);
                continue;
            }
            let column = index as u16 + 1;
            match read_value(&stmt, column, kind, &mut text) {
                Ok(value) => row.values.push(value),
                Err(CellError::Row(message)) => {
                    row.values.push(None);
                    row.issue
                        .get_or_insert_with(|| format!("ODBC result column {column}: {message}"));
                }
                Err(CellError::Lookup(error)) => return Err(error),
            }
        }
        snapshot.push(command, row)?;
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Integer,
    Decimal,
    Boolean,
    Date,
    Unsupported,
}

fn describe(stmt: &Handle<'_>) -> Result<(Vec<String>, Vec<Kind>), BatchError> {
    let mut count = 0;
    // SAFETY: each output points to correctly sized initialized memory.
    let result = unsafe { (stmt.api.column_count)(stmt.raw(), &mut count) };
    stmt.check(result, "read result column count")?;
    if count <= 0 || count as usize > MAX_COLUMNS {
        return Err(error("ODBC result must contain 1 to 128 columns"));
    }
    let mut columns = Vec::new();
    let mut types = Vec::new();
    for column in 1..=count as u16 {
        let mut name = [0_u16; 257];
        let mut length = 0;
        let mut data_type = 0;
        let mut scale = 0;
        // SAFETY: the name buffer length is in SQLWCHARs; optional outputs
        // accept null pointers.
        let result = unsafe {
            (stmt.api.describe)(
                stmt.raw(),
                column,
                name.as_mut_ptr(),
                name.len() as i16,
                &mut length,
                &mut data_type,
                ptr::null_mut(),
                &mut scale,
                ptr::null_mut(),
            )
        };
        stmt.check(result, "describe result column")?;
        let name = name
            .get(..length as usize)
            .filter(|name| !name.is_empty())
            .and_then(|name| String::from_utf16(name).ok())
            .ok_or_else(|| error("invalid ODBC result column name"))?;
        columns.push(name);
        types.push(match data_type {
            1 | 12 | -1 | -8 | -9 | -10 => Kind::Text,
            4 | 5 | -5 | -6 => Kind::Integer,
            2 | 3 if scale == 0 => Kind::Integer,
            2 | 3 | 6 | 7 | 8 => Kind::Decimal,
            -7 => Kind::Boolean,
            9 | 91 => Kind::Date,
            _ => Kind::Unsupported,
        });
    }
    Ok((columns, types))
}

#[repr(C)]
#[derive(Default)]
struct Date {
    year: i16,
    month: u16,
    day: u16,
}

enum CellError {
    Row(&'static str),
    Lookup(BatchError),
}

fn read_value(
    stmt: &Handle<'_>,
    column: u16,
    kind: Kind,
    text: &mut [u16],
) -> Result<Option<Value>, CellError> {
    match kind {
        Kind::Text => {
            let Some(bytes) = read_cell(
                stmt,
                column,
                C_WCHAR,
                text.as_mut_ptr().cast(),
                size_of_val(text),
            )?
            else {
                return Ok(None);
            };
            if bytes % 2 != 0 || bytes >= size_of_val(text) {
                return Err(CellError::Row("invalid or oversized UTF-16 text"));
            }
            let value = String::from_utf16(&text[..bytes / 2])
                .map_err(|_| CellError::Row("invalid UTF-16 text"))?;
            if value.len() > MAX_CELL_BYTES {
                return Err(CellError::Row("text exceeds 64 KiB"));
            }
            Ok(Some(Value::Text(value)))
        }
        Kind::Integer => {
            read_scalar::<i64>(stmt, column, C_SBIGINT).map(|value| value.map(Value::Integer))
        }
        Kind::Decimal => {
            read_scalar::<f64>(stmt, column, C_DOUBLE).map(|value| value.map(Value::Decimal))
        }
        Kind::Boolean => match read_scalar::<u8>(stmt, column, C_BIT)? {
            Some(0) => Ok(Some(Value::Boolean(false))),
            Some(1) => Ok(Some(Value::Boolean(true))),
            None => Ok(None),
            _ => Err(CellError::Row("invalid Boolean")),
        },
        Kind::Date => read_scalar::<Date>(stmt, column, C_TYPE_DATE).map(|date| {
            date.map(|date| {
                Value::Date(format!(
                    "{:04}-{:02}-{:02}",
                    date.year, date.month, date.day
                ))
            })
        }),
        Kind::Unsupported => Err(CellError::Row("unsupported SQL result type")),
    }
}

fn read_scalar<T: Default>(
    stmt: &Handle<'_>,
    column: u16,
    kind: i16,
) -> Result<Option<T>, CellError> {
    // All callers use ABI primitives or the C-compatible DATE_STRUCT.
    let mut value = T::default();
    let size = size_of_val(&value);
    match read_cell(stmt, column, kind, ptr::from_mut(&mut value).cast(), size)? {
        None => Ok(None),
        Some(written) if written == size => Ok(Some(value)),
        Some(_) => Err(CellError::Row("invalid result width")),
    }
}

fn read_cell(
    stmt: &Handle<'_>,
    column: u16,
    kind: i16,
    data: Raw,
    capacity: usize,
) -> Result<Option<usize>, CellError> {
    let mut bytes = 0;
    // SAFETY: private callers supply writable memory of `capacity` bytes of
    // the indicated ODBC C type and fetch one row at a time.
    let result = unsafe {
        (stmt.api.get_data)(
            stmt.raw(),
            column,
            kind,
            data,
            capacity as isize,
            &mut bytes,
        )
    };
    match result {
        SUCCESS if bytes == NULL_DATA => Ok(None),
        SUCCESS => usize::try_from(bytes)
            .map(Some)
            .map_err(|_| CellError::Row("invalid result length")),
        _ => match stmt.state().as_deref() {
            Some("01004" | "01S07") => Err(CellError::Row("truncated or inexact SQL value")),
            Some(state) if state.starts_with("22") => Err(CellError::Row("invalid SQL value")),
            _ => Err(CellError::Lookup(stmt.failure("read lookup value"))),
        },
    }
}
