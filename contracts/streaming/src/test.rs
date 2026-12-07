extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{
        storage::{Instance as _, Persistent as _},
        Address as _, Ledger, MockAuth, MockAuthInvoke,
    },
    token::{StellarAssetClient, TokenClient},
    vec, Address, Env, IntoVal, InvokeError,
};
use std::println;

struct Ctx<'a> {
    env: Env,
    client: StreamingContractClient<'a>,
    token: TokenClient<'a>,
    payer: Address,
    alice: Address,
    bob: Address,
}

fn setup<'a>() -> Ctx<'a> {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(1000);
    let admin = Address::generate(&env);
    let sac = env.register_stellar_asset_contract_v2(admin);
    let payer = Address::generate(&env);
    StellarAssetClient::new(&env, &sac.address()).mint(&payer, &10_000);
    let id = env.register_contract(None, StreamingContract);
    let client = StreamingContractClient::new(&env, &id);
    let token = TokenClient::new(&env, &sac.address());
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);
    Ctx {
        env,
        client,
        token,
        payer,
        alice,
        bob,
    }
}

fn create(c: &Ctx) -> u64 {
    c.client.create_stream(
        &c.payer,
        &vec![&c.env, (c.alice.clone(), 60u32), (c.bob.clone(), 40u32)],
        &c.token.address,
        &1000,
        &1000,
        &2000,
    )
}

fn stream_with_shares(env: &Env, shares: &[u32], addresses: &[Address], amount: i128) -> Stream {
    let mut recipients = Vec::new(env);
    for (index, share) in shares.iter().enumerate() {
        recipients.push_back(Recipient {
            address: addresses[index].clone(),
            shares: *share,
            withdrawn: 0,
        });
    }
    Stream {
        payer: addresses[0].clone(),
        recipients,
        token: addresses[0].clone(),
        amount,
        start_time: 0,
        end_time: 100,
        cancelled_at: None,
    }
}

fn reference_schedule(stream: &Stream, max_vested: usize) -> std::vec::Vec<[i128; 10]> {
    let recipient_count = stream.recipients.len() as usize;
    let mut shares = [0u32; 10];
    let mut address_ranks = [0usize; 10];
    for (index, recipient) in stream.recipients.iter().enumerate() {
        shares[index] = recipient.shares;
        for other in stream.recipients.iter() {
            if other.address < recipient.address {
                address_ranks[index] += 1;
            }
        }
    }
    let mut result = std::vec::Vec::with_capacity(max_vested + 1);
    let mut assigned = [0i128; 10];
    result.push(assigned);

    for step in 1..=max_vested {
        let mut next: Option<usize> = None;
        for index in 0..recipient_count {
            if let Some(current_index) = next {
                let score = step as i128 * shares[index] as i128 - 100 * assigned[index];
                let current_score =
                    step as i128 * shares[current_index] as i128 - 100 * assigned[current_index];
                if score > current_score
                    || (score == current_score
                        && address_ranks[index] < address_ranks[current_index])
                {
                    next = Some(index);
                }
            } else {
                next = Some(index);
            }
        }
        assigned[next.expect("positive shares must cover every reference unit")] += 1;
        result.push(assigned);
    }
    result
}

fn collect_compositions(
    total: u32,
    parts: usize,
    prefix: &mut std::vec::Vec<u32>,
    output: &mut std::vec::Vec<std::vec::Vec<u32>>,
) {
    if parts == 1 {
        if total > 0 {
            let mut composition = prefix.clone();
            composition.push(total);
            output.push(composition);
        }
        return;
    }
    for share in 1..=total - (parts as u32 - 1) {
        prefix.push(share);
        collect_compositions(total - share, parts - 1, prefix, output);
        prefix.pop();
    }
}

fn assert_matches_reference(stream: &Stream, reference: &[[i128; 10]], vested: usize) {
    let actual = allocations(stream, vested as i128);
    assert_eq!(actual, reference[vested]);
    assert_eq!(
        actual[..stream.recipients.len() as usize]
            .iter()
            .sum::<i128>(),
        vested as i128
    );
    for allocation in actual.iter().take(stream.recipients.len() as usize) {
        assert!(*allocation >= 0);
        assert!(*allocation <= vested as i128);
        assert!(*allocation <= stream.amount);
    }
}

fn advance_entry_near_expiry(c: &Ctx, ttl: u32) {
    let remaining_before_threshold = TTL_THRESHOLD / 2;
    assert!(ttl > remaining_before_threshold);
    c.env.as_contract(&c.token.address, || {
        c.env
            .storage()
            .instance()
            .extend_ttl(TTL_EXTEND_TO, TTL_EXTEND_TO)
    });
    c.env
        .ledger()
        .set_sequence_number(c.env.ledger().sequence() + ttl - remaining_before_threshold);
}

fn stream_ttl(c: &Ctx, key: &DataKey) -> u32 {
    c.env.as_contract(&c.client.address, || {
        c.env.storage().persistent().get_ttl(key)
    })
}

