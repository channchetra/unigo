//! Synchronous database facade backed by libSQL.
//!
//! UniGo's handlers, analytics and services are written against a small,
//! synchronous SQL API (execute / query_row / prepare / query_map / tx). This
//! module implements that API on top of [`libsql`], the Turso/libSQL Rust SDK.
//!
//! A dedicated OS thread named `unigo-db` owns the libSQL [`Database`] and
//! [`Connection`] and runs a small single-threaded Tokio runtime. Every SQL
//! operation is sent to that worker as a command and its (owned) result comes
//! back over a channel, so callers never have to `.await` database calls.
//! Because a single worker owns the connection (and any open transaction),
//! statements never interleave and transactions are strictly serialized, just
//! like the previous `Mutex<Connection>` design.
//!
//! This works identically for all three libSQL modes:
//! - **local**: embedded file (`Builder::new_local`) with WAL, zero services;
//! - **remote**: pure HTTP connection to sqld / Turso (`Builder::new_remote`);
//! - **replica**: embedded replica (`Builder::new_remote_replica`) that serves
//!   reads locally, delegates writes to the remote primary and syncs on an
//!   interval.
use std::fmt;
use std::marker::PhantomData;
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

const OP_TIMEOUT: Duration = Duration::from_secs(30);

pub type Result<T> = std::result::Result<T, Error>;

