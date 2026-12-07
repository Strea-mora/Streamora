import { Address } from "@stellar/stellar-sdk";

/** floor(amount * (t - start) / (end - start)), clamped to [0, amount]. Mirrors the contract. */
export function calculateVestedAmount(
  amount: bigint,
  startTime: number,
  endTime: number,
  currentTime: number
): bigint {
  if (currentTime <= startTime) return 0n;
  if (currentTime >= endTime) return amount;
  return (amount * BigInt(currentTime - startTime)) / BigInt(endTime - startTime);
}

export function calculateWithdrawable(entitled: bigint, withdrawn: bigint): bigint {
  const a = entitled - withdrawn;
  return a > 0n ? a : 0n;
}

export interface RecipientShare {
  address: string;
  shares: number;
}

function compareCanonicalAddresses(left: string, right: string): number {
  const leftBytes = Address.fromString(left).toScAddress().toXDR();
  const rightBytes = Address.fromString(right).toScAddress().toXDR();
  const length = Math.min(leftBytes.length, rightBytes.length);
  for (let index = 0; index < length; index++) {
    if (leftBytes[index] !== rightBytes[index]) {
      return leftBytes[index] - rightBytes[index];
    }
  }
  return leftBytes.length - rightBytes.length;
}

/**
 * Allocates every vested token unit using the contract's largest-deficit
 * schedule. Complete 100-unit blocks allocate each recipient their share;
 * only the remaining units need individual scheduling.
 */
export function recipientEntitlements(
  vested: bigint,
  recipients: readonly RecipientShare[]
): bigint[] {
  if (vested < 0n) throw new RangeError("Vested amount cannot be negative");
  if (recipients.length < 1 || recipients.length > 10) {
    throw new RangeError("Expected between 1 and 10 recipients");
  }

  const seen = new Set<string>();
  const shares = recipients.map(({ address, shares }) => {
    if (!Number.isInteger(shares) || shares < 1 || shares > 100) {
      throw new RangeError("Recipient shares must be integers from 1 to 100");
    }
    if (seen.has(address)) throw new RangeError("Recipient addresses must be unique");
    seen.add(address);
    return BigInt(shares);
  });
  if (shares.reduce((total, share) => total + share, 0n) !== 100n) {
    throw new RangeError("Recipient shares must sum to 100");
  }

  const wholeBlocks = vested / 100n;
  const partialBlock = Number(vested % 100n);
  const result = shares.map((share) => wholeBlocks * share);
  if (partialBlock === 0) return result;

  const addressOrder = recipients.map((_, index) => index);
  addressOrder.sort((left, right) =>
    compareCanonicalAddresses(recipients[left].address, recipients[right].address)
  );
  const addressRanks = new Array<number>(recipients.length);
  addressOrder.forEach((recipientIndex, rank) => {
    addressRanks[recipientIndex] = rank;
  });

  const partialAllocations = shares.map(() => 0n);
  for (let step = 1n; step <= BigInt(partialBlock); step++) {
    let next = -1;
    for (let index = 0; index < shares.length; index++) {
      if (partialAllocations[index] === shares[index]) continue;
      if (next < 0) {
        next = index;
        continue;
      }

      const score = step * shares[index] - 100n * partialAllocations[index];
      const nextScore = step * shares[next] - 100n * partialAllocations[next];
      if (score > nextScore || (score === nextScore && addressRanks[index] < addressRanks[next])) {
        next = index;
      }
    }
    if (next < 0) throw new Error("Recipient shares cannot cover the remaining allocation");
    partialAllocations[next]++;
  }

  return result.map((allocation, index) => allocation + partialAllocations[index]);
}

/** Returns one recipient's allocation under the contract's deterministic schedule. */
export function recipientEntitlement(
  vested: bigint,
  recipients: readonly RecipientShare[],
  address: string
): bigint {
  const index = recipients.findIndex((recipient) => recipient.address === address);
  if (index < 0) return 0n;
  return recipientEntitlements(vested, recipients)[index];
}

export function isValidAddress(address: string): boolean {
  return /^G[A-Z2-7]{55}$/.test(address);
}

export function isValidContractId(id: string): boolean {
  return /^C[A-Z2-7]{55}$/.test(id);
}

export function formatDate(timestamp: number): string {
  return new Date(timestamp * 1000).toLocaleString("en-US", {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function formatDuration(seconds: number): string {
  const d = Math.floor(seconds / 86400);
  const h = Math.floor((seconds % 86400) / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const parts: string[] = [];
  if (d) parts.push(`${d} day${d > 1 ? "s" : ""}`);
  if (h) parts.push(`${h} hour${h > 1 ? "s" : ""}`);
  if (m) parts.push(`${m} minute${m > 1 ? "s" : ""}`);
  return parts.join(" ") || "0 minutes";
}

export function validateCreateParams(p: {
  recipients: { address: string; shares: number }[];
  token: string;
  amount: bigint;
  startTime: number;
  endTime: number;
}, now = Math.floor(Date.now() / 1000)): string | null {
  if (p.recipients.length < 1 || p.recipients.length > 10) return "Add between 1 and 10 recipients";
  let total = 0;
  const seen = new Set<string>();
  for (const r of p.recipients) {
    if (!isValidAddress(r.address)) return `Invalid recipient address: ${r.address || "(empty)"}`;
    if (seen.has(r.address)) return "Duplicate recipient address";
    seen.add(r.address);
    if (!Number.isInteger(r.shares) || r.shares < 1 || r.shares > 100) return "Each share must be a whole number from 1 to 100";
    total += r.shares;
  }
  if (total !== 100) return `Shares must sum to 100 (currently ${total})`;
  if (!isValidContractId(p.token)) return "Invalid token contract address";
  if (p.amount <= 0n) return "Amount must be greater than zero";
  if (p.startTime >= p.endTime) return "Start time must be before end time";
  if (p.endTime <= now) return "End time must be in the future";
  return null;
}
