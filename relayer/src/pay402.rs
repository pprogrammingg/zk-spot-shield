//! HTTP 402 shielded payer (P1).
//!
//! Agent gets an invoice-specific `402` quote, settles it on-chain, then submits
//! the confirmed transaction signature. The guest binds the invoice ID in its journal.
//!
//! Default quote is the localnet fixture (100 / mint `[3u8; 32]`). Override per
//! request: `GET /402/resource?amount=&mint=0x…`. Process defaults:
//! `QUOTE_AMOUNT`, `QUOTE_MINT` (hex) — use vault mint A on Devnet.

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
pub type PayLedger = crate::invoice::InvoiceLedger;

/// Localnet happy-path fixture: spend 100 of mint `[3u8; 32]`.
pub const QUOTE_AMOUNT: u64 = 100;
pub const QUOTE_MINT: [u8; 32] = [3u8; 32];
pub const PAID_BODY: &str = "shielded-402-ok";

/// Public unlock ledger — keyed by Solana signature (base58), not a nullifier.
#[derive(Clone, Default)]
pub struct PublicPayLedger {
    inner: Arc<Mutex<HashSet<String>>>,
}

impl PublicPayLedger {
    pub async fn is_paid(&self, signature: &str) -> bool {
        self.inner.lock().await.contains(signature)
    }

    pub async fn mark_paid(&self, signature: String) {
        self.inner.lock().await.insert(signature);
    }
}

pub const PAID_PUBLIC_BODY: &str = "public-402-ok";

/// Default 402 price; each request creates a separate persisted invoice.
#[derive(Clone)]
pub struct QuoteSlot {
    inner: Arc<Mutex<(u64, [u8; 32])>>,
}

impl Default for QuoteSlot {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new((QUOTE_AMOUNT, QUOTE_MINT))),
        }
    }
}