/// Database errors. Mirrors the subset of `rusqlite::Error` the codebase used.
#[derive(Debug, Clone)]
pub enum Error {
    QueryReturnedNoRows,
    InvalidColumnName(String),
    InvalidColumnIndex(usize),
    InvalidColumnType(String),
    SqliteFailure(String),
    Internal(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::QueryReturnedNoRows => write!(f, "Query returned no rows"),
            Error::InvalidColumnName(name) => write!(f, "Invalid column name: {name}"),
            Error::InvalidColumnIndex(i) => write!(f, "Invalid column index: {i}"),
            Error::InvalidColumnType(msg) => write!(f, "Invalid column type: {msg}"),
            Error::SqliteFailure(msg) => write!(f, "{msg}"),
            Error::Internal(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<libsql::Error> for Error {
    fn from(e: libsql::Error) -> Self {
        Error::SqliteFailure(e.to_string())
    }
}

/// `.optional()` helper for queries that may return zero rows.
pub trait OptionalExtension<T> {
    fn optional(self) -> Result<Option<T>>;
}

impl<T> OptionalExtension<T> for Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

// ───────────────────────────── values & params ─────────────────────────────

pub mod types {
    /// Owned SQL value.
    #[derive(Debug, Clone, PartialEq)]
    pub enum Value {
        Null,
        Integer(i64),
        Real(f64),
        Text(String),
        Blob(Vec<u8>),
    }

    macro_rules! impl_from_value {
        ($($ty:ty => $body:expr),* $(,)?) => {
            $(
                impl From<$ty> for Value {
                    fn from(v: $ty) -> Self { $body(v) }
                }
            )*
        };
    }

    impl_from_value! {
        i64 => Value::Integer,
        i32 => |v: i32| Value::Integer(v as i64),
        u32 => |v: u32| Value::Integer(v as i64),
        usize => |v: usize| Value::Integer(v as i64),
        f64 => Value::Real,
        f32 => |v: f32| Value::Real(v as f64),
        bool => |v: bool| Value::Integer(if v { 1 } else { 0 }),
        String => Value::Text,
        &str => |v: &str| Value::Text(v.to_string()),
        Vec<u8> => Value::Blob,
    }

    impl From<Option<String>> for Value {
        fn from(v: Option<String>) -> Self {
            match v {
                Some(s) => Value::Text(s),
                None => Value::Null,
            }
        }
    }

    impl From<Option<i64>> for Value {
        fn from(v: Option<i64>) -> Self {
            match v {
                Some(i) => Value::Integer(i),
                None => Value::Null,
            }
        }
    }
}

/// Convert a Rust value into an SQL parameter value.
pub trait ToValue {
    fn to_value(&self) -> types::Value;
}

impl<T: ToValue + ?Sized> ToValue for &T {
    fn to_value(&self) -> types::Value {
        (**self).to_value()
    }
}

impl ToValue for types::Value {
    fn to_value(&self) -> types::Value {
        self.clone()
    }
}

impl ToValue for str {
    fn to_value(&self) -> types::Value {
        types::Value::Text(self.to_string())
    }
}

impl ToValue for String {
    fn to_value(&self) -> types::Value {
        types::Value::Text(self.clone())
    }
}

impl ToValue for i64 {
    fn to_value(&self) -> types::Value {
        types::Value::Integer(*self)
    }
}

impl ToValue for i32 {
    fn to_value(&self) -> types::Value {
        types::Value::Integer(*self as i64)
    }
}

impl ToValue for u32 {
    fn to_value(&self) -> types::Value {
        types::Value::Integer(*self as i64)
    }
}

impl ToValue for usize {
    fn to_value(&self) -> types::Value {
        types::Value::Integer(*self as i64)
    }
}

impl ToValue for f64 {
    fn to_value(&self) -> types::Value {
        types::Value::Real(*self)
    }
}

impl ToValue for bool {
    fn to_value(&self) -> types::Value {
        types::Value::Integer(if *self { 1 } else { 0 })
    }
}

impl ToValue for Vec<u8> {
    fn to_value(&self) -> types::Value {
        types::Value::Blob(self.clone())
    }
}

impl ToValue for [u8] {
    fn to_value(&self) -> types::Value {
        types::Value::Blob(self.to_vec())
    }
}

impl<T: ToValue> ToValue for Option<T> {
    fn to_value(&self) -> types::Value {
        match self {
            Some(v) => v.to_value(),
            None => types::Value::Null,
        }
    }
}

/// Anything that can be passed as query parameters.
pub trait IntoParams {
    fn into_params(self) -> Vec<types::Value>;
}

impl IntoParams for () {
    fn into_params(self) -> Vec<types::Value> {
        Vec::new()
    }
}

impl IntoParams for Vec<types::Value> {
    fn into_params(self) -> Vec<types::Value> {
        self
    }
}

impl IntoParams for &[types::Value] {
    fn into_params(self) -> Vec<types::Value> {
        self.to_vec()
    }
}

impl<T: ToValue, const N: usize> IntoParams for [T; N] {
    fn into_params(self) -> Vec<types::Value> {
        self.iter().map(|v| v.to_value()).collect()
    }
}

impl<T: ToValue, const N: usize> IntoParams for &[T; N] {
    fn into_params(self) -> Vec<types::Value> {
        self.iter().map(|v| v.to_value()).collect()
    }
}

/// Build a `Vec<Value>` from positional parameters (`params![a, b, ...]`).
#[macro_export]
macro_rules! params {
    () => { Vec::<$crate::dbapi::types::Value>::new() };
    ($($v:expr),+ $(,)?) => {{
        vec![$($crate::dbapi::ToValue::to_value(&$v)),+]
    }};
}
pub use crate::params;

/// Convert an iterator of parameters into a `Vec<Value>`.
pub fn params_from_iter<I>(iter: I) -> Vec<types::Value>
where
    I: IntoIterator,
    I::Item: ToValue,
{
    iter.into_iter().map(|v| v.to_value()).collect()
}

// ───────────────────────────── rows ─────────────────────────────

/// Owned, materialized row returned by the database worker.
#[derive(Debug, Clone)]
pub struct RawRow {
    pub cols: Arc<Vec<String>>,
    pub values: Vec<types::Value>,
}

/// A borrowed row, passed to row-mapping closures.
#[derive(Clone, Copy)]
pub struct Row<'a> {
    raw: &'a RawRow,
}

/// Column selector: positional (`usize`) or by name (`&str`).
pub trait RowIndex {
    fn index(self, row: &RawRow) -> Result<usize>;
}

impl RowIndex for usize {
    fn index(self, row: &RawRow) -> Result<usize> {
        if self < row.values.len() {
            Ok(self)
        } else {
            Err(Error::InvalidColumnIndex(self))
        }
    }
}

impl RowIndex for i32 {
    fn index(self, row: &RawRow) -> Result<usize> {
        if self < 0 {
            return Err(Error::InvalidColumnIndex(self.max(0) as usize));
        }
        (self as usize).index(row)
    }
}

impl RowIndex for &str {
    fn index(self, row: &RawRow) -> Result<usize> {
        row.cols
            .iter()
            .position(|c| c.eq_ignore_ascii_case(self))
            .ok_or_else(|| Error::InvalidColumnName(self.to_string()))
    }
}

impl RowIndex for &String {
    fn index(self, row: &RawRow) -> Result<usize> {
        self.as_str().index(row)
    }
}

/// Convert a stored SQL value into a Rust type.
pub trait FromSql: Sized {
    fn from_sql(value: &types::Value) -> Result<Self>;
}

impl FromSql for String {
    fn from_sql(value: &types::Value) -> Result<Self> {
        match value {
            types::Value::Text(s) => Ok(s.clone()),
            other => Err(Error::InvalidColumnType(format!(
                "expected TEXT, got {other:?}"
            ))),
        }
    }
}

impl FromSql for i64 {
    fn from_sql(value: &types::Value) -> Result<Self> {
        match value {
            types::Value::Integer(i) => Ok(*i),
            types::Value::Real(f) => Ok(*f as i64),
            other => Err(Error::InvalidColumnType(format!(
                "expected INTEGER, got {other:?}"
            ))),
        }
    }
}

impl FromSql for f64 {
    fn from_sql(value: &types::Value) -> Result<Self> {
        match value {
            types::Value::Real(f) => Ok(*f),
            types::Value::Integer(i) => Ok(*i as f64),
            other => Err(Error::InvalidColumnType(format!(
                "expected REAL, got {other:?}"
            ))),
        }
    }
}

impl FromSql for bool {
    fn from_sql(value: &types::Value) -> Result<Self> {
        Ok(i64::from_sql(value)? != 0)
    }
}

impl FromSql for Vec<u8> {
    fn from_sql(value: &types::Value) -> Result<Self> {
        match value {
            types::Value::Blob(b) => Ok(b.clone()),
            types::Value::Text(s) => Ok(s.as_bytes().to_vec()),
            other => Err(Error::InvalidColumnType(format!(
                "expected BLOB, got {other:?}"
            ))),
        }
    }
}

impl<T: FromSql> FromSql for Option<T> {
    fn from_sql(value: &types::Value) -> Result<Self> {
        match value {
            types::Value::Null => Ok(None),
            other => Ok(Some(T::from_sql(other)?)),
        }
    }
}

impl<'a> Row<'a> {
    pub fn get<I: RowIndex, T: FromSql>(&self, idx: I) -> Result<T> {
        let i = idx.index(self.raw)?;
        let value = self
            .raw
            .values
            .get(i)
            .ok_or(Error::InvalidColumnIndex(i))?;
        T::from_sql(value)
    }
}

/// Iterator adapter returned by [`Statement::query_map`].
pub struct MappedRows<T, F> {
    rows: std::vec::IntoIter<RawRow>,
    mapper: F,
    _marker: PhantomData<fn() -> T>,
}

impl<T, F> Iterator for MappedRows<T, F>
where
    F: FnMut(&Row<'_>) -> Result<T>,
{
    type Item = Result<T>;

    fn next(&mut self) -> Option<Self::Item> {
        let raw = self.rows.next()?;
        let row = Row { raw: &raw };
        Some((self.mapper)(&row))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.rows.size_hint()
    }
}

// ───────────────────────────── worker commands ─────────────────────────────

enum Command {
    Execute {
        sql: String,
        params: Vec<types::Value>,
        reply: SyncSender<Result<u64>>,
    },
    ExecuteBatch {
        sql: String,
        reply: SyncSender<Result<()>>,
    },
    Query {
        sql: String,
        params: Vec<types::Value>,
        one: bool,
        reply: SyncSender<Result<Vec<RawRow>>>,
    },
    Begin {
        reply: SyncSender<Result<()>>,
    },
    Commit {
        reply: SyncSender<Result<()>>,
    },
    Rollback {
        reply: SyncSender<Result<()>>,
    },
}

/// Storage configuration passed to the database worker.
#[derive(Debug, Clone)]
pub enum BackendConfig {
    Local {
        path: PathBuf,
    },
    Remote {
        url: String,
        auth_token: String,
    },
    Replica {
        path: PathBuf,
        url: String,
        auth_token: String,
        sync_secs: u64,
    },
}

impl BackendConfig {
    pub fn mode(&self) -> &'static str {
        match self {
            BackendConfig::Local { .. } => "local",
            BackendConfig::Remote { .. } => "remote",
            BackendConfig::Replica { .. } => "replica",
        }
    }
}

fn to_libsql_value(v: types::Value) -> libsql::Value {
    match v {
        types::Value::Null => libsql::Value::Null,
        types::Value::Integer(i) => libsql::Value::Integer(i),
        types::Value::Real(f) => libsql::Value::Real(f),
        types::Value::Text(s) => libsql::Value::Text(s),
        types::Value::Blob(b) => libsql::Value::Blob(b),
    }
}

fn from_libsql_value(v: libsql::Value) -> types::Value {
    match v {
        libsql::Value::Null => types::Value::Null,
        libsql::Value::Integer(i) => types::Value::Integer(i),
        libsql::Value::Real(f) => types::Value::Real(f),
        libsql::Value::Text(s) => types::Value::Text(s),
        libsql::Value::Blob(b) => types::Value::Blob(b),
    }
}

async fn open_backend(cfg: &BackendConfig) -> Result<libsql::Database> {
    match cfg {
        BackendConfig::Local { path } => {
            if let Some(parent) = path.parent() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    return Err(Error::Internal(format!(
                        "could not create data directory {}: {e}",
                        parent.display()
                    )));
                }
            }
            let db = libsql::Builder::new_local(path).build().await?;
            Ok(db)
        }
        BackendConfig::Remote { url, auth_token } => {
            let db = libsql::Builder::new_remote(url.clone(), auth_token.clone())
                .build()
                .await?;
            Ok(db)
        }
        BackendConfig::Replica {
            path,
            url,
            auth_token,
            sync_secs,
        } => {
            if let Some(parent) = path.parent() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    return Err(Error::Internal(format!(
                        "could not create data directory {}: {e}",
                        parent.display()
                    )));
                }
            }
            let mut builder =
                libsql::Builder::new_remote_replica(path, url.clone(), auth_token.clone());
            if *sync_secs > 0 {
                builder = builder.sync_interval(Duration::from_secs(*sync_secs));
            }
            let db = builder.build().await?;
            db.sync().await?;
            Ok(db)
        }
    }
}

