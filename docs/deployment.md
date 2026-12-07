# Deployment Guide

## Testnet Deployment

### Prerequisites

- Rust 1.84+ with `soroban-cli` installed (`wasm32v1-none` is available on stable from Rust 1.84)
- The `wasm32v1-none` Rust target (`rustup target add wasm32v1-none`)
- Node.js 18+
- A Stellar testnet account with XLM for fees
- Source code cloned from the repository

### Step 1: Build the Contract

```bash
rustup target add wasm32v1-none
cargo build --manifest-path contracts/Cargo.toml --target wasm32v1-none --release -p streamora-streaming
```

This creates a WebAssembly binary at:
```
contracts/target/wasm32v1-none/release/streamora_streaming.wasm
```

### Step 2: Setup Soroban CLI

Initialize your Soroban configuration:

```bash
soroban config identity create <identity-name>
soroban config network add --global testnet --rpc-url https://soroban-testnet.stellar.org:443 --network-passphrase "Test SDF Network ; September 2015"
```

Get testnet XLM from the Stellar faucet.

### Step 3: Deploy the Contract

```bash
soroban contract deploy \
  --wasm contracts/target/wasm32v1-none/release/streamora_streaming.wasm \
  --source-account <identity-name> \
  --network testnet
```

Save the returned contract ID for later use.

### Step 4: Configure the SDK

Update your client config with the deployed contract ID:

```typescript
import { StreamoraClient } from "@streamora/sdk";

const client = new StreamoraClient({
  network: "testnet",
  contractId: "CABJ22MJTXMZHACHV25MFD6ECVRQ3NRUJ2HYB2B4LVP3PQ6R2N72RN3K",
});
```

The deployed contract ID above is the verified Testnet contract recorded in
[`DEPLOY.md`](../../DEPLOY.md). If you deploy your own copy, replace it with your
returned contract ID.

### Step 5: Test on Testnet

Create a test stream. Replace the example payer and recipient addresses with
valid Testnet G-addresses:

```typescript
const payer = "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF";
const recipient = "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHX";
const nativeToken = "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC";

const prepared = await client.prepareCreateStream({
  payer,
  recipients: [{ address: recipient, shares: 100 }],
  token: nativeToken,
  amount: 1_000_000_000n,
  startTime: Math.floor(Date.now() / 1000),
  endTime: Math.floor(Date.now() / 1000) + 2_592_000,
});

// prepared.xdr is unsigned; a wallet signs it, then it can be submitted with:
// await client.submit(signedXdr);
```

## Local Development with Standalone Soroban

For local testing without testnet:

```bash
# Start local Soroban instance (requires Docker)
soroban network add --global standalone --rpc-url http://localhost:8000

# Deploy locally
soroban contract deploy \
  --wasm contracts/target/wasm32v1-none/release/streamora_streaming.wasm \
  --network standalone
```

## Mainnet Deployment (Future)

Mainnet deployment requires:

1. **Security Audit**: Independent third-party code review
2. **Testnet Validation**: Weeks of testing on testnet
3. **Contract Review**: Final review of deployment configuration
4. **Monitoring**: Real-time monitoring and alert systems
5. **Documentation**: Clear upgrade and rollback procedures

### Mainnet Contract Upgrade Process

Once deployed, contract upgrades are not possible without migration:

1. Deploy new contract with updated code
2. Migrate user streams to new contract
3. Deprecate old contract

This design ensures immutability and security.

## Environment Variables

Create a `.env.example` file for configuration:

```env
# Network Configuration
VITE_NETWORK=testnet
VITE_RPC_URL=https://soroban-testnet.stellar.org:443
VITE_NETWORK_PASSPHRASE=Test SDF Network ; September 2015

# Contract Address
VITE_CONTRACT_ID=CABJ22MJTXMZHACHV25MFD6ECVRQ3NRUJ2HYB2B4LVP3PQ6R2N72RN3K

# Optional: Sentry for error tracking
VITE_SENTRY_DSN=

# Optional: Analytics
VITE_ANALYTICS_ID=
```

## Monitoring and Maintenance

### Recovering archived Soroban state

Streamora stores its stream counter inside the contract instance ledger entry
(and in the instance-storage keyspace) and stores each stream record under a
separate persistent-storage key. The contract renews the contract instance and
its instance storage together, while each stream record has an independent TTL.
Creating a stream renews the instance entry and creates and renews its persistent
record; loading or saving a stream renews both the instance entry and that
specific persistent record. If the instance entry or a stream record expires,
Soroban archives it. The entries are not permanently deleted, but contract code
cannot read or renew them until a transaction restores them first.

The contract cannot initiate restoration itself. Restoration must happen before
the host executes the invocation that accesses the archived key:

- **Protocol 23 and later:** simulate the invocation through Stellar RPC and
  submit the resulting invocation transaction with the RPC-provided archived
  entries in its restore list. The network restores those entries before
  contract execution. `StreamoraClient`'s transaction preparation uses
  `server.prepareTransaction`, which simulates and assembles the invocation.
  RPC simulation results on Protocol 23+ normally include the restore list in
  `transactionData`, rather than a separate `restorePreamble`. Do not construct
  the invocation transaction manually without simulation data. In SDK 14.6.1,
  `server.prepareTransaction` calls simulation and assembles `transactionData`
  into the invocation, so the normal SDK mutation-preparation path preserves
  the Protocol 23+ restore list.
