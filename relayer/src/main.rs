//! `cargo run -p zk-spot-shield-relayer`
//!
//! Env:
//! - `RELAYER_BIND` default `127.0.0.1:8787`
//! - `RELAYER_FEE_PAYER` path to JSON keypair (optional; dry-run settle when set)
//! - `RELAYER_FEE_BPS` / `RELAYER_FEE_FLAT` (fee stub)
//! - `QUOTE_AMOUNT` / `QUOTE_MINT` (0x-hex) — default 402 price (fixture 100 / `0x03…03`)
//! - `RELAYER_RPC` / `RELAYER_PROGRAM_ID` — required to verify shielded payments
//! - `RELAYER_DB_PATH` — persistent invoice SQLite path (default `target/relayer-invoices.sqlite`)

use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;

use solana_keypair::Keypair;
use solana_pubkey::Pubkey;
use tracing_subscriber::EnvFilter;
use zk_spot_shield_relayer::pay402::{listen_banner, QuoteSlot};
use zk_spot_shield_relayer::{
    app_router, run_worker, AppState, FeeConfig, InvoiceLedger, ProveQueue, RpcSettleVerifier,
};

fn load_fee_payer() -> Option<Arc<Keypair>> {
    let path = std::env::var("RELAYER_FEE_PAYER").ok()?;
    let bytes = std::fs::read_to_string(&path).ok()?;
    let secret: Vec<u8> = serde_json::from_str(&bytes).ok()?;
    // Solana CLI JSON keypair is 64 bytes (secret || pubkey).
    Keypair::try_from(secret.as_slice()).ok().map(Arc::new)
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env().add_directive("info".parse().unwrap()))
        .init();

    let fee_cfg = FeeConfig::from_env();
    let fee_payer = load_fee_payer();
    if fee_payer.is_some() {
        tracing::info!("fee payer key loaded (settle dry-run enabled)");
    } else {
        tracing::warn!("RELAYER_FEE_PAYER unset — opaque intents only");
    }

    let (queue, rx) = ProveQueue::new();
    let worker_q = queue.clone();
    let worker_kp = fee_payer.clone();
    tokio::spawn(async move { run_worker(worker_q, rx, worker_kp, fee_cfg).await });

    let db_path = std::env::var("RELAYER_DB_PATH")
        .unwrap_or_else(|_| "target/relayer-invoices.sqlite".into());
    let pay = InvoiceLedger::open(&db_path)
        .unwrap_or_else(|e| panic!("cannot open invoice store {db_path}: {e:?}"));
    let settle_verifier = match std::env::var("RELAYER_RPC") {
        Ok(rpc_url) => {
            let program_id = std::env::var("RELAYER_PROGRAM_ID")
                .unwrap_or_else(|_| zk_spot_shield::ID.to_string());
            let program_id = Pubkey::from_str(&program_id)
                .unwrap_or_else(|e| panic!("invalid RELAYER_PROGRAM_ID: {e}"));
            Some(Arc::new(RpcSettleVerifier::new(rpc_url, program_id))
                as Arc<dyn zk_spot_shield_relayer::SettleVerifier>)
        }
        Err(_) => {
            tracing::warn!("RELAYER_RPC unset — shielded 402 payment claims fail closed");
            None
        }
    };

    let app = app_router(AppState {
        queue,
        pay,
        pay_public: zk_spot_shield_relayer::pay402::PublicPayLedger::default(),
        quote: QuoteSlot::from_env(),
        settle_verifier,
    });
    let bind = std::env::var("RELAYER_BIND").unwrap_or_else(|_| "127.0.0.1:8787".into());
    let addr: SocketAddr = bind.parse().expect("RELAYER_BIND host:port");
    tracing::info!("{}", listen_banner(&addr.to_string()));
    let listener = tokio::net::TcpListener::bind(addr).await.expect("bind");
    axum::serve(listener, app).await.expect("serve");
}