async fn configure_connection(conn: &libsql::Connection, local: bool) -> Result<()> {
    if local {
        // WAL allows concurrent readers; the worker still serializes writes.
        let _ = conn.busy_timeout(Duration::from_secs(5));
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL;").await;
        let _ = conn.execute_batch("PRAGMA synchronous=NORMAL;").await;
        let _ = conn.execute_batch("PRAGMA temp_store=MEMORY;").await;
    }
    let _ = conn.execute_batch("PRAGMA foreign_keys=ON;").await;
    Ok(())
}

async fn fetch_rows(
    conn: &libsql::Connection,
    tx: &Option<libsql::Transaction>,
    sql: &str,
    params: Vec<types::Value>,
    one: bool,
) -> Result<Vec<RawRow>> {
    let params: Vec<libsql::Value> = params.into_iter().map(to_libsql_value).collect();
    let mut rows = match tx {
        Some(tx) => tx.query(sql, params).await?,
        None => conn.query(sql, params).await?,
    };
    let ncols = rows.column_count();
    let cols: Vec<String> = (0..ncols)
        .map(|i| rows.column_name(i).unwrap_or("").to_string())
        .collect();
    let cols = Arc::new(cols);
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        let mut values = Vec::with_capacity(ncols as usize);
        for i in 0..ncols {
            values.push(from_libsql_value(row.get_value(i)?));
        }
        out.push(RawRow {
            cols: cols.clone(),
            values,
        });
        if one {
            break;
        }
    }
    Ok(out)
}

