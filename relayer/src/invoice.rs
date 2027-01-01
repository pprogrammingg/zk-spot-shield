use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use uuid::Uuid;

pub const INVOICE_TTL_SECONDS: u64 = 15 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invoice {
    pub id: String,
    pub amount: u64,
    pub mint: [u8; 32],
    pub created_at: u64,
    pub expires_at: u64,
}

impl Invoice {
    pub fn is_expired(&self) -> Result<bool, LedgerError> {
        Ok(unix_now()? >= self.expires_at)
    }
}

#[derive(Clone)]
pub struct InvoiceLedger {
    connection: Arc<Mutex<Connection>>,
}

#[derive(Debug)]
pub enum LedgerError {
    Database(String),
    Missing,
    Expired,
    AlreadyPaid,
    NullifierAlreadyPaid,
}

impl InvoiceLedger {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, LedgerError> {
        if let Some(parent) = path.as_ref().parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| LedgerError::Database(format!("create DB directory: {e}")))?;
        }
        let connection = Connection::open(path)
            .map_err(|e| LedgerError::Database(format!("open invoice DB: {e}")))?;
        Self::from_connection(connection)
    }

    pub fn in_memory() -> Result<Self, LedgerError> {
        let connection = Connection::open_in_memory()
            .map_err(|e| LedgerError::Database(format!("open in-memory invoice DB: {e}")))?;
        Self::from_connection(connection)
    }

    fn from_connection(connection: Connection) -> Result<Self, LedgerError> {
        connection
            .execute_batch(
                "PRAGMA foreign_keys = ON;
                 PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = FULL;
                 CREATE TABLE IF NOT EXISTS invoices (
                     invoice_id TEXT PRIMARY KEY,
                     amount TEXT NOT NULL,
                     mint BLOB NOT NULL CHECK(length(mint) = 32),
                     created_at INTEGER NOT NULL,
                     expires_at INTEGER NOT NULL,
                     signature TEXT UNIQUE,
                     nullifier BLOB UNIQUE CHECK(nullifier IS NULL OR length(nullifier) = 32)
                 );",
            )
            .map_err(|e| LedgerError::Database(format!("initialize invoice DB: {e}")))?;
        Ok(Self {
            connection: Arc::new(Mutex::new(connection)),
        })
    }

    pub fn issue(&self, amount: u64, mint: [u8; 32]) -> Result<Invoice, LedgerError> {
        let created_at = unix_now()?;
        let expires_at = created_at.saturating_add(INVOICE_TTL_SECONDS);
        let connection = self.lock()?;
        for _ in 0..3 {
            let id = Uuid::new_v4().simple().to_string();
            match connection.execute(
                "INSERT INTO invoices (invoice_id, amount, mint, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    id,
                    amount.to_string(),
                    mint.as_slice(),
                    created_at as i64,
                    expires_at as i64
                ],
            ) {
                Ok(_) => {
                    return Ok(Invoice {
                        id,
                        amount,
                        mint,
                        created_at,
                        expires_at,
                    });
                }
                Err(e)
                    if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) =>
                {
                    continue;
                }
                Err(e) => {
                    return Err(LedgerError::Database(format!("issue invoice: {e}")));
                }
            }
        }
        Err(LedgerError::Database(
            "could not allocate a unique invoice ID".into(),
        ))
    }

    pub fn get(&self, id: &str) -> Result<Invoice, LedgerError> {
        let connection = self.lock()?;
        connection
            .query_row(
                "SELECT invoice_id, amount, mint, created_at, expires_at
                 FROM invoices WHERE invoice_id = ?1",
                [id],
                row_to_invoice,
            )
            .optional()
            .map_err(|e| LedgerError::Database(format!("read invoice: {e}")))?
            .ok_or(LedgerError::Missing)
    }

    pub fn is_paid(&self, nullifier: &[u8; 32]) -> Result<bool, LedgerError> {
        let connection = self.lock()?;
        let paid = connection
            .query_row(
                "SELECT 1 FROM invoices WHERE nullifier = ?1",
                [nullifier.as_slice()],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| LedgerError::Database(format!("read payment receipt: {e}")))?;
        Ok(paid.is_some())
    }

    pub fn is_invoice_paid(&self, id: &str) -> Result<bool, LedgerError> {
        let connection = self.lock()?;
        let paid = connection
            .query_row(
                "SELECT 1 FROM invoices
                 WHERE invoice_id = ?1 AND signature IS NOT NULL AND nullifier IS NOT NULL",
                [id],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| LedgerError::Database(format!("read invoice receipt: {e}")))?;
        Ok(paid.is_some())
    }

    pub fn receipt(&self, id: &str) -> Result<Option<(String, [u8; 32])>, LedgerError> {
        let connection = self.lock()?;
        let receipt = connection
            .query_row(
                "SELECT signature, nullifier FROM invoices
                 WHERE invoice_id = ?1 AND signature IS NOT NULL AND nullifier IS NOT NULL",
                [id],
                |row| {
                    let signature = row.get(0)?;
                    let nullifier: Vec<u8> = row.get(1)?;
                    let nullifier = nullifier.try_into().map_err(|_| {
                        rusqlite::Error::InvalidColumnType(
                            1,
                            "nullifier".into(),
                            rusqlite::types::Type::Blob,
                        )
                    })?;
                    Ok((signature, nullifier))
                },
            )
            .optional()
            .map_err(|e| LedgerError::Database(format!("read invoice receipt: {e}")))?;
        Ok(receipt)
    }

    pub fn fulfill(
        &self,
        invoice: &Invoice,
        signature: &str,
        nullifier: &[u8; 32],
    ) -> Result<bool, LedgerError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| LedgerError::Database(format!("begin invoice fulfillment: {e}")))?;
        let current = transaction
            .query_row(
                "SELECT signature, nullifier, expires_at FROM invoices WHERE invoice_id = ?1",
                [&invoice.id],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<Vec<u8>>>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| LedgerError::Database(format!("read invoice fulfillment: {e}")))?
            .ok_or(LedgerError::Missing)?;

        if let (Some(existing_signature), Some(existing_nullifier)) = (&current.0, &current.1) {
            if existing_signature == signature && existing_nullifier.as_slice() == nullifier {
                transaction
                    .commit()
                    .map_err(|e| LedgerError::Database(format!("commit invoice retry: {e}")))?;
                return Ok(true);
            }
            return Err(LedgerError::AlreadyPaid);
        }
        if unix_now()? >= current.2 as u64 {
            return Err(LedgerError::Expired);
        }

        let reused = transaction
            .query_row(
                "SELECT 1 FROM invoices WHERE nullifier = ?1 AND invoice_id != ?2",
                params![nullifier.as_slice(), invoice.id],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| LedgerError::Database(format!("check nullifier replay: {e}")))?;
        if reused.is_some() {
            return Err(LedgerError::NullifierAlreadyPaid);
        }

        transaction
            .execute(
                "UPDATE invoices SET signature = ?1, nullifier = ?2
                 WHERE invoice_id = ?3 AND signature IS NULL AND nullifier IS NULL",
                params![signature, nullifier.as_slice(), invoice.id],
            )
            .map_err(|e| LedgerError::Database(format!("record invoice fulfillment: {e}")))?;
        transaction
            .commit()
            .map_err(|e| LedgerError::Database(format!("commit invoice fulfillment: {e}")))?;
        Ok(false)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, LedgerError> {
        self.connection
            .lock()
            .map_err(|_| LedgerError::Database("invoice DB lock poisoned".into()))
    }

    #[cfg(test)]
    pub(crate) fn expire_for_test(&self, id: &str) -> Result<(), LedgerError> {
        self.lock()?
            .execute(
                "UPDATE invoices SET expires_at = 0 WHERE invoice_id = ?1",
                [id],
            )
            .map_err(|e| LedgerError::Database(format!("expire test invoice: {e}")))?;
        Ok(())
    }
}

