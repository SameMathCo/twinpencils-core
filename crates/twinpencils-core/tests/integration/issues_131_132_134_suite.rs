//! Comprehensive regression suite for GitHub Issues #131, #132, and #134.
//!
//! Includes:
//! - #131: Exact 6-row interest-only table across all 3 billing models (incl. AMORTIZED Row 2 $180.00),
//!   paid-to-end assertions (DSI 08-01 == $1,486.28, last == $0.03), RE_AGE moveMissedToEnd false & true,
//!   and a 60-loan × 3-model IO due-date universal rule sweep.
//! - #132: Exact 3-case hardship table (AMORTIZED RE_AGE payoff/last bill, SET_ASIDE $50 bill relief
//!   across all 3 models, IO FORGIVE $100 bill relief), plus a 45-loan × 3-model payoff-invariance sweep.
//! - #134: Exact same-day vs next-day ADD_TO_PRINCIPAL / SET_ASIDE table across all 3 models,
//!   same-day RE_AGE across all 3 models, same-day TERM +6 RECALCULATE + $2,000 extra principal
//!   ($435.87 MOB vs $571.76 day after), and a 72-case same-day due-date certification sweep.

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::date::days_in_month;
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AddToPrincipalAmount, AllocationStrategy, BillingModel,
    ServicingChange, ServicingDeposit, ServicingEvaluationReport, ServicingLoanInput,
    SkipInterestRule, TermChangePaymentRule,
};

const ALL_MODELS: [BillingModel; 3] = [
    BillingModel::DailySimpleInterest,
    BillingModel::MonthlyOnBalance,
    BillingModel::Amortized,
];

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        let mut r = Self(seed);
        for _ in 0..4 {
            r.next_u64();
        }
        r
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range_i64(&mut self, lo: i64, hi: i64) -> i64 {
        let span = (hi - lo + 1) as u64;
        lo + (self.next_u64() % span) as i64
    }

    fn range_u32(&mut self, lo: u32, hi: u32) -> u32 {
        let span = (hi - lo + 1) as u64;
        lo + (self.next_u64() % span) as u32
    }
}

fn month_iso(start_y: i32, start_m: u8, delta: i32, day: u8) -> String {
    let total = start_y * 12 + (start_m as i32 - 1) + delta;
    let ny = total.div_euclid(12);
    let nm = (total.rem_euclid(12) + 1) as u8;
    let dim = days_in_month(ny, nm);
    format!("{:04}-{:02}-{:02}", ny, nm, day.min(dim))
}

fn base_loan(bm: BillingModel, term_months: u32, io_periods: u32, snap: &str) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "A".into(),
        name: "A".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: snap.into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months,
        interest_only_periods: io_periods,
        billing_model: bm,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    }
}

fn dep(id: &str, eff: &str, cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: eff.into(),
        amount_cents: cents,
        active: true,
        ..Default::default()
    }
}

fn dep_prin(id: &str, eff: &str, cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: eff.into(),
        amount_cents: cents,
        active: true,
        apply_to: vec!["PRINCIPAL".into()],
        ..Default::default()
    }
}

fn asked_due(report: &ServicingEvaluationReport, as_of: &str) -> i64 {
    report
        .bills
        .iter()
        .filter(|b| b.due_date.as_str() <= as_of)
        .map(|b| b.remaining_due_cents)
        .sum()
}

fn assert_certified(input: &ServicingLoanInput, ctx: &str) {
    let cert = certify_servicing_loan(input)
        .unwrap_or_else(|e| panic!("{ctx}: certify_servicing_loan failed: {e}"));
    if cert.status != "CERTIFIED" {
        let failed: Vec<String> = cert
            .invariants
            .iter()
            .filter(|i| !i.passed)
            .map(|i| format!("{}: {}", i.id, i.detail))
            .collect();
        panic!("{ctx}: expected CERTIFIED, got {}: {:?}", cert.status, failed);
    }
}

// ---------------------------------------------------------------------------
// Issue #131: Interest-only bills preserve skipped, forgiven, set-aside,
// capitalized, and re-aged interest across all 3 billing models.
// ---------------------------------------------------------------------------