fn spawn_worker(cfg: BackendConfig) -> Result<Client> {
    let mode = cfg.mode();
    let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
    let (open_tx, open_rx) = sync_channel::<Result<()>>(1);

    std::thread::Builder::new()
        .name("unigo-db".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = open_tx.send(Err(Error::Internal(format!(
                        "could not start database runtime: {e}"
                    ))));
                    return;
                }
            };
            rt.block_on(async move {
                let db = match open_backend(&cfg).await {
                    Ok(db) => db,
                    Err(e) => {
                        let _ = open_tx.send(Err(e));
                        return;
                    }
                };
                let conn = match db.connect() {
                    Ok(conn) => conn,
                    Err(e) => {
                        let _ = open_tx.send(Err(Error::from(e)));
                        return;
                    }
                };
                if let Err(e) = configure_connection(&conn, matches!(cfg, BackendConfig::Local { .. })).await {
                    let _ = open_tx.send(Err(e));
                    return;
                }
                if open_tx.send(Ok(())).is_err() {
                    return;
                }

                let mut active_tx: Option<libsql::Transaction> = None;
                loop {
                    let Some(cmd) = cmd_rx.recv().await else {
                        break;
                    };
                    match cmd {
                        Command::Execute { sql, params, reply } => {
                            let params: Vec<libsql::Value> =
                                params.into_iter().map(to_libsql_value).collect();
                            let fut = async {
                                match &active_tx {
                                    Some(tx) => tx.execute(&sql, params).await,
                                    None => conn.execute(&sql, params).await,
                                }
                            };
                            let res = match tokio::time::timeout(OP_TIMEOUT, fut).await {
                                Ok(r) => r.map_err(Error::from),
                                Err(_) => Err(Error::Internal("database execute timed out".into())),
                            };
                            let _ = reply.send(res);
                        }
                        Command::ExecuteBatch { sql, reply } => {
                            let fut = async {
                                match &active_tx {
                                    Some(tx) => tx.execute_batch(&sql).await.map(|_| ()),
                                    None => conn.execute_batch(&sql).await.map(|_| ()),
                                }
                            };
                            let res = match tokio::time::timeout(OP_TIMEOUT, fut).await {
                                Ok(r) => r.map_err(Error::from),
                                Err(_) => Err(Error::Internal("database execute_batch timed out".into())),
                            };
                            let _ = reply.send(res);
                        }
                        Command::Query {
                            sql,
                            params,
                            one,
                            reply,
                        } => {
                            let fut = fetch_rows(&conn, &active_tx, &sql, params, one);
                            let res = match tokio::time::timeout(OP_TIMEOUT, fut).await {
                                Ok(r) => r,
                                Err(_) => Err(Error::Internal("database query timed out".into())),
                            };
                            let _ = reply.send(res);
                        }
                        Command::Begin { reply } => {
                            if active_tx.is_some() {
                                let _ = reply.send(Err(Error::Internal(
                                    "a transaction is already active".into(),
                                )));
                                continue;
                            }
                            let fut = conn.transaction_with_behavior(libsql::TransactionBehavior::Immediate);
                            let res = match tokio::time::timeout(OP_TIMEOUT, fut).await {
                                Ok(Ok(tx)) => {
                                    active_tx = Some(tx);
                                    Ok(())
                                }
                                Ok(Err(e)) => Err(Error::from(e)),
                                Err(_) => Err(Error::Internal("database begin timed out".into())),
                            };
                            let _ = reply.send(res);
                        }
                        Command::Commit { reply } => {
                            let res = match active_tx.take() {
                                Some(tx) => match tokio::time::timeout(OP_TIMEOUT, tx.commit()).await {
                                    Ok(r) => r.map_err(Error::from),
                                    Err(_) => Err(Error::Internal("database commit timed out".into())),
                                },
                                None => Ok(()),
                            };
                            let _ = reply.send(res);
                        }
                        Command::Rollback { reply } => {
                            let res = match active_tx.take() {
                                Some(tx) => match tokio::time::timeout(OP_TIMEOUT, tx.rollback()).await {
                                    Ok(r) => r.map_err(Error::from),
                                    Err(_) => Ok(()),
                                },
                                None => Ok(()),
                            };
                            let _ = reply.send(res);
                        }
                    }
                }
            });
        })
        .map_err(|e| Error::Internal(format!("could not spawn database worker: {e}")))?;

    match open_rx.recv() {
        Ok(Ok(())) => Ok(Client { tx: cmd_tx, mode }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(Error::Internal("database worker exited during startup".into())),
    }
}

