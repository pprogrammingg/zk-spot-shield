//! HTTP routes: health + submit-intent + HTTP 402 payer.

use axum::extract::{Path, Query, State};
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tower_http::cors::{Any, CorsLayer};
use uuid::Uuid;

use crate::chain_verify::{SettleVerifier, VerifyError};
use crate::invoice::LedgerError;
use crate::pay402::{
    accept_public_pay, delivered_banner, delivered_public_banner, hex_decode_32, hex_encode,
    parse_invoice_id, pay_banner, pay_public_banner, quote_banner, quote_for_invoice,
    receipt_lookup_banner, PayError, PayLedger, PayPublicRequest, PayPublicResponse, PayRequest,
    PayResponse, PublicPayLedger, QuoteSlot, PAID_BODY, PAID_PUBLIC_BODY,
};
use crate::queue::{JobStatus, ProveQueue};

#[derive(Clone)]
pub struct AppState {
    pub queue: ProveQueue,
    pub pay: PayLedger,
    pub pay_public: PublicPayLedger,
    pub quote: QuoteSlot,
    pub settle_verifier: Option<Arc<dyn SettleVerifier>>,
}

#[derive(Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub service: &'static str,
}

#[derive(Deserialize)]
pub struct SubmitIntentRequest {
    /// Base64 or hex (`0x…`) private intent / witness bytes.
    pub intent_base64: String,
}

#[derive(Serialize)]
pub struct SubmitIntentResponse {
    pub job_id: Uuid,
    pub status: JobStatus,
    pub intent_len: usize,
}

#[derive(Serialize)]
pub struct JobResponse {
    pub job_id: Uuid,
    pub status: JobStatus,
    pub intent_len: usize,
    pub error: Option<String>,
}

pub fn app_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/submit-intent", post(submit_intent))
        .route("/jobs/{id}", get(get_job))
        .route("/402/resource", get(paid_resource))
        .route("/402/pay", post(pay_402))
        .route("/402/pay-public", post(pay_402_public))
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
                .allow_headers(Any),
        )
        .with_state(state)
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        service: "zk-spot-shield-relayer",
    })
}

async fn submit_intent(
    State(state): State<AppState>,
    Json(body): Json<SubmitIntentRequest>,
) -> Result<Json<SubmitIntentResponse>, (StatusCode, String)> {
    use base64_decode::decode_intent;

    let intent = decode_intent(&body.intent_base64).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    if intent.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "intent must be non-empty".into()));
    }
    if intent.len() > 256 * 1024 {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "intent too large".into()));
    }

    let job = state.queue.enqueue(intent).await;
    Ok(Json(SubmitIntentResponse {
        job_id: job.id,
        status: job.status,
        intent_len: job.intent_len,
    }))
}

async fn get_job(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<JobResponse>, StatusCode> {
    let job = state.queue.get(id).await.ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(JobResponse {
        job_id: job.id,
        status: job.status,
        intent_len: job.intent_len,
        error: job.error,
    }))
}

#[derive(Deserialize)]
struct ResourceQuery {
    nullifier: Option<String>,
    signature: Option<String>,
    invoice_id: Option<String>,
    amount: Option<u64>,
    mint: Option<String>,
}

#[derive(Serialize)]
struct PaidResource {
    data: &'static str,
    nullifier_hex: String,
    invoice_id: Option<String>,
}

#[derive(Serialize)]
struct PaidPublicResource {
    data: &'static str,
    signature: String,
    unlock: &'static str,
}

