import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  invoiceIdToBytes,
  invoicePayBody,
  parseJournalPublic,
  quoteUrl,
  resourceUrl,
} from "../src/index.js";

describe("402 client helpers", () => {
  it("pay body carries invoice and signature, not a wallet or journal", () => {
    const journal = readFileSync(
      join(
        dirname(fileURLToPath(import.meta.url)),
        "../../zk-circuit/fixtures/happy/journal.bin",
      ),
    );
    const pub = parseJournalPublic(journal);
    expect(pub.requestedSwapAmount).toBe(100n);
    const invoiceId = `0x${"5a".repeat(16)}`;
    expect(invoiceIdToBytes(invoiceId)).toEqual(Buffer.alloc(16, 0x5a));
    const body = invoicePayBody(invoiceId, "settle-signature");
    expect(body).toEqual({
      invoice_id: "5a".repeat(16),
      signature: "settle-signature",
    });
    const url = resourceUrl("http://127.0.0.1:8787", pub.nullifier.toString("hex"));
    expect(url).toContain("nullifier=0x");
    expect(url).not.toContain("wallet");
    expect(quoteUrl("http://127.0.0.1:8787")).toBe(
      "http://127.0.0.1:8787/402/resource",
    );
    expect(
      quoteUrl("http://127.0.0.1:8787", {
        amount: 100000,
        mintHex: "0xabab",
      }),
    ).toContain("amount=100000");
  });

  it("rejects malformed invoice IDs and empty settle signatures", () => {
    expect(() => invoiceIdToBytes("00")).toThrow(/16-byte/);
    expect(() => invoicePayBody(`0x${"00".repeat(16)}`, "sig")).toThrow(
      /non-zero/,
    );
    expect(() => invoicePayBody(`0x${"5a".repeat(16)}`, " ")).toThrow(
      /signature/,
    );
  });
});