#[test]
fn issue_131_exact_six_row_table_all_models() {
    let paid = vec![dep("p1", "2026-02-01", 10_000)];
    let mut extra = paid.clone();
    extra.push(dep_prin("x", "2026-02-01", 100_000));

    let cases: Vec<(&str, Vec<ServicingDeposit>, ServicingChange, i64)> = vec![
        (
            "1a. skip NEXT_BILL",
            paid.clone(),
            ServicingChange::Skip {
                id: "C".into(),
                effective_date: "2026-02-10".into(),
                entered_date: None,
                due_date: "2026-03-01".into(),
                interest: SkipInterestRule::NextBill,
                extend_term: true,
            },
            20_000,
        ),
        (
            "1b. skip NEXT_PAYMENTS",
            paid.clone(),
            ServicingChange::Skip {
                id: "C".into(),
                effective_date: "2026-02-10".into(),
                entered_date: None,
                due_date: "2026-03-01".into(),
                interest: SkipInterestRule::NextPayments,
                extend_term: true,
            },
            20_000,
        ),
        (
            "2. skip NEXT_BILL after $1,000 extra principal",
            extra,
            ServicingChange::Skip {
                id: "C".into(),
                effective_date: "2026-02-10".into(),
                entered_date: None,
                due_date: "2026-03-01".into(),
                interest: SkipInterestRule::NextBill,
                extend_term: true,
            },
            18_000,
        ),
        (
            "3. ADD_TO_PRINCIPAL ALL on 03-01",
            paid.clone(),
            ServicingChange::AddToPrincipal {
                id: "C".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                interest_cents: Some(AddToPrincipalAmount::All),
                fees_cents: None,
                reason: String::new(),
            },
            10_100,
        ),
        (
            "4. FORGIVE $100 on 03-01",
            paid.clone(),
            ServicingChange::Forgive {
                id: "C".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                principal_cents: 0,
                interest_cents: 10_000,
                fees_cents: 0,
                forgive_remaining: false,
                reason: String::new(),
            },
            10_000,
        ),
        (
            "5. SET_ASIDE $100 on 03-01",
            paid.clone(),
            ServicingChange::SetAside {
                id: "C".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                principal_cents: 0,
                interest_cents: 10_000,
                due_on: Default::default(),
                reason: String::new(),
            },
            10_000,
        ),
        (
            "6a. RE_AGE 03-16 moveMissedToEnd=false",
            paid.clone(),
            ServicingChange::ReAge {
                id: "C".into(),
                effective_date: "2026-03-16".into(),
                entered_date: None,
                move_missed_to_end: false,
                reason: String::new(),
            },
            10_000,
        ),
        (
            "6b. RE_AGE 03-16 moveMissedToEnd=true",
            paid,
            ServicingChange::ReAge {
                id: "C".into(),
                effective_date: "2026-03-16".into(),
                entered_date: None,
                move_missed_to_end: true,
                reason: String::new(),
            },
            10_000,
        ),
    ];

    for (label, deps, ch, expected_asked) in &cases {
        for bm in ALL_MODELS {
            let mut loan = base_loan(bm, 12, 5, "2026-04-01");
            loan.deposits = deps.clone();
            loan.changes = vec![ch.clone()];
            let rep = evaluate_servicing_loan(&loan)
                .unwrap_or_else(|e| panic!("#131 {label} {bm:?}: {e}"));
            let got = asked_due(&rep, "2026-04-01");
            assert_eq!(got, *expected_asked, "#131 {label} {bm:?} asked on 2026-04-01");
            assert_certified(&loan, &format!("#131 {label} {bm:?}"));
        }
    }
}