- **Before Protocol 23:** when simulation returns `restorePreamble`, submit a
  separate `RestoreFootprint` transaction first. The current Streamora SDK
  preparation flow does not automatically process that preamble. A wallet or
  operator must sign and submit the restoration transaction, wait for
  confirmation, then rebuild and simulate the original invocation using the
  account's new sequence number.

For example, with the installed `@stellar/stellar-sdk` 14.6.1, the legacy
restore transaction is built from the successful simulation response as
follows. `invocation` is the intended Soroban contract-call transaction and
`source` is its source account:

```typescript
import {
  BASE_FEE,
  Contract,
  nativeToScVal,
  Operation,
  TransactionBuilder,
  rpc,
} from "@stellar/stellar-sdk";

const buildGetStream = async () => {
  const account = await server.getAccount(source);
  return new TransactionBuilder(account, { fee: BASE_FEE, networkPassphrase })
    .addOperation(
      new Contract(contractId).call(
        "get_stream",
        nativeToScVal(BigInt(streamId), { type: "u64" })
      )
    )
    .setTimeout(120)
    .build();
};

let invocation = await buildGetStream();
const simulation = await server.simulateTransaction(invocation);

if (rpc.Api.isSimulationRestore(simulation)) {
  const account = await server.getAccount(source);
  const restore = new TransactionBuilder(account, {
    fee: simulation.restorePreamble.minResourceFee,
    networkPassphrase,
  })
    .setSorobanData(simulation.restorePreamble.transactionData.build())
    .addOperation(Operation.restoreFootprint({}))
    .setTimeout(120)
    .build();

  // Have the source account's wallet sign and submit `restore`.
  // Wait for SUCCESS, then rebuild and simulate the invocation with a fresh
  // account sequence number before signing and submitting it separately.
  invocation = await buildGetStream();
}

const preparedInvocation = await server.prepareTransaction(invocation);
// Have the source account's wallet sign and submit preparedInvocation.
```

`RestoreFootprint` must be the only operation in its transaction. The source
account needs enough native balance for the restoration and subsequent
invocation fees/rent. Restoration initially gives entries the network's
minimum TTL; Streamora's normal contract calls renew accessed entries when
their remaining TTL is below the contract threshold. A simulated read alone
does not commit restoration or TTL renewal.

In the SDK 14.6.1 flow, `getStream(id)` uses `simulateTransaction` for a read
and does not submit a transaction, so it cannot commit restoration or renewal.
To restore and renew on-chain state, submit a real invocation whose footprint
includes the stream (for example, an SDK `prepareWithdraw` or `prepareCancel`
transaction that loads that stream). For a direct `get_stream` invocation, an
operator or wallet must build and submit the invocation (with the simulation-
provided restore list on Protocol 23+), rather than relying on `getStream()`.

To recover an individual stream, simulate an invocation that includes that
stream key. A stream record that is not in the invocation footprint cannot be
restored by that transaction. If a transaction was built without simulation,
or the RPC does not provide the required restore information, it can fail
before contract execution. Check the target network's protocol/RPC behavior
with `getVersionInfo` and `simulateTransaction`; do not assume every network
supports automatic restoration. The public Stellar testnet RPC reported
Protocol 30 when this guidance was checked.

Soroban SDK 21.7.7's local test environment predates Protocol 23's automatic
restore-list behavior. Consequently, the contract unit tests can verify TTL
renewal for live entries but cannot prove restoration of an archived entry.
That recovery path needs an integration test against a Protocol 23+ RPC with
an archived test entry (or a Protocol 23+ host test environment). The older
`restorePreamble` path is verified here against the installed JavaScript SDK's
simulation types and transaction builder; no live archived entry was restored
as part of this documentation change.

### Metrics to Monitor

- Transaction latency
- Success/failure rates
- Token transfer failures
- Stream creation patterns
- Withdrawal patterns

### Log Aggregation

Implement centralized logging for:

- Contract execution errors
- Authorization failures
- Token transfer issues
- Network connectivity problems

### Rollback Plan

If a critical issue is discovered:

1. Alert users immediately
2. Pause new stream creation (if possible)
3. Encourage withdrawals
4. Deploy fixed contract
5. Migrate active streams

## Troubleshooting

### "Invalid WASM"

Ensure the contract is built for the correct target:
```bash
cargo build --manifest-path contracts/Cargo.toml --target wasm32v1-none --release -p streamora-streaming
```

### "Account not found"

Create the account on testnet:
```bash
soroban config identity create my-account
# Fund from faucet
```

### "Contract not found"

Verify the contract ID matches the deployed contract. Check:
```bash
soroban contract info --id <contract-id> --network testnet
```

### "Transaction timeout"

Network may be congested. Retry or increase fee. Check Stellar network status.

## References

- [Soroban Documentation](https://developers.stellar.org/docs/smart-contracts)
- [Stellar State Archival](https://developers.stellar.org/docs/learn/fundamentals/contract-development/storage/state-archival.md)
- [Stellar RPC `simulateTransaction`](https://developers.stellar.org/docs/data/apis/rpc/api-reference/methods/simulateTransaction)
- [Rust `wasm32v1-none` target documentation (Rust 1.84.0)](https://github.com/rust-lang/rust/blob/1.84.0/src/doc/rustc/src/platform-support/wasm32v1-none.md)
- [Stellar Testnet](https://stellar.expert/directory/testnet)
- [Soroban CLI](https://github.com/stellar/rs-soroban-cli)