impl QuoteSlot {
    /// `QUOTE_AMOUNT` (u64) and `QUOTE_MINT` (0x-hex 32 bytes). Missing → fixture.
    pub fn from_env() -> Self {
        let amount = std::env::var("QUOTE_AMOUNT")
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|n: &u64| *n > 0)
            .unwrap_or(QUOTE_AMOUNT);
        let mint = std::env::var("QUOTE_MINT")
            .ok()
            .and_then(|s| hex_decode_32(&s))
            .unwrap_or(QUOTE_MINT);
        Self {
            inner: Arc::new(Mutex::new((amount, mint))),
        }
    }

    pub async fn get(&self) -> (u64, [u8; 32]) {
        *self.inner.lock().await
    }

    pub async fn set(&self, amount: u64, mint: [u8; 32]) {
        *self.inner.lock().await = (amount, mint);
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PaymentQuote {
    pub amount: u64,
    pub mint_hex: String,
    /// Random 16-byte challenge in 0x-prefixed hex.
    pub invoice_id: String,
    /// Unix timestamp when this invoice expires.
    pub expires_at: u64,
    pub pay_via: &'static str,
    pub hint: &'static str,
    /// Demo: HTTP 402 is the product, not a wallet checkout.
    pub http_status: u16,
    pub unlock: &'static str,
    pub contrast: &'static str,
}

pub fn quote() -> PaymentQuote {
    quote_for(QUOTE_AMOUNT, QUOTE_MINT)
}

pub fn quote_for(amount: u64, mint: [u8; 32]) -> PaymentQuote {
    PaymentQuote {
        amount,
        mint_hex: hex_encode(&mint),
        invoice_id: String::new(),
        expires_at: 0,
        pay_via: "zk_spot_shield.settle_shielded_spot",
        hint: "POST /402/pay with invoice_id and the confirmed settle signature",
        http_status: 402,
        unlock: "nullifier — not a wallet",
        contrast: "machines settle a 402 invoice without a wallet on the receipt — x402 / Stripe MPP show a payer pubkey; fee payer is not the customer",
    }
}

pub fn quote_for_invoice(
    amount: u64,
    mint: [u8; 32],
    invoice_id: &str,
    expires_at: u64,
) -> PaymentQuote {
    let mut quote = quote_for(amount, mint);
    quote.invoice_id = format!("0x{invoice_id}");
    quote.expires_at = expires_at;
    quote
}

/// Stripe / 402 demo line. Fee payer signs; customer is the note.
pub const PUNCHLINE: &str = "machines settle a 402 invoice without a wallet on the receipt";

/// First 10 hex chars after `0x` (demo logs).
pub fn short_hex(bytes: &[u8]) -> String {
    let full = hex_encode(bytes);
    if full.len() > 12 {
        format!("{}…", &full[..12])
    } else {
        full
    }
}

pub fn quote_banner(amount: u64, mint: &[u8; 32]) -> String {
    format!(
        "\n—— 402 PAYMENT REQUIRED ————————————————\n  \
         merchant  zk-spot-shield\n  \
         price     {amount}  mint {}\n  \
         unlock    invoice-bound confirmed settle (nullifier)\n  \
         customer  private note — not a wallet, not the fee payer\n  \
         punch     {PUNCHLINE}\n  \
         next      POST /402/pay with invoice ID + confirmed signature\n\
         ————————————————————————————————————————",
        short_hex(mint)
    )
}

pub fn pay_banner(amount: u64, nullifier: &[u8; 32], signature: &str, invoice_id: &str) -> String {
    format!(
        "\n—— 402 PAID —————————————————————————————\n  \
         invoice   0x{invoice_id}\n  \
         receipt   nullifier {}\n  \
         full      {}\n  \
         amount    {amount}\n  \
         settle    {signature}\n  \
         wallets   none in this receipt\n  \
         fee payer signed the Solana tx — not the customer\n  \
         customer  the private note, identified only by the nullifier\n  \
         punch     {PUNCHLINE}\n  \
         resource  GET /402/resource?nullifier={}\n\
         ————————————————————————————————————————",
        short_hex(nullifier),
        hex_encode(nullifier),
        hex_encode(nullifier)
    )
}

pub fn delivered_banner(nullifier: &[u8; 32]) -> String {
    format!(
        "\n—— 402 RESOURCE DELIVERED ———————————————\n  \
         paid with nullifier {}\n  \
         body      {PAID_BODY}\n\
         ————————————————————————————————————————",
        short_hex(nullifier)
    )
}

pub fn listen_banner(addr: &str) -> String {
    format!(
        "\n—— 402 MERCHANT —————————————————————————\n  \
         listen    {addr}\n  \
         GET  /402/resource  → HTTP 402 quote\n  \
         POST /402/pay       → verify invoice-bound confirmed settle\n  \
         POST /402/pay-public → unlock=wallet (swap signature + payer)\n  \
         punch     {PUNCHLINE}\n  \
         shielded  fee payer signs; customer is the note (nullifier)\n  \
         public    payer pubkey is on the receipt\n\
         ————————————————————————————————————————"
    )
}

pub fn pay_public_banner(amount: u64, signature: &str, payer: &str) -> String {
    format!(
        "\n—— 402 PAID (public) ————————————————————\n  \
         unlock    wallet\n  \
         amount    {amount}\n  \
         payer     {payer}\n  \
         signature {signature}\n  \
         contrast  same quote as nullifier path — payer is visible\n  \
         resource  GET /402/resource?signature={signature}\n\
         ————————————————————————————————————————"
    )
}

pub fn delivered_public_banner(signature: &str) -> String {
    format!(
        "\n—— 402 RESOURCE DELIVERED (public) ——————\n  \
         paid with signature {signature}\n  \
         body      {PAID_PUBLIC_BODY}\n\
         ————————————————————————————————————————"
    )
}

pub fn receipt_lookup_banner(nullifier: &[u8; 32], paid: bool) -> String {
    if paid {
        return delivered_banner(nullifier);
    }
    format!(
        "\n—— 402 RECEIPT LOOKUP ———————————————————\n  \
         attempted {}\n  \
         ledger    not paid yet — still quoting\n  \
         wallets   not used for this lookup\n\
         ————————————————————————————————————————",
        hex_encode(nullifier)
    )
}

#[derive(Deserialize)]
pub struct PayRequest {
    /// Invoice challenge from the 402 quote (16-byte hex, optionally `0x` prefixed).
    pub invoice_id: String,
    /// Confirmed settle transaction signature.
    pub signature: String,
}

#[derive(Serialize)]
pub struct PayResponse {
    pub paid: bool,
    pub invoice_id: String,
    pub signature: String,
    pub nullifier_hex: String,
    pub amount: u64,
}

#[derive(Deserialize)]
pub struct PayPublicRequest {
    /// Solana tx signature (base58) that paid the quote publicly.
    pub signature: String,
    /// Payer pubkey (base58) — visible on the receipt.
    pub payer: String,
    /// Must match the outstanding quote amount.
    pub amount: u64,
}

#[derive(Serialize)]
pub struct PayPublicResponse {
    pub paid: bool,
    pub signature: String,
    pub payer: String,
    pub amount: u64,
}

#[derive(Debug)]
pub enum PayError {
    Amount,
    Mint,
    PublicSig,
    PublicPayer,
    InvoiceId,
    Signature,
    InvoiceMissing,
    InvoiceExpired,
    AlreadyPaid,
    NullifierAlreadyPaid,
    NotConfirmed,
    ChainUnavailable,
    InvalidSettle(String),
    Database(String),
}

impl PayError {
    pub fn status_msg(&self) -> (axum::http::StatusCode, String) {
        match self {
            PayError::Amount | PayError::Mint => (
                axum::http::StatusCode::PAYMENT_REQUIRED,
                "payment does not match quote".into(),
            ),
            PayError::PublicSig => (
                axum::http::StatusCode::BAD_REQUEST,
                "signature required".into(),
            ),
            PayError::PublicPayer => (
                axum::http::StatusCode::BAD_REQUEST,
                "payer pubkey required".into(),
            ),
            PayError::InvoiceId => (
                axum::http::StatusCode::BAD_REQUEST,
                "invoice_id must be a non-zero 16-byte hex value".into(),
            ),
            PayError::Signature => (
                axum::http::StatusCode::BAD_REQUEST,
                "confirmed settle signature required".into(),
            ),
            PayError::InvoiceMissing => (
                axum::http::StatusCode::NOT_FOUND,
                "invoice not found".into(),
            ),
            PayError::InvoiceExpired => (axum::http::StatusCode::GONE, "invoice expired".into()),
            PayError::AlreadyPaid | PayError::NullifierAlreadyPaid => (
                axum::http::StatusCode::CONFLICT,
                "invoice or nullifier already fulfilled".into(),
            ),
            PayError::NotConfirmed => (
                axum::http::StatusCode::PAYMENT_REQUIRED,
                "settle transaction is not confirmed".into(),
            ),
            PayError::ChainUnavailable | PayError::Database(_) => (
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "payment verification temporarily unavailable".into(),
            ),
            PayError::InvalidSettle(_) => (
                axum::http::StatusCode::PAYMENT_REQUIRED,
                "transaction is not a matching successful settle".into(),
            ),
        }
    }
}

pub fn parse_invoice_id(s: &str) -> Option<String> {
    let text = s
        .trim()
        .strip_prefix("0x")
        .or_else(|| s.trim().strip_prefix("0X"))
        .unwrap_or(s.trim());
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if text.bytes().all(|b| b == b'0') {
        return None;
    }
    Some(text.to_ascii_lowercase())
}

/// Demo accept: amount matches quote; signature + payer non-empty (no RPC verify).
pub fn accept_public_pay(req: &PayPublicRequest, quote_amount: u64) -> Result<(), PayError> {
    if req.signature.trim().is_empty() {
        return Err(PayError::PublicSig);
    }
    if req.payer.trim().is_empty() {
        return Err(PayError::PublicPayer);
    }
    if req.amount != quote_amount {
        return Err(PayError::Amount);
    }
    Ok(())
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::from("0x");
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

pub fn hex_decode_32(s: &str) -> Option<[u8; 32]> {
    let t = s.trim();
    let t = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    if t.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&t[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_pay_accepts_matching_amount() {
        let ok = PayPublicRequest {
            signature: "Sig111".into(),
            payer: "Payer111".into(),
            amount: QUOTE_AMOUNT,
        };
        assert!(accept_public_pay(&ok, QUOTE_AMOUNT).is_ok());
        assert!(matches!(accept_public_pay(&ok, 99), Err(PayError::Amount)));
        let empty = PayPublicRequest {
            signature: "".into(),
            payer: "Payer111".into(),
            amount: QUOTE_AMOUNT,
        };
        assert!(matches!(
            accept_public_pay(&empty, QUOTE_AMOUNT),
            Err(PayError::PublicSig)
        ));
    }

    #[test]
    fn demo_banners_are_402_not_wallet() {
        let mint = [0xab; 32];
        let nf = [0xcd; 32];
        let q = quote_banner(12, &mint);
        assert!(q.contains("402 PAYMENT REQUIRED"));
        assert!(q.contains("12"));
        assert!(q.contains("nullifier"));
        assert!(q.contains(PUNCHLINE));
        assert!(q.contains("not the fee payer"));
        let p = pay_banner(12, &nf, "settle-signature", "1234");
        assert!(p.contains("402 PAID"));
        assert!(p.contains("none in this receipt"));
        assert!(p.contains(&hex_encode(&nf)));
        assert!(!p.to_lowercase().contains("keypair"));
        let listen = listen_banner("127.0.0.1:8787");
        assert!(listen.contains("402 MERCHANT"));
        assert!(listen.contains("8787"));
        assert!(listen.contains(PUNCHLINE));
        let d = delivered_banner(&nf);
        assert!(d.contains("RESOURCE DELIVERED"));
        assert!(d.contains(PAID_BODY));
        let quote = quote_for(12, mint);
        assert_eq!(quote.http_status, 402);
        assert!(quote.unlock.contains("nullifier"));
        assert!(quote.contrast.contains("x402"));
        assert!(quote.contrast.contains(PUNCHLINE));
        let miss = receipt_lookup_banner(&nf, false);
        assert!(miss.contains("not paid yet"));
        assert!(miss.contains(&hex_encode(&nf)));
    }

    #[test]
    fn invoice_id_is_canonicalized_and_zero_is_rejected() {
        let id = "5a".repeat(16);
        assert_eq!(
            parse_invoice_id(&format!("0x{}", id.to_uppercase())),
            Some(id)
        );
        assert!(parse_invoice_id(&"00".repeat(16)).is_none());
        assert!(parse_invoice_id("not-hex").is_none());
    }
}
