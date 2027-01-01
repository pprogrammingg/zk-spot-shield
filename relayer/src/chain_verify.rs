use async_trait::async_trait;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use solana_pubkey::Pubkey;

use crate::invoice::Invoice;
use zk_spot_shield::journal::JournalPublic;

#[derive(Debug)]
pub enum VerifyError {
    Unavailable(String),
    NotConfirmed,
    Invalid(String),
}

#[async_trait]
pub trait SettleVerifier: Send + Sync {
    async fn verify_settle(
        &self,
        signature: &str,
        invoice: &Invoice,
    ) -> Result<JournalPublic, VerifyError>;
}

#[derive(Clone)]
pub struct RpcSettleVerifier {
    client: reqwest::Client,
    rpc_url: String,
    program_id: Pubkey,
}

impl RpcSettleVerifier {
    pub fn new(rpc_url: String, program_id: Pubkey) -> Self {
        Self {
            client: reqwest::Client::new(),
            rpc_url,
            program_id,
        }
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value, VerifyError> {
        let response = self
            .client
            .post(&self.rpc_url)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": params,
            }))
            .send()
            .await
            .map_err(|e| VerifyError::Unavailable(format!("{method}: {e}")))?;
        let response = response
            .error_for_status()
            .map_err(|e| VerifyError::Unavailable(format!("{method}: {e}")))?;
        let body: Value = response
            .json()
            .await
            .map_err(|e| VerifyError::Unavailable(format!("{method} JSON: {e}")))?;
        if let Some(error) = body.get("error") {
            return Err(VerifyError::Unavailable(format!(
                "{method} RPC error: {error}"
            )));
        }
        body.get("result")
            .cloned()
            .ok_or_else(|| VerifyError::Unavailable(format!("{method}: missing result")))
    }
}

#[async_trait]
impl SettleVerifier for RpcSettleVerifier {
    async fn verify_settle(
        &self,
        signature: &str,
        invoice: &Invoice,
    ) -> Result<JournalPublic, VerifyError> {
        let result = self
            .rpc(
                "getTransaction",
                json!([signature, {
                    "encoding": "jsonParsed",
                    "commitment": "confirmed",
                    "maxSupportedTransactionVersion": 0
                }]),
            )
            .await?;
        if result.is_null() {
            return Err(VerifyError::NotConfirmed);
        }
        let (public, nullifier_account) =
            decode_confirmed_settle(&result, signature, self.program_id, invoice)?;
        let account = self
            .rpc(
                "getAccountInfo",
                json!([nullifier_account.to_string(), {
                    "encoding": "base64",
                    "commitment": "confirmed"
                }]),
            )
            .await?;
        verify_nullifier_account(&account, self.program_id, &public.nullifier)?;
        Ok(public)
    }
}

