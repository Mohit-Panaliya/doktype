use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as BlockingMutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use sea_orm::{
    AccessMode, ConnectionTrait, DbBackend, DbErr, ExecResult, IsolationLevel, ProxyExecResult,
    QueryResult, Statement, TransactionError, TransactionOptions, TransactionSession,
    TransactionTrait,
};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use turso::{Builder, Connection, Database, Value};

use crate::error::TursoError;
use crate::row::{row_to_proxy_row, statement_to_sql};

/// Default number of pooled connections. MVCC only pays off with more than one.
pub const DEFAULT_POOL_SIZE: usize = 8;

static SAVEPOINT_COUNTER: AtomicU64 = AtomicU64::new(1);

/// SQLite column type derived from the declared type of `PRAGMA table_info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColumnType {
    Boolean,
    Integer,
    Real,
    Text,
    Blob,
    DateTime,
    Unknown(String),
}

impl ColumnType {
    pub fn from_sqlite_decl(decl: &str) -> Self {
        let upper = decl.to_uppercase();
        if upper.contains("BOOL") {
            ColumnType::Boolean
        } else if upper.contains("INT") {
            ColumnType::Integer
        } else if upper.contains("REAL")
            || upper.contains("FLOA")
            || upper.contains("DOUB")
            || upper.contains("NUMERIC")
            || upper.contains("DEC")
        {
            ColumnType::Real
        } else if upper.contains("CHAR") || upper.contains("CLOB") || upper.contains("TEXT") {
            ColumnType::Text
        } else if upper.contains("BLOB") {
            ColumnType::Blob
        } else if upper.contains("DATE") || upper.contains("TIME") {
            ColumnType::DateTime
        } else {
            ColumnType::Unknown(decl.to_string())
        }
    }
}

/// Handle to the underlying Turso database: a purely local file, or a
/// synced replica of a shared remote (Turso Cloud) database.
#[derive(Clone)]
enum DbHandle {
    Local(Arc<Database>),
    Sync(Arc<turso::sync::Database>),
}

struct Pool {
    db: DbHandle,
    free: BlockingMutex<Vec<Arc<Mutex<Connection>>>>,
    permits: Arc<Semaphore>,
    mvcc: bool,
}

impl Pool {
    async fn acquire(self: &Arc<Self>) -> Result<PooledConn, TursoError> {
        let permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| TursoError::Connection("connection pool closed".into()))?;

        let existing = {
            let mut free = self.free.lock().unwrap();
            free.pop()
        };

        let conn = match existing {
            Some(conn) => conn,
            None => {
                // Only happens if a connection was discarded; recreate lazily.
                let raw = match &self.db {
                    DbHandle::Local(db) => db
                        .connect()
                        .map_err(|e| TursoError::Connection(format!("open connection: {e}")))?,
                    DbHandle::Sync(sdb) => sdb
                        .connect()
                        .await
                        .map_err(|e| TursoError::Connection(format!("open connection: {e}")))?,
                };
                configure_connection(&raw, self.mvcc).await;
                Arc::new(Mutex::new(raw))
            }
        };

        Ok(PooledConn {
            conn: Some(conn),
            pool: self.clone(),
            _permit: permit,
        })
    }
}

/// A connection checked out of the pool. Holding it guarantees exclusivity
/// for that underlying Turso connection.
pub struct PooledConn {
    conn: Option<Arc<Mutex<Connection>>>,
    pool: Arc<Pool>,
    _permit: OwnedSemaphorePermit,
}

impl PooledConn {
    async fn lock(&self) -> tokio::sync::MutexGuard<'_, Connection> {
        self.conn
            .as_ref()
            .expect("pooled connection already taken")
            .lock()
            .await
    }

    fn discard(mut self) {
        self.conn = None;
    }
}

impl Drop for PooledConn {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.pool.free.lock().unwrap().push(conn);
        }
    }
}

