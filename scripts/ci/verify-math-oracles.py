#!/usr/bin/env python3
"""Independent pure-Python stdlib mathematical oracles for TwinPencils Core.

Cross-checks the compiled `libtwinpencils_ffi` shared library via `bindings/python/src`
using only Python standard library modules (`fractions.Fraction`, `decimal.Decimal`,
`datetime`, `math`, `json`, `pathlib`) — zero third-party dependencies.
"""

from __future__ import annotations

import calendar
import datetime as dt
import json
import math
import sys
from decimal import Decimal, ROUND_HALF_UP
from fractions import Fraction
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "bindings" / "python" / "src"))

import twinpencils as tp  # noqa: E402

APPENDIX_J_PATH = REPO_ROOT / "crates" / "twinpencils-core" / "tests" / "fixtures" / "appendix-j.json"


def round_half_up_frac(num: int, den: int) -> int:
    q = Decimal(num) / Decimal(den)
    return int(q.quantize(Decimal("1"), rounding=ROUND_HALF_UP))


def add_months(d: dt.date, months: int, anchor_day: int) -> dt.date:
    total = d.year * 12 + (d.month - 1) + months
    y, m = divmod(total, 12)
    m += 1
    last = calendar.monthrange(y, m)[1]
    return dt.date(y, m, min(anchor_day, last))


def step_back_months(due: dt.date, months: int, anchor_day: int) -> dt.date:
    total = due.year * 12 + (due.month - 1) - months
    y, m = divmod(total, 12)
    m += 1
    last = calendar.monthrange(y, m)[1]
    return dt.date(y, m, min(anchor_day, last))