pub fn decode_confirmed_settle(
    result: &Value,
    signature: &str,
    program_id: Pubkey,
    invoice: &Invoice,
) -> Result<(JournalPublic, Pubkey), VerifyError> {
    if !result.pointer("/meta/err").is_some_and(Value::is_null) {
        return Err(VerifyError::Invalid(
            "transaction did not confirm successfully".into(),
        ));
    }
    let signatures = result
        .pointer("/transaction/signatures")
        .and_then(Value::as_array)
        .ok_or_else(|| VerifyError::Invalid("transaction signatures missing".into()))?;
    if !signatures.iter().any(|sig| sig.as_str() == Some(signature)) {
        return Err(VerifyError::Invalid(
            "signature does not match confirmed transaction".into(),
        ));
    }
    let instructions = result
        .pointer("/transaction/message/instructions")
        .and_then(Value::as_array)
        .ok_or_else(|| VerifyError::Invalid("transaction instructions missing".into()))?;
    let expected_discriminator: [u8; 32] = Sha256::digest(b"global:settle_shielded_spot").into();
    let mut matched = None;
    for instruction in instructions {
        if instruction.get("programId").and_then(Value::as_str)
            != Some(program_id.to_string().as_str())
        {
            continue;
        }
        let Some(data) = instruction.get("data").and_then(Value::as_str) else {
            continue;
        };
        let data = bs58::decode(data)
            .into_vec()
            .map_err(|_| VerifyError::Invalid("settle instruction data is not base58".into()))?;
        if data.get(..8) != expected_discriminator.get(..8) {
            continue;
        }
        if matched.is_some() {
            return Err(VerifyError::Invalid(
                "transaction contains multiple settle instructions".into(),
            ));
        }
        let (proof, journal) = unpack_settle_data(&data[8..])?;
        if proof.is_empty() {
            return Err(VerifyError::Invalid("settle proof is empty".into()));
        }
        let public = JournalPublic::from_journal_bytes(&journal)
            .ok_or_else(|| VerifyError::Invalid("settle journal is malformed".into()))?;
        let wanted_invoice = decode_invoice_id(&invoice.id)?;
        if public.invoice_id != wanted_invoice {
            return Err(VerifyError::Invalid(
                "settle journal belongs to a different invoice".into(),
            ));
        }
        if public.requested_swap_amount != invoice.amount || public.asset_id_mint != invoice.mint {
            return Err(VerifyError::Invalid(
                "settle journal does not match invoice amount and mint".into(),
            ));
        }
        if public.nullifier == [0u8; 32] {
            return Err(VerifyError::Invalid(
                "settle journal contains a zero nullifier".into(),
            ));
        }
        let accounts = instruction
            .get("accounts")
            .and_then(Value::as_array)
            .ok_or_else(|| VerifyError::Invalid("settle accounts missing".into()))?;
        let nullifier_account = accounts
            .get(4)
            .and_then(Value::as_str)
            .ok_or_else(|| VerifyError::Invalid("nullifier account missing".into()))?
            .parse::<Pubkey>()
            .map_err(|_| VerifyError::Invalid("invalid nullifier account pubkey".into()))?;
        let (expected_nullifier, _) =
            Pubkey::find_program_address(&[b"nullifier", &public.nullifier], &program_id);
        if nullifier_account != expected_nullifier {
            return Err(VerifyError::Invalid(
                "settle uses the wrong nullifier PDA".into(),
            ));
        }
        matched = Some((public, nullifier_account));
    }

    matched.ok_or_else(|| {
        VerifyError::Invalid("confirmed transaction has no settle for this program".into())
    })
}

fn unpack_settle_data(bytes: &[u8]) -> Result<(Vec<u8>, Vec<u8>), VerifyError> {
    let proof_len = read_u32(bytes, 0)? as usize;
    let proof_start: usize = 4;
    let proof_end = proof_start
        .checked_add(proof_len)
        .filter(|end| *end <= bytes.len())
        .ok_or_else(|| VerifyError::Invalid("settle proof length is invalid".into()))?;
    let journal_len = read_u32(bytes, proof_end)? as usize;
    let journal_start = proof_end + 4;
    let journal_end = journal_start
        .checked_add(journal_len)
        .filter(|end| *end == bytes.len())
        .ok_or_else(|| VerifyError::Invalid("settle journal length is invalid".into()))?;
    Ok((
        bytes[proof_start..proof_end].to_vec(),
        bytes[journal_start..journal_end].to_vec(),
    ))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, VerifyError> {
    let value = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| VerifyError::Invalid("settle instruction data is truncated".into()))?;
    Ok(u32::from_le_bytes(
        value.try_into().expect("slice length checked"),
    ))
}

fn decode_invoice_id(id: &str) -> Result<[u8; 16], VerifyError> {
    let hex = id.strip_prefix("0x").unwrap_or(id);
    if hex.len() != 32 {
        return Err(VerifyError::Invalid(
            "invoice ID must be 16-byte hex".into(),
        ));
    }
    let mut output = [0u8; 16];
    for (index, byte) in output.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)
            .map_err(|_| VerifyError::Invalid("invoice ID must be hex".into()))?;
    }
    if output == [0u8; 16] {
        return Err(VerifyError::Invalid("invoice ID must be non-zero".into()));
    }
    Ok(output)
}