/// A SeaORM-compatible connection backed by an embedded Turso database.
///
/// The connection owns a small pool of Turso connections to the same local
/// database, so MVCC can actually run transactions concurrently. Reads and
/// writes check a connection out of the pool for the duration of the call;
/// explicit transactions pin one connection until commit/rollback.
#[derive(Clone)]
pub struct TursoConnection {
    db_path: String,
    db: DbHandle,
    pool: Arc<Pool>,
    schema_cache: Arc<RwLock<HashMap<String, HashMap<String, ColumnType>>>>,
    mvcc: bool,
}

impl TursoConnection {
    /// Connect with the default pool size and MVCC enabled.
    pub async fn connect(path: &str) -> Result<Self, TursoError> {
        Self::connect_with_pool(path, DEFAULT_POOL_SIZE).await
    }

    /// Connect with an explicit pool size. MVCC is enabled when supported.
    pub async fn connect_with_pool(path: &str, pool_size: usize) -> Result<Self, TursoError> {
        // Remote sync (shared Turso Cloud database across containers):
        // DOKTYPE_TURSO_REMOTE_URL (+ DOKTYPE_TURSO_AUTH_TOKEN) turns the
        // local file into a synced replica. Unset = purely local, the
        // default single-binary behaviour.
        let remote_url = std::env::var("DOKTYPE_TURSO_REMOTE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty() && path != ":memory:");
        let pool_size = pool_size.max(1);
        let (handle, conns, mvcc) = if let Some(url) = remote_url {
            // hyper-rustls (used by the sync IoWorker) panics without a
            // process CryptoProvider; install `ring` once, before building.
            let _ = rustls::crypto::CryptoProvider::install_default(
                rustls::crypto::ring::default_provider(),
            );
            let mut b = turso::sync::Builder::new_remote(path).with_remote_url(url);
            if let Ok(token) = std::env::var("DOKTYPE_TURSO_AUTH_TOKEN") {
                if !token.is_empty() {
                    b = b.with_auth_token(token);
                }
            }
            let sdb = Arc::new(
                b.build()
                    .await
                    .map_err(|e| TursoError::Connection(e.to_string()))?,
            );
            // Background push/pull so writes reach the shared remote and
            // other replicas' writes arrive without operator action.
            {
                let tick_db = sdb.clone();
                tokio::spawn(async move {
                    let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
                    loop {
                        tick.tick().await;
                        if let Err(err) = tick_db.push().await {
                            tracing::warn!(error = %err, "turso remote push failed");
                        }
                        if let Err(err) = tick_db.pull().await {
                            tracing::warn!(error = %err, "turso remote pull failed");
                        }
                    }
                });
            }
            let mut conns = Vec::with_capacity(pool_size);
            let mut mvcc = false;
            for i in 0..pool_size {
                let conn = sdb
                    .connect()
                    .await
                    .map_err(|e| TursoError::Connection(format!("open connection: {e}")))?;
                let enabled = configure_connection(&conn, true).await;
                if i == 0 {
                    mvcc = enabled;
                }
                conns.push(Arc::new(Mutex::new(conn)));
            }
            (DbHandle::Sync(sdb), conns, mvcc)
        } else {
            let mut builder = Builder::new_local(path);
            // VACUUM is experimental in Turso 0.7; only enable it on demand
            // (the doktype `db:vacuum` task sets this).
            if std::env::var("DOKTYPE_DB_EXPERIMENTAL_VACUUM").as_deref() == Ok("1") {
                builder = builder.experimental_vacuum(true);
            }
            let db = Arc::new(
                builder
                    .build()
                    .await
                    .map_err(|e| TursoError::Connection(e.to_string()))?,
            );
            let mut conns = Vec::with_capacity(pool_size);
            let mut mvcc = false;
            for i in 0..pool_size {
                let conn = db
                    .connect()
                    .map_err(|e| TursoError::Connection(format!("open connection: {e}")))?;
                let enabled = configure_connection(&conn, true).await;
                if i == 0 {
                    mvcc = enabled;
                    if !enabled {
                        tracing::warn!(
                            "Turso MVCC journal mode unavailable; falling back to WAL serialized writes"
                        );
                    }
                }
                conns.push(Arc::new(Mutex::new(conn)));
            }
            (DbHandle::Local(db), conns, mvcc)
        };

        let pool = Arc::new(Pool {
            db: handle.clone(),
            free: BlockingMutex::new(conns),
            permits: Arc::new(Semaphore::new(pool_size)),
            mvcc,
        });

        Ok(Self {
            db_path: path.to_string(),
            db: handle,
            pool,
            schema_cache: Arc::new(RwLock::new(HashMap::new())),
            mvcc,
        })
    }

    /// In-memory database (shared by all pooled connections of this instance).
    pub async fn connect_memory() -> Result<Self, TursoError> {
        Self::connect_with_pool(":memory:", 4).await
    }

    pub fn database_path(&self) -> &str {
        &self.db_path
    }

    pub fn is_mvcc(&self) -> bool {
        self.mvcc
    }

    /// The underlying local database, when running purely local (remote
    /// synced replicas have no single local handle to hand out).
    pub fn database(&self) -> Option<&Database> {
        match &self.db {
            DbHandle::Local(db) => Some(db),
            DbHandle::Sync(_) => None,
        }
    }

    /// Flush dirty pages of an arbitrary pooled connection to the WAL.
    pub async fn cacheflush(&self) -> Result<(), TursoError> {
        let pooled = self.pool.acquire().await?;
        let conn = pooled.lock().await;
        conn.cacheflush()
            .map_err(|e| TursoError::Query(format!("cacheflush failed: {e}")))?;
        Ok(())
    }

    /// Current journal mode ("mvcc" or "wal").
    pub async fn journal_mode(&self) -> Result<String, TursoError> {
        let pooled = self.pool.acquire().await?;
        let conn = pooled.lock().await;
        let mut rows = conn
            .query("PRAGMA journal_mode", ())
            .await
            .map_err(|e| TursoError::Query(e.to_string()))?;
        let mut mode = String::from("unknown");
        while let Some(row) = rows
            .next()
            .await
            .map_err(|e| TursoError::Query(e.to_string()))?
        {
            if let Ok(Value::Text(s)) = row.get_value(0) {
                mode = s;
                break;
            }
        }
        drop(rows);
        Ok(mode)
    }

    pub(crate) fn invalidate_schema_if_ddl(&self, sql: &str) {
        if is_ddl(sql) {
            self.schema_cache.write().unwrap().clear();
        }
    }

    async fn ensure_schema(&self, table: &str) -> Result<(), TursoError> {
        if self.schema_cache.read().unwrap().contains_key(table) {
            return Ok(());
        }

        let pooled = self.pool.acquire().await?;
        let conn = pooled.lock().await;
        let columns = load_table_columns(&conn, table).await?;
        drop(conn);
        drop(pooled);

        self.store_schema(table, columns);
        Ok(())
    }

    /// Same as `ensure_schema`, but reuses a connection we already hold
    /// (used inside transactions so a small pool cannot deadlock).
    async fn ensure_schema_on(&self, conn: &Connection, table: &str) -> Result<(), TursoError> {
        if self.schema_cache.read().unwrap().contains_key(table) {
            return Ok(());
        }
        let columns = load_table_columns(conn, table).await?;
        self.store_schema(table, columns);
        Ok(())
    }

    fn store_schema(&self, table: &str, columns: HashMap<String, ColumnType>) {
        self.schema_cache
            .write()
            .unwrap()
            .insert(table.to_string(), columns);
    }

    fn schema_snapshot(&self, tables: &[String]) -> HashMap<String, HashMap<String, ColumnType>> {
        let cache = self.schema_cache.read().unwrap();
        tables
            .iter()
            .filter_map(|t| cache.get(t).map(|cols| (t.clone(), cols.clone())))
            .collect()
    }

    async fn fetch(&self, stmt: &Statement) -> Result<Vec<QueryResult>, DbErr> {
        let (sql, params) = statement_to_sql(stmt);
        let tables = extract_table_names(&sql);

        for table in &tables {
            self.ensure_schema(table).await.map_err(DbErr::from)?;
        }
        let schema = self.schema_snapshot(&tables);

        let pooled = self.pool.acquire().await.map_err(DbErr::from)?;
        let conn = pooled.lock().await;

        let mut prepared = conn.prepare(&sql).await.map_err(db_err)?;
        let column_names: Vec<String> = prepared
            .columns()
            .iter()
            .map(|c| strip_identifier_quotes(c.name()))
            .collect();

        let mut rows = if params.is_empty() {
            prepared.query(()).await.map_err(db_err)?
        } else {
            prepared.query(params).await.map_err(db_err)?
        };

        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(db_err)? {
            let proxy =
                row_to_proxy_row(&row, &column_names, &tables, &schema).map_err(DbErr::Custom)?;
            out.push(QueryResult::from(proxy));
        }
        drop(rows);
        drop(prepared);
        drop(conn);
        drop(pooled);

        Ok(out)
    }

    async fn execute_stmt(
        &self,
        sql: &str,
        params: Vec<Value>,
        flush: bool,
    ) -> Result<ExecResult, DbErr> {
        self.invalidate_schema_if_ddl(sql);

        let pooled = self.pool.acquire().await.map_err(DbErr::from)?;
        let conn = pooled.lock().await;

        let affected = if params.is_empty() {
            conn.execute(sql, ()).await.map_err(db_err)?
        } else {
            conn.execute(sql, params).await.map_err(db_err)?
        };
        let last_id = conn.last_insert_rowid() as u64;

        if flush {
            let _ = conn.cacheflush();
        }
        drop(conn);
        drop(pooled);

        Ok(ExecResult::from(ProxyExecResult::new(last_id, affected)))
    }
}

#[async_trait]
impl ConnectionTrait for TursoConnection {
    fn get_database_backend(&self) -> DbBackend {
        DbBackend::Sqlite
    }

