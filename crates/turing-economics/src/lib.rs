//! Immutable monetary policy and anti-wash-compute economics for Turing Chain (`TRNG`).
//!
//! Core guarantees:
//! 1. **Immutable 21,000,000 TRNG hard cap** (`MAX_SUPPLY_OPS`).
//! 2. **Anti-wash-compute defense:** Blind VRF worker routing + mandatory fee-burn
//!    floor + subsidy capped strictly below the burn floor ensure self-submitted
//!    fake jobs are mathematically negative EV for any attacker with < 50% stake.
//! 3. **Deterrent slashing:** `p_audit * slash_multiplier >> cheat_gain`, burning
//!    50% of slashed stake and paying 50% as bounty to the honest VRF auditor.
//! 4. **Net-deflationary crossover:** As real AI compute demand grows, cumulative
//!    burned fee floors outpace diminishing epoch emissions.

use serde::{Deserialize, Serialize};
use turing_crypto::{Address, Hash};
use turing_types::{MAX_SUPPLY_OPS, OPS_PER_TRNG};

/// Minimum allowed audit rate in basis points (5.00% hard floor).
pub const MIN_AUDIT_RATE_BPS: u16 = 500;
/// Maximum allowed audit rate in basis points (100.00%).
pub const MAX_AUDIT_RATE_BPS: u16 = 10_000;
/// Minimum allowed slashing multiplier relative to job budget (25x).
pub const MIN_SLASH_MULTIPLIER: u128 = 25;
/// Fraction of slashed stake awarded to honest auditor (50.00%; rest burned).
pub const AUDITOR_BOUNTY_BPS: u128 = 5_000;

/// Phase 0 fair-launch reward per verified genesis bootstrap compute proof (250 TRNG).
pub const BOOTSTRAP_REWARD_OPS: u128 = 250 * OPS_PER_TRNG;

/// Target fair-launch circulating float earned via open Phase 0 Proof-of-Useful-Compute
/// (2,100,000 TRNG = 10% of the 21M hard cap; 0% pre-mine, 0% insider allocation).
pub const MAINNET_FAIR_LAUNCH_FLOAT_OPS: u128 = 2_100_000 * OPS_PER_TRNG;

/// Scales the per-unit TRNG fee-burn floor smoothly under scarcity using a
/// cubic cushion (`(circulating / target_float)^3`).
///
/// Mirrors real-world fee-rate dynamics (like sat/vByte scaling superlinearly as
/// purchasing power rises): even under extreme 1,000x AI inference growth, the network
/// preserves a healthy liquid float — while always remaining `>= 1 op` and
/// strictly preserving `minted_subsidy <= 0.80 * burned_fee` (negative wash EV).
pub fn effective_burn_floor_per_unit(
    circulating_supply: u128,
    target_float: u128,
    base_floor_per_unit: u128,
) -> u128 {
    if target_float == 0 || base_floor_per_unit == 0 {
        return 1;
    }
    let ratio_bps = circulating_supply
        .min(target_float)
        .saturating_mul(10_000)
        .saturating_div(target_float);
    let quad_bps = ratio_bps.saturating_mul(ratio_bps).saturating_div(10_000);
    let cubic_bps = quad_bps.saturating_mul(ratio_bps).saturating_div(10_000);
    base_floor_per_unit
        .saturating_mul(cubic_bps)
        .saturating_div(10_000)
        .max(1)
}

/// Operational economic parameters (tunable only within immutable hard bounds).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EconomicsParams {
    /// Random VRF spot-check audit probability in basis points (default 1000 = 10%).
    pub audit_rate_bps: u16,
    /// Mandatory protocol fee burned per compute unit (ops).
    pub fee_burn_floor_per_unit: u128,
    /// Slashing multiplier on `job_budget` when fraud is proven (default 50x).
    pub slash_multiplier: u128,
    /// Subsidy ratio in bps relative to `burned_fee` (default 8000 = 0.80x).
    /// Keeping this < 10_000 guarantees even a 100%-colluding wash-farmer cannot
    /// print more than they burn per job!
    pub max_subsidy_to_burn_bps: u128,
    /// Minimum stake required for a compute worker (100 TRNG).
    pub min_worker_stake: u128,
    /// Minimum stake required for a BFT validator (100 TRNG).
    pub min_validator_stake: u128,
    /// Number of blocks before an un-audited job can be optimistically finalized.
    pub optimistic_challenge_blocks: u64,
    /// Blocks per emission epoch.
    pub blocks_per_epoch: u64,
}

impl Default for EconomicsParams {
    fn default() -> Self {
        Self {
            audit_rate_bps: 1_000,                   // 10% spot-check rate
            fee_burn_floor_per_unit: 5_000_000,      // 0.005 TRNG / unit
            slash_multiplier: 50,                    // 50x job budget slash
            max_subsidy_to_burn_bps: 8_000,          // 0.80x burn cap (anti-wash!)
            min_worker_stake: 100 * OPS_PER_TRNG,    // 100 TRNG
            min_validator_stake: 100 * OPS_PER_TRNG, // 100 TRNG
            optimistic_challenge_blocks: 5,
            blocks_per_epoch: 100_000,
        }
    }
}