fn stored_stream(c: &Ctx, id: u64) -> Stream {
    c.env.as_contract(&c.client.address, || {
        c.env
            .storage()
            .persistent()
            .get(&DataKey::Stream(id))
            .unwrap()
    })
}

fn instance_ttl(c: &Ctx) -> u32 {
    c.env
        .as_contract(&c.client.address, || c.env.storage().instance().get_ttl())
}

#[test]
fn vesting_boundaries() {
    assert_eq!(vested_at(1000, 100, 200, 50), 0);
    assert_eq!(vested_at(1000, 100, 200, 100), 0);
    assert_eq!(vested_at(1000, 100, 200, 150), 500);
    assert_eq!(vested_at(1000, 100, 200, 200), 1000);
    assert_eq!(vested_at(1000, 100, 200, 999), 1000);
    assert_eq!(vested_at(10, 0, 3, 1), 3); // floor(10/3)
    assert_eq!(vested_at(i128::MAX, 10, 20, 9), 0);
    assert_eq!(vested_at(i128::MAX, 10, 20, 10), 0);
    assert_eq!(vested_at(i128::MAX, 10, 20, 15), i128::MAX / 2);
    assert_eq!(vested_at(i128::MAX, 10, 20, 20), i128::MAX);
    assert_eq!(vested_at(i128::MAX, 10, 20, 21), i128::MAX);
    assert_eq!(vested_at(i128::MAX, 0, 3, 1), i128::MAX / 3);
    assert_eq!(
        vested_at(i128::MAX, u64::MAX - 10, u64::MAX, u64::MAX - 5),
        i128::MAX / 2
    );
}

#[test]
fn create_escrows_funds() {
    let c = setup();
    let id = create(&c);
    assert_eq!(id, 1);
    assert_eq!(c.token.balance(&c.payer), 9_000);
    assert_eq!(c.token.balance(&c.client.address), 1_000);
}

#[test]
fn stream_ttl_extends_when_accessed() {
    let c = setup();
    let id = create(&c);
    let key = DataKey::Stream(id);
    advance_entry_near_expiry(&c, stream_ttl(&c, &key));

    assert!(stream_ttl(&c, &key) < TTL_THRESHOLD);
    c.client.get_stream(&id);
    assert!(stream_ttl(&c, &key) >= TTL_EXTEND_TO);
}

#[test]
fn stream_ttl_extends_when_modified() {
    let c = setup();
    let id = create(&c);
    let key = DataKey::Stream(id);
    advance_entry_near_expiry(&c, stream_ttl(&c, &key));
    c.env.ledger().set_timestamp(1500);

    c.client.withdraw(&id, &c.alice, &300);

    assert_eq!(
        stored_stream(&c, id).recipients.get(0).unwrap().withdrawn,
        300
    );
    assert!(stream_ttl(&c, &key) >= TTL_EXTEND_TO);
}

#[test]
fn instance_ttl_is_maintained_when_contract_state_is_accessed() {
    let c = setup();
    let id = create(&c);
    advance_entry_near_expiry(&c, instance_ttl(&c));

    assert!(instance_ttl(&c) < TTL_THRESHOLD);
    c.client.get_stream(&id);
    assert!(instance_ttl(&c) >= TTL_EXTEND_TO);
}

#[test]
fn withdrawal_works_after_stream_ttl_extension() {
    let c = setup();
    let id = create(&c);
    let key = DataKey::Stream(id);
    advance_entry_near_expiry(&c, stream_ttl(&c, &key));
    c.env.ledger().set_timestamp(1500);

    c.client.get_stream(&id);
    assert!(stream_ttl(&c, &key) >= TTL_EXTEND_TO);
    c.client.withdraw(&id, &c.alice, &300);

    assert_eq!(c.token.balance(&c.alice), 300);
    assert_eq!(c.client.get_withdrawable(&id, &c.alice), 0);
}

#[test]
fn cancellation_refunds_after_stream_ttl_extension() {
    let c = setup();
    let id = create(&c);
    let key = DataKey::Stream(id);
    advance_entry_near_expiry(&c, stream_ttl(&c, &key));
    c.env.ledger().set_timestamp(1250);

    c.client.get_stream(&id);
    assert!(stream_ttl(&c, &key) >= TTL_EXTEND_TO);
    assert_eq!(c.client.cancel_stream(&id), 750);

    assert_eq!(c.token.balance(&c.payer), 9_750);
    assert_eq!(c.client.get_stream(&id).cancelled_at, Some(1250));
}

