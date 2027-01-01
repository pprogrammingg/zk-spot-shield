# Invoice-bound 402 design

## Options

| Design | Pros | Cons |
| --- | --- | --- |
| Accept a client-submitted journal | Simple and cheap | Anyone can fabricate a journal; it proves neither a settle nor an invoice |
| Verify only a settle signature and amount | Uses the chain as evidence | A historical or unrelated settle can be replayed against a new invoice |
| Bind an invoice challenge into the guest journal, then verify the confirmed settle | Cryptographically ties the proof to one quote; the signature identifies an actual successful settle; retries can be idempotent | Adds public journal bytes, requires a new guest verifying key and Groth16 proof, needs RPC access and durable relayer storage |

## Chosen

Use the third design. Each 402 quote gets a random 16-byte invoice ID stored
with its amount, mint, and expiry. The client includes that ID in the private
witness; the guest commits it in `PublicOutputs`. The client submits only the
invoice ID and confirmed settle signature. The relayer fetches the transaction,
requires successful execution by the configured program, decodes the settle
instruction, matches its invoice ID/amount/mint, and checks the transaction's
nullifier PDA is owned by that program and stores the journal nullifier.

Persist issued invoices and fulfillment records in SQLite. Fulfillment is
atomic and unique by invoice, signature, and nullifier; retrying the same
confirmed payment returns the same receipt, while a different invoice or
payment cannot reuse it. This is single-relayer storage; multi-instance
deployment needs a shared database.

The challenge is public, not a secret or authorization token. The journal
commitment and confirmed transaction are the payment evidence.

## Rollout

Adding the invoice ID changes the SP1 public journal and verifying key. Existing
fixture proofs cannot pay an invoice. Build the new guest, generate and verify a
new Groth16 proof, then rotate the on-chain `vkey_hash` before enabling
invoice-bound Devnet payments. Do not mark the roadmap Exit complete until that
rollout and matching, mismatch, replay, and idempotency tests pass.