    async fn execute_raw(&self, stmt: Statement) -> Result<ExecResult, DbErr> {
        let (sql, params) = statement_to_sql(&stmt);
        self.execute_stmt(&sql, params, true).await
    }

    async fn execute_unprepared(&self, sql: &str) -> Result<ExecResult, DbErr> {
        self.execute_stmt(sql, Vec::new(), true).await
    }

    async fn query_one_raw(&self, stmt: Statement) -> Result<Option<QueryResult>, DbErr> {
        Ok(self.fetch(&stmt).await?.into_iter().next())
    }

    async fn query_all_raw(&self, stmt: Statement) -> Result<Vec<QueryResult>, DbErr> {
        self.fetch(&stmt).await
    }
}

/// Explicit transaction. Pins one pooled connection until commit/rollback.
pub struct TursoTransaction {
    owner: TursoConnection,
    conn: Option<Arc<PooledConn>>,
    savepoint: Option<String>,
    done: bool,
}

impl TursoTransaction {
    async fn exec(&self, sql: &str, params: Vec<Value>) -> Result<(u64, u64), DbErr> {
        self.owner.invalidate_schema_if_ddl(sql);
        let pooled = self
            .conn
            .as_ref()
            .ok_or_else(|| DbErr::Custom("transaction already finished".into()))?;
        let conn = pooled.lock().await;

        let affected = if params.is_empty() {
            conn.execute(sql, ()).await.map_err(db_err)?
        } else {
            conn.execute(sql, params).await.map_err(db_err)?
        };
        let last_id = conn.last_insert_rowid() as u64;
        Ok((last_id, affected))
    }