// ───────────────────────────── handles ─────────────────────────────

/// Cloneable handle to the database worker.
#[derive(Clone)]
pub struct Client {
    tx: UnboundedSender<Command>,
    mode: &'static str,
}

impl Client {
    pub fn spawn(cfg: BackendConfig) -> Result<Self> {
        spawn_worker(cfg)
    }

    pub fn mode(&self) -> &'static str {
        self.mode
    }

    fn call<R>(&self, make: impl FnOnce(SyncSender<Result<R>>) -> Command) -> Result<R> {
        let (reply_tx, reply_rx) = sync_channel(1);
        self.tx
            .send(make(reply_tx))
            .map_err(|_| Error::Internal("database worker is not running".into()))?;
        reply_rx
            .recv()
            .map_err(|_| Error::Internal("database worker dropped the request".into()))?
    }

    pub fn execute(&self, sql: &str, params: Vec<types::Value>) -> Result<usize> {
        let sql = sql.to_string();
        self.call(|reply| Command::Execute { sql, params, reply })
            .map(|n| n as usize)
    }

    fn execute_batch(&self, sql: &str) -> Result<()> {
        let sql = sql.to_string();
        self.call(|reply| Command::ExecuteBatch { sql, reply })
    }

    fn query(&self, sql: &str, params: Vec<types::Value>, one: bool) -> Result<Vec<RawRow>> {
        let sql = sql.to_string();
        self.call(|reply| Command::Query {
            sql,
            params,
            one,
            reply,
        })
    }

    pub(crate) fn begin(&self) -> Result<()> {
        self.call(|reply| Command::Begin { reply })
    }

    pub(crate) fn commit(&self) -> Result<()> {
        self.call(|reply| Command::Commit { reply })
    }

    pub(crate) fn rollback(&self) -> Result<()> {
        self.call(|reply| Command::Rollback { reply })
    }
}