#[test]
fn issue_131_paid_to_end_row1_and_row6() {
    // Row 1 paid to end: DSI 2026-08-01 asks $1,486.28, last bill $0.03; all 3 models settle to $0.
    for bm in ALL_MODELS {
        let mut deps = vec![dep("p1", "2026-02-01", 10_000)];
        let ch = ServicingChange::Skip {
            id: "C".into(),
            effective_date: "2026-02-10".into(),
            entered_date: None,
            due_date: "2026-03-01".into(),
            interest: SkipInterestRule::NextBill,
            extend_term: true,
        };
        let mut aug_asked = 0;
        let mut last_asked = 0;
        for m in 3..=13 {
            let snap = month_iso(2026, 1, m, 1);
            let mut loan = base_loan(bm, 12, 5, &snap);
            loan.deposits = deps.clone();
            loan.changes = vec![ch.clone()];
            let rep = evaluate_servicing_loan(&loan).unwrap();
            let a = asked_due(&rep, &snap);
            if snap == "2026-08-01" {
                aug_asked = a;
            }
            if a > 0 {
                last_asked = a;
                deps.push(dep(&format!("q{m}"), &snap, a));
            }
        }
        if bm == BillingModel::DailySimpleInterest {
            assert_eq!(aug_asked, 148_628, "#131 row 1 DSI 2026-08-01");
            assert_eq!(last_asked, 3, "#131 row 1 DSI last bill");
        }
        let mut end_loan = base_loan(bm, 12, 5, &month_iso(2026, 1, 14, 1));
        end_loan.deposits = deps;
        end_loan.changes = vec![ch];
        let end_rep = evaluate_servicing_loan(&end_loan).unwrap();
        assert_eq!(
            end_rep.summary.payoff_quote_cents, 0,
            "#131 row 1 {bm:?} final payoff"
        );
        assert_certified(&end_loan, &format!("#131 row 1 {bm:?} final"));
    }

    // Row 6 (moveMissedToEnd: false): DSI 2026-08-01 asks $1,486.28 (NOT $1,586.28), settles to $0.
    for bm in ALL_MODELS {
        let mut deps = vec![dep("p1", "2026-02-01", 10_000)];
        let ch = ServicingChange::ReAge {
            id: "C".into(),
            effective_date: "2026-03-16".into(),
            entered_date: None,
            move_missed_to_end: false,
            reason: String::new(),
        };
        let mut aug_asked = 0;
        for m in 3..=12 {
            let snap = month_iso(2026, 1, m, 1);
            let mut loan = base_loan(bm, 12, 5, &snap);
            loan.deposits = deps.clone();
            loan.changes = vec![ch.clone()];
            let rep = evaluate_servicing_loan(&loan).unwrap();
            let a = asked_due(&rep, &snap);
            if snap == "2026-08-01" {
                aug_asked = a;
            }
            if a > 0 {
                deps.push(dep(&format!("q{m}"), &snap, a));
            }
        }
        if bm == BillingModel::DailySimpleInterest {
            assert_eq!(aug_asked, 148_628, "#131 row 6 DSI 2026-08-01");
        }
        let mut end_loan = base_loan(bm, 12, 5, &month_iso(2026, 1, 13, 1));
        end_loan.deposits = deps;
        end_loan.changes = vec![ch];
        let end_rep = evaluate_servicing_loan(&end_loan).unwrap();
        assert_eq!(
            end_rep.summary.payoff_quote_cents, 0,
            "#131 row 6 {bm:?} final payoff"
        );
        assert_certified(&end_loan, &format!("#131 row 6 {bm:?} final"));
    }
}