    async fn begin_savepoint(
        owner: &TursoConnection,
        conn: Arc<PooledConn>,
    ) -> Result<Self, DbErr> {
        let name = format!(
            "doktype_sp_{}",
            SAVEPOINT_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        {
            let guard = conn.lock().await;
            guard
                .execute(&format!("SAVEPOINT \"{name}\""), ())
                .await
                .map_err(db_err)?;
        }
        Ok(Self {
            owner: owner.clone(),
            conn: Some(conn),
            savepoint: Some(name),
            done: false,
        })
    }
}

impl Drop for TursoTransaction {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let Some(conn) = self.conn.take() else {
            return;
        };
        let savepoint = self.savepoint.clone();

        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    let guard = conn.lock().await;
                    match savepoint {
                        Some(sp) => {
                            let _ = guard
                                .execute(&format!("ROLLBACK TO SAVEPOINT \"{sp}\""), ())
                                .await;
                            let _ = guard
                                .execute(&format!("RELEASE SAVEPOINT \"{sp}\""), ())
                                .await;
                        }
                        None => {
                            let _ = guard.execute("ROLLBACK", ()).await;
                        }
                    }
                });
            }
            Err(_) => {
                // No runtime to finish the rollback. Never return a connection
                // with an open transaction to the pool: discard it (or leak it
                // if a nested transaction still shares it).
                match Arc::try_unwrap(conn) {
                    Ok(pooled) => pooled.discard(),
                    Err(arc) => std::mem::forget(arc),
                }
            }
        }
    }
}

