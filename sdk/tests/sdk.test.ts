import { describe, it, expect, vi } from "vitest";
import { Address, Keypair } from "@stellar/stellar-sdk";
import {
  calculateVestedAmount,
  calculateWithdrawable,
  recipientEntitlements,
  recipientEntitlement,
  parseUnits,
  formatUnits,
  validateCreateParams,
  parseError,
  StreamoraClient,
} from "../src";

const A = "GDHLHKGQFWANAUZF4Z7LI7IJQF4IEUFPMLFVIF7OSQC5K335K5FLKYQE";
const B = "GBBD47UZM2HO7K4E2YSQWPHWVXJ35Z5GBHB5ETUVFSXLBF2ZKOZWS7AG";
const TOKEN = "CABJ22MJTXMZHACHV25MFD6ECVRQ3NRUJ2HYB2B4LVP3PQ6R2N72RN3K";

function canonicalRecipients(shares: number[]) {
  const addresses = Array.from({ length: shares.length }, () => Keypair.random().publicKey());
  addresses.sort((left, right) => Buffer.compare(
    Address.fromString(left).toScAddress().toXDR(),
    Address.fromString(right).toScAddress().toXDR()
  ));
  return shares.map((share, index) => ({ address: addresses[index], shares: share }));
}

function referenceSchedule(vested: bigint, recipients: { address: string; shares: number }[]) {
  const allocations = recipients.map(() => 0n);
  const addressOrder = recipients.map((_, index) => index).sort((left, right) =>
    Buffer.compare(
      Address.fromString(recipients[left].address).toScAddress().toXDR(),
      Address.fromString(recipients[right].address).toScAddress().toXDR()
    )
  );
  const ranks = new Array<number>(recipients.length);
  addressOrder.forEach((index, rank) => { ranks[index] = rank; });
  for (let step = 1n; step <= vested; step++) {
    let next = 0;
    for (let index = 1; index < recipients.length; index++) {
      const score = step * BigInt(recipients[index].shares) - 100n * allocations[index];
      const nextScore = step * BigInt(recipients[next].shares) - 100n * allocations[next];
      if (score > nextScore || (score === nextScore && ranks[index] < ranks[next])) next = index;
    }
    allocations[next]++;
  }
  return allocations;
}

describe("vesting math (mirrors contract)", () => {
  it("boundaries", () => {
    expect(calculateVestedAmount(1000n, 100, 200, 50)).toBe(0n);
    expect(calculateVestedAmount(1000n, 100, 200, 100)).toBe(0n);
    expect(calculateVestedAmount(1000n, 100, 200, 150)).toBe(500n);
    expect(calculateVestedAmount(1000n, 100, 200, 200)).toBe(1000n);
    expect(calculateVestedAmount(1000n, 100, 200, 999)).toBe(1000n);
  });
  it("floors", () => expect(calculateVestedAmount(10n, 0, 3, 1)).toBe(3n));
  it("no float precision loss on large amounts", () => {
    const big = 10n ** 30n;
    expect(calculateVestedAmount(big, 0, 3, 1)).toBe(big / 3n);
  });
  it("withdrawable never negative", () => {
    expect(calculateWithdrawable(100n, 30n)).toBe(70n);
    expect(calculateWithdrawable(100n, 100n)).toBe(0n);
    expect(calculateWithdrawable(50n, 80n)).toBe(0n);
  });
  it("allocates a tied 50/50 unit to the first canonical address", () => {
    const recipients = canonicalRecipients([50, 50]);
    expect(recipientEntitlements(1n, recipients)).toEqual([1n, 0n]);
    expect(recipientEntitlement(1n, recipients, recipients[0].address)).toBe(1n);
  });
  it("matches the contract's sequential reference for uneven and multi-recipient shares", () => {
    const compositions = [
      [60, 40],
      [33, 67],
      [25, 25, 50],
      [1, 1, 1, 1, 3, 69, 11, 13],
      [8, 7, 4, 23, 23, 3, 3, 23, 3, 3],
    ];
    for (const shares of compositions) {
      const recipients = canonicalRecipients(shares);
      for (let vested = 0n; vested <= 201n; vested++) {
        expect(recipientEntitlements(vested, recipients)).toEqual(
          referenceSchedule(vested, recipients)
        );
      }
    }
  });
  it("matches the contract regression example at 46 vested units", () => {
    const recipients = canonicalRecipients([1, 1, 1, 1, 3, 69, 11, 13]);
    expect(recipientEntitlements(46n, recipients)).toEqual([1n, 1n, 0n, 0n, 1n, 32n, 5n, 6n]);
  });
  it("handles zero, fully vested, and very large amounts with bigint arithmetic", () => {
    const recipients = canonicalRecipients([60, 40]);
    expect(recipientEntitlements(0n, recipients)).toEqual([0n, 0n]);
    expect(recipientEntitlements(1000n, recipients)).toEqual([600n, 400n]);

    const amount = (1n << 127n) - 1n;
    const actual = recipientEntitlements(amount, recipients);
    const partial = referenceSchedule(amount % 100n, recipients);
    expect(actual).toEqual([
      (amount / 100n) * 60n + partial[0],
      (amount / 100n) * 40n + partial[1],
    ]);
    expect(actual.reduce((sum, allocation) => sum + allocation, 0n)).toBe(amount);
  });
});

