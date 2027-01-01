# Architecture

The system has three parts. The **client** holds the user's secret note. The **ZK circuit** turns private data into a proof. The **Solana program** checks the proof and settles.

**Protocol admin** is the admin pubkey on `GlobalConfig` (Rust field `authority`). That wallet may pause settle, register Merkle tips, and set vault mints once. It is not the vault PDA and not the SPL token spender.

## Components

```mermaid
flowchart TB
 User([User])
 Ui[Trading UI or web SDK]
 User -->|opens app| Ui
 Ui -->|connect wallet| Client

 subgraph offchain [Off-chain]
 Client[Client or Phantom]
 Indexer[Deposit tree or indexer]
 Relayer[Relayer fee payer]
 Host[ZK host]
 Guest[SP1 guest]
 Prover[Succinct network]
 end

 subgraph onchain [Solana]
 Program[zk_spot_shield]
 Config[GlobalConfig PDA]
 Vault[VaultState PDA]
 VaultAta[Vault token ATAs]
 Leaves[DepositLeaf PDAs]
 Roots[CleanFundsRoot PDAs]
 Nullifiers[Nullifier PDAs]
 Spl[SPL Token program]
 end

 Client --> Host
 Indexer --> Host
 Host --> Guest
 Host --> Prover
 Prover --> Host
 Host --> Client
 Client --> Program
 Client --> Relayer
 Relayer --> Program
 Program --> Config
 Program --> Vault
 Program --> Leaves
 Program --> Roots
 Program --> Nullifiers
 Program --> Spl
 Spl --> VaultAta
```

## Numbered product flow

Swap economics today are **1:1 spot**. An AMM-style curve is **(upcoming)**.

On settle the chain learns **amount**, **asset mint**, **nullifier**, and **Merkle root**. The proof keeps private: **secret**, **full note balance**, and **Merkle path / leaf index**.

Each phase is a separate diagram so GitHub Pages can render them.

| Phase | Steps | Status |
| --- | --- | --- |
| **A** Connect | 1 to 3 | Built (`ui/` + SDK). Localnet | Devnet toggle (`?cluster=`). Localnet demo pack is the 144-byte happy proof. Both clusters poll the agent (`GET /status`, 4s, no RPC) for ATAs and teal notes. Vault/user balances poll Solana (Devnet 15s / localnet 8s). Agent syncs nullifiers at boot, before buy, and every 60s. A buy in flight paints the chosen note orange (**Locked for Spending ....**); spent notes grey out. UI balances are on-chain whole units. UI deposit, **Swap Non-Shielded**, shielded buy, and collapsed **Admin** (deposit B; mint A on localnet only) POST to the agent loopback (`127.0.0.1:8790`), not the relayer |
| **B** Deposit | 4 to 12 | Built on-chain; hosted indexer later |
| **C** Prove | 13 to 19 | Built |
| **D** Settle | 20 to 28 | Built: vault-only; fee payer may be a relayer |
| **E** Leftovers | 30 to 33 | Change notes + encrypted backup + unlink depositor from the leaf PDA; prove treasury still later. Shielded 402 quotes are invoice-bound and fulfilled only after a confirmed settle; resource receipt is the nullifier. Public unlock remains wallet-based (`POST /402/pay-public`) |

---

### Phase A — Connect (steps 1 to 3)

```mermaid
sequenceDiagram
 participant U as User
 participant W as WebSDK
 participant Ph as Phantom
 U->>W: 1 Open web app or agent CLI
 U->>Ph: 2 Connect wallet
 Ph-->>W: 3 SDK receives pubkey
 Note over W: Wallet pays deposit and SOL fees
 Note over W: Agent keeps the notes
```

---

### Phase B — Deposit (steps 4 to 12)

```mermaid
sequenceDiagram
 participant U as User
 participant W as WebSDK
 participant Ph as Phantom
 participant Prog as Program
 participant Spl as TokenProgram
 participant Tree as DepositTree
 U->>W: 4 Pick mint A and amount 300
 W->>W: 5 Create note secret and leaf
 W->>Ph: 6 Sign deposit_shielded
 Ph->>Prog: 7 Call deposit_shielded
 Prog->>Spl: 8 Transfer user ATA to vault ATA
 Prog->>Prog: 9 Init deposit leaf PDA
 Prog->>Prog: 10 Bump vault reserve
 Note over Prog: Leaf PDA stores leaf amount mint (no depositor pubkey)
 Prog-->>Tree: 11 Insert leaf into deposit tree
 Tree-->>Prog: 12 Protocol admin registers CleanFundsRoot tip
```

---

### Phase C — Prove (steps 13 to 19)

