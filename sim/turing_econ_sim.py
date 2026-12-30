#!/usr/bin/env python3
"""
Turing Chain (TRNG) Cryptoeconomic Verifier & Supply Simulator.

Pure Python 3 (stdlib only). Stress-tests:
1. Wash-compute farming EV across attacker GPU/stake shares (1%..49%).
2. Lazy/dishonest GPU cheating EV across audit rates & slash multipliers.
3. 10-year supply trajectories under the immutable 21,000,000 TRNG hard cap.
"""

from __future__ import annotations

import argparse
import sys
from typing import Optional

MAX_SUPPLY_TRNG = 21_000_000.0
DEFAULT_AUDIT_RATE = 0.10
DEFAULT_SLASH_MULT = 50.0
DEFAULT_BURN_FLOOR_PER_JOB = 0.10  # TRNG burned per 20-unit inference job
DEFAULT_MAX_SUBSIDY_TO_BURN = 0.80  # immutable anti-wash ceiling (< 1.0)


def epoch_cap(epoch: int) -> float:
    return MAX_SUPPLY_TRNG / (2.0 ** (epoch + 1))


def verify_wash_compute_unprofitable() -> list[str]:
    failures = []
    burn = DEFAULT_BURN_FLOOR_PER_JOB
    max_mint = burn * DEFAULT_MAX_SUBSIDY_TO_BURN
    for stake_pct in (1, 5, 10, 25, 33, 49, 100):
        share = stake_pct / 100.0
        ev_profit = (share * max_mint) - burn
        if ev_profit >= 0:
            failures.append(
                f"Wash-compute became profitable at {stake_pct}% stake (EV={ev_profit:.4f})"
            )
    return failures


def verify_lazy_cheating_unprofitable() -> list[str]:
    failures = []
    job_budget = 1.0
    for audit_rate in (0.05, 0.10, 0.25):
        for slash_mult in (25.0, 50.0, 100.0):
            cheat_gain = job_budget  # worst-case: worker saves 100% of compute cost
            expected_slash = audit_rate * (job_budget * slash_mult)
            ev_cheat = cheat_gain - expected_slash
            if ev_cheat >= 0:
                failures.append(
                    f"Cheating profitable at audit={audit_rate:.0%}, slash={slash_mult}x (EV={ev_cheat:.2f})"
                )
    return failures


def simulate_supply(label: str, daily_jobs_year1: int, annual_growth: float) -> tuple[float, Optional[int]]:
    total_minted = 1_000.0  # genesis Phase 0 bootstrap (4 * 250 TRNG)
    total_burned = 0.0
    circulating = total_minted
    deflation_year = None
    daily_jobs = float(daily_jobs_year1)
    # In a real BME economy, fee_burn_floor tracks the USD cost of compute;
    # as TRNG appreciates, fewer TRNG per job are burned (modeled via burn_per_job = 0.02 / (1 + 0.35*year)).
    for year in range(1, 11):
        epoch = (year - 1) // 2
        rem_epoch = epoch_cap(epoch)
        burn_per_job = 0.02 / (1.0 + 0.35 * (year - 1))

        annual_jobs = daily_jobs * 365.0
        # Physical conservation: users can never burn more TRNG than exist.
        raw_burn = min(annual_jobs * burn_per_job, circulating + rem_epoch * 0.1)
        raw_mint = raw_burn * DEFAULT_MAX_SUBSIDY_TO_BURN

        mint = min(raw_mint, rem_epoch, max(0.0, MAX_SUPPLY_TRNG - total_minted))
        actual_burn = min(raw_burn, circulating + mint)
        total_minted += mint
        total_burned += actual_burn
        circulating = max(0.0, total_minted - total_burned)

        if actual_burn > mint and deflation_year is None:
            deflation_year = year

        daily_jobs *= 1.0 + annual_growth

    assert total_minted <= MAX_SUPPLY_TRNG + 1e-6, "HARD CAP VIOLATED!"
    print(
        f"  [{label:<6}] Year 10 -> Minted: {total_minted:>12,.1f} TRNG | "
        f"Burned: {total_burned:>12,.1f} TRNG | "
        f"Circulating: {circulating:>12,.1f} TRNG | "
        f"Deflation Crossover Year: {deflation_year}"
    )
    return total_minted, deflation_year


def main() -> int:
    parser = argparse.ArgumentParser(description="Turing Chain (TRNG) cryptoeconomic simulator")
    parser.add_argument("--verify", action="store_true", help="Exit non-zero if any invariant fails")
    args = parser.parse_args()

    print("=== Turing Chain (TRNG) Cryptoeconomic Verification ===")
    failures = []
    failures.extend(verify_wash_compute_unprofitable())
    failures.extend(verify_lazy_cheating_unprofitable())

    cap_sum = sum(epoch_cap(e) for e in range(64))
    if cap_sum > MAX_SUPPLY_TRNG:
        failures.append(f"Epoch sum {cap_sum} exceeds MAX_SUPPLY {MAX_SUPPLY_TRNG}")

    print(f"  Hard Cap Sum (64 epochs): {cap_sum:,.2f} TRNG (<= {MAX_SUPPLY_TRNG:,.0f})")
    print(f"  Wash-Compute Max EV (49% stake): {(0.49 * DEFAULT_MAX_SUBSIDY_TO_BURN - 1.0):.3f}x burn floor (STRICTLY < 0)")
    print(f"  Wash-Compute Max EV (100% colluding): {(DEFAULT_MAX_SUBSIDY_TO_BURN - 1.0):.3f}x burn floor (STRICTLY < 0)")
    print(
        f"  Lazy Cheat EV (10% audit, 50x slash): "
        f"{(1.0 - DEFAULT_AUDIT_RATE * DEFAULT_SLASH_MULT):.2f}x job budget (STRICTLY < 0)\n"
    )

    print("=== 10-Year Supply Trajectories (21M Hard Cap) ===")
    simulate_supply("Low", daily_jobs_year1=5_000, annual_growth=0.40)
    simulate_supply("Medium", daily_jobs_year1=50_000, annual_growth=0.75)
    simulate_supply("High", daily_jobs_year1=250_000, annual_growth=1.10)

    if failures:
        print("\nFAILED INVARIANTS:")
        for f in failures:
            print(f"  - {f}")
        return 1 if args.verify else 0

    print("\nALL CRYPTOECONOMIC INVARIANTS PASSED.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