/// GET /402/resource — 402 quote unless `?nullifier=` or `?signature=` is paid.
/// Optional `?amount=` and `?mint=0x…` set the outstanding quote (vault mint A on Devnet).
async fn paid_resource(
    State(state): State<AppState>,
    Query(q): Query<ResourceQuery>,
) -> axum::response::Response {
    if let Some(raw) = q.signature.as_deref() {
        let sig = raw.trim();
        if !sig.is_empty() && state.pay_public.is_paid(sig).await {
            tracing::info!("{}", delivered_public_banner(sig));
            return Json(PaidPublicResource {
                data: PAID_PUBLIC_BODY,
                signature: sig.to_string(),
                unlock: "wallet",
            })
            .into_response();
        }
        if !sig.is_empty() {
            tracing::info!("402 public receipt lookup — not paid yet ({sig})");
        }
    }
    if let Some(raw) = q.nullifier.as_deref() {
        if let Some(nf) = hex_decode_32(raw) {
            match state.pay.is_paid(&nf) {
                Ok(true) => {
                    tracing::info!("{}", delivered_banner(&nf));
                    return Json(PaidResource {
                        data: PAID_BODY,
                        nullifier_hex: hex_encode(&nf),
                        invoice_id: None,
                    })
                    .into_response();
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::error!("402 receipt lookup failed: {e:?}");
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
            }
            tracing::info!("{}", receipt_lookup_banner(&nf, false));
        } else {
            tracing::info!("402 receipt lookup — not a 32-byte nullifier ({raw})");
        }
    }
    if let Some(raw) = q.invoice_id.as_deref() {
        let Some(invoice_id) = parse_invoice_id(raw) else {
            return (StatusCode::BAD_REQUEST, "invoice_id must be 16-byte hex").into_response();
        };
        match state.pay.is_invoice_paid(&invoice_id) {
            Ok(true) => {
                tracing::info!("402 invoice receipt delivered ({invoice_id})");
                return Json(PaidResource {
                    data: PAID_BODY,
                    nullifier_hex: String::new(),
                    invoice_id: Some(format!("0x{invoice_id}")),
                })
                .into_response();
            }
            Ok(false) => {}
            Err(e) => {
                tracing::error!("402 invoice lookup failed: {e:?}");
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
        }
    }

    let (mut amount, mut mint) = state.quote.get().await;
    if let Some(a) = q.amount {
        if a == 0 {
            return (StatusCode::BAD_REQUEST, "amount must be > 0").into_response();
        }
        amount = a;
    }
    if let Some(raw) = q.mint.as_deref() {
        let Some(m) = hex_decode_32(raw) else {
            return (StatusCode::BAD_REQUEST, "mint must be 32-byte 0x-hex").into_response();
        };
        mint = m;
    }
    if q.amount.is_some() || q.mint.is_some() {
        state.quote.set(amount, mint).await;
    }
    let invoice = match state.pay.issue(amount, mint) {
        Ok(invoice) => invoice,
        Err(e) => {
            tracing::error!("402 invoice issue failed: {e:?}");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    };
    tracing::info!("{}", quote_banner(amount, &mint));
    (
        StatusCode::PAYMENT_REQUIRED,
        [("payment-required", "zk-spot-shield; unlock=nullifier")],
        Json(quote_for_invoice(
            amount,
            mint,
            &invoice.id,
            invoice.expires_at,
        )),
    )
        .into_response()
}

async fn pay_402(
    State(state): State<AppState>,
    Json(body): Json<PayRequest>,
) -> Result<Json<PayResponse>, (StatusCode, String)> {
    let invoice_id =
        parse_invoice_id(&body.invoice_id).ok_or_else(|| PayError::InvoiceId.status_msg())?;
    let signature = body.signature.trim();
    if signature.is_empty() || signature.len() > 128 {
        return Err(PayError::Signature.status_msg());
    };
    let invoice = state.pay.get(&invoice_id).map_err(map_ledger_error)?;
    if let Some((paid_signature, nullifier)) =
        state.pay.receipt(&invoice_id).map_err(map_ledger_error)?
    {
        if paid_signature != signature {
            return Err(PayError::AlreadyPaid.status_msg());
        }
        return Ok(Json(PayResponse {
            paid: true,
            invoice_id: format!("0x{}", invoice.id),
            signature: paid_signature,
            nullifier_hex: hex_encode(&nullifier),
            amount: invoice.amount,
        }));
    }
    if invoice.is_expired().map_err(map_ledger_error)? {
        return Err(PayError::InvoiceExpired.status_msg());
    }
    let verifier = state
        .settle_verifier
        .as_ref()
        .ok_or_else(|| PayError::ChainUnavailable.status_msg())?;
    let public = verifier
        .verify_settle(signature, &invoice)
        .await
        .map_err(map_verify_error)?;
    let retry = state
        .pay
        .fulfill(&invoice, signature, &public.nullifier)
        .map_err(map_ledger_error)?;
    if retry {
        tracing::info!("402 idempotent retry for invoice {}", invoice.id);
    }
    tracing::info!(
        "{}",
        pay_banner(
            public.requested_swap_amount,
            &public.nullifier,
            signature,
            &invoice.id
        )
    );
    Ok(Json(PayResponse {
        paid: true,
        invoice_id: format!("0x{}", invoice.id),
        signature: signature.to_owned(),
        nullifier_hex: hex_encode(&public.nullifier),
        amount: public.requested_swap_amount,
    }))
}

fn map_ledger_error(error: LedgerError) -> (StatusCode, String) {
    let pay_error = match error {
        LedgerError::Database(message) => PayError::Database(message),
        LedgerError::Missing => PayError::InvoiceMissing,
        LedgerError::Expired => PayError::InvoiceExpired,
        LedgerError::AlreadyPaid => PayError::AlreadyPaid,
        LedgerError::NullifierAlreadyPaid => PayError::NullifierAlreadyPaid,
    };
    pay_error.status_msg()
}

fn map_verify_error(error: VerifyError) -> (StatusCode, String) {
    match error {
        VerifyError::Unavailable(message) => {
            tracing::error!("402 chain verifier unavailable: {message}");
            PayError::ChainUnavailable.status_msg()
        }
        VerifyError::NotConfirmed => PayError::NotConfirmed.status_msg(),
        VerifyError::Invalid(message) => {
            tracing::warn!("402 settle rejected: {message}");
            PayError::InvalidSettle(message).status_msg()
        }
    }
}

async fn pay_402_public(
    State(state): State<AppState>,
    Json(body): Json<PayPublicRequest>,
) -> Result<Json<PayPublicResponse>, (StatusCode, String)> {
    let (amount, _mint) = state.quote.get().await;
    if let Err(e) = accept_public_pay(&body, amount) {
        tracing::warn!("402 pay-public rejected: {}", e.status_msg().1);
        return Err(e.status_msg());
    }
    let signature = body.signature.trim().to_string();
    let payer = body.payer.trim().to_string();
    state.pay_public.mark_paid(signature.clone()).await;
    tracing::info!("{}", pay_public_banner(body.amount, &signature, &payer));
    Ok(Json(PayPublicResponse {
        paid: true,
        signature,
        payer,
        amount: body.amount,
    }))
}

/// Minimal base64 (std alphabet) without pulling another crate into the hot path.
mod base64_decode {
    pub fn decode_intent(s: &str) -> Result<Vec<u8>, String> {
        // Prefer hex `0x…` for small fixtures; else standard base64.
        let t = s.trim();
        if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            if !hex.len().is_multiple_of(2) {
                return Err("hex length must be even".into());
            }
            let mut out = Vec::with_capacity(hex.len() / 2);
            for i in (0..hex.len()).step_by(2) {
                let b = u8::from_str_radix(&hex[i..i + 2], 16)
                    .map_err(|_| "invalid hex".to_string())?;
                out.push(b);
            }
            return Ok(out);
        }
        decode_base64(t)
    }

    fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
        // Use engine from `base64` if available — keep zero deps: simple table.
        fn val(c: u8) -> Option<u8> {
            match c {
                b'A'..=b'Z' => Some(c - b'A'),
                b'a'..=b'z' => Some(c - b'a' + 26),
                b'0'..=b'9' => Some(c - b'0' + 52),
                b'+' => Some(62),
                b'/' => Some(63),
                b'=' => Some(0),
                _ => None,
            }
        }
        let bytes = input.as_bytes();
        if !bytes.len().is_multiple_of(4) {
            return Err("invalid base64 length".into());
        }
        let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
        for chunk in bytes.chunks(4) {
            let (a, b, c, d) = (
                val(chunk[0]).ok_or("invalid base64")?,
                val(chunk[1]).ok_or("invalid base64")?,
                val(chunk[2]).ok_or("invalid base64")?,
                val(chunk[3]).ok_or("invalid base64")?,
            );
            out.push((a << 2) | (b >> 4));
            if chunk[2] != b'=' {
                out.push((b << 4) | (c >> 2));
            }
            if chunk[3] != b'=' {
                out.push((c << 6) | d);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[derive(Clone)]
    struct TestVerifier;

    #[async_trait::async_trait]
    impl SettleVerifier for TestVerifier {
        async fn verify_settle(
            &self,
            signature: &str,
            invoice: &crate::invoice::Invoice,
        ) -> Result<zk_spot_shield::journal::JournalPublic, VerifyError> {
            if signature != format!("tx-{}", invoice.id) {
                return Err(VerifyError::Invalid(
                    "signature does not prove this invoice".into(),
                ));
            }
            let mut invoice_id = [0u8; 16];
            for (index, byte) in invoice_id.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&invoice.id[index * 2..index * 2 + 2], 16)
                    .expect("generated invoice hex");
            }
            Ok(zk_spot_shield::journal::JournalPublic {
                requested_swap_amount: invoice.amount,
                asset_id_mint: invoice.mint,
                nullifier: [7; 32],
                merkle_root: [8; 32],
                change_amount: 0,
                change_leaf: [0; 32],
                invoice_id,
            })
        }
    }

    async fn test_app_with_pay() -> (Router, crate::invoice::InvoiceLedger) {
        let (queue, rx) = ProveQueue::new();
        let q = queue.clone();
        tokio::spawn(async move {
            crate::queue::run_worker(q, rx, None, crate::fees::FeeConfig::default()).await
        });
        let pay = crate::invoice::InvoiceLedger::in_memory().expect("invoice DB");
        let app = app_router(AppState {
            queue,
            pay: pay.clone(),
            pay_public: crate::pay402::PublicPayLedger::default(),
            quote: crate::pay402::QuoteSlot::default(),
            settle_verifier: Some(Arc::new(TestVerifier)),
        });
        (app, pay)
    }

    async fn test_app() -> Router {
        test_app_with_pay().await.0
    }

    #[tokio::test]
    async fn cors_allows_browser_origin() {
        let app = test_app().await;
        let res = app
            .oneshot(
                Request::builder()
                    .method("OPTIONS")
                    .uri("/health")
                    .header("origin", "http://localhost:5173")
                    .header("access-control-request-method", "GET")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let allow = res.headers().get("access-control-allow-origin");
        assert!(
            allow.is_some(),
            "expected CORS header, status={}",
            res.status()
        );
    }

    #[tokio::test]
    async fn health_ok() {
        let app = test_app().await;
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["status"], "ok");
    }

    #[tokio::test]
    async fn submit_intent_queues_job() {
        let app = test_app().await;
        let res = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/submit-intent")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"intent_base64":"0x010203"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["intent_len"], 3);
        assert!(v["job_id"].as_str().is_some());
    }

    #[tokio::test]
    async fn http_402_then_pay_with_confirmed_invoice_settle() {
        let app = test_app().await;
        let unpaid = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/402/resource")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unpaid.status(), StatusCode::PAYMENT_REQUIRED);
        assert_eq!(
            unpaid.headers().get("payment-required").unwrap(),
            "zk-spot-shield; unlock=nullifier"
        );
        let q: serde_json::Value =
            serde_json::from_slice(&unpaid.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(q["amount"], 100);
        assert_eq!(q["http_status"], 402);
        assert!(q["unlock"].as_str().unwrap().contains("nullifier"));
        assert!(q["contrast"].as_str().unwrap().contains("x402"));
        assert!(q["contrast"]
            .as_str()
            .unwrap()
            .contains("without a wallet on the receipt"));
        assert!(q["pay_via"]
            .as_str()
            .unwrap()
            .contains("settle_shielded_spot"));
        let invoice_id = q["invoice_id"].as_str().unwrap();
        assert!(invoice_id.starts_with("0x"));
        let signature = format!("tx-{}", invoice_id.trim_start_matches("0x"));

        let pay_request = || {
            Request::builder()
                .method("POST")
                .uri("/402/pay")
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"invoice_id":"{invoice_id}","signature":"{signature}"}}"#
                )))
                .unwrap()
        };
        let pay = app.clone().oneshot(pay_request()).await.unwrap();
        assert_eq!(pay.status(), StatusCode::OK);
        let paid_body: serde_json::Value =
            serde_json::from_slice(&pay.into_body().collect().await.unwrap().to_bytes()).unwrap();
        let nf = paid_body["nullifier_hex"].as_str().unwrap();
        assert_eq!(paid_body["invoice_id"], invoice_id);
        assert_eq!(paid_body["signature"], signature);

        let retry = app.clone().oneshot(pay_request()).await.unwrap();
        assert_eq!(retry.status(), StatusCode::OK);

        let ok = app
            .oneshot(
                Request::builder()
                    .uri(format!("/402/resource?nullifier={nf}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let data: serde_json::Value =
            serde_json::from_slice(&ok.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(data["data"], "shielded-402-ok");
    }

    #[tokio::test]
    async fn paid_invoice_retry_succeeds_after_expiry_without_rpc() {
        let (app, pay) = test_app_with_pay().await;
        let unpaid = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/402/resource")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let q: serde_json::Value =
            serde_json::from_slice(&unpaid.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let invoice_id = q["invoice_id"].as_str().unwrap();
        let signature = format!("tx-{}", invoice_id.trim_start_matches("0x"));
        let request = || {
            Request::builder()
                .method("POST")
                .uri("/402/pay")
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"invoice_id":"{invoice_id}","signature":"{signature}"}}"#
                )))
                .unwrap()
        };
        assert_eq!(
            app.clone().oneshot(request()).await.unwrap().status(),
            StatusCode::OK
        );
        let id = invoice_id.trim_start_matches("0x");
        pay.expire_for_test(id).expect("expire paid invoice");
        assert_eq!(
            app.oneshot(request()).await.unwrap().status(),
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn rejects_forged_journal_wrong_invoice_and_nullifier_replay() {
        let mint = [0xab; 32];
        let mint_hex = crate::pay402::hex_encode(&mint);
        let app = test_app().await;

        let unpaid = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/402/resource?amount=100000&mint={mint_hex}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unpaid.status(), StatusCode::PAYMENT_REQUIRED);
        let q: serde_json::Value =
            serde_json::from_slice(&unpaid.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(q["amount"], 100000);
        assert_eq!(q["mint_hex"], mint_hex);
        let invoice_id = q["invoice_id"].as_str().unwrap();
        let signature = format!("tx-{}", invoice_id.trim_start_matches("0x"));

        let forged_journal = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/402/pay")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"journal_base64":"ZmFrZQ=="}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(forged_journal.status(), StatusCode::UNPROCESSABLE_ENTITY);

        let wrong_invoice = format!("0x{}", "5a".repeat(16));
        let wrong = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/402/pay")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"invoice_id":"{wrong_invoice}","signature":"{signature}"}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wrong.status(), StatusCode::NOT_FOUND);

        let pay = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/402/pay")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"invoice_id":"{invoice_id}","signature":"{signature}"}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(pay.status(), StatusCode::OK);

        let second = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/402/resource?amount=100000&mint={mint_hex}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let second: serde_json::Value =
            serde_json::from_slice(&second.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let second_id = second["invoice_id"].as_str().unwrap();
        let replay = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/402/pay")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"invoice_id":"{second_id}","signature":"tx-{}"}}"#,
                        second_id.trim_start_matches("0x")
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(replay.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn http_402_pay_public_then_receipt() {
        let app = test_app().await;
        let unpaid = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/402/resource?amount=66")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unpaid.status(), StatusCode::PAYMENT_REQUIRED);

        let pay = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/402/pay-public")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"signature":"PubSig111","payer":"PubPayer111","amount":66}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(pay.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&pay.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(body["paid"], true);
        assert_eq!(body["signature"], "PubSig111");

        let ok = app
            .oneshot(
                Request::builder()
                    .uri("/402/resource?signature=PubSig111")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let data: serde_json::Value =
            serde_json::from_slice(&ok.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(data["data"], "public-402-ok");
        assert_eq!(data["unlock"], "wallet");
    }
}
