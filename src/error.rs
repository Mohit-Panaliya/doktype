use sea_orm::DbErr;

/// Errors raised by the DocType engine. Controllers map these to HTTP statuses.
#[derive(Debug)]
pub enum EngineError {
    Validation(String),
    Permission(String),
    NotFound(String),
    Duplicate(String),
    /// Frappe `TimestampMismatchError` (a ValidationError, HTTP 417):
    /// the document was modified after the caller's copy was loaded.
    TimestampMismatch(String),
    /// Frappe `LinkExistsError` (also a ValidationError, HTTP 417):
    /// delete blocked because other documents link to this one.
    LinkExists(String),
    Db(DbErr),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineError::Validation(msg) => write!(f, "{msg}"),
            EngineError::Permission(msg) => write!(f, "{msg}"),
            EngineError::NotFound(msg) => write!(f, "{msg}"),
            EngineError::Duplicate(msg) => write!(f, "{msg}"),
            EngineError::TimestampMismatch(msg) => write!(f, "{msg}"),
            EngineError::LinkExists(msg) => write!(f, "{msg}"),
            EngineError::Db(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for EngineError {}

/// Turso surfaces duplicate primary keys as `UNIQUE constraint failed:
/// tabnote.name`; map that to a Frappe-style DuplicateEntryError instead of a
/// generic 500.
fn unique_violation(err: &DbErr) -> Option<String> {
    const MARKER: &str = "UNIQUE constraint failed: ";
    let text = err.to_string();
    let idx = text.find(MARKER)?;
    let tail: String = text[idx + MARKER.len()..]
        .split(['(', ')', '\n'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if tail.is_empty() {
        Some("Duplicate entry".to_string())
    } else {
        Some(format!("Duplicate entry: {tail} already exists"))
    }
}

impl From<DbErr> for EngineError {
    fn from(err: DbErr) -> Self {
        match unique_violation(&err) {
            Some(message) => EngineError::Duplicate(message),
            None => EngineError::Db(err),
        }
    }
}

impl EngineError {
    pub fn is_retryable(&self) -> bool {
        match self {
            EngineError::Db(err) => sea_orm_turso::is_retryable(err),
            _ => false,
        }
    }
}

pub type EngineResult<T> = Result<T, EngineError>;
