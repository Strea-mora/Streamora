#![no_std]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, token, Address, Env, Vec,
};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    InvalidAmount = 1,
    InvalidTimes = 2,
    InvalidRecipients = 3,
    StreamNotFound = 4,
    NotRecipient = 5,
    NothingToWithdraw = 6,
    AlreadyCancelled = 7,
    AmountExceedsWithdrawable = 8,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recipient {
    pub address: Address,
    /// Percentage of the stream, 1..=100. All shares must sum to 100.
    pub shares: u32,
    pub withdrawn: i128,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stream {
    pub payer: Address,
    pub recipients: Vec<Recipient>,
    pub token: Address,
    pub amount: i128,
    pub start_time: u64,
    pub end_time: u64,
    /// Set when the payer cancels; vesting freezes at this timestamp.
    pub cancelled_at: Option<u64>,
}

#[contracttype]
enum DataKey {
    Counter,
    Stream(u64),
}

// Renew entries only when they are approaching expiry. The Soroban host clamps
// extensions to the network's max_entry_ttl.
const TTL_THRESHOLD: u32 = 100_000;
const TTL_EXTEND_TO: u32 = 500_000;

fn extend_instance_ttl(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(TTL_THRESHOLD, TTL_EXTEND_TO);
}

/// floor(amount * (t - start) / (end - start)), clamped to [0, amount].
pub fn vested_at(amount: i128, start: u64, end: u64, t: u64) -> i128 {
    if amount <= 0 || t <= start {
        0
    } else if t >= end {
        amount
    } else {
        let duration = (end - start) as i128;
        let elapsed = (t - start) as i128;
        let whole = (amount / duration)
            .checked_mul(elapsed)
            .expect("vested amount whole component must fit i128");
        let fractional = ((amount % duration) as u128)
            .checked_mul(elapsed as u128)
            .expect("vested amount remainder product must fit u128")
            / duration as u128;
        whole
            .checked_add(fractional as i128)
            .expect("vested amount must fit i128")
    }
}

fn effective_time(s: &Stream, now: u64) -> u64 {
    match s.cancelled_at {
        Some(c) if c < now => c,
        _ => now,
    }
}

fn load(env: &Env, id: u64) -> Result<Stream, Error> {
    extend_instance_ttl(env);
    let key = DataKey::Stream(id);
    let stream = env.storage().persistent().get(&key);
    if stream.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
    }
    stream.ok_or(Error::StreamNotFound)
}

fn save(env: &Env, id: u64, s: &Stream) {
    let key = DataKey::Stream(id);
    env.storage().persistent().set(&key, s);
    env.storage()
        .persistent()
        .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
}

/// Awards each next unit to the recipient with the greatest weighted deficit.
/// The allocation state repeats every 100 units, so only the remainder needs
/// to be scheduled; canonical address order resolves score ties.
fn allocations(s: &Stream, vested: i128) -> [i128; 10] {
    let whole_blocks = vested / 100;
    let partial_block = (vested % 100) as u32;
    let mut result = [0i128; 10];
    let mut partial_allocations = [0u32; 10];
    let recipient_count = s.recipients.len() as usize;
    let mut shares = [0u32; 10];
    let mut address_ranks = [0u32; 10];

    for (index, current) in s.recipients.iter().enumerate() {
        shares[index] = current.shares;
        result[index] = whole_blocks
            .checked_mul(current.shares as i128)
            .expect("recipient whole-block allocation must fit i128");
    }
    if partial_block == 0 {
        return result;
    }

    let mut address_order = [0usize; 10];
    for (index, slot) in address_order.iter_mut().enumerate().take(recipient_count) {
        *slot = index;
    }
    for index in 1..recipient_count {
        let mut position = index;
        while position > 0 {
            let current = s.recipients.get(address_order[position] as u32).unwrap();
            let previous = s
                .recipients
                .get(address_order[position - 1] as u32)
                .unwrap();
            if current.address < previous.address {
                address_order.swap(position, position - 1);
                position -= 1;
            } else {
                break;
            }
        }
    }
    for (rank, recipient_index) in address_order.iter().enumerate().take(recipient_count) {
        address_ranks[*recipient_index] = rank as u32;
    }

    for step in 1..=partial_block {
        let mut next: Option<usize> = None;
        for index in 0..recipient_count {
            let allocated = partial_allocations[index];
            if allocated == shares[index] {
                continue;
            }
            if let Some(current_index) = next {
                let candidate_score = step as i32 * shares[index] as i32 - 100 * allocated as i32;
                let current_score = step as i32 * shares[current_index] as i32
                    - 100 * partial_allocations[current_index] as i32;
                if candidate_score > current_score
                    || (candidate_score == current_score
                        && (address_ranks[index] < address_ranks[current_index]
                            || (address_ranks[index] == address_ranks[current_index]
                                && index < current_index)))
                {
                    next = Some(index);
                }
            } else {
                next = Some(index);
            }
        }
        let next = next.expect("recipient shares must cover each partial-block unit");
        partial_allocations[next] += 1;
    }

    for index in 0..recipient_count {
        result[index] = result[index]
            .checked_add(partial_allocations[index] as i128)
            .expect("recipient allocation must fit i128");
    }
    result
}

