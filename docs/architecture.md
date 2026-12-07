# Architecture

## System Overview

Streamora consists of three main layers:

### 1. Smart Contract Layer (Soroban)

The `streaming` contract implements the core payment streaming logic:

- **Stream Creation**: Payers initialize streams with recipient, token, amount, and time bounds
- **Vesting Calculation**: Linear vesting based on elapsed time
- **Withdrawal Mechanism**: Recipients claim accrued amounts
- **State Management**: Tracks stream status and withdrawal history

**Key Features:**
- Time-based linear vesting
- Per-stream withdrawal tracking
- Authorization checks (payer/recipient validation)
- Token transfer integration

### 2. SDK Layer (TypeScript)

The `@streamora/sdk` package provides:

- **Type Definitions**: Interfaces for Stream, StreamInfo, and configuration
- **Client API**: StreamoraClient class for contract interaction
- **Calculations**: Vesting amount, withdrawable amount, time-based logic
- **Utilities**: Address validation, formatting, unit conversion
- **No Private Key Storage**: SDK prepares transactions; caller controls signing

**Key Interfaces:**
```rust
struct Recipient {
  pub address: Address,
  pub shares: u32,        // 1..=100; recipient shares sum to 100
  pub withdrawn: i128,
}

struct Stream {
  pub payer: Address,
  pub recipients: Vec<Recipient>,
  pub token: Address,
  pub amount: i128,
  pub start_time: u64,
  pub end_time: u64,
  pub cancelled_at: Option<u64>,
}
```

### 3. Frontend Layer (React + Vite)

The web application provides:

- **Landing Pages**: Hero, features, use cases, documentation
- **Application Dashboard**: Stream management and withdrawal interface
- **Wallet Integration**: Freighter or compatible Stellar wallet connection
- **Transaction Workflow**: Create, withdraw, manage streams

**Architecture:**
- React Router for navigation
- TypeScript for type safety
- Tailwind CSS for styling
- React Query or equivalent for data fetching
- State management (React Context or lightweight store)

## Data Flow

### Stream Creation

1. User connects wallet (Freighter)
2. Frontend calls SDK `prepareCreateStream()`
3. SDK validates inputs and returns transaction data
4. Frontend presents summary to user
5. User signs transaction via wallet
6. Frontend submits signed transaction
7. Contract executes, creates stream, transfers token
8. Frontend displays confirmation

### Withdrawal

1. User selects stream from dashboard
2. Frontend calculates withdrawable amount using SDK
3. User specifies withdrawal amount
4. SDK validates withdrawal amount
5. User signs withdrawal transaction
6. Contract verifies eligibility and updates withdrawn counter
7. Token transferred to recipient
8. Frontend confirms success

## Deployment Architecture

### Testnet
- Deployed to Stellar Futurenet or Testnet
- Used for development and testing
- No real funds at risk

### Mainnet (Future)
- Requires security audit
- Mainnet contract deployment
- Production-grade monitoring

## Contract State

Each stream maintains its payer, a vector of unique recipients and their shares and withdrawn amounts, token, amount, start and end times, and optional cancellation timestamp. The payer must authorize creation and cancellation; each recipient must authorize their withdrawals.

## Storage & TTL

Soroban contract data lives in ledger entries with a time-to-live (TTL). The contract uses `TTL_THRESHOLD = 100_000` and `TTL_EXTEND_TO = 500_000`; Soroban may clamp the requested extension to the network's maximum entry TTL.

- **Persistent stream entries** (`DataKey::Stream`): `load()` extends the entry only when it exists, and `save()` sets the entry and extends its TTL. `load()` is used by stream getters, withdrawals, and cancellation; `save()` is used when a stream is created, withdrawn from, or cancelled. A missing stream does not receive a persistent-entry extension.
- **Contract instance storage**: `extend_instance_ttl()` renews the instance TTL from `load()`, including for read calls and before a missing-stream error. `create_stream()` also renews it after updating the stream counter. Consequently, calls that load a stream renew instance storage, while standalone storage writes do not each trigger a separate instance extension.

The threshold is the remaining TTL below which the contract requests renewal to the target. At approximately five seconds per ledger, these values represent about 5.7 days and 28.9 days, respectively.

### TTL Constants

| Constant | Value | Description |
|---|---|---|
| `TTL_THRESHOLD` | 100,000 ledgers | Remaining TTL below which renewal is requested |
| `TTL_EXTEND_TO` | 500,000 ledgers | Requested new TTL after renewal |

## SDK vs. Smart Contract Responsibilities

**SDK Handles:**
- Input validation (address format, amount ranges, time logic)
- Vesting calculations
- Formatting and display logic
- Transaction preparation

**Contract Handles:**
- Authorization (who can call what)
- Token transfers
- State mutations
- Blockchain-specific validation

## Network Configuration

The SDK supports multiple Soroban networks:
- `testnet`: Stellar Testnet
- `public`: Stellar Public Mainnet
- `standalone`: Local Soroban instance

Configuration passed at client initialization.

## Testing Strategy

- **Contract Tests**: Rust tests in `contracts/streaming/src/test.rs`
- **SDK Tests**: Vitest suite in `sdk/tests/`
- **Integration Tests**: Frontend + SDK + Mock Contract
- **End-to-End**: On testnet with live contract

## Security Considerations

1. **No Private Keys in Frontend**: Wallet provider handles signing
2. **Amount Overflow Prevention**: Use bigint for token calculations
3. **Authorization Checks**: Only eligible parties can withdraw
4. **Time Boundary Validation**: Timestamps checked before vesting
5. **Reentrancy**: Not applicable to Soroban invocations
6. **Token Decimals**: Handled consistently in calculations

See [SECURITY.md](../SECURITY.md) for known limitations.