fn row_to_invoice(row: &rusqlite::Row<'_>) -> rusqlite::Result<Invoice> {
    let amount: String = row.get(1)?;
    let mint: Vec<u8> = row.get(2)?;
    let created_at: i64 = row.get(3)?;
    let expires_at: i64 = row.get(4)?;
    let mint: [u8; 32] = mint.try_into().map_err(|_| {
        rusqlite::Error::InvalidColumnType(2, "mint".into(), rusqlite::types::Type::Blob)
    })?;
    Ok(Invoice {
        id: row.get(0)?,
        amount: amount.parse().map_err(|_| {
            rusqlite::Error::InvalidColumnType(1, "amount".into(), rusqlite::types::Type::Text)
        })?,
        mint,
        created_at: created_at.max(0) as u64,
        expires_at: expires_at.max(0) as u64,
    })
}

fn unix_now() -> Result<u64, LedgerError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|e| LedgerError::Database(format!("system clock before Unix epoch: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invoices_are_unique_bound_to_quotes_and_durable() {
        let path = std::env::temp_dir().join(format!("zkss-invoices-{}.sqlite", Uuid::new_v4()));
        let ledger = InvoiceLedger::open(&path).expect("open");
        let invoice = ledger.issue(100, [3; 32]).expect("issue");
        let other = ledger.issue(100, [3; 32]).expect("issue another");
        assert_ne!(invoice.id, other.id);
        assert_eq!(ledger.get(&invoice.id).expect("read"), invoice);
        assert!(!ledger.is_paid(&[1; 32]).expect("unpaid"));

        ledger
            .fulfill(&invoice, "signature-1", &[1; 32])
            .expect("fulfill");
        assert!(ledger.is_paid(&[1; 32]).expect("paid"));
        drop(ledger);

        let reopened = InvoiceLedger::open(&path).expect("reopen");
        assert_eq!(reopened.get(&invoice.id).expect("durable"), invoice);
        assert!(reopened
            .is_invoice_paid(&invoice.id)
            .expect("durable receipt"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn fulfillment_is_idempotent_but_rejects_reuse() {
        let ledger = InvoiceLedger::in_memory().expect("db");
        let invoice = ledger.issue(100, [3; 32]).expect("issue");
        assert!(!ledger
            .fulfill(&invoice, "signature-1", &[1; 32])
            .expect("first"));
        ledger.expire_for_test(&invoice.id).expect("expire invoice");
        assert!(ledger
            .fulfill(&invoice, "signature-1", &[1; 32])
            .expect("retry after expiry"));
        assert!(matches!(
            ledger.fulfill(&invoice, "signature-2", &[1; 32]),
            Err(LedgerError::AlreadyPaid)
        ));

        let second = ledger.issue(100, [3; 32]).expect("issue second");
        assert!(matches!(
            ledger.fulfill(&second, "signature-1", &[1; 32]),
            Err(LedgerError::NullifierAlreadyPaid)
        ));
    }
}