/// Result of settling an honest verified compute job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSettlement {
    pub burned_fee: u128,
    pub minted_subsidy: u128,
    pub worker_payout: u128,
    /// Signed supply change (`minted_subsidy - burned_fee`). Negative = net deflationary!
    pub net_supply_delta: i128,
}

/// Result of slashing a dishonest compute worker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlashBreakdown {
    pub total_slashed: u128,
    pub burned: u128,
    pub auditor_bounty: u128,
}

/// Bitcoin-inspired geometric halving emission cap per epoch.
///
/// Epoch 0 allows up to `MAX_SUPPLY_OPS / 2` (10.5M TRNG), epoch 1 allows `MAX_SUPPLY_OPS / 4`,
/// and so on. The cumulative sum strictly converges to `MAX_SUPPLY_OPS` and never exceeds it.
pub fn epoch_emission_cap(epoch: u64) -> u128 {
    if epoch >= 64 {
        return 0;
    }
    let divisor = 1u128 << (epoch + 1);
    MAX_SUPPLY_OPS / divisor
}

/// Computes the minimum mandatory fee burn floor for `compute_units`.
pub fn required_burn_floor(compute_units: u64, params: &EconomicsParams) -> u128 {
    (compute_units as u128).saturating_mul(params.fee_burn_floor_per_unit)
}

/// Settles an honest verified compute job under BME + immutable 21M cap.
///
/// The newly minted subsidy is simultaneously bounded by:
/// 1. Remaining hard-cap headroom (`MAX_SUPPLY_OPS - total_minted`)
/// 2. Remaining current-epoch emission allowance (`remaining_epoch_emission`)
/// 3. Anti-wash-compute cap (`burned_fee * max_subsidy_to_burn_bps / 10_000`)
pub fn calculate_job_settlement(
    budget_escrow: u128,
    burned_fee: u128,
    remaining_epoch_emission: u128,
    total_minted: u128,
    params: &EconomicsParams,
) -> JobSettlement {
    let headroom = MAX_SUPPLY_OPS.saturating_sub(total_minted);
    let burn_based_cap = burned_fee
        .saturating_mul(params.max_subsidy_to_burn_bps)
        .saturating_div(10_000);
    let minted_subsidy = burn_based_cap.min(remaining_epoch_emission).min(headroom);
    let worker_base = budget_escrow.saturating_sub(burned_fee);
    let worker_payout = worker_base.saturating_add(minted_subsidy);
    let net_supply_delta = (minted_subsidy as i128) - (burned_fee as i128);

    JobSettlement {
        burned_fee,
        minted_subsidy,
        worker_payout,
        net_supply_delta,
    }
}

/// Computes collateral slashing breakdown when a VRF auditor catches fraud.
pub fn calculate_slashing(
    worker_stake: u128,
    job_budget: u128,
    slash_multiplier: u128,
) -> SlashBreakdown {
    let penalty = job_budget.saturating_mul(slash_multiplier);
    let total_slashed = penalty.min(worker_stake);
    let auditor_bounty = total_slashed
        .saturating_mul(AUDITOR_BOUNTY_BPS)
        .saturating_div(10_000);
    let burned = total_slashed.saturating_sub(auditor_bounty);
    SlashBreakdown {
        total_slashed,
        burned,
        auditor_bounty,
    }
}

/// Deterministically and blindly assigns an eligible compute worker using stake-weighted VRF.
///
/// Requesters cannot choose their own GPU node, neutralizing self-dealing wash compute.
pub fn select_worker_blind_vrf(
    vrf_seed: Hash,
    job_id: Hash,
    eligible_workers: &[(Address, u128)],
) -> Option<Address> {
    if eligible_workers.is_empty() {
        return None;
    }
    let total_stake: u128 = eligible_workers.iter().map(|(_, s)| *s).sum();
    if total_stake == 0 {
        return None;
    }

    let roll_hash = Hash::digest_domain(b"turing-blind-vrf-worker-v1", &[&vrf_seed.0, &job_id.0]);
    let mut raw = [0u8; 16];
    raw.copy_from_slice(&roll_hash.0[..16]);
    let target = u128::from_le_bytes(raw) % total_stake;

    let mut cumulative = 0u128;
    for (addr, stake) in eligible_workers {
        cumulative = cumulative.saturating_add(*stake);
        if target < cumulative {
            return Some(*addr);
        }
    }
    eligible_workers.last().map(|(a, _)| *a)
}

/// Deterministically determines whether a submitted job is selected for a random VRF spot-check.
pub fn should_audit_job(vrf_seed: Hash, job_id: Hash, audit_rate_bps: u16) -> bool {
    let roll_hash = Hash::digest_domain(b"turing-vrf-audit-roll-v1", &[&vrf_seed.0, &job_id.0]);
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&roll_hash.0[..8]);
    let bucket = (u64::from_le_bytes(raw) % 10_000) as u16;
    bucket < audit_rate_bps
}

