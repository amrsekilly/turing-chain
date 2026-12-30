#!/usr/bin/env python3
"""
Turing Chain (TRNG) Cryptoeconomic Verifier & Supply Simulator (v0.2).

Pure Python 3 (stdlib only). Stress-tests:
1. Wash-compute farming EV across attacker GPU/stake shares (1%..100%).
2. Lazy/dishonest GPU cheating EV across audit rates & slash multipliers.
3. 10-year circulating supply float under the immutable 21,000,000 TRNG hard cap,
   2,100,000 TRNG fair-launch Phase 0 bootstrap float (0% pre-mine), and
   scarcity-scaled unit fee-burn floor (mirrors `effective_burn_floor_per_unit`).
"""

from __future__ import annotations

import argparse
import sys
from typing import Optional

MAX_SUPPLY_TRNG = 21_000_000.0
FAIR_LAUNCH_FLOAT_TRNG = 2_100_000.0  # 10% of 21M earned via open Phase 0 compute
BASE_BURN_FLOOR_PER_JOB = 0.02        # base TRNG burned per job at full target float
DEFAULT_AUDIT_RATE = 0.10
DEFAULT_SLASH_MULT = 50.0
DEFAULT_MAX_SUBSIDY_TO_BURN = 0.80    # immutable anti-wash ceiling (< 1.0)
MIN_HEALTHY_YEAR10_FLOAT = 100_000.0


def epoch_cap(epoch: int) -> float:
    return MAX_SUPPLY_TRNG / (2.0 ** (epoch + 1))


def effective_burn_floor_per_job(circulating: float) -> float:
    ratio = min(1.0, max(0.0, circulating / FAIR_LAUNCH_FLOAT_TRNG))
    return max(1e-6, BASE_BURN_FLOOR_PER_JOB * (ratio ** 3))


def verify_wash_compute_unprofitable() -> list[str]:
    failures = []
    for float_trng in (FAIR_LAUNCH_FLOAT_TRNG, 500_000.0, 50_000.0, 1_000.0):
        burn = effective_burn_floor_per_job(float_trng)
        max_mint = burn * DEFAULT_MAX_SUBSIDY_TO_BURN
        for stake_pct in (1, 5, 10, 25, 33, 49, 100):
            share = stake_pct / 100.0
            ev_profit = (share * max_mint) - burn
            if ev_profit >= 0:
                failures.append(
                    f"Wash-compute profitable at float={float_trng:,.0f}, stake={stake_pct}% (EV={ev_profit:.6f})"
                )
    return failures


def verify_lazy_cheating_unprofitable() -> list[str]:
    failures = []
    job_budget = 1.0
    for audit_rate in (0.05, 0.10, 0.25):
        for slash_mult in (25.0, 50.0, 100.0):
            cheat_gain = job_budget
            expected_slash = audit_rate * (job_budget * slash_mult)
            ev_cheat = cheat_gain - expected_slash
            if ev_cheat >= 0:
                failures.append(
                    f"Cheating profitable at audit={audit_rate:.0%}, slash={slash_mult}x (EV={ev_cheat:.2f})"
                )
    return failures