#[test]
fn issue_131_universal_io_due_date_rule_sweep_60_loans() {
    let mut rng = Rng::new(0x1310_BEEF_CAFE);
    for i in 0..60u32 {
        let prin = rng.range_i64(300_000, 2_200_000);
        let bps = rng.range_i64(600, 2400);
        let term = rng.range_u32(12, 36);
        let io = rng.range_u32(4, 8);
        let extra_pct = rng.range_i64(5, 25);
        let extra_amt = (prin * extra_pct) / 100;
        let kind = i % 6;

        let mut base = base_loan(BillingModel::MonthlyOnBalance, term, io, "2026-02-01");
        base.principal_cents = prin;
        base.annual_rate_bps = bps;
        base.annual_rate_pct = Some(bps as f64 / 100.0);
        let feb_rep = evaluate_servicing_loan(&base).unwrap();
        let feb_pmt = feb_rep.bills[0].total_due_cents;

        let mut deps = vec![dep("p1", "2026-02-01", feb_pmt)];
        let ch = match kind {
            0 => ServicingChange::Skip {
                id: "C".into(),
                effective_date: "2026-02-10".into(),
                entered_date: None,
                due_date: "2026-03-01".into(),
                interest: SkipInterestRule::NextBill,
                extend_term: true,
            },
            1 => {
                deps.push(dep_prin("x", "2026-02-01", extra_amt));
                ServicingChange::Skip {
                    id: "C".into(),
                    effective_date: "2026-02-10".into(),
                    entered_date: None,
                    due_date: "2026-03-01".into(),
                    interest: SkipInterestRule::NextPayments,
                    extend_term: true,
                }
            }
            2 => ServicingChange::AddToPrincipal {
                id: "C".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                interest_cents: Some(AddToPrincipalAmount::All),
                fees_cents: None,
                reason: String::new(),
            },
            3 => ServicingChange::Forgive {
                id: "C".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                principal_cents: 0,
                interest_cents: feb_pmt,
                fees_cents: 0,
                forgive_remaining: false,
                reason: String::new(),
            },
            4 => ServicingChange::SetAside {
                id: "C".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                principal_cents: 0,
                interest_cents: feb_pmt,
                due_on: Default::default(),
                reason: String::new(),
            },
            _ => ServicingChange::ReAge {
                id: "C".into(),
                effective_date: "2026-03-16".into(),
                entered_date: None,
                move_missed_to_end: false,
                reason: String::new(),
            },
        };

        for bm in ALL_MODELS {
            let mut loan = base.clone();
            loan.billing_model = bm;
            loan.snapshot_date = "2026-04-01".into();
            loan.deposits = deps.clone();
            loan.changes = vec![ch.clone()];
            let rep = evaluate_servicing_loan(&loan)
                .unwrap_or_else(|e| panic!("#131 sweep loan={i} kind={kind} {bm:?}: {e}"));
            let asked = asked_due(&rep, "2026-04-01");
            let owed_int =
                rep.summary.payoff_quote_cents - rep.summary.remaining_principal_cents - rep.summary.set_aside_cents;
            let tol = if bm == BillingModel::DailySimpleInterest {
                1
            } else if kind == 5 {
                // RE_AGE leaves prior missed interest owed (not asked on 04-01).
                continue;
            } else {
                0
            };
            if kind == 5 {
                continue;
            }
            if (asked - owed_int).abs() > tol {
                panic!(
                    "#131 sweep loan={i} kind={kind} {bm:?} prin={prin} bps={bps} term={term} io={io}: asked={asked} vs owed_int={owed_int} (tol={tol})"
                );
            }
            assert_certified(&loan, &format!("#131 sweep loan={i} kind={kind} {bm:?}"));
        }
    }
}

// ---------------------------------------------------------------------------
// Issue #132: Hardship changes in AMORTIZED + all-3-model SET_ASIDE relief.
// ---------------------------------------------------------------------------