/// Deterministically selects an independent auditor strictly excluding `assigned_worker`.
pub fn select_auditor_vrf(
    vrf_seed: Hash,
    job_id: Hash,
    assigned_worker: Address,
    eligible_workers: &[(Address, u128)],
) -> Option<Address> {
    let candidates: Vec<(Address, u128)> = eligible_workers
        .iter()
        .copied()
        .filter(|(addr, _)| *addr != assigned_worker)
        .collect();
    let audit_seed = Hash::digest_domain(b"turing-auditor-seed-v1", &[&vrf_seed.0]);
    select_worker_blind_vrf(audit_seed, job_id, &candidates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_cap_never_exceeded_across_epochs() {
        let mut total = 0u128;
        for epoch in 0..80 {
            total = total.saturating_add(epoch_emission_cap(epoch));
        }
        assert!(total <= MAX_SUPPLY_OPS);
        assert!(total > MAX_SUPPLY_OPS - 1_000);
    }

    #[test]
    fn wash_compute_farming_is_strictly_negative_ev() {
        let params = EconomicsParams::default();
        let burn = required_burn_floor(40, &params);
        let budget = burn * 2;
        // Even if attacker controls 49% of GPU stake and gets lucky 49% of the time:
        let settlement = calculate_job_settlement(budget, burn, epoch_emission_cap(0), 0, &params);
        // Expected mint recaptured by attacker < burn floor paid by attacker!
        let attacker_expected_return = (settlement.minted_subsidy as f64) * 0.49;
        assert!(attacker_expected_return < (burn as f64));
        // Even at 100% collusion, minted_subsidy < burned_fee (net deflation!)
        assert!(settlement.minted_subsidy < burn);
        assert!(settlement.net_supply_delta < 0);
    }

    #[test]
    fn lazy_cheating_is_strictly_negative_ev() {
        let params = EconomicsParams::default();
        let job_budget = OPS_PER_TRNG; // 1 TRNG
        let worker_stake = 100 * OPS_PER_TRNG;
        let slash = calculate_slashing(worker_stake, job_budget, params.slash_multiplier);
        let p_audit = (params.audit_rate_bps as f64) / 10_000.0;
        let expected_penalty = p_audit * (slash.total_slashed as f64);
        assert!(expected_penalty > (job_budget as f64) * 4.0);
        assert_eq!(slash.burned + slash.auditor_bounty, slash.total_slashed);
    }

    #[test]
    fn auditor_never_equals_worker() {
        let w1 = Address([1u8; 20]);
        let w2 = Address([2u8; 20]);
        let w3 = Address([3u8; 20]);
        let workers = vec![(w1, 100), (w2, 200), (w3, 300)];
        for i in 0..50u8 {
            let job_id = Hash::digest(&[i]);
            let worker = select_worker_blind_vrf(Hash::ZERO, job_id, &workers).unwrap();
            let auditor = select_auditor_vrf(Hash::ZERO, job_id, worker, &workers).unwrap();
            assert_ne!(worker, auditor);
        }
    }

    #[test]
    fn scarcity_scaled_burn_floor_preserves_float_and_anti_wash_ev() {
        let params = EconomicsParams::default();
        let full = effective_burn_floor_per_unit(
            MAINNET_FAIR_LAUNCH_FLOAT_OPS,
            MAINNET_FAIR_LAUNCH_FLOAT_OPS,
            params.fee_burn_floor_per_unit,
        );
        let half = effective_burn_floor_per_unit(
            MAINNET_FAIR_LAUNCH_FLOAT_OPS / 2,
            MAINNET_FAIR_LAUNCH_FLOAT_OPS,
            params.fee_burn_floor_per_unit,
        );
        let scarce = effective_burn_floor_per_unit(
            1_000 * OPS_PER_TRNG,
            MAINNET_FAIR_LAUNCH_FLOAT_OPS,
            params.fee_burn_floor_per_unit,
        );
        let tiny = effective_burn_floor_per_unit(
            0,
            MAINNET_FAIR_LAUNCH_FLOAT_OPS,
            params.fee_burn_floor_per_unit,
        );

        assert_eq!(full, params.fee_burn_floor_per_unit);
        assert_eq!(half, params.fee_burn_floor_per_unit / 8);
        assert!(scarce >= 1 && scarce < half);
        assert_eq!(tiny, 1);

        // Wash-compute EV stays strictly negative at every scarcity level!
        for unit_floor in [full, half, scarce, tiny] {
            let burn = unit_floor.saturating_mul(20);
            let settlement =
                calculate_job_settlement(burn * 2, burn, epoch_emission_cap(0), 0, &params);
            assert!(settlement.minted_subsidy < burn);
            assert!(settlement.net_supply_delta < 0);
        }
    }
}
