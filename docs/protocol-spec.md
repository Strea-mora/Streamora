# Protocol Specification

## Streaming Payment Protocol

### Core Concepts

**Stream**: A time-based payment agreement where a payer commits funds to accrue linearly over time, and one or more recipients can withdraw their allocated accumulated amounts.

**Vesting**: The process by which a stream amount becomes available for withdrawal over time.

**Linear Vesting**: A simple formula where the amount available increases proportionally with elapsed time.

## Stream Structure

A stream is defined by:

```
struct Recipient {
  address: Address,
  shares: u32,             // 1..=100; all recipient shares sum to 100
  withdrawn: i128,         // Amount already withdrawn by this recipient
}

struct Stream {
  payer: Address,
  recipients: Vec<Recipient>,
  token: Address,
  amount: i128,
  start_time: u64,
  end_time: u64,
  cancelled_at: Option<u64>,
}
```

## Vesting Formula

At a given timestamp `t`, the amount vested is calculated as:

```
if t <= startTime:
  vested = 0
elif t >= endTime:
  vested = amount
else:
  vested = floor(amount * (t - startTime) / (endTime - startTime))
```

For each recipient `i`, the withdrawable amount is:

```
recipient_vested = allocations(recipients, vested)[i]
withdrawable = max(0, recipient_vested - recipients[i].withdrawn)
```

`withdrawn` is maintained per recipient and is increased only by that recipient's
withdrawal amount.

### Integer Arithmetic

All calculations use integer arithmetic to avoid floating-point precision issues:

- `amount`: i128 (supports large values and decimals via unit conversion)
- `vested`: Computed with quotient/remainder decomposition so intermediate multiplication cannot overflow i128; division rounds down
- Each recipient's `withdrawn`: i128, tracks cumulative withdrawals for that recipient

Tokens are represented in their smallest unit (e.g., stroops for Stellar):
- 1 XLM = 10,000,000 stroops
- The SDK provides `parseUnits()` and `formatUnits()` helpers.

### Recipient Allocation and Rounding

Recipient addresses must be unique. Their shares are whole-number percentages
that sum to 100. Vested token units are indivisible, so fractional percentage
results need a deterministic whole-unit allocation policy.

For each next vested unit at total `t`, the schedule awards that unit to the
recipient with the greatest weighted deficit:

```
D_i(t) = t * shares_i - 100 * allocated_i
```

`allocated_i` is that recipient's allocation before the next unit is assigned.
Equal deficits are resolved by canonical Stellar address order, independent
of the input recipient order. The schedule assigns one indivisible unit at a
time, so allocations are nonnegative, sum exactly to `V`, and never decrease
as `V` increases. Withdrawals and cancellation use the same allocation
function; previous withdrawals are deducted from each recipient's resulting
entitlement.

The score state repeats every 100 units: over a complete 100-unit block,
recipient `i` receives `shares_i` units, returning its score to the same value.
The contract therefore computes the complete blocks directly and schedules at
most the remaining 99 units. This is equivalent to awarding every unit in
sequence while avoiding work proportional to the stream amount.

This monotone policy does not guarantee a universal one-smallest-unit bound
from each recipient's exact fractional quota. Some recipients can temporarily
be over- or under-quota by more than one unit. For example, with shares
`8/7/4/23/23/3/3/23/3/3`, a vested total of 22, and recipients in canonical
address order, one 23% recipient receives 4 units rather than its exact
5.06-unit quota. That trade-off is necessary to preserve cumulative
entitlements: largest-remainder apportionment is closer to quota at a fixed
total but can reduce a recipient's allocation when the total increases. The
deficit schedule instead prioritizes exact accounting, monotonicity, and
deterministic tie-breaking; withdrawals remain capped by its resulting
allocation.

## Operations

### 1. Create Stream

**Function:** `create_stream(payer, recipients, token, amount, start_time, end_time)`