#[test]
fn issue_132_exact_three_case_table_all_models() {
    // Case 1: RE_AGE (default moveMissedToEnd=true) after Mar+Apr missed on 04-01.
    for bm in ALL_MODELS {
        let mut deps = vec![dep("p1", "2026-02-01", 88_849)];
        let ch = ServicingChange::ReAge {
            id: "C".into(),
            effective_date: "2026-04-01".into(),
            entered_date: None,
            move_missed_to_end: true,
            reason: String::new(),
        };
        let mut before = base_loan(bm, 12, 0, "2026-04-01");
        before.deposits = deps.clone();
        let mut after = before.clone();
        after.changes = vec![ch.clone()];

        let r_before = evaluate_servicing_loan(&before).unwrap();
        let r_after = evaluate_servicing_loan(&after).unwrap();
        assert_eq!(
            r_after.summary.payoff_quote_cents, r_before.summary.payoff_quote_cents,
            "#132 case 1 {bm:?} payoff invariance on RE_AGE"
        );
        if bm == BillingModel::Amortized {
            assert_eq!(r_after.summary.payoff_quote_cents, 938_778);
        }
        assert_certified(&after, &format!("#132 case 1 {bm:?} on 04-01"));

        let mut last_asked = 0;
        for m in 3..=15 {
            let snap = if m == 3 {
                "2026-04-02".to_string()
            } else {
                month_iso(2026, 1, m, 1)
            };
            let mut l = base_loan(bm, 12, 0, &snap);
            l.deposits = deps.clone();
            l.changes = vec![ch.clone()];
            let r = evaluate_servicing_loan(&l).unwrap();
            let a = asked_due(&r, &snap);
            if a > 0 {
                last_asked = a;
                deps.push(dep(&format!("q{m}"), &snap, a));
            }
        }
        if bm == BillingModel::Amortized {
            assert_eq!(last_asked, 106_474, "#132 case 1 AMORTIZED last bill");
        }
        let mut end_l = base_loan(bm, 12, 0, &month_iso(2026, 1, 16, 1));
        end_l.deposits = deps;
        end_l.changes = vec![ch];
        assert_eq!(evaluate_servicing_loan(&end_l).unwrap().summary.payoff_quote_cents, 0);
        assert_certified(&end_l, &format!("#132 case 1 {bm:?} final"));
    }

    // Case 2: Mar missed, SET_ASIDE $50 interest on 03-01 -> setAside $50, March $838.49, last $938.47 across ALL 3 models.
    for bm in ALL_MODELS {
        let mut deps = vec![dep("p1", "2026-02-01", 88_849)];
        let ch = ServicingChange::SetAside {
            id: "C".into(),
            effective_date: "2026-03-01".into(),
            entered_date: None,
            principal_cents: 0,
            interest_cents: 5_000,
            due_on: Default::default(),
            reason: String::new(),
        };
        let mut snap_l = base_loan(bm, 12, 0, "2026-03-01");
        snap_l.deposits = deps.clone();
        snap_l.changes = vec![ch.clone()];
        let r = evaluate_servicing_loan(&snap_l).unwrap();
        assert_eq!(r.summary.set_aside_cents, 5_000, "#132 case 2 {bm:?} setAside");
        assert_eq!(r.bills[1].remaining_due_cents, 83_849, "#132 case 2 {bm:?} March bill");
        assert_certified(&snap_l, &format!("#132 case 2 {bm:?} on 03-01"));

        let mut last_asked = 0;
        for m in 2..=13 {
            let snap = if m == 2 {
                "2026-03-02".to_string()
            } else {
                month_iso(2026, 1, m, 1)
            };
            let mut l = base_loan(bm, 12, 0, &snap);
            l.deposits = deps.clone();
            l.changes = vec![ch.clone()];
            let rep = evaluate_servicing_loan(&l).unwrap();
            let a = asked_due(&rep, &snap);
            if a > 0 {
                last_asked = a;
                deps.push(dep(&format!("q{m}"), &snap, a));
            }
        }
        if bm == BillingModel::DailySimpleInterest {
            // Paying March 1 day late (03-02) in DSI accrues 1 day of extra interest ($0.33 compounded to last bill).
            assert_eq!(last_asked, 93_880, "#132 case 2 DSI last bill (paid 1 day late)");
        } else {
            assert_eq!(last_asked, 93_847, "#132 case 2 {bm:?} last bill");
        }
        let mut end_l = base_loan(bm, 12, 0, &month_iso(2026, 1, 14, 1));
        end_l.deposits = deps;
        end_l.changes = vec![ch];
        assert_eq!(evaluate_servicing_loan(&end_l).unwrap().summary.payoff_quote_cents, 0);
        assert_certified(&end_l, &format!("#132 case 2 {bm:?} final"));
    }

    // Case 3: 5 IO, Mar missed, FORGIVE $100 on 03-01 -> payoff $10,000.00, March bill $0.00 across ALL 3 models.
    for bm in ALL_MODELS {
        let mut loan = base_loan(bm, 12, 5, "2026-03-01");
        loan.deposits = vec![dep("p1", "2026-02-01", 10_000)];
        loan.changes = vec![ServicingChange::Forgive {
            id: "C".into(),
            effective_date: "2026-03-01".into(),
            entered_date: None,
            principal_cents: 0,
            interest_cents: 10_000,
            fees_cents: 0,
            forgive_remaining: false,
            reason: String::new(),
        }];
        let r = evaluate_servicing_loan(&loan).unwrap();
        assert_eq!(r.summary.payoff_quote_cents, 1_000_000, "#132 case 3 {bm:?} payoff");
        assert_eq!(r.bills[1].remaining_due_cents, 0, "#132 case 3 {bm:?} March bill");
        assert_certified(&loan, &format!("#132 case 3 {bm:?}"));
    }
}