#[test]
fn create_rejects_invalid_inputs() {
    let c = setup();
    let t = &c.token.address;
    let one = vec![&c.env, (c.alice.clone(), 100u32)];
    let bad_sum = vec![&c.env, (c.alice.clone(), 60u32), (c.bob.clone(), 30u32)];
    let empty: Vec<(Address, u32)> = vec![&c.env];
    assert_eq!(
        c.client
            .try_create_stream(&c.payer, &one, t, &0, &1000, &2000),
        Err(Ok(Error::InvalidAmount))
    );
    assert_eq!(
        c.client
            .try_create_stream(&c.payer, &one, t, &-5, &1000, &2000),
        Err(Ok(Error::InvalidAmount))
    );
    assert_eq!(
        c.client
            .try_create_stream(&c.payer, &one, t, &10, &2000, &1000),
        Err(Ok(Error::InvalidTimes))
    );
    assert_eq!(
        c.client
            .try_create_stream(&c.payer, &one, t, &10, &500, &900),
        Err(Ok(Error::InvalidTimes))
    );
    assert_eq!(
        c.client
            .try_create_stream(&c.payer, &bad_sum, t, &10, &1000, &2000),
        Err(Ok(Error::InvalidRecipients))
    );
    assert_eq!(
        c.client
            .try_create_stream(&c.payer, &empty, t, &10, &1000, &2000),
        Err(Ok(Error::InvalidRecipients))
    );
}

#[test]
fn create_rejects_duplicate_recipients_without_escrowing_funds() {
    let c = setup();
    let single_duplicate = vec![&c.env, (c.alice.clone(), 50u32), (c.alice.clone(), 50u32)];
    let multiple_duplicates = vec![
        &c.env,
        (c.alice.clone(), 30u32),
        (c.bob.clone(), 20u32),
        (c.alice.clone(), 25u32),
        (c.bob.clone(), 25u32),
    ];
    let payer_before = c.token.balance(&c.payer);
    let contract_before = c.token.balance(&c.client.address);

    assert_eq!(
        c.client.try_create_stream(
            &c.payer,
            &single_duplicate,
            &c.token.address,
            &1000,
            &1000,
            &2000
        ),
        Err(Ok(Error::InvalidRecipients))
    );
    assert_eq!(
        c.client.try_create_stream(
            &c.payer,
            &multiple_duplicates,
            &c.token.address,
            &1000,
            &1000,
            &2000
        ),
        Err(Ok(Error::InvalidRecipients))
    );

    assert_eq!(c.token.balance(&c.payer), payer_before);
    assert_eq!(c.token.balance(&c.client.address), contract_before);
}

#[test]
fn create_accepts_unique_multi_recipient_allocations() {
    let c = setup();
    let recipients = vec![
        &c.env,
        (c.alice.clone(), 25u32),
        (c.bob.clone(), 35u32),
        (Address::generate(&c.env), 40u32),
    ];

    let id = c
        .client
        .create_stream(&c.payer, &recipients, &c.token.address, &1000, &1000, &2000);

    assert_eq!(c.client.get_stream(&id).recipients.len(), 3);
    assert_eq!(c.token.balance(&c.payer), 9_000);
    assert_eq!(c.token.balance(&c.client.address), 1_000);
}

#[test]
fn weighted_allocations_account_for_small_amounts() {
    let c = setup();
    let mut recipients = [Address::generate(&c.env), Address::generate(&c.env)];
    recipients.sort();
    let one_unit = vec![
        &c.env,
        (recipients[1].clone(), 50u32),
        (recipients[0].clone(), 50u32),
    ];
    let one_unit_id =
        c.client
            .create_stream(&c.payer, &one_unit, &c.token.address, &1, &1000, &2000);

    let thirds = vec![
        &c.env,
        (c.alice.clone(), 33u32),
        (c.bob.clone(), 33u32),
        (Address::generate(&c.env), 34u32),
    ];
    let seven_units_id =
        c.client
            .create_stream(&c.payer, &thirds, &c.token.address, &7, &1000, &2000);
    c.env.ledger().set_timestamp(2000);

    assert_eq!(c.client.get_withdrawable(&one_unit_id, &recipients[0]), 1);
    assert_eq!(c.client.get_withdrawable(&one_unit_id, &recipients[1]), 0);
    assert_eq!(c.client.get_withdrawable(&seven_units_id, &c.alice), 2);
    assert_eq!(c.client.get_withdrawable(&seven_units_id, &c.bob), 2);
    let stream = c.client.get_stream(&seven_units_id);
    let last_recipient = stream.recipients.get(2).unwrap().address;
    assert_eq!(
        c.client.get_withdrawable(&seven_units_id, &last_recipient),
        3
    );
}

#[test]
fn weighted_allocations_are_complete_and_monotonic() {
    let env = Env::default();
    let mut recipients = Vec::new(&env);
    recipients.push_back(Recipient {
        address: Address::generate(&env),
        shares: 40,
        withdrawn: 0,
    });
    recipients.push_back(Recipient {
        address: Address::generate(&env),
        shares: 20,
        withdrawn: 0,
    });
    recipients.push_back(Recipient {
        address: Address::generate(&env),
        shares: 40,
        withdrawn: 0,
    });
    let stream = Stream {
        payer: Address::generate(&env),
        recipients,
        token: Address::generate(&env),
        amount: 300,
        start_time: 0,
        end_time: 300,
        cancelled_at: None,
    };
    let mut previous = [0i128; 3];

    for vested in 0..=300 {
        let current = [
            entitlement(&stream, 0, vested),
            entitlement(&stream, 1, vested),
            entitlement(&stream, 2, vested),
        ];
        assert_eq!(current.iter().sum::<i128>(), vested);
        for index in 0..3 {
            assert!(current[index] >= previous[index]);
            previous[index] = current[index];
        }
    }

    let maximum_allocations = [
        entitlement(&stream, 0, i128::MAX),
        entitlement(&stream, 1, i128::MAX),
        entitlement(&stream, 2, i128::MAX),
    ];
    assert_eq!(maximum_allocations.iter().sum::<i128>(), i128::MAX);
}