macro_rules! impl_sql_handle {
    ($ty:ident) => {
        impl $ty {
            pub fn execute<P: IntoParams>(&self, sql: &str, params: P) -> Result<usize> {
                self.client.execute(sql, params.into_params())
            }

            #[allow(dead_code)]
            pub fn execute_batch(&self, sql: &str) -> Result<()> {
                self.client.execute_batch(sql)
            }

            pub fn prepare(&self, sql: &str) -> Result<Statement> {
                Ok(Statement {
                    client: self.client.clone(),
                    sql: sql.to_string(),
                })
            }

            pub fn query_row<T, P, F>(&self, sql: &str, params: P, f: F) -> Result<T>
            where
                P: IntoParams,
                F: FnOnce(&Row<'_>) -> Result<T>,
            {
                let rows = self.client.query(sql, params.into_params(), true)?;
                let raw = rows.into_iter().next().ok_or(Error::QueryReturnedNoRows)?;
                let row = Row { raw: &raw };
                f(&row)
            }
        }
    };
}

/// Common accessor for code that works with either a connection or a
/// transaction (e.g. helpers called from both `Db::with` and `Db::tx`).
pub trait SqlClient {
    fn raw_client(&self) -> &Client;
}

/// Connection handle passed to `Db::with` closures.
pub struct Connection {
    client: Client,
}

impl_sql_handle!(Connection);
impl SqlClient for Connection {
    fn raw_client(&self) -> &Client {
        &self.client
    }
}

/// Transaction handle passed to `Db::tx` closures.
pub struct Transaction {
    client: Client,
}

impl_sql_handle!(Transaction);
impl SqlClient for Transaction {
    fn raw_client(&self) -> &Client {
        &self.client
    }
}

/// Prepared statement handle. SQL is prepared/cached inside libSQL on execute.
pub struct Statement {
    client: Client,
    sql: String,
}

impl Statement {
    #[allow(dead_code)]
    pub fn execute<P: IntoParams>(&mut self, params: P) -> Result<usize> {
        self.client.execute(&self.sql, params.into_params())
    }

    pub fn query_map<T, P, F>(&mut self, params: P, mapper: F) -> Result<MappedRows<T, F>>
    where
        P: IntoParams,
        F: FnMut(&Row<'_>) -> Result<T>,
    {
        let rows = self.client.query(&self.sql, params.into_params(), false)?;
        Ok(MappedRows {
            rows: rows.into_iter(),
            mapper,
            _marker: PhantomData,
        })
    }

    #[allow(dead_code)]
    pub fn query_row<T, P, F>(&mut self, params: P, f: F) -> Result<T>
    where
        P: IntoParams,
        F: FnOnce(&Row<'_>) -> Result<T>,
    {
        let rows = self.client.query(&self.sql, params.into_params(), true)?;
        let raw = rows.into_iter().next().ok_or(Error::QueryReturnedNoRows)?;
        let row = Row { raw: &raw };
        f(&row)
    }
}

/// Internal constructors used by `crate::db`.
pub(crate) fn connection(client: Client) -> Connection {
    Connection { client }
}

pub(crate) fn transaction(client: Client) -> Transaction {
    Transaction { client }
}