fn verify_nullifier_account(
    result: &Value,
    program_id: Pubkey,
    nullifier: &[u8; 32],
) -> Result<(), VerifyError> {
    let value = result
        .pointer("/value")
        .filter(|value| !value.is_null())
        .ok_or_else(|| VerifyError::Invalid("nullifier account does not exist".into()))?;
    if value.get("owner").and_then(Value::as_str) != Some(program_id.to_string().as_str()) {
        return Err(VerifyError::Invalid(
            "nullifier account is not owned by the settle program".into(),
        ));
    }
    let encoded = value
        .pointer("/data/0")
        .and_then(Value::as_str)
        .ok_or_else(|| VerifyError::Invalid("nullifier account data missing".into()))?;
    let data = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded)
        .map_err(|_| VerifyError::Invalid("nullifier account data is not base64".into()))?;
    let discriminator =
        <zk_spot_shield::state::NullifierAccount as anchor_lang::Discriminator>::DISCRIMINATOR;
    if data.len() < 40 || data.get(..8) != Some(discriminator) {
        return Err(VerifyError::Invalid(
            "nullifier account has an invalid layout".into(),
        ));
    }
    if data[8..40] != nullifier[..] {
        return Err(VerifyError::Invalid(
            "nullifier account does not match the settle journal".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invoice::INVOICE_TTL_SECONDS;
    use serde_json::json;

    fn sample_invoice(id: &str) -> Invoice {
        Invoice {
            id: id.into(),
            amount: 100,
            mint: [3; 32],
            created_at: 1,
            expires_at: 1 + INVOICE_TTL_SECONDS,
        }
    }

    fn result_for(invoice_id: [u8; 16], program_id: Pubkey) -> Value {
        let nullifier = [7u8; 32];
        let (nullifier_account, _) =
            Pubkey::find_program_address(&[b"nullifier", &nullifier], &program_id);
        let mut journal = vec![0u8; 160];
        journal[0..8].copy_from_slice(&100u64.to_le_bytes());
        journal[8..40].copy_from_slice(&[3; 32]);
        journal[40..72].copy_from_slice(&nullifier);
        journal[72..104].copy_from_slice(&[4; 32]);
        journal[104..112].copy_from_slice(&900u64.to_le_bytes());
        journal[112..144].copy_from_slice(&[9; 32]);
        journal[144..160].copy_from_slice(&invoice_id);
        let discriminator: [u8; 32] = Sha256::digest(b"global:settle_shielded_spot").into();
        let mut data = discriminator[..8].to_vec();
        data.extend_from_slice(&4u32.to_le_bytes());
        data.extend_from_slice(&[1, 2, 3, 4]);
        data.extend_from_slice(&(journal.len() as u32).to_le_bytes());
        data.extend_from_slice(&journal);
        json!({
            "transaction": {
                "signatures": ["settle-signature"],
                "message": {
                    "instructions": [{
                        "programId": program_id.to_string(),
                        "accounts": [
                            "payer", "config", "vault", "root",
                            nullifier_account.to_string()
                        ],
                        "data": bs58::encode(data).into_string()
                    }]
                }
            },
            "meta": {"err": null}
        })
    }

    #[test]
    fn accepts_only_successful_settle_bound_to_invoice_and_program() {
        let program_id = Pubkey::new_unique();
        let invoice_id = [0x5a; 16];
        let invoice = sample_invoice(
            &invoice_id
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
        );
        let result = result_for(invoice_id, program_id);
        let (journal, _) =
            decode_confirmed_settle(&result, "settle-signature", program_id, &invoice)
                .expect("matching settle");
        assert_eq!(journal.invoice_id, invoice_id);

        let wrong_invoice = sample_invoice(&"6a".repeat(16));
        assert!(
            decode_confirmed_settle(&result, "settle-signature", program_id, &wrong_invoice)
                .is_err()
        );
        assert!(decode_confirmed_settle(
            &result,
            "settle-signature",
            Pubkey::new_unique(),
            &invoice
        )
        .is_err());
    }

    #[test]
    fn rejects_failed_or_wrong_signature_transactions() {
        let program_id = Pubkey::new_unique();
        let invoice_id = [0x5a; 16];
        let invoice = sample_invoice(
            &invoice_id
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
        );
        let mut result = result_for(invoice_id, program_id);
        result["meta"]["err"] = json!({"InstructionError": [0, "Custom"]});
        assert!(
            decode_confirmed_settle(&result, "settle-signature", program_id, &invoice).is_err()
        );
        let result = result_for(invoice_id, program_id);
        assert!(
            decode_confirmed_settle(&result, "different-signature", program_id, &invoice).is_err()
        );
    }

    #[test]
    fn nullifier_account_must_be_owned_and_match() {
        use anchor_lang::Discriminator;
        use base64::Engine;
        use zk_spot_shield::state::NullifierAccount;

        let program_id = Pubkey::new_unique();
        let nullifier = [7u8; 32];
        let mut data = NullifierAccount::DISCRIMINATOR.to_vec();
        data.extend_from_slice(&nullifier);
        let account = json!({
            "value": {
                "owner": program_id.to_string(),
                "data": [base64::engine::general_purpose::STANDARD.encode(data), "base64"]
            }
        });
        assert!(verify_nullifier_account(&account, program_id, &nullifier).is_ok());
        assert!(verify_nullifier_account(&account, Pubkey::new_unique(), &nullifier).is_err());
        assert!(verify_nullifier_account(&account, program_id, &[8; 32]).is_err());
    }
}