```mermaid
sequenceDiagram
 participant U as User
 participant W as WebSDK
 participant Tree as DepositTree
 participant Host as ZkHost
 participant Net as Succinct
 U->>W: 13 Choose 1 to 1 swap of A for B
 W->>Tree: 14 Fetch Merkle path under registered root
 Tree-->>W: 15 Return path and root
 W->>Host: 16 Send witness to host
 Host->>Host: 17 Cheap execute guest
 Host->>Net: 18 Request Groth16 wrap
 Net-->>Host: Return proof and journal
 Host-->>W: 19 Proof ready for settle
```

---

### Phase D — Settle today (steps 20 to 28)

Fee payer may be a relayer (not the note owner). Settle is **vault-only**: no second user→vault of the journal mint.

```mermaid
sequenceDiagram
 participant W as WebSDK
 participant Ph as Phantom
 participant Prog as Program
 participant Spl as TokenProgram
 W->>Ph: 20 Sign settle or hand to relayer
 Ph->>Prog: 21 settle_shielded_spot
 Note over Prog: proof and journal are ix data not vault fields
 Prog->>Prog: 22 Reject if paused
 Prog->>Prog: 23 Verify Groth16 vs vkey_hash
 Prog->>Prog: 24 Root must match CleanFundsRoot
 Prog->>Prog: 25 Nullifier PDA must be empty
 Prog->>Prog: 26 apply_vault_only_spend pay other mint
 Prog->>Spl: 27 Vault pays other mint to user
 Prog->>Prog: 28 Create nullifier PDA
 Prog->>Prog: 28b Insert change-leaf PDA if journal binds remainder
 Note over Prog: Fee payer pays SOL rent
 Note over Prog: Journal mint is not debited again
 Note over Prog: Admin registers the new tip
```

---

### Phase E — Change notes, backup, unlink (steps 30 to 33)

Fee-payer settle already works in phase D (self-submit or relayer). Change notes, encrypted backup, and omitting the depositor from the leaf PDA are in the client/circuit/program. The toy Groth16 pack is 144 bytes (spend 100 / keep 900); settle inserts the remainder leaf PDA. Prove-treasury remains later.

### Invoice-bound HTTP 402

The relayer issues a unique 16-byte invoice ID with the quote's amount, mint,
and expiry. The client includes that ID in the private witness; the guest
commits it in the public journal. After settle confirms, the client submits only
the invoice ID and transaction signature. The relayer verifies the successful
transaction, configured program, journal fields, derived nullifier PDA, and
on-chain nullifier account before recording fulfillment in SQLite. Retrying the
same signature returns the durable receipt; a different invoice or replayed
nullifier is rejected. Configure `RELAYER_RPC`; without it, shielded payment
claims fail closed. SQLite is single-instance storage unless moved to a shared
database.

Invoice-bound journals change the SP1 public values and verifying key. The
committed fixture proof is legacy and cannot fulfill these quotes. A new guest
proof and on-chain `vkey_hash` rotation are required before enabling this flow
on Devnet; see [invoice-bound 402 design](https://github.com/pprogrammingg/zk-spot-shield/blob/main/notes/invoice-bound-402.md).

```mermaid
sequenceDiagram
 participant Rel as Relayer
 participant Net as Succinct
 participant W as WebSDK
 Rel-->>Net: 30 Pay prove credits from treasury
 Note over Rel: User fees refill PROVE and SOL
 Note over W: 32 Change note + encrypted backup
 Note over W: 33 Leaf PDA omits the depositor
 Note over W: Payout ATA may belong to wallet R
```

---

## What stays private

```mermaid
flowchart TB
 subgraph privateSide [Private]
 Secret[secret]
 Balance[full balance]
 Path[Merkle path]
 Index[leaf position]
 end
 subgraph publicSide [Public]
 Amount[swap amount]
 Mint[token mint]
 Nullifier[nullifier]
 Root[Merkle root]
 Proof[Groth16 proof]
 DepositLink[deposit tx signer]
 end
 privateSide -->|zero-knowledge proof| publicSide
```

The leaf PDA no longer stores a depositor pubkey. The **deposit transaction** still shows signer D and the SPL transfer. Settle hides the secret and leaf index, but the settle transaction still lists **token accounts** and often the fee payer. Default unlink path: deposit from wallet D, pay wallet R.

See [Solana Program](solana-program.md) for accounts, instruction data vs state, and settle scenarios. See [Security](security.md) for the attack table. Folder map: [README](https://github.com/pprogrammingg/zk-spot-shield#repository).

## Devnet token configuration

The active Devnet deployment uses Circle's classic SPL Token USDC mint
`4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU` (6 decimals) as Token A.
Circle controls its mint authority, so the project admin cannot mint it.
Users must obtain Devnet USDC from [Circle's faucet](https://faucet.circle.com/).
Token B remains a project-controlled test mint. The previous toy-token
deployment and its vault remain separate and are not migrated or spent.