#[test]
fn largest_deficit_exhaustive_small_compositions_match_reference() {
    let env = Env::default();
    env.budget().reset_unlimited();
    let mut addresses = [
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
    ];
    addresses.sort();

    for recipient_count in 1..=3 {
        let mut compositions = std::vec::Vec::new();
        collect_compositions(
            100,
            recipient_count,
            &mut std::vec::Vec::new(),
            &mut compositions,
        );
        for shares in compositions {
            let stream = stream_with_shares(&env, &shares, &addresses[..recipient_count], 250);
            let reference = reference_schedule(&stream, 201);
            let mut previous = [0i128; 10];
            for vested in 0..=100 {
                assert_matches_reference(&stream, &reference, vested);
                for (index, current) in reference[vested].iter().enumerate().take(recipient_count) {
                    assert!(*current >= previous[index]);
                    previous[index] = *current;
                }
            }
            for vested in [101, 199, 200, 201] {
                assert_matches_reference(&stream, &reference, vested);
            }
            assert_eq!(allocations(&stream, 100), allocations(&stream, 100));
        }
    }
}

#[test]
fn largest_deficit_representative_compositions_match_reference() {
    let env = Env::default();
    env.budget().reset_unlimited();
    let mut addresses = [
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
    ];
    addresses.sort();
    let compositions = [
        std::vec![1, 1, 1, 1, 3, 69, 11, 13],
        std::vec![8, 7, 4, 23, 23, 3, 3, 23, 3, 3],
        std::vec![25, 25, 25, 25],
        std::vec![91, 1, 1, 1, 1, 1, 1, 1, 1, 1],
        std::vec![1, 99],
        std::vec![50, 50],
        std::vec![10, 10, 10, 10, 10, 10, 10, 10, 10, 10],
        std::vec![20, 20, 20, 20, 20],
        std::vec![50, 25, 15, 10],
        std::vec![40, 30, 20, 10],
    ];

    for shares in compositions {
        let recipient_count = shares.len();
        let input_addresses: std::vec::Vec<Address> =
            addresses[..recipient_count].iter().rev().cloned().collect();
        let stream = stream_with_shares(&env, &shares, &input_addresses, 500);
        let reference = reference_schedule(&stream, 401);
        let mut previous = [0i128; 10];
        for vested in 0..=401 {
            assert_matches_reference(&stream, &reference, vested);
            for (index, current) in reference[vested].iter().enumerate().take(recipient_count) {
                assert!(*current >= previous[index]);
                previous[index] = *current;
            }
        }
    }
}

#[test]
fn largest_deficit_has_no_universal_one_unit_quota_bound() {
    let env = Env::default();
    let mut addresses = [
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
    ];
    addresses.sort();
    let shares = [8, 7, 4, 23, 23, 3, 3, 23, 3, 3];
    let stream = stream_with_shares(&env, &shares, &addresses, 100);

    assert_eq!(allocations(&stream, 22), [2, 1, 1, 5, 5, 1, 1, 4, 1, 1]);
    assert_eq!(
        allocations(&stream, 22)[7],
        4,
        "the 23% recipient has a 5.06-unit exact quota"
    );
}

#[test]
fn largest_deficit_handles_maximum_amount_without_overflow() {
    let env = Env::default();
    let mut addresses = [
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
    ];
    addresses.sort();
    let shares = [91, 1, 1, 1, 1, 1, 1, 1, 1, 1];
    let stream = stream_with_shares(&env, &shares, &addresses, i128::MAX);
    let result = allocations(&stream, i128::MAX);

    assert_eq!(result.iter().sum::<i128>(), i128::MAX);
    assert!(result.iter().all(|allocation| *allocation >= 0));
    assert!(result.iter().all(|allocation| *allocation <= stream.amount));
}

#[test]
fn largest_deficit_maximum_recipient_budget_is_bounded() {
    let env = Env::default();
    let mut addresses = [
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
    ];
    addresses.sort();
    let shares = [91, 1, 1, 1, 1, 1, 1, 1, 1, 1];
    let input_addresses: std::vec::Vec<Address> = addresses.iter().rev().cloned().collect();
    let stream = stream_with_shares(&env, &shares, &input_addresses, 99);

    env.budget().reset_default();
    env.budget().reset_tracker();
    let result = allocations(&stream, 99);
    let cpu = env.budget().cpu_instruction_cost();
    let memory = env.budget().memory_bytes_cost();

    assert_eq!(result.iter().sum::<i128>(), 99);
    assert!(
        cpu < 50_000_000,
        "allocation consumed {cpu} CPU instructions"
    );
    assert!(memory < 1_000_000, "allocation consumed {memory} bytes");
    println!("10-recipient 99-unit allocation: {cpu} CPU instructions, {memory} bytes");
}

