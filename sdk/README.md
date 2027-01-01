# `@zk-spot-shield/sdk`

TypeScript client for deposit-backed, vault-only settle. The vault pays the other mint 1:1. The Solana fee payer may be a relayer, not the note owner.

By default, settle uses committed Groth16 fixtures (no `$PROVE`).

## Usage

```ts
import {
 DepositTree,
 generateProofInputs,
 requestShieldedSwap,
 getVaultReserves,
 encodeSettleIntent,
 createProgram,
 createLocalhostProvider,
 hexToBytes32,
} from "@zk-spot-shield/sdk";

const tree = await DepositTree.create();
const inputs = await generateProofInputs(
 {
 secret: hexToBytes32("0x" + "01".repeat(32)),
 userAddress: hexToBytes32("0x" + "02".repeat(32)),
 balance: 1000,
 assetIdMint: hexToBytes32("0x" + "03".repeat(32)),
 },
 tree,
 100,
);
// `inputs` is the circuit witness. Default settle still uses committed fixtures.

const program = createProgram(createLocalhostProvider({ setGlobal: false }));
const plan = await requestShieldedSwap({
 program,
 feePayer: relayerPubkey, // not the note owner
 vaultTokenA,
 vaultTokenB,
 userTokenA: depositorAtaA,
 userTokenB: depositorAtaB,
 recipientTokenA: recipientAtaA, // optional: payout ≠ depositor
 recipientTokenB: recipientAtaB,
});

const intent = encodeSettleIntent(plan);
await fetch("http://127.0.0.1:8787/submit-intent", {
 method: "POST",
 headers: { "content-type": "application/json" },
 body: JSON.stringify({
 intent_base64: Buffer.from(JSON.stringify(intent)).toString("base64"),
 }),
});

const reserves = await getVaultReserves(connection, plan.accounts.vault);
```

`plan.accounts.userTokenA` / `userTokenB` are the **payout** token accounts. Hiding the recipient still needs a fresh token account and relayer-only submit.

## HTTP 402

```ts
import {
  invoicePayBody,
  invoiceIdToBytes,
  quoteUrl,
  resourceUrl,
} from "@zk-spot-shield/sdk";

const base = "http://127.0.0.1:8787";
const unpaid = await fetch(quoteUrl(base)); // 402 + default quote
const quote = await unpaid.json();
const invoiceId = invoiceIdToBytes(quote.invoice_id);
// Include invoiceId in the private witness before proving.
// Devnet: quoteUrl(base, { amount: 100000, mintHex: "0x…" /* vault mint A */ })
// After confirming settle with the proof containing this invoiceId:
const settleSignature = "<confirmed Solana transaction signature>";
const ack = await fetch(`${base}/402/pay`, {
 method: "POST",
 headers: { "content-type": "application/json" },
 body: JSON.stringify(invoicePayBody(quote.invoice_id, settleSignature)),
});
const { nullifier_hex } = await ack.json();
const paid = await fetch(resourceUrl(base, nullifier_hex)); // 200
```

The relayer accepts only the invoice ID and confirmed settle signature, verifies the
successful on-chain transaction and nullifier account, then persists fulfillment in
SQLite. The invoice ID must be committed by the proof; a legacy fixture proof cannot
fulfill a new quote. Unlock is the settle **nullifier**, not a wallet address.

Run the relayer with `RELAYER_RPC` set to the same cluster used for settle
(for example `http://127.0.0.1:8899` on localnet). Invoice state persists in
`target/relayer-invoices.sqlite` by default; `RELAYER_DB_PATH` overrides it.

## Agent CLI (localnet)

Same keypair as the UI (`~/.config/solana/id.json`). Relayer is the 402 merchant, not the vault.

```bash
# terminal 1
cd sdk && npm run demo:localnet

# terminal 2
cargo run -p zk-spot-shield-relayer

# terminal 3
cd sdk && npm run agent
```

HELP: `1` Buy Token B (shielded) · `2` Deposit Token A · `3` Balance · `4` Non-Shielded Swap A→B · `EXIT`. `3` opens the swap UI (`?cluster=localnet` or `?cluster=devnet` to match `AGENT_CLUSTER`) with On-chain data open. Start `cd ui && npm run dev`. The UI polls `GET /status` for ATAs and notes. Deposit / Buy / **Swap Non-Shielded** POST to the agent loopback (`127.0.0.1:8790`, not the relayer). Deposit is SPL + leaf (no Groth16). Buy quotes 402, picks a note, wraps Groth16, vault-only settle, then registers the new Merkle root so the change note can be spent. Non-shielded quotes the same 402, runs `public_spot_swap` (wallet pays A, vault pays B), then `POST /402/pay-public` (`unlock=wallet`). After settle the agent prints a timing breakdown from start until Token B is in the wallet ATA.

Devnet: `AGENT_CLUSTER=devnet ANCHOR_PROVIDER_URL=https://api.devnet.solana.com npm run agent`. Type token amounts (`33` = 33 A; USDC has 6 decimals). Token A is Circle Devnet USDC (`4zMMC…ncDU`); fund it through [Circle's faucet](https://faucet.circle.com/). The Devnet admin mint-A action is disabled; localnet keeps its mint flow.
