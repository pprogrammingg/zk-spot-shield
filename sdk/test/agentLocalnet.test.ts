import { describe, expect, it } from "vitest";
import {
  assertNotDevnetUsdc,
  DEVNET_FIXED,
  mintAToUser,
  DEVNET_USDC_MINT,
  agentCluster,
  type AgentCtx,
} from "../src/agentLocalnet.js";
import { PublicKey } from "@solana/web3.js";

describe("agent cluster pins", () => {
  it("Devnet vault mint A is Circle USDC, not a toy mint", () => {
    expect(DEVNET_FIXED.mintA).toBe(DEVNET_USDC_MINT);
    expect(DEVNET_USDC_MINT).toBe(
      "4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU",
    );
    expect(DEVNET_FIXED.mintB.startsWith("Hfgiz")).toBe(true);
    expect(DEVNET_FIXED.programId).toBe(
      "Ft3nphDiUCyS1deHnt8v7QbsLTUbRqRSyLnymsV6H5k",
    );
    expect(agentCluster()).toBe("localnet");
  });

  it("refuses to mint Devnet USDC", () => {
    expect(() =>
      assertNotDevnetUsdc(new PublicKey(DEVNET_USDC_MINT)),
    ).toThrow(/Circle-issued.*faucet/);
  });

  it("blocks the Devnet admin mint-A path before any RPC call", async () => {
    const previous = process.env.AGENT_CLUSTER;
    process.env.AGENT_CLUSTER = "devnet";
    const ctx: AgentCtx = {
      bundle: {
        ...DEVNET_FIXED,
        userTokenA: "",
        userTokenB: "",
      },
      relayerUrl: "",
      statePath: "",
      rpcUrl: "",
    };
    try {
      await expect(mintAToUser(ctx, 1n)).rejects.toThrow(/cannot be minted/);
    } finally {
      if (previous === undefined) delete process.env.AGENT_CLUSTER;
      else process.env.AGENT_CLUSTER = previous;
    }
  });
});