#[test]
fn recipient_authorization_is_required_for_withdrawal() {
    let env = Env::default();
    env.ledger().set_timestamp(1000);
    let admin = Address::generate(&env);
    let sac = env.register_stellar_asset_contract_v2(admin.clone());
    let payer = Address::generate(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);
    let token_address = sac.address();
    let contract_address = env.register_contract(None, StreamingContract);
    let client = StreamingContractClient::new(&env, &contract_address);
    let token = TokenClient::new(&env, &token_address);

    let mint_invoke = MockAuthInvoke {
        contract: &token_address,
        fn_name: "mint",
        args: (payer.clone(), 10_000i128).into_val(&env),
        sub_invokes: &[],
    };
    env.mock_auths(&[MockAuth {
        address: &admin,
        invoke: &mint_invoke,
    }]);
    StellarAssetClient::new(&env, &token_address).mint(&payer, &10_000);

    let recipients = vec![&env, (alice.clone(), 60u32), (bob, 40u32)];
    let transfer_invoke = MockAuthInvoke {
        contract: &token_address,
        fn_name: "transfer",
        args: (payer.clone(), contract_address.clone(), 1_000i128).into_val(&env),
        sub_invokes: &[],
    };
    let create_invoke = MockAuthInvoke {
        contract: &contract_address,
        fn_name: "create_stream",
        args: (
            payer.clone(),
            recipients.clone(),
            token_address.clone(),
            1_000i128,
            1_000u64,
            2_000u64,
        )
            .into_val(&env),
        sub_invokes: &[transfer_invoke],
    };
    let id = client
        .mock_auths(&[MockAuth {
            address: &payer,
            invoke: &create_invoke,
        }])
        .create_stream(&payer, &recipients, &token_address, &1_000, &1_000, &2_000);
    env.ledger().set_timestamp(2000);
    let attacker = Address::generate(&env);
    let stream_before = client.get_stream(&id);
    let attacker_balance_before = token.balance(&attacker);
    let recipient_balance_before = token.balance(&alice);
    let contract_balance_before = token.balance(&contract_address);

    let attacker_invoke = MockAuthInvoke {
        contract: &contract_address,
        fn_name: "withdraw",
        args: (id, attacker.clone(), 100i128).into_val(&env),
        sub_invokes: &[],
    };
    env.mock_auths(&[MockAuth {
        address: &attacker,
        invoke: &attacker_invoke,
    }]);
    assert!(client.try_withdraw(&id, &alice, &100).is_err());

    assert_eq!(client.get_stream(&id), stream_before);
    assert_eq!(token.balance(&attacker), attacker_balance_before);
    assert_eq!(token.balance(&alice), recipient_balance_before);
    assert_eq!(token.balance(&contract_address), contract_balance_before);

    let recipient_invoke = MockAuthInvoke {
        contract: &contract_address,
        fn_name: "withdraw",
        args: (id, alice.clone(), 100i128).into_val(&env),
        sub_invokes: &[],
    };
    client
        .mock_auths(&[MockAuth {
            address: &alice,
            invoke: &recipient_invoke,
        }])
        .withdraw(&id, &alice, &100);

    assert_eq!(token.balance(&alice), recipient_balance_before + 100);
    assert_eq!(
        client.get_stream(&id).recipients.get(0).unwrap().withdrawn,
        100
    );
    assert_eq!(
        token.balance(&contract_address),
        contract_balance_before - 100
    );
}

#[test]
fn create_requires_payer_auth() {
    let env = Env::default(); // no mock_all_auths
    let id = env.register_contract(None, StreamingContract);
    let client = StreamingContractClient::new(&env, &id);
    let p = Address::generate(&env);
    let t = Address::generate(&env);
    let r = vec![&env, (Address::generate(&env), 100u32)];
    assert!(client
        .try_create_stream(&p, &r, &t, &10, &1000, &2000)
        .is_err());
}

