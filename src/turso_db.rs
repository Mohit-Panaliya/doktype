use std::sync::Arc;

use loco_rs::prelude::Result;
use sea_orm::TransactionTrait;
use sea_orm_turso::{TursoConnection, TursoTransaction};

pub const DEFAULT_DB_PATH: &str = "data/doktype.db";

/// Process-wide handle to the Turso (SQLite + MVCC) database that stores all
/// DocType metadata and documents. Loco's own `ctx.db` remains the auth/user
/// database.
#[derive(Clone)]
pub struct TursoDb {
    conn: Arc<TursoConnection>,
}

impl TursoDb {
    pub async fn connect(path: Option<&str>) -> Result<Self> {
        let path = path
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                std::env::var("DOKTYPE_DB").unwrap_or_else(|_| DEFAULT_DB_PATH.to_string())
            });

        if path != ":memory:" {
            if let Some(parent) = std::path::Path::new(&path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .map_err(|err| loco_rs::Error::Message(err.to_string()))?;
                }
            }
        }

        // Each pooled Turso connection carries its own page cache (~0.5 MB
        // working set), so the default trades headroom for idle RSS: 4 is
        // enough for the Desk while 8 was measurable overhead on small VPSes.
        let pool = std::env::var("DOKTYPE_DB_POOL")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(4);

        let conn = if path == ":memory:" {
            TursoConnection::connect_memory().await
        } else {
            TursoConnection::connect_with_pool(&path, pool).await
        }
        .map_err(|err| loco_rs::Error::Message(err.to_string()))?;

        Ok(Self {
            conn: Arc::new(conn),
        })
    }

    pub fn connection(&self) -> &TursoConnection {
        &self.conn
    }

    pub fn clone_connection(&self) -> Arc<TursoConnection> {
        Arc::clone(&self.conn)
    }

    pub async fn begin(&self) -> Result<TursoTransaction> {
        self.conn
            .begin()
            .await
            .map_err(|err| loco_rs::Error::Message(err.to_string()))
    }

    pub async fn cacheflush(&self) -> Result<()> {
        self.conn
            .cacheflush()
            .await
            .map_err(|err| loco_rs::Error::Message(err.to_string()))
    }

    pub fn path(&self) -> String {
        self.conn.database_path().to_string()
    }
}