**Preconditions:**
- Payer is authorized
- There are 1-10 unique recipient addresses
- Each recipient has 1-100 whole-number percentage shares, summing to 100
- `token` is a valid contract address
- `amount > 0`
- `start_time < end_time`
- `end_time > current_time` (the start time may be in the past)
- Payer authorizes the contract call and the token transfer; the token contract
  must accept the transfer and the payer must have sufficient balance

**Effects:**
- Create stream with unique ID
- Transfer `amount` of token from payer to contract (escrowed)
- Emit the `created` event
- Return stream ID

**Error Cases:**
- Invalid addresses
- Negative or zero amount
- Invalid time range
- Insufficient balance
- Token transfer failure

### 2. Get Stream

**Function:** `get_stream(stream_id) -> Stream`

**Returns:** Current stream state

**Error Cases:**
- Stream not found

### 3. Get Vested Amount

**Function:** `get_vested_amount(stream_id, timestamp) -> i128`

**Returns:** Amount vested at the given timestamp

**Notes:**
- Does not require authorization
- Useful for off-chain calculations and UI display

### 4. Withdraw

**Function:** `withdraw(stream_id, who, amount)`

**Preconditions:**
- Caller is one of the stream recipients
- Stream exists
- `amount > 0`
- `amount <=` that recipient's withdrawable entitlement
- Contract has sufficient balance (escrowed)

**Effects:**
- Increment only the matching recipient's `withdrawn` value
- Transfer `amount` of token from contract to recipient
- Emit the `withdrew` event
- Return confirmation

**Error Cases:**
- Stream not found
- Caller is not recipient
- Amount exceeds withdrawable balance
- Token transfer failure

### 5. Cancel Stream

**Function:** `cancel_stream(id) -> i128` (refunded amount)

**Who / when:** only the payer, at any time before it has been cancelled.

**Effects:**
- Vesting freezes at the cancellation timestamp (`cancelled_at`).
- The unvested remainder (`amount - vested`) is refunded to the payer immediately.
- Recipients keep their vested share and can still withdraw it after cancellation.
- The vested amount is allocated using the recipient rounding policy above; prior withdrawals remain deducted from each recipient's allocation.

## Events

### `created`

Published by `create_stream`.

**Topics:** `(symbol_short!("created"), stream_id: u64)`

**Data:** `(payer: Address, amount: i128)`

```
env.events().publish((symbol_short!("created"), id), (payer, amount))
```

### `withdrew`

Published by `withdraw`.

**Topics:** `(symbol_short!("withdrew"), stream_id: u64)`

**Data:** `(recipient: Address, amount: i128)`

```
env.events().publish((symbol_short!("withdrew"), id), (who, amount))
```

### `cancelled`

Published by `cancel_stream`.

**Topics:** `(symbol_short!("cancelled"), stream_id: u64)`

**Data:** `refund: i128`

```
env.events().publish((symbol_short!("cancelled"), id), refund)
```

## Token Handling

The protocol is token-agnostic. Any Stellar-compatible token can be used.

**Token Decimal Handling:**
- Standard Stellar tokens use 7 decimals (XLM, USDC, etc.)
- Contract and SDK handle conversions consistently
- Amount stored in smallest unit (stroops) internally

## Authorization Model

### MVP
- No complex multi-signature
- Payer authorization for creation and cancellation
- Recipient authorization for withdrawal

### Future
- Conditional authorization (e.g., third-party approvers)
- Multi-signature requirements

## Time Handling

- All timestamps are Unix seconds (not milliseconds)
- Contract uses Soroban's ledger time for current time
- SDK `startTime` and `endTime` inputs are Unix seconds; callers using JavaScript
  millisecond timestamps must convert them to seconds before calling the SDK

## Limitations (MVP)

1. **Linear Vesting Only**: No curve-based, milestone-based, or recurring vesting.
2. **Cancellation is payer-only** and cannot be undone.
3. **No Pause/Resume**: Streams run continuously once created.
4. **Fixed Time Bounds**: Cannot be extended or modified.

See ROADMAP for planned features.