#[test]
fn cancellation_requires_payer_auth() {
    let c = setup();
    let id = create(&c);
    c.env.ledger().set_timestamp(1250);

    let stream_before = c.client.get_stream(&id);
    let payer_balance_before = c.token.balance(&c.payer);
    let contract_balance_before = c.token.balance(&c.client.address);
    let alice_balance_before = c.token.balance(&c.alice);
    let bob_balance_before = c.token.balance(&c.bob);
    let attacker = Address::generate(&c.env);
    let attacker_cancel = MockAuthInvoke {
        contract: &c.client.address,
        fn_name: "cancel_stream",
        args: (id,).into_val(&c.env),
        sub_invokes: &[],
    };

    let unauthorized_result = c
        .client
        .mock_auths(&[MockAuth {
            address: &attacker,
            invoke: &attacker_cancel,
        }])
        .try_cancel_stream(&id);

    assert_eq!(unauthorized_result, Err(Err(InvokeError::Abort)));
    assert_eq!(c.client.get_stream(&id), stream_before);
    assert_eq!(c.token.balance(&c.payer), payer_balance_before);
    assert_eq!(c.token.balance(&c.client.address), contract_balance_before);
    assert_eq!(c.token.balance(&c.alice), alice_balance_before);
    assert_eq!(c.token.balance(&c.bob), bob_balance_before);

    let payer_cancel = MockAuthInvoke {
        contract: &c.client.address,
        fn_name: "cancel_stream",
        args: (id,).into_val(&c.env),
        sub_invokes: &[],
    };
    let refund = c
        .client
        .mock_auths(&[MockAuth {
            address: &c.payer,
            invoke: &payer_cancel,
        }])
        .cancel_stream(&id);

    assert_eq!(refund, 750);
    assert_eq!(c.client.get_stream(&id).cancelled_at, Some(1250));
    assert_eq!(c.token.balance(&c.payer), payer_balance_before + refund);
    assert_eq!(
        c.token.balance(&c.client.address),
        contract_balance_before - refund
    );
}

#[test]
fn withdraw_over_time_and_no_double_spend() {
    let c = setup();
    let id = create(&c);
    c.env.ledger().set_timestamp(1500); // 50% vested => alice 300, bob 200
    assert_eq!(c.client.get_withdrawable(&id, &c.alice), 300);
    assert_eq!(c.client.get_withdrawable(&id, &c.bob), 200);
    c.client.withdraw(&id, &c.alice, &300);
    assert_eq!(c.token.balance(&c.alice), 300);
    assert_eq!(
        c.client.try_withdraw(&id, &c.alice, &1),
        Err(Ok(Error::NothingToWithdraw))
    );
    assert_eq!(
        c.client.try_withdraw(&id, &c.bob, &201),
        Err(Ok(Error::AmountExceedsWithdrawable))
    );
    c.env.ledger().set_timestamp(2500);
    c.client.withdraw(&id, &c.alice, &300);
    c.client.withdraw(&id, &c.bob, &400);
    assert_eq!(c.token.balance(&c.alice), 600);
    assert_eq!(c.token.balance(&c.bob), 400);
    assert_eq!(c.token.balance(&c.client.address), 0);
}

#[test]
fn recipient_withdrawals_are_bounded_by_exact_allocations_and_stream_total() {
    let c = setup();
    let id = create(&c);
    c.env.ledger().set_timestamp(2000);

    assert_eq!(c.client.get_withdrawable(&id, &c.alice), 600);
    assert_eq!(c.client.get_withdrawable(&id, &c.bob), 400);
    assert_eq!(
        c.client.try_withdraw(&id, &c.alice, &601),
        Err(Ok(Error::AmountExceedsWithdrawable))
    );
    assert_eq!(
        c.client.try_withdraw(&id, &c.bob, &401),
        Err(Ok(Error::AmountExceedsWithdrawable))
    );

    c.client.withdraw(&id, &c.alice, &600);
    c.client.withdraw(&id, &c.bob, &400);
    assert_eq!(c.token.balance(&c.alice) + c.token.balance(&c.bob), 1_000);
    assert_eq!(c.token.balance(&c.client.address), 0);
    assert_eq!(
        c.client.try_withdraw(&id, &c.alice, &1),
        Err(Ok(Error::NothingToWithdraw))
    );
    assert_eq!(
        c.client.try_withdraw(&id, &c.bob, &1),
        Err(Ok(Error::NothingToWithdraw))
    );
}

#[test]
fn withdraw_before_start_and_non_recipient() {
    let c = setup();
    let id = create(&c);
    assert_eq!(
        c.client.try_withdraw(&id, &c.alice, &1),
        Err(Ok(Error::NothingToWithdraw))
    );
    let stranger = Address::generate(&c.env);
    assert_eq!(
        c.client.try_withdraw(&id, &stranger, &1),
        Err(Ok(Error::NotRecipient))
    );
    assert_eq!(
        c.client.try_withdraw(&id, &c.alice, &0),
        Err(Ok(Error::InvalidAmount))
    );
    assert_eq!(
        c.client.try_withdraw(&99, &c.alice, &1),
        Err(Ok(Error::StreamNotFound))
    );
}

#[test]
fn cancel_refunds_unvested_and_recipients_keep_vested() {
    let c = setup();
    let id = create(&c);
    c.env.ledger().set_timestamp(1250); // 25% vested = 250
    assert_eq!(c.client.cancel_stream(&id), 750);
    assert_eq!(c.token.balance(&c.payer), 9_750);
    assert_eq!(
        c.client.try_cancel_stream(&id),
        Err(Ok(Error::AlreadyCancelled))
    );
    c.env.ledger().set_timestamp(9999); // vesting stays frozen
    assert_eq!(c.client.get_withdrawable(&id, &c.alice), 150);
    c.client.withdraw(&id, &c.alice, &150);
    c.client.withdraw(&id, &c.bob, &100);
    assert_eq!(c.token.balance(&c.client.address), 0);
}