def appendix_j_unit_periods(start: dt.date, target: dt.date, up: dict) -> tuple[int, float, float]:
    if target <= start:
        return (0, 0.0, 12.0)
    if "single" in up:
        months = (target.year - start.year) * 12 + target.month - start.month
        whole = months > 0 and (
            step_back_months(target, months, target.day) == start
            or add_months(start, months, start.day) == target
        )
        if not whole and step_back_months(target, months, target.day) < start:
            months -= 1
        if months < 12:
            per_year = (12.0 / months) if whole else (365.0 / (target - start).days)
            return (1, 0.0, per_year)
        years = months // 12
        if whole:
            return (years, (months % 12) / 12.0, 1.0)
        rest_days = max(0, (step_back_months(target, years * 12, target.day) - start).days)
        return (years + rest_days // 365, (rest_days % 365) / 365.0, 1.0)
    if "days" in up:
        unit = up["days"]
        days = (target - start).days
        per_year = {7: 52.0, 14: 26.0, 28: 13.0}.get(unit, 365.0 / unit)
        return (days // unit, (days % unit) / float(unit), per_year)
    if "months" in up:
        step = up["months"]
        per_year = 12.0 / step
        # Reg Z Appendix J (b)(5)(iii): count whole single months backward first, then odd days.
        m = max(0, (target.year - start.year) * 12 + target.month - start.month)
        while m > 0 and step_back_months(target, m, target.day) < start:
            m -= 1
        left = (target - start).days if m == 0 else max(0, (step_back_months(target, m, target.day) - start).days)
        unit = 30 * step
        total_30 = 30 * m + left
        return (total_30 // unit, (total_30 % unit) / float(unit), per_year)
    raise ValueError(f"Unsupported unitPeriod spec: {up}")


def verify_appendix_j_all_21() -> int:
    data = json.loads(APPENDIX_J_PATH.read_text(encoding="utf-8"))
    examples = data["examples"]
    assert len(examples) == 21, f"expected 21 Appendix J examples, got {len(examples)}"

    unit_map = {
        ("months", 1): ("MONTHLY", None),
        ("months", 2): ("BI_MONTHLY", None),
        ("months", 3): ("QUARTERLY", None),
        ("days", 7): ("WEEKLY", None),
        ("days", 14): ("BI_WEEKLY", None),
        ("days", 28): ("EVERY_FOUR_WEEKS", None),
        ("semimonth", 1): ("SEMI_MONTHLY", None),
        ("single", 1): ("SINGLE_PAYMENT", None),
    }

    for ex in examples:
        up = ex["unitPeriod"]
        k, v = next(iter(up.items()))
        unit_period, custom_len = unit_map[(k, v)]

        advances = [
            {"date": d, "amountCents": int(round(amt * 100))}
            for d, amt in ex["advances"]
        ]
        payments = []
        for start_iso, amt, count in ex["payments"]:
            cur = dt.date.fromisoformat(start_iso)
            for idx in range(count):
                if k == "months":
                    pd = add_months(cur, idx * v, cur.day)
                elif k == "days":
                    pd = cur + dt.timedelta(days=idx * v)
                elif k == "semimonth":
                    # 1st and 16th of each month starting at 1978-03-01
                    m_off, half = divmod(idx, 2)
                    base_d = add_months(dt.date(cur.year, cur.month, 1), m_off, 1)
                    pd = dt.date(base_d.year, base_d.month, 1 if half == 0 else 16)
                else:
                    pd = cur
                payments.append({"date": pd.isoformat(), "amountCents": int(round(amt * 100))})

        payload = {
            "advances": advances,
            "payments": payments,
            "unitPeriod": unit_period,
        }
        if custom_len is not None:
            payload["customPeriodLength"] = custom_len

        res = tp.calculate_dated_apr(payload)
        printed = float(ex["aprPct"])
        got = float(res["annualPercentageRatePct"])
        assert abs(got - printed) <= 0.005, (
            f"Appendix J {ex['paragraph']} mismatch: got {got:.4f}%, printed {printed:.2f}%"
        )

        # Independent NPV residual check for non-semimonthly examples
        if k != "semimonth":
            all_dates = [dt.date.fromisoformat(x["date"]) for x in advances + payments]
            start = min(all_dates)
            adv_tf = [
                (*appendix_j_unit_periods(start, dt.date.fromisoformat(a["date"]), up)[:2], a["amountCents"])
                for a in advances
            ]
            pmt_tf = [
                (*appendix_j_unit_periods(start, dt.date.fromisoformat(p["date"]), up)[:2], p["amountCents"])
                for p in payments
            ]
            _, _, per_year = appendix_j_unit_periods(
                start, dt.date.fromisoformat(payments[0]["date"]), up
            )
            r = (got / 100.0) / per_year
            pv_adv = sum(amt / ((1.0 + f * r) * ((1.0 + r) ** t)) for t, f, amt in adv_tf)
            pv_pmt = sum(amt / ((1.0 + f * r) * ((1.0 + r) ** t)) for t, f, amt in pmt_tf)
            rel_err = abs(pv_pmt - pv_adv) / max(pv_adv, 1.0)
            # 0.0001% rounding tolerance in APR maps to tiny relative PV residual
            assert rel_err < 1e-4, f"Appendix J {ex['paragraph']} NPV residual too large: {rel_err}"

    return len(examples)


def verify_closed_end_oracles() -> None:
    # M-3: NY before full months vs MN after full months on 2027-01-10 -> 2027-03-01 ($10,000 @ 12%)
    # NY: 20 odd days (Jan 10 -> Jan 30) + 1 month (Jan 30 -> Feb 30 = 30) ? Using exact 3 NYCRR 401.10(b):
    ny_frac = Fraction(1_000_000 * 1200 * (22 + 30), 10_000 * 360)
    mn_frac = Fraction(1_000_000 * 1200 * (30 + 19), 10_000 * 360)
    assert round_half_up_frac(ny_frac.numerator, ny_frac.denominator) == 17_333
    assert round_half_up_frac(mn_frac.numerator, mn_frac.denominator) == 16_333

    ny = tp.calculate_period_interest({
        "startDate": "2027-01-10", "endDate": "2027-03-01",
        "principalCents": 1_000_000, "annualRateBps": 1_200,
        "convention": "THIRTY_360", "oddDaysPlacement": "BEFORE_FULL_MONTHS",
    })
    mn = tp.calculate_period_interest({
        "startDate": "2027-01-10", "endDate": "2027-03-01",
        "principalCents": 1_000_000, "annualRateBps": 1_200,
        "convention": "THIRTY_360", "oddDaysPlacement": "AFTER_FULL_MONTHS",
    })
    assert ny["interestCents"] == 17_333
    assert mn["interestCents"] == 16_333

    # D-4: ignoreLeapDay drops Feb 29 (29 -> 28 days in Feb 2024)
    no_leap = tp.calculate_period_interest({
        "startDate": "2024-02-01", "endDate": "2024-03-01",
        "principalCents": 36_500_000, "annualRateBps": 1_000,
        "convention": "ACTUAL_365", "ignoreLeapDay": True,
    })
    expected_28d = round_half_up_frac(36_500_000 * 1_000 * 28, 10_000 * 365)
    assert no_leap["interestCents"] == expected_28d == 280_000

    # E-1: Rule-of-78 formula: sum_{k=1}^{n} k = n(n+1)/2; earned(e) = sum_{k=n-e+1}^{n} k
    n, e, total_int = 12, 3, 78_000
    denom = n * (n + 1) // 2
    earned_num = e * (2 * n - e + 1) // 2
    expected_earned = round_half_up_frac(total_int * earned_num, denom)
    r78 = tp.calculate_precomputed_rebate({
        "principalCents": 1_000_000, "totalPrecomputedInterestCents": total_int,
        "totalMonths": n, "elapsedMonths": e, "method": "RULE_OF_78",
    })
    assert r78["earnedInterestCents"] == expected_earned
    assert r78["unearnedRebateCents"] == total_int - expected_earned

    # Actuarial rebate: month 1 of 12 @ 12% on $10,000 earns $100.00
    act = tp.calculate_precomputed_rebate({
        "principalCents": 1_000_000, "totalPrecomputedInterestCents": 66_185,
        "totalMonths": 12, "elapsedMonths": 1, "annualRateBps": 1_200, "method": "ACTUARIAL",
    })
    assert act["earnedInterestCents"] == 10_000
    assert act["unearnedRebateCents"] == 56_185

    # #235: two monthly payments across February infer periodsPerYear == 12
    feb_apr = tp.calculate_dated_apr({
        "advances": [{"date": "2027-01-01", "amountCents": 100_000}],
        "payments": [{"date": "2027-02-01", "amountCents": 52_000}, {"date": "2027-03-01", "amountCents": 52_000}],
    })
    assert feb_apr["periodsPerYear"] == 12.0
    assert feb_apr["annualPercentageRatePct"] == 31.8609

    # #238: singlePaymentBasis ACTUAL_DAYS vs WHOLE_MONTHS (Appendix J (b)(5)(vi))
    sp_months = tp.calculate_dated_apr({
        "advances": [{"date": "2027-02-01", "amountCents": 100_000}],
        "payments": [{"date": "2027-03-01", "amountCents": 102_000}],
    })
    sp_days = tp.calculate_dated_apr({
        "advances": [{"date": "2027-02-01", "amountCents": 100_000}],
        "payments": [{"date": "2027-03-01", "amountCents": 102_000}],
        "singlePaymentBasis": "ACTUAL_DAYS",
    })
    assert round(sp_months["annualPercentageRatePct"], 2) == 24.00
    assert round(sp_days["annualPercentageRatePct"], 2) == 26.07

    # #238 Small #3: M-2 odd days under ACTUAL_365 (1/365 yr)
    ny_365 = Fraction(1_000_000 * 1_200 * (365 + 22 * 12), 10_000 * 365 * 12)
    mn_365 = Fraction(1_000_000 * 1_200 * (365 + 19 * 12), 10_000 * 365 * 12)
    ny365_rep = tp.calculate_period_interest({
        "startDate": "2027-01-10", "endDate": "2027-03-01",
        "principalCents": 1_000_000, "annualRateBps": 1_200,
        "convention": "ACTUAL_365", "oddDaysPlacement": "BEFORE_FULL_MONTHS",
    })
    mn365_rep = tp.calculate_period_interest({
        "startDate": "2027-01-10", "endDate": "2027-03-01",
        "principalCents": 1_000_000, "annualRateBps": 1_200,
        "convention": "ACTUAL_365", "oddDaysPlacement": "AFTER_FULL_MONTHS",
    })
    assert ny365_rep["interestCents"] == round_half_up_frac(ny_365.numerator, ny_365.denominator) == 17_233
    assert mn365_rep["interestCents"] == round_half_up_frac(mn_365.numerator, mn_365.denominator) == 16_247

    # #238 Small #4: DAILY compounding with ACTUAL_ACTUAL across 2027 -> 2028 leap boundary
    expected_cross = round(1_000_000 * (((1.0 + 0.12 / 365.0) ** 31) * ((1.0 + 0.12 / 366.0) ** 60) - 1.0))
    cross_rep = tp.calculate_period_interest({
        "startDate": "2027-12-01", "endDate": "2028-03-01",
        "principalCents": 1_000_000, "annualRateBps": 1_200,
        "convention": "ACTUAL_ACTUAL", "interestCompounding": "DAILY",
    })
    assert cross_rep["interestCents"] == expected_cross == 30_309

    # #238 Small #5: THIRTY_ACTUAL ignoreLeapDay (30/365 vs 30/366 in Feb 2028)
    ta_no_leap = tp.calculate_period_interest({
        "startDate": "2028-02-01", "endDate": "2028-03-01",
        "principalCents": 1_000_000, "annualRateBps": 1_200,
        "convention": "THIRTY_ACTUAL", "ignoreLeapDay": True,
    })
    assert ta_no_leap["interestCents"] == round_half_up_frac(1_000_000 * 1_200 * 30, 10_000 * 365) == 9_863
    assert ta_no_leap["leapDaysIgnored"] == 1


def verify_mortgage_oracles() -> None:
    # RESPA 12 CFR 1024.17 trial balance: annual disbursements = 360,000 -> base deposit = 30,000; 2-mo cushion = 60,000
    esc = tp.analyze_respa_escrow({
        "startingBalanceCents": 60_000,
        "disbursements": [{"month": 6, "amountCents": 180_000}, {"month": 12, "amountCents": 180_000}],
    })
    assert esc["baseMonthlyDepositCents"] == 30_000
    assert esc["requiredStartingBalanceCents"] == 60_000
    bal = 60_000
    for row in esc["months"]:
        bal += row["depositCents"] - row["disbursementCents"]
        assert bal == row["endingBalanceCents"]
    assert min(r["endingBalanceCents"] for r in esc["months"]) == 60_000

    # HPA PMI 80%/78%/midpoint ordering
    pmi = tp.evaluate_pmi_schedule({
        "startDate": "2026-01-01", "originalPropertyValueCents": 50_000_000,
        "originalLoanAmountCents": 45_000_000, "annualRateBps": 650,
        "termMonths": 360, "pmiAnnualRateBps": 50,
    })
    assert pmi["borrowerRequest80Period"] < pmi["autoTermination78Period"] < pmi["midpointPeriod"] == 180

    # ARM lifetime cap clamp (initial 5.00% + lifetime cap 5.00% = 10.00% = 1000 bps)
    arm = tp.evaluate_arm_schedule({
        "startDate": "2026-01-01", "principalCents": 40_000_000, "termMonths": 360,
        "initialAnnualRateBps": 500, "fixedPeriods": 60, "adjustmentIntervalPeriods": 12,
        "marginBps": 275, "indexRatesBps": [{"effectivePeriod": 61, "indexBps": 900}],
        "initialCapBps": 500, "periodicCapBps": 100, "lifetimeCapBps": 500,
    })
    assert arm["maxRateBps"] == 1_000
    assert all(r["annualRateBps"] <= 1_000 for r in arm["periods"])
    assert arm["periods"][-1]["closingBalanceCents"] == 0

    # Buydown conservation
    bd = tp.evaluate_buydown_schedule({
        "startDate": "2026-01-01", "principalCents": 40_000_000, "termMonths": 360,
        "noteAnnualRateBps": 700, "yearlyReductionsBps": [200, 100],
    })
    assert bd["endingSubsidyBalanceCents"] == 0
    for r in bd["periods"]:
        assert r["borrowerPaymentCents"] + r["subsidyDrawCents"] == r["notePaymentCents"]


def verify_revolving_oracles() -> None:
    # ADB oracle: $100,000 for 10 days + $120,000 for 20 days -> ADB = (10*100000 + 20*120000)/30 = 113333
    cyc = tp.evaluate_revolving_cycle({
        "cycleStartDate": "2026-01-01", "cycleEndDate": "2026-01-30",
        "balanceMethod": "AVERAGE_DAILY_BALANCE", "yearBasisDays": 365,
        "priorStatementBalanceCents": 100_000, "priorMinPaymentDueCents": 5_000,
        "buckets": [{"id": "purch", "kind": "PURCHASE", "openingBalanceCents": 100_000, "annualRateBps": 1_800}],
        "transactions": [{"date": "2026-01-11", "kind": "CHARGE", "amountCents": 20_000, "bucketId": "purch"}],
    })
    expected_adb = round_half_up_frac(10 * 100_000 + 20 * 120_000, 30)
    assert cyc["buckets"][0]["averageDailyBalanceCents"] == expected_adb
    expected_int = round_half_up_frac(expected_adb * 1_800 * 30, 10_000 * 365)
    assert abs(cyc["buckets"][0]["interestCents"] - expected_int) <= 1

    # CARD Act excess-to-highest-APR allocation
    card = tp.evaluate_revolving_cycle({
        "cycleStartDate": "2026-01-01", "cycleEndDate": "2026-01-30",
        "priorStatementBalanceCents": 150_000, "priorMinPaymentDueCents": 5_000,
        "buckets": [
            {"id": "p", "kind": "PURCHASE", "openingBalanceCents": 100_000, "annualRateBps": 1_800},
            {"id": "c", "kind": "CASH_ADVANCE", "openingBalanceCents": 50_000, "annualRateBps": 2_800},
        ],
        "transactions": [{"date": "2026-01-01", "kind": "PAYMENT", "amountCents": 50_000}],
    })
    by_id = {b["id"]: b for b in card["buckets"]}
    assert by_id["c"]["paymentsExcessCents"] == 45_000
    assert by_id["p"]["paymentsMinimumCents"] == 5_000

    # HELOC repayment amortization to zero
    heloc = tp.evaluate_heloc_schedule({
        "startDate": "2026-01-01", "creditLimitCents": 10_000_000, "openingBalanceCents": 2_000_000,
        "drawMonths": 12, "repaymentMonths": 60, "annualRateBps": 800,
        "draws": [{"period": 6, "amountCents": 3_000_000}],
    })
    assert heloc["peakBalanceCents"] == 5_000_000
    assert heloc["periods"][-1]["closingBalanceCents"] == 0


def verify_commercial_oracles() -> None:
    # Credit facility conservation
    fac = tp.evaluate_credit_facility({
        "startDate": "2026-01-01", "commitmentMinorUnits": 100_000_000, "termMonths": 6,
        "annualRateBps": 800, "undrawnFeeBps": 50, "interestReserveMinorUnits": 1_000_000,
        "draws": [{"period": 1, "amountMinorUnits": 40_000_000}, {"period": 2, "amountMinorUnits": 20_000_000}],
        "repayments": [{"period": 5, "amountMinorUnits": 45_000_000}],
    })
    assert fac["totalDrawnMinorUnits"] == 60_000_000
    assert fac["totalRepaidMinorUnits"] == 45_000_000
    assert fac["endingDrawnMinorUnits"] == 15_000_000
    assert fac["endingReserveMinorUnits"] == 1_000_000 - fac["totalReserveUsedMinorUnits"]

    # MCA payback & finance charge across 0, 2, 3 minor units
    for mu in (0, 2, 3):
        mca = tp.evaluate_mca_factor_loan({
            "startDate": "2026-01-01", "advanceAmountMinorUnits": 10_000_000,
            "factorRateMillionths": 1_250_000, "paymentCount": 100, "paymentFrequencyDays": 7,
            "originationFeeMinorUnits": 250_000, "currencyMinorUnits": mu,
        })
        assert mca["currencyMinorUnits"] == mu
        assert mca["paybackAmountMinorUnits"] == 12_500_000
        assert mca["financeChargeMinorUnits"] == 2_750_000
        assert sum(r["paymentMinorUnits"] for r in mca["schedule"]) == 12_500_000

    # ASC 842 lease PV oracle: PV = PMT * (1 - (1+r)^-n) / r (and * (1+r) for BEGINNING_OF_PERIOD)
    pmt, n, disc_bps = 100_000, 36, 600
    r = (disc_bps / 10_000.0) / 12.0
    expected_pv = round(pmt * (1.0 - math.pow(1.0 + r, -n)) / r)
    expected_pv_due = round(pmt * ((1.0 - math.pow(1.0 + r, -n)) / r) * (1.0 + r))
    assert expected_pv_due == 3_303_537
    for mu in (0, 2, 3):
        for cls in ("FINANCE", "OPERATING"):
            lease = tp.evaluate_lease_schedule({
                "startDate": "2026-01-01", "termMonths": n,
                "monthlyLeasePaymentMinorUnits": pmt, "discountRateBps": disc_bps,
                "classification": cls, "currencyMinorUnits": mu,
            })
            assert lease["initialLeaseLiabilityMinorUnits"] == expected_pv
            assert lease["periods"][-1]["closingLiabilityMinorUnits"] == 0
            assert lease["periods"][-1]["closingRouAssetMinorUnits"] == 0

            lease_due = tp.evaluate_lease_schedule({
                "startDate": "2026-01-01", "termMonths": n,
                "monthlyLeasePaymentMinorUnits": pmt, "discountRateBps": disc_bps,
                "classification": cls, "paymentTiming": "BEGINNING_OF_PERIOD",
                "currencyMinorUnits": mu,
            })
            assert lease_due["initialLeaseLiabilityMinorUnits"] == expected_pv_due
            assert lease_due["periods"][-1]["closingLiabilityMinorUnits"] == 0
            assert lease_due["periods"][-1]["closingRouAssetMinorUnits"] == 0

            # #241.3: BEGINNING_OF_PERIOD with residual places residual settlement on start + termMonths
            res_amt = 200_000
            lease_res = tp.evaluate_lease_schedule({
                "startDate": "2027-01-01", "termMonths": 12,
                "monthlyLeasePaymentMinorUnits": pmt, "discountRateBps": disc_bps,
                "classification": cls, "paymentTiming": "BEGINNING_OF_PERIOD",
                "guaranteedResidualMinorUnits": res_amt, "currencyMinorUnits": mu,
            })
            assert len(lease_res["periods"]) == 13
            assert lease_res["periods"][11]["dueDate"] == "2027-12-01"
            assert lease_res["periods"][11]["leasePaymentMinorUnits"] == pmt
            assert lease_res["periods"][12]["dueDate"] == "2028-01-01"
            assert lease_res["periods"][12]["leasePaymentMinorUnits"] == res_amt
            assert lease_res["periods"][12]["closingLiabilityMinorUnits"] == 0
            assert lease_res["periods"][12]["closingRouAssetMinorUnits"] == 0

    # #241.2: Appendix J (b)(5)(v)(A) singlePaymentBasis >= 1 year whole months
    for pay, want in (("2028-07-15", 12.7882), ("2028-12-15", 9.9603), ("2029-10-15", 6.8388)):
        for basis in ("WHOLE_MONTHS", "ACTUAL_DAYS"):
            r_apr = tp.calculate_dated_apr({
                "advances": [{"date": "2027-01-15", "amountCents": 1_000_000}],
                "payments": [{"date": pay, "amountCents": 1_200_000}],
                "singlePaymentBasis": basis,
            })
            assert abs(r_apr["annualPercentageRatePct"] - want) < 0.00005, (pay, basis, r_apr)


def main() -> None:
    app_j_count = verify_appendix_j_all_21()
    verify_closed_end_oracles()
    verify_mortgage_oracles()
    verify_revolving_oracles()
    verify_commercial_oracles()
    print(
        json.dumps(
            {
                "oracle": "verify-math-oracles.py",
                "status": "PASS",
                "appendixJVerified": app_j_count,
                "domains": ["closed_end", "mortgage", "revolving", "commercial_mca_leasing"],
                "currencyMinorUnitsVerified": [0, 2, 3],
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    main()