describe("units", () => {
  it("parses and formats exactly", () => {
    expect(parseUnits("1", 7)).toBe(10_000_000n);
    expect(parseUnits("0.0000001", 7)).toBe(1n);
    expect(parseUnits("12.5", 7)).toBe(125_000_000n);
    expect(formatUnits(125_000_000n, 7)).toBe("12.5");
    expect(formatUnits(1n, 7)).toBe("0.0000001");
    expect(formatUnits(0n, 7)).toBe("0");
  });
  it("rejects bad input", () => {
    expect(() => parseUnits("1.00000001", 7)).toThrow();
    expect(() => parseUnits("-1", 7)).toThrow();
    expect(() => parseUnits("abc", 7)).toThrow();
    expect(() => parseUnits("", 7)).toThrow();
  });
});

describe("validateCreateParams", () => {
  const now = 1000;
  const ok = { recipients: [{ address: A, shares: 100 }], token: TOKEN, amount: 5n, startTime: 1100, endTime: 2000 };
  it("accepts valid", () => expect(validateCreateParams(ok, now)).toBeNull());
  it("rejects share sums", () =>
    expect(validateCreateParams({ ...ok, recipients: [{ address: A, shares: 60 }, { address: B, shares: 30 }] }, now)).toMatch(/sum to 100/));
  it("rejects duplicates", () =>
    expect(validateCreateParams({ ...ok, recipients: [{ address: A, shares: 50 }, { address: A, shares: 50 }] }, now)).toMatch(/Duplicate/));
  it("rejects bad address / token / amount / times", () => {
    expect(validateCreateParams({ ...ok, recipients: [{ address: "x", shares: 100 }] }, now)).toMatch(/Invalid recipient/);
    expect(validateCreateParams({ ...ok, token: "G123" }, now)).toMatch(/token/);
    expect(validateCreateParams({ ...ok, amount: 0n }, now)).toMatch(/Amount/);
    expect(validateCreateParams({ ...ok, startTime: 2000 }, now)).toMatch(/Start/);
    expect(validateCreateParams({ ...ok, startTime: 100, endTime: 900 }, now)).toMatch(/future/);
  });
});

describe("errors", () => {
  it("maps contract error codes", () => {
    expect(parseError(new Error("HostError: Error(Contract, #6)")).message).toMatch(/Nothing is available/);
    expect(parseError(new Error("HostError: Error(Contract, #8)")).code).toBe(8);
  });
  it("detects RPC outages", () => expect(parseError(new Error("fetch failed")).message).toMatch(/RPC/));
});

describe("StreamoraClient", () => {
  it("rejects invalid contract id", () =>
    expect(() => new StreamoraClient({ network: "testnet", contractId: "nope" })).toThrow());
  it("computes contract-matching withdrawable locally, freezing at cancellation", () => {
    const recipients = canonicalRecipients([60, 40]).map((recipient) => ({
      ...recipient,
      withdrawn: 0n,
    }));
    const s = {
      id: 1n, payer: B, token: TOKEN, amount: 1000n, startTime: 1000, endTime: 2000, cancelledAt: 1250,
      recipients,
    };
    expect(StreamoraClient.withdrawableAt(s, recipients[0].address, 1500)).toBe(150n);
    expect(StreamoraClient.withdrawableAt(s, recipients[1].address, 1500)).toBe(100n);
  });
  it("uses the contract allocation for local withdrawable previews", () => {
    const recipients = canonicalRecipients([50, 50]).map((recipient) => ({
      ...recipient,
      withdrawn: 0n,
    }));
    const s = {
      id: 1n,
      payer: A,
      token: TOKEN,
      amount: 1n,
      startTime: 0,
      endTime: 1,
      cancelledAt: null,
      recipients,
    };
    expect(StreamoraClient.withdrawableAt(s, recipients[0].address, 1)).toBe(1n);
    expect(StreamoraClient.withdrawableAt(s, recipients[1].address, 1)).toBe(0n);
  });
  it("blocks invalid create before any network call", () => {
    const c = new StreamoraClient({ network: "testnet", contractId: TOKEN });
    expect(() => c.prepareCreateStream({ payer: A, recipients: [], token: TOKEN, amount: 1n, startTime: 1, endTime: 2 })).toThrow();
  });
});

describe("read path", () => {
  it("READ_SOURCE is a valid ed25519 public key (a bad one broke every read in the browser)", async () => {
    const { READ_SOURCE } = await import("../src/client");
    const { StrKey } = await import("@stellar/stellar-sdk");
    expect(StrKey.isValidEd25519PublicKey(READ_SOURCE)).toBe(true);
  });

  it("builds and simulates a read without throwing before the network call", async () => {
    const c = new StreamoraClient({ network: "testnet", contractId: TOKEN });
    const sim = vi.fn().mockResolvedValue({ error: "HostError: Error(Contract, #4)" });
    (c.server as unknown as { simulateTransaction: unknown }).simulateTransaction = sim;
    await expect(c.getStream(1n)).rejects.toThrow(/Stream not found/);
    expect(sim).toHaveBeenCalledOnce();
  });
});
