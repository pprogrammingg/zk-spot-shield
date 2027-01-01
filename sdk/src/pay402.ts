/**
 * Client helpers for invoice-bound HTTP 402 shielded payments.
 * The invoice ID is committed in the settle journal; the confirmed signature
 * identifies the on-chain payment, and the nullifier is the resource receipt.
 */

export type PaymentQuote = {
  amount: number;
  mint_hex: string;
  invoice_id: string;
  expires_at: number;
  pay_via: string;
  hint: string;
  http_status?: number;
  unlock?: string;
  contrast?: string;
};

export type PaidResource = {
  data: string;
  nullifier_hex?: string;
  invoice_id?: string;
};

export type PayAck = {
  paid: boolean;
  invoice_id: string;
  signature: string;
  nullifier_hex: string;
  amount: number;
};

export function quoteUrl(
  base: string,
  opts?: { amount?: number | string; mintHex?: string },
): string {
  const path = `${base.replace(/\/$/, "")}/402/resource`;
  const p = new URLSearchParams();
  if (opts?.amount != null) p.set("amount", String(opts.amount));
  if (opts?.mintHex) {
    const m = opts.mintHex.startsWith("0x") ? opts.mintHex : `0x${opts.mintHex}`;
    p.set("mint", m);
  }
  const q = p.toString();
  return q ? `${path}?${q}` : path;
}

export function payUrl(base: string): string {
  return `${base.replace(/\/$/, "")}/402/pay`;
}

/** Public unlock: Solana transfer/swap signature + payer pubkey (not a nullifier). */
export function payPublicUrl(base: string): string {
  return `${base.replace(/\/$/, "")}/402/pay-public`;
}

export type PayPublicAck = {
  paid: boolean;
  signature: string;
  payer: string;
  amount: number;
};

export function resourcePublicUrl(base: string, signature: string): string {
  return `${quoteUrl(base)}?signature=${encodeURIComponent(signature)}`;
}

export function resourceUrl(base: string, nullifierHex: string): string {
  const nf = nullifierHex.startsWith("0x") ? nullifierHex : `0x${nullifierHex}`;
  return `${quoteUrl(base)}?nullifier=${encodeURIComponent(nf)}`;
}

export function invoiceIdToBytes(invoiceId: string): Buffer {
  const hex = invoiceId.replace(/^0x/i, "");
  if (!/^[0-9a-f]{32}$/i.test(hex) || /^0+$/.test(hex)) {
    throw new Error("invoice_id must be a non-zero 16-byte hex value");
  }
  return Buffer.from(hex, "hex");
}

export function invoicePayBody(invoiceId: string, signature: string): {
  invoice_id: string;
  signature: string;
} {
  const invoiceIdHex = invoiceIdToBytes(invoiceId).toString("hex");
  if (!signature.trim()) throw new Error("settle signature is required");
  return {
    invoice_id: invoiceIdHex,
    signature: signature.trim(),
  };
}