def simulate_supply(label: str, daily_jobs_year1: int, annual_growth: float) -> tuple[float, float, Optional[int]]:
    # Open permissionless Phase 0 Proof-of-Useful-Compute bootstrap (0% pre-mine).
    total_minted = FAIR_LAUNCH_FLOAT_TRNG
    total_burned = 0.0
    circulating = total_minted
    deflation_year = None
    daily_jobs = float(daily_jobs_year1)

    for year in range(1, 11):
        epoch = (year - 1) // 2
        rem_epoch = epoch_cap(epoch)
        annual_jobs = daily_jobs * 365.0

        # Step monthly for smooth scarcity-scaled burn floor adjustment.
        year_minted = 0.0
        year_burned = 0.0
        for _month in range(12):
            jobs_mo = annual_jobs / 12.0
            burn_per_job = effective_burn_floor_per_job(circulating)
            raw_burn = min(jobs_mo * burn_per_job, circulating * 0.25)
            raw_mint = raw_burn * DEFAULT_MAX_SUBSIDY_TO_BURN

            mint = min(raw_mint, rem_epoch / 12.0, max(0.0, MAX_SUPPLY_TRNG - total_minted))
            actual_burn = min(raw_burn, circulating + mint)
            total_minted += mint
            total_burned += actual_burn
            year_minted += mint
            year_burned += actual_burn
            circulating = max(0.0, total_minted - total_burned)

        if year_burned > year_minted and deflation_year is None:
            deflation_year = year

        daily_jobs *= 1.0 + annual_growth

    assert total_minted <= MAX_SUPPLY_TRNG + 1e-6, "HARD CAP VIOLATED!"
    print(
        f"  [{label:<6}] Year 10 -> Minted: {total_minted:>11,.1f} TRNG | "
        f"Burned: {total_burned:>11,.1f} TRNG | "
        f"Circulating: {circulating:>11,.1f} TRNG | "
        f"Deflation Year: {deflation_year}"
    )
    return total_minted, circulating, deflation_year


def main() -> int:
    parser = argparse.ArgumentParser(description="Turing Chain (TRNG) cryptoeconomic simulator")
    parser.add_argument("--verify", action="store_true", help="Exit non-zero if any invariant fails")
    args = parser.parse_args()

    print("=== Turing Chain (TRNG) v0.2 Cryptoeconomic Verification ===")
    failures = []
    failures.extend(verify_wash_compute_unprofitable())
    failures.extend(verify_lazy_cheating_unprofitable())

    cap_sum = sum(epoch_cap(e) for e in range(64))
    if cap_sum > MAX_SUPPLY_TRNG:
        failures.append(f"Epoch sum {cap_sum} exceeds MAX_SUPPLY {MAX_SUPPLY_TRNG}")

    print(f"  Hard Cap Sum (64 epochs):             {cap_sum:,.2f} TRNG (<= {MAX_SUPPLY_TRNG:,.0f})")
    print(f"  Phase 0 Fair-Launch Float (0% pre):   {FAIR_LAUNCH_FLOAT_TRNG:,.0f} TRNG")
    print(f"  Wash-Compute Max EV (49% stake):      {(0.49 * DEFAULT_MAX_SUBSIDY_TO_BURN - 1.0):.3f}x burn floor (STRICTLY < 0)")
    print(f"  Wash-Compute Max EV (100% colluding): {(DEFAULT_MAX_SUBSIDY_TO_BURN - 1.0):.3f}x burn floor (STRICTLY < 0)")
    print(
        f"  Lazy Cheat EV (10% audit, 50x slash): "
        f"{(1.0 - DEFAULT_AUDIT_RATE * DEFAULT_SLASH_MULT):.2f}x job budget (STRICTLY < 0)\n"
    )

    print("=== 10-Year Supply Trajectories (Scarcity-Scaled Burn Floor) ===")
    for label, jobs, growth in (
        ("Low", 5_000, 0.35),
        ("Medium", 50_000, 0.65),
        ("High", 250_000, 0.90),
    ):
        _, circ, _ = simulate_supply(label, daily_jobs_year1=jobs, annual_growth=growth)
        if not (MIN_HEALTHY_YEAR10_FLOAT <= circ < FAIR_LAUNCH_FLOAT_TRNG):
            failures.append(
                f"{label} adoption Year-10 circulating float ({circ:,.1f}) outside healthy range "
                f"[{MIN_HEALTHY_YEAR10_FLOAT:,.0f}, {FAIR_LAUNCH_FLOAT_TRNG:,.0f})"
            )

    if failures:
        print("\nFAILED INVARIANTS:")
        for f in failures:
            print(f"  - {f}")
        return 1 if args.verify else 0

    print("\nALL v0.2 CRYPTOECONOMIC INVARIANTS PASSED.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
