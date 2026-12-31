"""Full conformance, API-coverage, adversarial, and thread-safety suite for Python SDK."""

from __future__ import annotations

import concurrent.futures
import json
import math
import unittest
from pathlib import Path

import twinpencils as tp

REPO_ROOT = Path(__file__).resolve().parents[3]
INSTALLMENTS_DIR = REPO_ROOT / "reference-data" / "installments" / "v1"
FIXED_MONTHLY_DIR = REPO_ROOT / "contracts" / "fixed-monthly" / "v1"
RULES_PATH = REPO_ROOT / "products" / "fixed-installment" / "v1" / "rules.json"


def _sample_servicing_loan() -> dict:
    return {
        "id": "py-smoke-1",
        "name": "Python Smoke Loan",
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "allocationStrategy": "FIFO",
        "convention": "ACTUAL_365",
        "roundingMode": "ROUND_HALF_UP",
        "paymentFrequency": "MONTHLY",
        "startDate": "2025-01-01",
        "snapshotDate": "2025-03-01",
        "principalCents": 1_000_000,
        "annualRateBps": 1_200,
        "termMonths": 12,
        "deposits": [
            {"id": "d1", "effectiveDate": "2025-02-01", "amountCents": 88_849}
        ],
    }


def _sample_verify_case() -> dict:
    return {
        "loan": {
            "id": "py-verify-1",
            "loanAmount": 10000.0,
            "annualInterestRate": 0.12,
            "term": 12,
            "startDate": "2025-01-01",
            "payments": [],
        },
        "reported": {},
    }