#[async_trait]
impl ConnectionTrait for TursoTransaction {
    fn get_database_backend(&self) -> DbBackend {
        DbBackend::Sqlite
    }

    async fn execute_raw(&self, stmt: Statement) -> Result<ExecResult, DbErr> {
        let (sql, params) = statement_to_sql(&stmt);
        let (last_id, affected) = self.exec(&sql, params).await?;
        Ok(ExecResult::from(ProxyExecResult::new(last_id, affected)))
    }

    async fn execute_unprepared(&self, sql: &str) -> Result<ExecResult, DbErr> {
        let (last_id, affected) = self.exec(sql, Vec::new()).await?;
        Ok(ExecResult::from(ProxyExecResult::new(last_id, affected)))
    }

    async fn query_one_raw(&self, stmt: Statement) -> Result<Option<QueryResult>, DbErr> {
        Ok(self.query_all_raw(stmt).await?.into_iter().next())
    }

    async fn query_all_raw(&self, stmt: Statement) -> Result<Vec<QueryResult>, DbErr> {
        let pooled = self
            .conn
            .as_ref()
            .ok_or_else(|| DbErr::Custom("transaction already finished".into()))?;

        let (sql, params) = statement_to_sql(&stmt);
        let tables = extract_table_names(&sql);

        let conn = pooled.lock().await;
        for table in &tables {
            self.owner
                .ensure_schema_on(&conn, table)
                .await
                .map_err(DbErr::from)?;
        }
        let schema = self.owner.schema_snapshot(&tables);

        let mut prepared = conn.prepare(&sql).await.map_err(db_err)?;
        let column_names: Vec<String> = prepared
            .columns()
            .iter()
            .map(|c| strip_identifier_quotes(c.name()))
            .collect();

        let mut rows = if params.is_empty() {
            prepared.query(()).await.map_err(db_err)?
        } else {
            prepared.query(params).await.map_err(db_err)?
        };

        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(db_err)? {
            let proxy =
                row_to_proxy_row(&row, &column_names, &tables, &schema).map_err(DbErr::Custom)?;
            out.push(QueryResult::from(proxy));
        }
        Ok(out)
    }
}

#[async_trait]
impl TransactionSession for TursoTransaction {
    async fn commit(mut self) -> Result<(), DbErr> {
        self.done = true;
        let Some(pooled) = self.conn.take() else {
            return Ok(());
        };

        let guard = pooled.lock().await;
        let ok = match &self.savepoint {
            Some(sp) => guard
                .execute(&format!("RELEASE SAVEPOINT \"{sp}\""), ())
                .await
                .map(|_| ())
                .map_err(db_err),
            None => {
                let result = guard
                    .execute("COMMIT", ())
                    .await
                    .map(|_| ())
                    .map_err(db_err);
                if result.is_ok() {
                    let _ = guard.cacheflush();
                }
                result
            }
        };

        if ok.is_err() {
            // Never hand a connection with an open transaction back to the pool.
            if let Some(sp) = &self.savepoint {
                let _ = guard
                    .execute(&format!("ROLLBACK TO SAVEPOINT \"{sp}\""), ())
                    .await;
                let _ = guard
                    .execute(&format!("RELEASE SAVEPOINT \"{sp}\""), ())
                    .await;
            } else {
                let _ = guard.execute("ROLLBACK", ()).await;
            }
        }
        ok
    }