#[test]
fn cancellation_refunds_only_unvested_amount_after_prior_withdrawal() {
    let c = setup();
    let id = create(&c);
    c.env.ledger().set_timestamp(1500);
    c.client.withdraw(&id, &c.alice, &300);
    c.env.ledger().set_timestamp(1750);

    assert_eq!(c.client.cancel_stream(&id), 250);
    assert_eq!(c.token.balance(&c.payer), 9_250);
    assert_eq!(c.client.get_withdrawable(&id, &c.alice), 150);
    assert_eq!(c.client.get_withdrawable(&id, &c.bob), 300);
    assert_eq!(
        c.client.try_withdraw(&id, &c.alice, &151),
        Err(Ok(Error::AmountExceedsWithdrawable))
    );

    c.client.withdraw(&id, &c.alice, &150);
    c.client.withdraw(&id, &c.bob, &300);
    assert_eq!(c.token.balance(&c.alice), 450);
    assert_eq!(c.token.balance(&c.bob), 300);
    assert_eq!(c.token.balance(&c.client.address), 0);
}

#[test]
fn create_rejects_more_than_ten_recipients() {
    let c = setup();
    let mut recipients = Vec::new(&c.env);
    for _ in 0..10 {
        recipients.push_back((Address::generate(&c.env), 9u32));
    }
    recipients.push_back((Address::generate(&c.env), 10u32));
    assert_eq!(
        c.client
            .try_create_stream(&c.payer, &recipients, &c.token.address, &1000, &1000, &2000,),
        Err(Ok(Error::InvalidRecipients)),
    );
    assert_eq!(c.token.balance(&c.payer), 10_000);
    assert_eq!(c.token.balance(&c.client.address), 0);
}

#[test]
fn create_rejects_zero_recipient_share() {
    let c = setup();
    let recipients = vec![&c.env, (c.alice.clone(), 0u32), (c.bob.clone(), 100u32)];
    assert_eq!(
        c.client
            .try_create_stream(&c.payer, &recipients, &c.token.address, &1000, &1000, &2000,),
        Err(Ok(Error::InvalidRecipients)),
    );
    assert_eq!(c.token.balance(&c.payer), 10_000);
    assert_eq!(c.token.balance(&c.client.address), 0);
}

#[test]
fn create_rejects_share_above_hundred() {
    let c = setup();
    let recipients = vec![&c.env, (c.alice.clone(), 101u32)];
    assert_eq!(
        c.client
            .try_create_stream(&c.payer, &recipients, &c.token.address, &1000, &1000, &2000,),
        Err(Ok(Error::InvalidRecipients)),
    );
    assert_eq!(c.token.balance(&c.payer), 10_000);
    assert_eq!(c.token.balance(&c.client.address), 0);
}

#[test]
fn cancel_before_start_refunds_everything() {
    let c = setup();
    let id = c.client.create_stream(
        &c.payer,
        &vec![&c.env, (c.alice.clone(), 60u32), (c.bob.clone(), 40u32)],
        &c.token.address,
        &1000,
        &1500,
        &2500,
    );
    assert_eq!(c.token.balance(&c.payer), 9_000);
    assert_eq!(c.token.balance(&c.client.address), 1_000);

    assert_eq!(c.client.cancel_stream(&id), 1_000);
    assert_eq!(c.client.get_stream(&id).cancelled_at, Some(1000));
    assert_eq!(c.token.balance(&c.payer), 10_000);
    assert_eq!(c.token.balance(&c.client.address), 0);
    assert_eq!(c.token.balance(&c.alice), 0);
    assert_eq!(c.token.balance(&c.bob), 0);
    c.env.ledger().set_timestamp(3000);
    assert_eq!(c.client.get_withdrawable(&id, &c.alice), 0);
    assert_eq!(c.client.get_withdrawable(&id, &c.bob), 0);
}

#[test]
fn cancel_after_end_refunds_zero_without_token_transfer() {
    let c = setup();
    let id = create(&c);
    c.env.ledger().set_timestamp(2500);
    assert_eq!(c.client.cancel_stream(&id), 0);
    assert_eq!(c.client.get_stream(&id).cancelled_at, Some(2500));
    assert_eq!(c.token.balance(&c.payer), 9_000);
    assert_eq!(c.token.balance(&c.client.address), 1_000);
    assert_eq!(c.token.balance(&c.alice), 0);
    assert_eq!(c.token.balance(&c.bob), 0);
    c.client.withdraw(&id, &c.alice, &600);
    c.client.withdraw(&id, &c.bob, &400);
    assert_eq!(c.token.balance(&c.client.address), 0);
    assert_eq!(c.token.balance(&c.alice), 600);
    assert_eq!(c.token.balance(&c.bob), 400);
}