class TestTwinPencilsConformance(unittest.TestCase):
    def test_metadata(self) -> None:
        self.assertEqual(tp.abi_version(), 1)
        self.assertGreater(tp.max_monetary_cents(), 0)
        ver = tp.core_version()
        self.assertIn("twinpencils-core 0.27.0", ver)
        self.assertIn("Rust/FFI", ver)

    def test_all_30_golden_installment_fixtures(self) -> None:
        catalog = json.loads(RULES_PATH.read_text(encoding="utf-8"))
        input_files = sorted((INSTALLMENTS_DIR / "inputs").glob("*.json"))
        self.assertEqual(len(input_files), 30)
        for input_path in input_files:
            expected_path = INSTALLMENTS_DIR / "expected" / input_path.name
            log = json.loads(input_path.read_text(encoding="utf-8"))
            expected = json.loads(expected_path.read_text(encoding="utf-8"))
            actual = tp.validate_transaction_log(log, catalog)
            self.assertEqual(actual, expected, msg=f"mismatch on {input_path.name}")

    def test_all_21_fixed_monthly_contract_vectors(self) -> None:
        examples = json.loads((FIXED_MONTHLY_DIR / "examples.json").read_text(encoding="utf-8"))
        errors = json.loads((FIXED_MONTHLY_DIR / "errors.json").read_text(encoding="utf-8"))
        vectors = examples + errors
        self.assertEqual(len(vectors), 21)
        for case in vectors:
            actual = tp.calculate_fixed_monthly(case["input"])
            self.assertEqual(actual, case["expected"], msg=f"mismatch on {case['name']}")

    def test_all_remaining_core_apis(self) -> None:
        # calculate_loan_schedule
        sched = tp.calculate_loan_schedule("2025-01-01", 1_200_000, 1_200, 12)
        self.assertEqual(sched["regularPaymentCents"], 106_619)

        # verify / explain (single + portfolio)
        vcase = _sample_verify_case()
        v_res = tp.verify_loan(vcase, "2025-02-01")
        self.assertIsInstance(v_res, dict)
        vp_res = tp.verify_portfolio([vcase], "2025-02-01")
        self.assertIsInstance(vp_res, dict)
        el_res = tp.explain_loan_differences(vcase, "2025-02-01")
        self.assertIsInstance(el_res, dict)
        ep_res = tp.explain_portfolio_differences([vcase], "2025-02-01")
        self.assertIsInstance(ep_res, dict)

        # fee ledger replay & compare
        fl_input = {
            "version": "fee-ledger.v1",
            "loanId": "py-fl-1",
            "asOf": "2025-03-01",
            "contract": {
                "startDate": "2025-01-01",
                "principalCents": 100_000,
                "annualRateBps": 1_200,
                "termMonths": 3,
                "waterfall": "FEES_INTEREST_PRINCIPAL",
                "feeRules": [],
            },
            "events": [],
        }
        fl_res = tp.replay_fee_ledger(fl_input)
        self.assertIsInstance(fl_res, dict)
        fl_cmp = tp.compare_fee_ledger(fl_res, None)
        self.assertIsInstance(fl_cmp, dict)

        # calendars & payoff quote
        cal_cmp = tp.compare_calendars("2025-01-01", "2025-02-01", 1_000_000, 1_200)
        self.assertIsInstance(cal_cmp, (dict, list))
        cal_add = tp.check_calendar_additivity("2025-01-01", "2025-02-15", "2025-04-01")
        self.assertIsInstance(cal_add, (dict, list))
        pq = tp.calculate_payoff_quote(1_000_000, 1_200, "2025-01-01", "2025-01-16")
        self.assertEqual(pq["principalCents"], 1_000_000)

        # rounding modes, lifecycle & forensics
        rm = tp.compare_rounding_modes("12.345", 2)
        self.assertIsInstance(rm, (dict, list))
        rl = tp.simulate_rounding_lifecycle(
            {
                "principalCents": 1_000_000,
                "annualRateBps": 1_200,
                "termMonths": 12,
                "mode": "ROUND_HALF_UP",
                "residuePolicy": "SWALLOWED",
            }
        )
        self.assertIsInstance(rl, dict)
        obs = [int(r["interestCents"]) for r in sched["schedule"][:3]]
        inf_r = tp.infer_rounding_policy(1_200_000, 1_200, 12, obs)
        self.assertIsInstance(inf_r, (dict, list))

        # payment timing & forensics
        t_in = {
            "originationDate": "2025-01-01",
            "periodEndDate": "2025-02-01",
            "paymentCapturedAt": "2025-01-15T18:00:00Z",
            "principalCents": 1_000_000,
            "paymentAmountCents": 100_000,
            "annualRateBps": 1_200,
            "cutoffHour": 17,
            "cutoffMinute": 0,
            "accrualStart": "DAY0_INCLUSIVE_HALF_OPEN",
        }
        t_ev = tp.evaluate_payment_timing(t_in)
        self.assertIsInstance(t_ev, dict)
        t_inf = tp.infer_payment_timing(t_in, int(t_ev.get("interestCents", 0)))
        self.assertIsInstance(t_inf, (dict, list))

        # DSI replay & 3-view re-amortization
        dsi = tp.replay_dsi_loan(
            {
                "startDate": "2026-01-01",
                "principalCents": 1_000_000,
                "annualRateBps": 1_200,
                "convention": "ACTUAL_365",
                "roundingMode": "ROUND_HALF_UP",
                "asOf": "2026-04-01",
                "payments": [
                    {"id": "short", "date": "2026-02-01", "amountCents": 5_000},
                    {"id": "full", "date": "2026-03-01", "amountCents": 50_000},
                ],
            }
        )
        self.assertIn("steps", dsi)
        dsi3 = tp.evaluate_dsi_three_view(
            {
                "startDate": "2026-01-01",
                "asOfDate": "2026-04-01",
                "principalCents": 1_000_000,
                "annualRateBps": 1_200,
                "termMonths": 12,
                "convention": "ACTUAL_365",
                "roundingMode": "ROUND_HALF_UP",
                "payments": [
                    {"id": "p1", "date": "2026-02-01", "amountCents": 88_849},
                ],
            }
        )
        self.assertIsInstance(dsi3, dict)

        # servicing, certification (7 invariants), payoff schedule, portfolio & analytics
        loan = _sample_servicing_loan()
        ev = tp.evaluate_servicing_loan(loan)
        self.assertEqual(ev["loanId"], "py-smoke-1")
        cert = tp.certify_servicing_loan(loan)
        self.assertEqual(cert["status"], "CERTIFIED")
        self.assertEqual(len(cert["invariants"]), 7)
        po = tp.generate_payoff_schedule(loan, "2025-03-01", "2025-03-05")
        self.assertEqual(po["fromDate"], "2025-03-01")
        self.assertEqual(len(po["days"]), 5)
        port = tp.evaluate_servicing_portfolio([loan])
        self.assertEqual(len(port["items"]), 1)

        cmp_m = tp.compare_interest_methods(
            {
                "loan": {"startDate": "2025-01-01", "principalCents": 1_000_000, "annualRateBps": 1_200, "termMonths": 12},
                "a": {"billingModel": "DAILY_SIMPLE_INTEREST", "convention": "ACTUAL_365", "roundingMode": "ROUND_HALF_UP"},
                "b": {"billingModel": "MONTHLY_ON_BALANCE", "convention": "THIRTY_360", "roundingMode": "ROUND_HALF_UP"},
                "closeOn": "2025-04-01",
            }
        )
        self.assertIsInstance(cmp_m, dict)

        me = tp.month_end_totals({"loan": loan, "from": "2025-01-01", "through": "2025-02-28"})
        self.assertEqual(me["loanId"], "py-smoke-1")
        mep = tp.month_end_portfolio_totals({"loans": [loan], "from": "2025-01-01", "through": "2025-02-28"})
        self.assertEqual(len(mep["items"]), 1)

        sp = tp.split_between_owners(
            {
                "report": ev,
                "owners": [
                    {"id": "A", "shareBps": 6_000},
                    {"id": "B", "shareBps": 4_000},
                ],
            }
        )
        self.assertIsInstance(sp, dict)

        mod = tp.find_modification_terms(
            {
                "loan": loan,
                "effectiveDate": "2025-03-01",
                "firstDueDate": "2025-04-01",
                "targetPaymentCents": 50_000,
            }
        )
        self.assertIsInstance(mod, dict)

        # Phase A closed-end extensions
        apr_c7ii = tp.calculate_dated_apr(
            {
                "advances": [
                    {"date": "1978-09-05", "amountCents": 180_000},
                    {"date": "1979-09-05", "amountCents": 180_000},
                    {"date": "1980-09-05", "amountCents": 180_000},
                    {"date": "1981-09-05", "amountCents": 180_000},
                    {"date": "1979-01-05", "amountCents": 100_000},
                    {"date": "1980-01-05", "amountCents": 100_000},
                    {"date": "1981-01-05", "amountCents": 100_000},
                    {"date": "1982-01-05", "amountCents": 100_000},
                ],
                "payments": [
                    {"date": f"{1978 + (6 + i) // 12}-{(6 + i) % 12 + 1:02d}-01", "amountCents": 24_000}
                    for i in range(50)
                ],
                "unitPeriod": "MONTHLY",
            }
        )
        self.assertAlmostEqual(apr_c7ii["annualPercentageRatePct"], 32.04, places=2)

        ny = tp.calculate_period_interest(
            {
                "startDate": "2027-01-10",
                "endDate": "2027-03-01",
                "principalCents": 1_000_000,
                "annualRateBps": 1_200,
                "convention": "THIRTY_360",
                "oddDaysPlacement": "BEFORE_FULL_MONTHS",
            }
        )
        self.assertEqual(ny["interestCents"], 17_333)
        mn = tp.calculate_period_interest(
            {
                "startDate": "2027-01-10",
                "endDate": "2027-03-01",
                "principalCents": 1_000_000,
                "annualRateBps": 1_200,
                "convention": "THIRTY_360",
                "oddDaysPlacement": "AFTER_FULL_MONTHS",
            }
        )
        self.assertEqual(mn["interestCents"], 16_333)

        reb = tp.calculate_precomputed_rebate(
            {
                "principalCents": 1_000_000,
                "totalPrecomputedInterestCents": 100_000,
                "totalMonths": 72,
                "elapsedMonths": 12,
                "method": "RULE_OF_78",
            }
        )
        self.assertIn("RULE_OF_78_PROHIBITED_OVER_61_MONTHS", reb["warnings"])

        # Phase B mortgage servicing
        esc_in = {
            "startingBalanceCents": 60_000,
            "disbursements": [
                {"month": 6, "amountCents": 180_000},
                {"month": 12, "amountCents": 180_000},
            ],
        }
        esc = tp.analyze_respa_escrow(esc_in)
        self.assertEqual(esc["shortageCents"], 0)
        pmi_in = {
            "startDate": "2026-01-01",
            "originalPropertyValueCents": 50_000_000,
            "originalLoanAmountCents": 45_000_000,
            "annualRateBps": 650,
            "termMonths": 360,
            "pmiAnnualRateBps": 50,
        }
        pmi = tp.evaluate_pmi_schedule(pmi_in)
        self.assertLess(pmi["borrowerRequest80Period"], pmi["autoTermination78Period"])
        arm_in = {
            "startDate": "2026-01-01",
            "principalCents": 40_000_000,
            "termMonths": 360,
            "initialAnnualRateBps": 500,
            "fixedPeriods": 60,
            "adjustmentIntervalPeriods": 12,
            "marginBps": 275,
            "indexRatesBps": [{"effectivePeriod": 61, "indexBps": 900}],
            "initialCapBps": 500,
            "periodicCapBps": 100,
            "lifetimeCapBps": 500,
        }
        arm = tp.evaluate_arm_schedule(arm_in)
        self.assertEqual(arm["maxRateBps"], 1_000)
        bd_in = {
            "startDate": "2026-01-01",
            "principalCents": 40_000_000,
            "termMonths": 360,
            "noteAnnualRateBps": 700,
            "yearlyReductionsBps": [200, 100],
        }
        bd = tp.evaluate_buydown_schedule(bd_in)
        self.assertEqual(bd["endingSubsidyBalanceCents"], 0)
        mcert = tp.certify_mortgage_servicing(
            {"escrow": esc_in, "pmi": pmi_in, "arm": arm_in, "buydown": bd_in}
        )
        self.assertEqual(mcert["status"], "CERTIFIED")

        # Phase C revolving credit & HELOC
        rev_in = {
            "cycleStartDate": "2026-01-01",
            "cycleEndDate": "2026-01-30",
            "priorStatementBalanceCents": 100_000,
            "priorMinPaymentDueCents": 5_000,
            "buckets": [
                {"id": "purch", "kind": "PURCHASE", "openingBalanceCents": 100_000, "annualRateBps": 1_800},
                {"id": "cash", "kind": "CASH_ADVANCE", "openingBalanceCents": 50_000, "annualRateBps": 2_800},
            ],
            "transactions": [{"date": "2026-01-01", "kind": "PAYMENT", "amountCents": 50_000}],
        }
        rev = tp.evaluate_revolving_cycle(rev_in)
        self.assertEqual(rev["excessPaymentAllocatedCents"], 45_000)
        heloc_in = {
            "startDate": "2026-01-01",
            "creditLimitCents": 10_000_000,
            "openingBalanceCents": 2_000_000,
            "drawMonths": 12,
            "repaymentMonths": 60,
            "annualRateBps": 800,
            "draws": [{"period": 6, "amountCents": 3_000_000}],
        }
        heloc = tp.evaluate_heloc_schedule(heloc_in)
        self.assertEqual(heloc["periods"][-1]["closingBalanceCents"], 0)
        rcert = tp.certify_revolving_account({"cycle": rev_in, "heloc": heloc_in})
        self.assertEqual(rcert["status"], "CERTIFIED")

        # Phase D commercial facilities, MCA & ASC 842 leasing
        fac = tp.evaluate_credit_facility(
            {
                "startDate": "2026-01-01",
                "commitmentMinorUnits": 100_000_000,
                "currencyMinorUnits": 2,
                "termMonths": 6,
                "annualRateBps": 800,
                "undrawnFeeBps": 50,
                "interestReserveMinorUnits": 1_000_000,
                "draws": [{"period": 1, "amountMinorUnits": 40_000_000}],
                "repayments": [{"period": 5, "amountMinorUnits": 40_000_000}],
                "tranches": [
                    {"id": "senior", "priority": 1, "principalMinorUnits": 30_000_000},
                    {"id": "mezz", "priority": 2, "principalMinorUnits": 10_000_000},
                ],
            }
        )
        self.assertEqual(fac["endingDrawnMinorUnits"], 0)
        mca = tp.evaluate_mca_factor_loan(
            {
                "startDate": "2026-01-01",
                "advanceAmountMinorUnits": 10_000_000,
                "factorRateMillionths": 1_250_000,
                "paymentCount": 100,
                "paymentFrequencyDays": 7,
                "originationFeeMinorUnits": 300_000,
            }
        )
        self.assertEqual(mca["paybackAmountMinorUnits"], 12_500_000)
        self.assertGreater(mca["imputedAprPct"], 20.0)
        lease = tp.evaluate_lease_schedule(
            {
                "startDate": "2026-01-01",
                "termMonths": 36,
                "monthlyLeasePaymentMinorUnits": 100_000,
                "discountRateBps": 600,
                "classification": "OPERATING",
                "currencyMinorUnits": 3,
            }
        )
        self.assertEqual(lease["periods"][-1]["closingLiabilityMinorUnits"], 0)
        self.assertEqual(lease["periods"][-1]["closingRouAssetMinorUnits"], 0)

    def test_negative_and_adversarial_guards(self) -> None:
        # Embedded NUL rejected before FFI call
        with self.assertRaises(tp.InvalidUtf8Error):
            tp.calculate_loan_schedule("2025-01-01\x00", 1_000_000, 1_200, 12)

        # Malformed JSON
        with self.assertRaises(tp.InvalidJsonError):
            tp.calculate_fixed_monthly("{not-json")

        # Non-finite float rejected
        with self.assertRaises(tp.EngineError):
            tp.calculate_loan_schedule("2025-01-01", 1_000_000, 1_200, 12, annual_rate_pct=math.nan)
        with self.assertRaises(tp.EngineError):
            tp.calculate_loan_schedule("2025-01-01", 1_000_000, 1_200, 12, annual_rate_pct=math.inf)

        # Monetary overflow boundary rejected
        with self.assertRaises(tp.EngineError):
            tp.calculate_loan_schedule("2025-01-01", tp.max_monetary_cents() + 1, 1_200, 12)

        # Zero term / negative principal rejected
        with self.assertRaises(tp.EngineError):
            tp.calculate_loan_schedule("2025-01-01", 1_000_000, 1_200, 0)
        with self.assertRaises(tp.EngineError):
            tp.calculate_loan_schedule("2025-01-01", -100, 1_200, 12)

    def test_multithreaded_concurrency(self) -> None:
        def worker(i: int) -> int:
            last = 0
            for _ in range(20):
                sched = tp.calculate_loan_schedule("2025-01-01", 1_200_000 + i * 100, 1_200, 12)
                last = int(sched["regularPaymentCents"])
                self.assertGreater(last, 100_000)
            return last

        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
            results = list(pool.map(worker, range(8)))
        self.assertEqual(len(results), 8)


if __name__ == "__main__":
    unittest.main()