    async fn rollback(mut self) -> Result<(), DbErr> {
        self.done = true;
        let Some(pooled) = self.conn.take() else {
            return Ok(());
        };

        let guard = pooled.lock().await;
        match &self.savepoint {
            Some(sp) => {
                guard
                    .execute(&format!("ROLLBACK TO SAVEPOINT \"{sp}\""), ())
                    .await
                    .map_err(db_err)?;
                guard
                    .execute(&format!("RELEASE SAVEPOINT \"{sp}\""), ())
                    .await
                    .map_err(db_err)?;
            }
            None => {
                guard.execute("ROLLBACK", ()).await.map_err(db_err)?;
            }
        }
        Ok(())
    }
}

#[async_trait]
impl TransactionTrait for TursoConnection {
    type Transaction = TursoTransaction;

    async fn begin(&self) -> Result<Self::Transaction, DbErr> {
        let pooled = self.pool.acquire().await.map_err(DbErr::from)?;

        {
            let guard = pooled.lock().await;
            if !guard.is_autocommit().unwrap_or(true) {
                let _ = guard.execute("ROLLBACK", ()).await;
            }

            let attempts: &[&str] = if self.mvcc {
                &["BEGIN CONCURRENT", "BEGIN IMMEDIATE"]
            } else {
                &["BEGIN IMMEDIATE"]
            };

            let mut last_error = None;
            for sql in attempts {
                match guard.execute(sql, ()).await {
                    Ok(_) => {
                        last_error = None;
                        break;
                    }
                    Err(e) => {
                        let _ = guard.execute("ROLLBACK", ()).await;
                        last_error = Some(e);
                    }
                }
            }
            if let Some(e) = last_error {
                return Err(db_err(e));
            }
        }

        Ok(TursoTransaction {
            owner: self.clone(),
            conn: Some(Arc::new(pooled)),
            savepoint: None,
            done: false,
        })
    }

    async fn begin_with_config(
        &self,
        _isolation_level: Option<IsolationLevel>,
        _access_mode: Option<AccessMode>,
    ) -> Result<Self::Transaction, DbErr> {
        self.begin().await
    }

    async fn begin_with_options(
        &self,
        _options: TransactionOptions,
    ) -> Result<Self::Transaction, DbErr> {
        self.begin().await
    }

    async fn transaction<F, T, E>(&self, callback: F) -> Result<T, TransactionError<E>>
    where
        F: for<'c> FnOnce(
                &'c Self::Transaction,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<T, E>> + Send + 'c>,
            > + Send,
        T: Send,
        E: std::fmt::Display + std::fmt::Debug + Send,
    {
        let txn = self.begin().await.map_err(TransactionError::Connection)?;
        match callback(&txn).await {
            Ok(value) => {
                txn.commit().await.map_err(TransactionError::Connection)?;
                Ok(value)
            }
            Err(err) => {
                let _ = txn.rollback().await;
                Err(TransactionError::Transaction(err))
            }
        }
    }

    async fn transaction_with_config<F, T, E>(
        &self,
        callback: F,
        _isolation_level: Option<IsolationLevel>,
        _access_mode: Option<AccessMode>,
    ) -> Result<T, TransactionError<E>>
    where
        F: for<'c> FnOnce(
                &'c Self::Transaction,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<T, E>> + Send + 'c>,
            > + Send,
        T: Send,
        E: std::fmt::Display + std::fmt::Debug + Send,
    {
        self.transaction(callback).await
    }
}

