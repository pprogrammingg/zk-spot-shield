/** Localnet vs Devnet. RPC + URL `?cluster=` — not a second UI. */

export type Cluster = "localnet" | "devnet";

export const LOCALNET_RPC = "http://127.0.0.1:8899";
export const DEVNET_RPC = "https://api.devnet.solana.com";

export function parseClusterParam(search: string): Cluster | null {
  const q = search.startsWith("?") ? search.slice(1) : search;
  const c = new URLSearchParams(q).get("cluster");
  if (c === "devnet") return "devnet";
  if (c === "localnet") return "localnet";
  return null;
}

export function rpcForCluster(cluster: Cluster): string {
  return cluster === "devnet" ? DEVNET_RPC : LOCALNET_RPC;
}

/** Loopback agent `GET /status` (no Solana RPC). */
export const AGENT_STATUS_POLL_MS = 4_000;

/**
 * On-chain vault / ATA poll. Public Devnet RPC 429s if this is too hot.
 * Localnet can stay faster; Devnet is 15s.
 */
export function chainPollMs(cluster: Cluster): number {
  return cluster === "devnet" ? 15_000 : 8_000;
}

export function clusterFromRpc(rpcList: string): Cluster {
  return rpcList.includes("devnet") ? "devnet" : "localnet";
}

/** Live Devnet vault from `notes/devnet.md`. User ATAs come from the running agent. */
export const DEVNET_VAULT = {
  programId: "Ft3nphDiUCyS1deHnt8v7QbsLTUbRqRSyLnymsV6H5k",
  vaultTokenA: "9i6JyswUKPdVfSXrJQWYsQZjGnQELHLoQBieQWLmP7jy",
  vaultTokenB: "7zaro8a1mLqX4Z2J5cHJfGQnY3CmsXiG75wJnCvdQWEH",
  mintA: "4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU",
  mintB: "HfgizYEd9aVxk6hAXjEtoac1jcVHA7KyrqyJYdm5wqzg",
} as const;