#[test]
fn issue_132_payoff_invariance_sweep_45_loans() {
    let mut rng = Rng::new(0x1320_ABCD_1234);
    for i in 0..45u32 {
        let prin = rng.range_i64(300_000, 2_200_000);
        let bps = rng.range_i64(600, 2400);
        let term = rng.range_u32(14, 36);
        let io = if i % 3 == 0 { rng.range_u32(4, 6) } else { 0 };
        let missed = rng.range_u32(1, 3);
        let change_on = month_iso(2026, 1, 1 + missed as i32, 1);

        let mut base = base_loan(BillingModel::Amortized, term, io, "2026-02-01");
        base.principal_cents = prin;
        base.annual_rate_bps = bps;
        base.annual_rate_pct = Some(bps as f64 / 100.0);
        let feb_pmt = evaluate_servicing_loan(&base).unwrap().bills[0].total_due_cents;
        let deps = vec![dep("p1", "2026-02-01", feb_pmt)];

        for bm in ALL_MODELS {
            let mut before = base.clone();
            before.billing_model = bm;
            before.snapshot_date = change_on.clone();
            before.deposits = deps.clone();
            let r_before = evaluate_servicing_loan(&before).unwrap();
            let missed_int: i64 = r_before
                .bills
                .iter()
                .filter(|b| b.due_date <= change_on && b.remaining_due_cents > 0)
                .map(|b| (b.scheduled_interest_cents - b.paid_interest_cents).max(0))
                .sum();
            let half_int = (missed_int / 2).max(1);

            let changes = [
                (
                    "RE_AGE",
                    ServicingChange::ReAge {
                        id: "C".into(),
                        effective_date: change_on.clone(),
                        entered_date: None,
                        move_missed_to_end: true,
                        reason: String::new(),
                    },
                    0i64,
                ),
                (
                    "SET_ASIDE",
                    ServicingChange::SetAside {
                        id: "C".into(),
                        effective_date: change_on.clone(),
                        entered_date: None,
                        principal_cents: 0,
                        interest_cents: half_int,
                        due_on: Default::default(),
                        reason: String::new(),
                    },
                    0i64,
                ),
                (
                    "ADD_TO_PRINCIPAL",
                    ServicingChange::AddToPrincipal {
                        id: "C".into(),
                        effective_date: change_on.clone(),
                        entered_date: None,
                        interest_cents: Some(AddToPrincipalAmount::Cents(half_int)),
                        fees_cents: None,
                        reason: String::new(),
                    },
                    0i64,
                ),
                (
                    "FORGIVE",
                    ServicingChange::Forgive {
                        id: "C".into(),
                        effective_date: change_on.clone(),
                        entered_date: None,
                        principal_cents: 0,
                        interest_cents: half_int,
                        fees_cents: 0,
                        forgive_remaining: false,
                        reason: String::new(),
                    },
                    -half_int,
                ),
            ];
            for (name, ch, expected_delta) in changes {
                let mut after = before.clone();
                after.changes = vec![ch];
                let r_after = evaluate_servicing_loan(&after).unwrap();
                let delta = r_after.summary.payoff_quote_cents - r_before.summary.payoff_quote_cents;
                assert_eq!(
                    delta, expected_delta,
                    "#132 sweep loan={i} {bm:?} {name}: payoff delta={delta}, expected={expected_delta}"
                );
                if name == "SET_ASIDE" && missed_int > 0 {
                    assert_eq!(
                        r_after.summary.set_aside_cents, half_int,
                        "#132 sweep loan={i} {bm:?} SET_ASIDE amount"
                    );
                }
                assert_certified(&after, &format!("#132 sweep loan={i} {bm:?} {name}"));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Issue #134: Same-day ADD_TO_PRINCIPAL, SET_ASIDE, and RE_AGE run BEFORE
// same-day deposits; RATE/TERM/PAYMENT/MODIFY run AFTER same-day deposits.
// ---------------------------------------------------------------------------

#[test]
fn issue_134_same_day_vs_next_day_table_all_models() {
    let kinds = [
        (
            "ADD_TO_PRINCIPAL $50",
            ServicingChange::AddToPrincipal {
                id: "C".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                interest_cents: Some(AddToPrincipalAmount::Cents(5_000)),
                fees_cents: None,
                reason: String::new(),
            },
            true,
        ),
        (
            "SET_ASIDE $50",
            ServicingChange::SetAside {
                id: "C".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                principal_cents: 0,
                interest_cents: 5_000,
                due_on: Default::default(),
                reason: String::new(),
            },
            false,
        ),
    ];

    for (label, ch, is_cap) in kinds {
        for bm in ALL_MODELS {
            let mut same_day = base_loan(bm, 12, 0, "2026-03-02");
            same_day.deposits = vec![
                dep("p1", "2026-02-01", 88_849),
                dep("p2", "2026-03-01", 83_849),
            ];
            same_day.changes = vec![ch.clone()];

            let mut next_day = same_day.clone();
            next_day.deposits[1].effective_date = "2026-03-02".into();

            let r_same = evaluate_servicing_loan(&same_day).unwrap();
            let r_next = evaluate_servicing_loan(&next_day).unwrap();
            assert_eq!(r_same.bills[1].remaining_due_cents, 0, "#134 {label} {bm:?} same-day March");
            assert_eq!(r_next.bills[1].remaining_due_cents, 0, "#134 {label} {bm:?} next-day March");
            if is_cap {
                let mut no_ch = same_day.clone();
                no_ch.changes.clear();
                no_ch.deposits.pop();
                let base_prin = evaluate_servicing_loan(&no_ch).unwrap().summary.remaining_principal_cents;
                let mut unpaid = same_day.clone();
                unpaid.deposits.pop();
                assert_eq!(
                    evaluate_servicing_loan(&unpaid).unwrap().summary.remaining_principal_cents,
                    base_prin + 5_000,
                    "#134 {label} {bm:?} principal capitalized by $50"
                );
                if bm != BillingModel::DailySimpleInterest {
                    assert_eq!(
                        r_same.summary.remaining_principal_cents,
                        r_next.summary.remaining_principal_cents
                    );
                }
            } else {
                assert_eq!(r_same.summary.set_aside_cents, 5_000);
                assert_eq!(r_next.summary.set_aside_cents, 5_000);
            }
            if bm == BillingModel::DailySimpleInterest {
                // Paying on 03-01 vs 03-02 in DSI saves 1 day of interest on the remaining principal.
                assert!(
                    r_same.summary.payoff_quote_cents < r_next.summary.payoff_quote_cents,
                    "#134 {label} DSI same-day payoff < next-day payoff"
                );
            } else {
                assert_eq!(
                    r_same.summary.payoff_quote_cents, r_next.summary.payoff_quote_cents,
                    "#134 {label} {bm:?} same-day vs next-day payoff parity"
                );
            }
            assert_certified(&same_day, &format!("#134 {label} {bm:?} same-day"));

            // Also verify snapshot on the exact day of the change certifies cleanly.
            let mut on_day = same_day.clone();
            on_day.snapshot_date = "2026-03-01".into();
            assert_certified(&on_day, &format!("#134 {label} {bm:?} snap=03-01"));
        }
    }
}

#[test]
fn issue_134_same_day_re_age_and_recalc_after_deposit() {
    // Same-day RE_AGE on 2026-03-16 clears missed March bill before applying same-day payment across all 3 models.
    for bm in ALL_MODELS {
        let mut loan = base_loan(bm, 12, 0, "2026-03-16");
        loan.deposits = vec![
            dep("p1", "2026-02-01", 88_849),
            dep("p2", "2026-03-16", 88_849),
        ];
        loan.changes = vec![ServicingChange::ReAge {
            id: "C".into(),
            effective_date: "2026-03-16".into(),
            entered_date: None,
            move_missed_to_end: true,
            reason: String::new(),
        }];
        let r = evaluate_servicing_loan(&loan).unwrap();
        assert_eq!(r.bills[1].remaining_due_cents, 0, "#134 same-day RE_AGE {bm:?} March");
        assert!(
            r.warnings.iter().all(|w| w.code != "RE_AGE_NOTHING_MISSED"),
            "#134 same-day RE_AGE {bm:?} must see missed March bill"
        );
        assert_certified(&loan, &format!("#134 same-day RE_AGE {bm:?}"));
    }

    // Spec decision (#134): TERM +6 RECALCULATE on 2026-03-16 runs AFTER same-day $2,000 extra principal.
    let run_recalc = |extra_date: &str| {
        let mut loan = base_loan(BillingModel::MonthlyOnBalance, 12, 0, "2026-04-01");
        loan.deposits = vec![
            dep("p1", "2026-02-01", 88_849),
            dep_prin("x", extra_date, 200_000),
        ];
        loan.changes = vec![ServicingChange::Term {
            id: "T".into(),
            effective_date: "2026-03-16".into(),
            entered_date: None,
            add_payments: 6,
            payment: TermChangePaymentRule::Recalculate,
            first_due_date: None,
        }];
        let r = evaluate_servicing_loan(&loan).unwrap();
        assert_certified(&loan, &format!("#134 recalc extra={extra_date}"));
        r.bills[3].total_due_cents
    };
    assert_eq!(run_recalc("2026-03-15"), 43_587, "day before extra -> $435.87");
    assert_eq!(run_recalc("2026-03-16"), 43_587, "same day extra -> $435.87");
    assert_eq!(run_recalc("2026-03-17"), 57_176, "day after extra -> $571.76");
}

#[test]
fn issue_134_same_day_partial_vs_settlement_forgive_all_models() {
    for bm in ALL_MODELS {
        // 1. Same-day partial FORGIVE (forgiveRemaining: false) runs BEFORE same-day deposit.
        let mut partial = base_loan(bm, 12, 5, "2026-03-02");
        partial.deposits = vec![
            dep("p1", "2026-02-01", 10_000),
            dep("p2", "2026-03-01", 5_000),
        ];
        partial.changes = vec![ServicingChange::Forgive {
            id: "F".into(),
            effective_date: "2026-03-01".into(),
            entered_date: None,
            principal_cents: 0,
            interest_cents: 5_000,
            fees_cents: 0,
            forgive_remaining: false,
            reason: String::new(),
        }];
        let rp = evaluate_servicing_loan(&partial).unwrap();
        assert_eq!(rp.summary.total_forgiven_cents, 5_000, "#134 partial FORGIVE {bm:?}");
        assert_eq!(rp.bills[1].remaining_due_cents, 0, "#134 partial FORGIVE {bm:?} March paid");
        assert_certified(&partial, &format!("#134 partial FORGIVE {bm:?}"));

        // 2. Same-day settlement FORGIVE (forgiveRemaining: true) STILL runs AFTER same-day settlement payment.
        let mut before_settle = base_loan(bm, 12, 0, "2026-03-01");
        before_settle.deposits = vec![dep("p1", "2026-02-01", 88_849)];
        let quote = evaluate_servicing_loan(&before_settle).unwrap().summary.payoff_quote_cents;

        let mut settle = before_settle.clone();
        settle.deposits.push(dep("s1", "2026-03-01", 500_000));
        settle.changes = vec![ServicingChange::Forgive {
            id: "CO".into(),
            effective_date: "2026-03-01".into(),
            entered_date: None,
            principal_cents: 0,
            interest_cents: 0,
            fees_cents: 0,
            forgive_remaining: true,
            reason: String::new(),
        }];
        let rs = evaluate_servicing_loan(&settle).unwrap();
        assert_eq!(
            rs.summary.total_forgiven_cents,
            quote - 500_000,
            "#134 settlement FORGIVE {bm:?} forgives remainder after same-day payment"
        );
        assert_eq!(rs.summary.unallocated_overpayment_cents, 0);
        assert_eq!(rs.summary.payoff_quote_cents, 0);
        assert_certified(&settle, &format!("#134 settlement FORGIVE {bm:?}"));
    }
}

#[test]
fn issue_134_same_day_due_date_cert_sweep_72_cases() {
    let amounts = [0i64, 1_000, 2_500, 5_000, 10_000, 25_000];
    let mut checked = 0usize;
    for bm in ALL_MODELS {
        for io in [0u32, 5] {
            for missed in [1usize, 2] {
                let change_day = month_iso(2026, 1, missed as i32, 1);
                let feb_pmt = if io > 0 { 10_000 } else { 88_849 };
                let deps = if missed > 1 {
                    vec![dep("p1", "2026-02-01", feb_pmt)]
                } else {
                    vec![]
                };
                for &amt in &amounts {
                    let ch = if (amt / 1000) % 2 == 0 {
                        ServicingChange::AddToPrincipal {
                            id: "C".into(),
                            effective_date: change_day.clone(),
                            entered_date: None,
                            interest_cents: Some(AddToPrincipalAmount::Cents(amt)),
                            fees_cents: None,
                            reason: String::new(),
                        }
                    } else {
                        ServicingChange::SetAside {
                            id: "C".into(),
                            effective_date: change_day.clone(),
                            entered_date: None,
                            principal_cents: 0,
                            interest_cents: amt,
                            due_on: Default::default(),
                            reason: String::new(),
                        }
                    };
                    let mut loan = base_loan(bm, 12, io, &change_day);
                    loan.deposits = deps.clone();
                    loan.changes = vec![ch];
                    assert_certified(&loan, &format!("#134 72-sweep {bm:?} io={io} missed={missed} amt={amt}"));
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 72);
}