#[test]
fn cancelled_withdrawable_stays_frozen_as_ledger_advances() {
    let c = setup();
    let id = create(&c);
    c.env.ledger().set_timestamp(1250);
    c.client.withdraw(&id, &c.alice, &50);
    assert_eq!(c.client.cancel_stream(&id), 750);
    for now in [1250u64, 1500, 2000, 10_000] {
        c.env.ledger().set_timestamp(now);
        assert_eq!(c.client.get_withdrawable(&id, &c.alice), 100);
        assert_eq!(c.client.get_withdrawable(&id, &c.bob), 100);
    }
    assert_eq!(c.token.balance(&c.payer), 9_750);
    assert_eq!(c.token.balance(&c.alice), 50);
    assert_eq!(c.token.balance(&c.bob), 0);
    assert_eq!(c.token.balance(&c.client.address), 200);
    c.client.withdraw(&id, &c.alice, &100);
    c.client.withdraw(&id, &c.bob, &100);
    assert_eq!(c.token.balance(&c.client.address), 0);
}

#[test]
fn get_stream_reports_current_state_and_withdrawn_shares() {
    let c = setup();
    let id = create(&c);
    let initial = c.client.get_stream(&id);
    assert_eq!(initial.payer, c.payer);
    assert_eq!(initial.token, c.token.address);
    assert_eq!(initial.amount, 1_000);
    assert_eq!(initial.start_time, 1_000);
    assert_eq!(initial.end_time, 2_000);
    assert_eq!(initial.cancelled_at, None);
    assert_eq!(initial.recipients.len(), 2);
    let first = initial.recipients.get(0).unwrap();
    let second = initial.recipients.get(1).unwrap();
    assert_eq!(
        (first.address, first.shares, first.withdrawn),
        (c.alice.clone(), 60, 0)
    );
    assert_eq!(
        (second.address, second.shares, second.withdrawn),
        (c.bob.clone(), 40, 0)
    );

    c.env.ledger().set_timestamp(1500);
    c.client.withdraw(&id, &c.alice, &100);
    assert_eq!(
        c.client
            .get_stream(&id)
            .recipients
            .get(0)
            .unwrap()
            .withdrawn,
        100
    );
    assert_eq!(c.token.balance(&c.payer), 9_000);
    assert_eq!(c.token.balance(&c.alice), 100);
    assert_eq!(c.token.balance(&c.client.address), 900);
}

#[test]
fn get_vested_amount_uses_supplied_timestamp_and_ignores_cancellation() {
    let c = setup();
    let id = create(&c);
    for (at, expected) in [
        (900u64, 0),
        (1000, 0),
        (1250, 250),
        (2000, 1000),
        (3000, 1000),
    ] {
        assert_eq!(c.client.get_vested_amount(&id, &at), expected);
    }
    c.env.ledger().set_timestamp(1250);
    assert_eq!(c.client.cancel_stream(&id), 750);
    assert_eq!(c.client.get_vested_amount(&id, &3000), 1_000);
    assert_eq!(c.client.get_withdrawable(&id, &c.alice), 150);
    assert_eq!(c.token.balance(&c.payer), 9_750);
    assert_eq!(c.token.balance(&c.client.address), 250);
}

#[test]
fn missing_stream_queries_return_stream_not_found() {
    let c = setup();
    assert_eq!(
        c.client.try_get_stream(&999),
        Err(Ok(Error::StreamNotFound))
    );
    assert_eq!(
        c.client.try_get_vested_amount(&999, &1500),
        Err(Ok(Error::StreamNotFound)),
    );
    assert_eq!(
        c.client.try_get_withdrawable(&999, &c.alice),
        Err(Ok(Error::StreamNotFound)),
    );
    assert_eq!(c.token.balance(&c.payer), 10_000);
    assert_eq!(c.token.balance(&c.client.address), 0);
}

#[test]
fn cancelling_then_draining_recipients_leaves_no_rounding_dust() {
    let c = setup();
    let id = create(&c);
    c.env.ledger().set_timestamp(1101);
    assert_eq!(c.client.get_vested_amount(&id, &1101), 101);
    assert_eq!(c.client.cancel_stream(&id), 899);
    let alice_claim = c.client.get_withdrawable(&id, &c.alice);
    let bob_claim = c.client.get_withdrawable(&id, &c.bob);
    assert_eq!(alice_claim + bob_claim, 101);
    assert_eq!(c.token.balance(&c.client.address), 101);
    c.client.withdraw(&id, &c.alice, &alice_claim);
    c.client.withdraw(&id, &c.bob, &bob_claim);
    assert_eq!(c.client.get_withdrawable(&id, &c.alice), 0);
    assert_eq!(c.client.get_withdrawable(&id, &c.bob), 0);
    assert_eq!(c.token.balance(&c.payer), 9_899);
    assert_eq!(c.token.balance(&c.alice), alice_claim);
    assert_eq!(c.token.balance(&c.bob), bob_claim);
    assert_eq!(c.token.balance(&c.client.address), 0);
    assert_eq!(
        c.token.balance(&c.payer)
            + c.token.balance(&c.alice)
            + c.token.balance(&c.bob)
            + c.token.balance(&c.client.address),
        10_000,
    );
}