#[async_trait]
impl TransactionTrait for TursoTransaction {
    type Transaction = TursoTransaction;

    async fn begin(&self) -> Result<Self::Transaction, DbErr> {
        let conn = self
            .conn
            .as_ref()
            .ok_or_else(|| DbErr::Custom("cannot nest a finished transaction".into()))?
            .clone();
        TursoTransaction::begin_savepoint(&self.owner, conn).await
    }

    async fn begin_with_config(
        &self,
        _isolation_level: Option<IsolationLevel>,
        _access_mode: Option<AccessMode>,
    ) -> Result<Self::Transaction, DbErr> {
        self.begin().await
    }

    async fn begin_with_options(
        &self,
        _options: TransactionOptions,
    ) -> Result<Self::Transaction, DbErr> {
        self.begin().await
    }

    async fn transaction<F, T, E>(&self, callback: F) -> Result<T, TransactionError<E>>
    where
        F: for<'c> FnOnce(
                &'c Self::Transaction,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<T, E>> + Send + 'c>,
            > + Send,
        T: Send,
        E: std::fmt::Display + std::fmt::Debug + Send,
    {
        let txn = self.begin().await.map_err(TransactionError::Connection)?;
        match callback(&txn).await {
            Ok(value) => {
                txn.commit().await.map_err(TransactionError::Connection)?;
                Ok(value)
            }
            Err(err) => {
                let _ = txn.rollback().await;
                Err(TransactionError::Transaction(err))
            }
        }
    }

    async fn transaction_with_config<F, T, E>(
        &self,
        callback: F,
        _isolation_level: Option<IsolationLevel>,
        _access_mode: Option<AccessMode>,
    ) -> Result<T, TransactionError<E>>
    where
        F: for<'c> FnOnce(
                &'c Self::Transaction,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<T, E>> + Send + 'c>,
            > + Send,
        T: Send,
        E: std::fmt::Display + std::fmt::Debug + Send,
    {
        self.transaction(callback).await
    }
}

async fn configure_connection(conn: &Connection, want_mvcc: bool) -> bool {
    let _ = conn.busy_timeout(Duration::from_secs(5));
    if !want_mvcc {
        return false;
    }

    for mode in ["mvcc", "experimental_mvcc"] {
        let sql = format!("PRAGMA journal_mode = '{mode}'");
        let mut rows = match conn.query(&sql, ()).await {
            Ok(rows) => rows,
            Err(_) => continue,
        };
        let mut achieved = None;
        while let Ok(Some(row)) = rows.next().await {
            if let Ok(Value::Text(mode)) = row.get_value(0) {
                achieved = Some(mode);
            }
        }
        drop(rows);
        if let Some(mode) = achieved {
            if mode.eq_ignore_ascii_case("mvcc") {
                return true;
            }
        }
    }
    false
}

fn db_err(err: impl std::fmt::Display) -> DbErr {
    DbErr::Custom(err.to_string())
}

async fn load_table_columns(
    conn: &Connection,
    table: &str,
) -> Result<HashMap<String, ColumnType>, TursoError> {
    let pragma = format!("PRAGMA table_info({})", quote_identifier(table));
    let mut prepared = conn
        .prepare(&pragma)
        .await
        .map_err(|e| TursoError::Query(format!("schema for {table}: {e}")))?;
    let mut rows = prepared
        .query(())
        .await
        .map_err(|e| TursoError::Query(format!("schema for {table}: {e}")))?;

    let mut columns = HashMap::new();
    while let Some(row) = rows
        .next()
        .await
        .map_err(|e| TursoError::Query(e.to_string()))?
    {
        let name = row.get_value(1).ok();
        let decl = row.get_value(2).ok();
        if let (Some(Value::Text(name)), Some(Value::Text(decl))) = (name, decl) {
            columns.insert(name, ColumnType::from_sqlite_decl(&decl));
        }
    }
    Ok(columns)
}

fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn is_ddl(sql: &str) -> bool {
    let head: String = sql
        .trim_start()
        .chars()
        .take(16)
        .collect::<String>()
        .to_ascii_uppercase();
    ["CREATE", "ALTER", "DROP", "RENAME", "REINDEX", "VACUUM"]
        .iter()
        .any(|kw| head.starts_with(kw))
}

fn strip_identifier_quotes(name: &str) -> String {
    let bytes = name.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"')
            || (first == b'`' && last == b'`')
            || (first == b'[' && last == b']')
        {
            return name[1..name.len() - 1].to_string();
        }
    }
    name.to_string()
}

fn is_word_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn skip_quoted(bytes: &[u8], mut i: usize, quote: u8) -> usize {
    i += 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            if i + 1 < bytes.len() && bytes[i + 1] == quote {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    i
}

fn read_identifier(sql: &str, mut i: usize) -> (String, usize) {
    let bytes = sql.as_bytes();
    let mut name = String::new();

    loop {
        if i >= bytes.len() {
            break;
        }
        let b = bytes[i];
        match b {
            b'"' | b'`' | b'\'' => {
                let close = skip_quoted(bytes, i, b);
                name = sql[i + 1..close.saturating_sub(1)].replace(
                    &format!("{}{}", b as char, b as char),
                    &(b as char).to_string(),
                );
                i = close;
            }
            b'[' => {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] != b']' {
                    j += 1;
                }
                name = sql[i + 1..j].to_string();
                i = (j + 1).min(bytes.len());
            }
            _ if is_word_start(b) => {
                let start = i;
                while i < bytes.len() && is_word(bytes[i]) {
                    i += 1;
                }
                name = sql[start..i].to_string();
            }
            _ => break,
        }

        // schema.table -> keep the last segment
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            continue;
        }
        break;
    }

    (name, i)
}

/// Extract table names referenced after FROM/JOIN (quote aware, skips
/// subqueries and string literals). Used only to load column type hints.
pub(crate) fn extract_table_names(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let mut tables = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' | b'`' => {
                i = skip_quoted(bytes, i, bytes[i]);
                continue;
            }
            b'-' if i + 1 < bytes.len() && bytes[i + 1] == b'-' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
            _ => {}
        }

        if !is_word_start(bytes[i]) {
            i += 1;
            continue;
        }

        let start = i;
        while i < bytes.len() && is_word(bytes[i]) {
            i += 1;
        }
        let keyword = &sql[start..i];
        if !keyword.eq_ignore_ascii_case("FROM") && !keyword.eq_ignore_ascii_case("JOIN") {
            continue;
        }

        loop {
            while i < bytes.len() && (bytes[i] as char).is_whitespace() {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] == b'(' {
                break;
            }
            let (name, next) = read_identifier(sql, i);
            i = next;
            if !name.is_empty() {
                tables.push(name);
            }
            let after = i;
            while i < bytes.len() && (bytes[i] as char).is_whitespace() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b',' {
                i += 1;
                continue;
            }
            i = after;
            break;
        }
    }

    tables
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_quoted_tables() {
        assert_eq!(
            extract_table_names(r#"SELECT * FROM "tabSales Invoice" WHERE name = 'FROM x'"#),
            vec!["tabSales Invoice"]
        );
        assert_eq!(
            extract_table_names(
                r#"SELECT * FROM (SELECT * FROM "a") AS "sub" JOIN "b" ON "b"."x" = "sub"."x""#
            ),
            vec!["a", "b"]
        );
        assert_eq!(
            extract_table_names(r#"SELECT "x" FROM "main"."users" WHERE "id" = $1"#),
            vec!["users"]
        );
    }

    #[test]
    fn detects_ddl_and_strips_quotes() {
        assert!(is_ddl("  create table x (id integer)"));
        assert!(is_ddl("ALTER TABLE x ADD COLUMN y TEXT"));
        assert!(!is_ddl("INSERT INTO x VALUES (1)"));
        assert_eq!(strip_identifier_quotes("\"name\""), "name");
        assert_eq!(strip_identifier_quotes("name"), "name");
    }
}