fn entitlement(s: &Stream, recipient_index: usize, vested: i128) -> i128 {
    allocations(s, vested)[recipient_index]
}

#[contract]
pub struct StreamingContract;

#[contractimpl]
impl StreamingContract {
    /// Creates a stream, escrows `amount` of `token` from `payer`, returns the stream id.
    pub fn create_stream(
        env: Env,
        payer: Address,
        recipients: Vec<(Address, u32)>,
        token: Address,
        amount: i128,
        start_time: u64,
        end_time: u64,
    ) -> Result<u64, Error> {
        payer.require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if start_time >= end_time || end_time <= env.ledger().timestamp() {
            return Err(Error::InvalidTimes);
        }
        if recipients.is_empty() || recipients.len() > 10 {
            return Err(Error::InvalidRecipients);
        }
        let mut total: u32 = 0;
        let mut rs: Vec<Recipient> = Vec::new(&env);
        for (address, shares) in recipients.iter() {
            if shares == 0 || shares > 100 {
                return Err(Error::InvalidRecipients);
            }
            if rs.iter().any(|recipient| recipient.address == address) {
                return Err(Error::InvalidRecipients);
            }
            total += shares;
            rs.push_back(Recipient {
                address,
                shares,
                withdrawn: 0,
            });
        }
        if total != 100 {
            return Err(Error::InvalidRecipients);
        }

        token::Client::new(&env, &token).transfer(&payer, &env.current_contract_address(), &amount);

        extend_instance_ttl(&env);
        let id: u64 = env.storage().instance().get(&DataKey::Counter).unwrap_or(0) + 1;
        env.storage().instance().set(&DataKey::Counter, &id);
        extend_instance_ttl(&env);
        let stream = Stream {
            payer: payer.clone(),
            recipients: rs,
            token,
            amount,
            start_time,
            end_time,
            cancelled_at: None,
        };
        save(&env, id, &stream);
        env.events()
            .publish((symbol_short!("created"), id), (payer, amount));
        Ok(id)
    }

    pub fn get_stream(env: Env, id: u64) -> Result<Stream, Error> {
        load(&env, id)
    }

    /// Total vested for the whole stream at `at_time` (ignores cancellation).
    pub fn get_vested_amount(env: Env, id: u64, at_time: u64) -> Result<i128, Error> {
        let s = load(&env, id)?;
        Ok(vested_at(s.amount, s.start_time, s.end_time, at_time))
    }

    /// Amount `who` can withdraw right now.
    pub fn get_withdrawable(env: Env, id: u64, who: Address) -> Result<i128, Error> {
        let s = load(&env, id)?;
        let vested = vested_at(
            s.amount,
            s.start_time,
            s.end_time,
            effective_time(&s, env.ledger().timestamp()),
        );
        for (index, r) in s.recipients.iter().enumerate() {
            if r.address == who {
                let e = entitlement(&s, index, vested);
                return Ok((e - r.withdrawn).max(0));
            }
        }
        Err(Error::NotRecipient)
    }

    pub fn withdraw(env: Env, id: u64, who: Address, amount: i128) -> Result<(), Error> {
        who.require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        let mut s = load(&env, id)?;
        let now = env.ledger().timestamp();
        let mut idx: Option<u32> = None;
        for (i, r) in s.recipients.iter().enumerate() {
            if r.address == who {
                idx = Some(i as u32);
            }
        }
        let i = idx.ok_or(Error::NotRecipient)?;
        let mut r = s.recipients.get(i).unwrap();
        let vested = vested_at(s.amount, s.start_time, s.end_time, effective_time(&s, now));
        let available = (entitlement(&s, i as usize, vested) - r.withdrawn).max(0);
        if available == 0 {
            return Err(Error::NothingToWithdraw);
        }
        if amount > available {
            return Err(Error::AmountExceedsWithdrawable);
        }
        r.withdrawn = r
            .withdrawn
            .checked_add(amount)
            .ok_or(Error::AmountExceedsWithdrawable)?;
        s.recipients.set(i, r);
        save(&env, id, &s);
        token::Client::new(&env, &s.token).transfer(&env.current_contract_address(), &who, &amount);
        env.events()
            .publish((symbol_short!("withdrew"), id), (who, amount));
        Ok(())
    }

    /// Payer-only, any time. Vesting freezes now; the unvested remainder is
    /// refunded to the payer. Recipients keep their vested share and may still withdraw it.
    pub fn cancel_stream(env: Env, id: u64) -> Result<i128, Error> {
        let mut s = load(&env, id)?;
        s.payer.require_auth();
        if s.cancelled_at.is_some() {
            return Err(Error::AlreadyCancelled);
        }
        let now = env.ledger().timestamp();
        let vested = vested_at(s.amount, s.start_time, s.end_time, now);
        // The vested pool is fully apportioned using the same schedule as withdrawals.
        let refund = s.amount - vested;
        s.cancelled_at = Some(now);
        save(&env, id, &s);
        if refund > 0 {
            token::Client::new(&env, &s.token).transfer(
                &env.current_contract_address(),
                &s.payer,
                &refund,
            );
        }
        env.events()
            .publish((symbol_short!("cancelled"), id), refund);
        Ok(refund)
    }
}

#[cfg(test)]
mod test;
