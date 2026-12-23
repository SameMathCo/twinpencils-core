# Changelog

All notable changes to `twinpencils-core`, `twinpencils-wasm`, `twinpencils-cli`, `@samemathco/twinpencils-core`, and `@samemathco/specs` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.6.0] - 2026-12-23

### Behavioral & Numeric Changes (Before vs. After per #95)

| Area | Example Input | v0.5.0 Behavior | v0.6.0 Behavior | Issue |
| --- | --- | --- | --- | --- |
| Interest-only paid-ahead carry-forward | `$10,000 @ 12%`, 12m, 6 IO, 30/360, `$500` paid on `02-01` | DSI/MOB billed `$100.00` paid of `$96.00` due (`INVARIANT_FAILED`), Bill 6 `$96.00`, MOB last bill `$1,300.91` (`$403.58` owed after all listed bills) | Overpaid IO cash moves forward (`move_io_overpaid`): bills 2–5 `$96.00 / $96.00`, bill 6 `$80.00`, last bill `$1,721.31`, `$0.00` owed, `CERTIFIED` across all 3 models | #119 |
| Interest-only late fee in `AMORTIZED` | Same + `$25` late fee taken out of first `$100` IO payment on `02-01` | `AMORTIZED` payoff `$10,000.00` (dropped `$25.00` pushed-out interest), falsely `CERTIFIED` | `AMORTIZED` retains pushed-out interest (`$10,025.00` payoff & clean `closingSnapshot -> opening` handoff matching DSI/MOB), `CERTIFIED` | #119 |
| Interest-only extra principal / mid-month curtailment | Same + `$2,000` `applyTo: ['PRINCIPAL']` on `02-01` (or `02-16` with `BY_DAYS`) | `AMORTIZED` bill 2 stayed `$100.00`; `MONTHLY_ON_BALANCE` `BY_DAYS` ignored mid-period curtailment on future IO bill (`$80.00`) | All 3 models drop bill 2 to `$80.00` (`02-01`) and split mid-month curtailment (`~$90.00`) on DSI/`AMORTIZED`/MOB `BY_DAYS`; `AMORTIZED` tracks balance mods & near-payoff moves on `amort_prin_timeline` (`F3 case 12` fixed) | #119 |
| `findModificationTerms` exact-engine search | `$10,000 @ 12%`, 12m, 30/360: set-aside target `$740`, 2 missed +12m (`KEEP`), 7w deferred MOB | Used separate payment formula (false `reachedTarget: true` when above target, or extra relief; pre-`#112` `0.4.0` values `$689.08`/`$689.19`/`11×$731.91`) | Evaluates every candidate directly via live `MODIFY` engine (`reachedTarget === (achieved <= target)`, minimal relief): set-aside hits `$740.00`, 2 missed +12m gives `12×$689.60` (DSI/MOB, `$689.63` last) / `12×$686.88` (`AMORTIZED`, `$686.85` last), 7w deferred MOB `9×$697.86`; `MODIFY` set-aside `±25¢` drift already fixed in `0.5.0` (`#112`) | #120 |
| `splitBetweenOwners` servicing-fee carryover & reversal | `$100k @ 12%`, 36m, `ACTUAL_365`, 1% servicing fee: `$5k` principal `02-16` / `$25` fee `02-16` / `$30` small payment `02-16` / returned `p1` `02-05` | Dropped pre-payment balance-days (`$117.95` / `$119.73` / `$149.73`), reversal returned `$10.96` (bank `-$66.57`, lender `-$7.40`) | Carries `open_cent_days` across non-interest & interest-capped payments (`$158.10` / `$159.88` / `$159.88`), reversal restores exact prior fee & balance-days (`-$84.93`, both owners `$0.00`) | #121 |
| `applyTo: ['FEES']` delinquency separation | `$10,000 @ 12%`, 12m, `$25` late fee `02-03`, `$25` paid `applyTo: ['FEES']` on `02-10` | Credited bill gap twice: past due fell to `$863.49`; `$863.49` on `02-20` showed `$0.00` past due; `$888.49` left March `$863.49` | Fees-only payments never fill bill gaps across all 3 models: past due stays `$888.49`; `$863.49` leaves `$25.00` / 19 DPD; `$888.49` leaves March `$888.49` | #122 |
| Certificate fixes & `SKIP AT_END` / unpaid-fee recalc | MOB late fee + early payment / IO; DSI upcoming `SKIP AT_END`; `SKIP_ALREADY_PAID`; IO+`SKIP AT_END`; `AMORTIZED` unpaid late fee + future `RATE` | `INVARIANT_FAILED` on right loans; DSI `SKIP AT_END` rounded early (`$972.63`); IO+`SKIP AT_END` released `AT_END` before principal; `formal_proofs` wiped `AT_END` on IO bill; `AMORTIZED` ignored unpaid dated fee on future `RATE` | All 4 `#123` cases + both bonus sweep classes (`6` IO+`SKIP AT_END`, `18` `AMORTIZED` unpaid fee + future `RATE`) certify cleanly (`CERTIFIED`), DSI last bill `$972.62`, all close at `$0.00` | #123 |
| `lateFeeRule` handoff, returned payment & `billDueDate` | `$10k @ 12%`, 10d grace, `$25` flat: handoff `03-20` past grace; payment returned `02-16`; fee dated `03-02` for Feb bill | Handoff errored (`snapshotDate precedes opening.asOf`); returned payment got no fee; `03-02` fee counted as March `NOT_DUE` + auto Feb fee | Handoff skips `feeDate <= opening.asOf` (matches one-piece `$25.00` / `$1,776.98`); returned payment re-assesses on return date (`02-16`, `$25.00`, respecting `asKnownOnDate` and same-day returns); `billDueDate` matches Feb (`MATCHES`) with zero false `NOT_DUE` | #124 |
| Later `firstDueDate` on `RATE` / `TERM` | `$10k @ 12%`, 12m, agreed `03-10`, `firstDueDate: 07-01`, `TERM +12` (on time / missed Mar) or `RATE 18%` | `AMORTIZED` (and any missed-bill loan) billed `$488.51` with `$0.00` trailing bills; `RATE 18%` started `$913.85` / `$910.33` in May–Jun (`AMORTIZED` `$1,275.37` from Jul) | All 3 models hold `$888.49` Apr–Jun, then bill exact `$347.03` (`TERM +12`, on time or missed) and `$921.59` (`RATE 18%`, MOB `$917.00`) from Jul with zero `$0.00` trailing bills | #125 |

### Added (Backward-Compatible Optional Fields & Validation)
- **`ServicingDatedFee.billDueDate?: string`** (#124): Optional `YYYY-MM-DD` bill due date attributing a late fee explicitly to that bill cycle (validated fail-closed; populated automatically on `AUTO_LATE_*` fees).
- **`SplitBetweenOwnersInput.{servicingFeeConvention?, lateFeesTo?}`**, **`OwnerSplitFeesRecipient` (`'OWNERS' | 'SERVICER'`, default `'OWNERS'`)**, **`OwnerSplitPaymentRow.servicerFeesCents`**, and **`SplitBetweenOwnersReport.totalServicerFeesCents`** (#121): Supports 30/360 (1/12 monthly) servicing-fee strips and servicer-retained late fees.
- **`FIRST_DUE_DATE_IGNORED` warning** (#125): Emitted when `RATE` uses `REDUCE_BY_INTEREST_SAVED` (SCRA) together with `firstDueDate`.
- **`lateFeeRule.maxOccurrencesPerPeriod > 1` rejected fail-closed** (#124): Returns an explicit validation error instead of silently behaving like `1`.
- **Regression suite expansion:** Added `crates/twinpencils-core/tests/issues_119_to_125_suite.rs` (10 tests: exact tables, nice-to-haves, error validations, daily sweeps, and 560+ randomized loans across all 3 models) plus live WASM assertions in `scripts/ci/test-overflow-boundaries.mjs`.

## [0.5.0] - 2026-12-23 *(Superseded by 0.6.0)*

### Behavioral & Numeric Changes (Before vs. After per #95)

| Area | Example Input | v0.4.0 Behavior | v0.5.0 Behavior | Issue |
| --- | --- | --- | --- | --- |
| `SKIP_ALREADY_PAID` bill-level probe | `$10,000 @ 12%`, 12m, payment raised to `$1,500` or two `$450` late fees paid before `SKIP` June | Dropped unpaid June skip (`$1,500.00` / `$888.49` past due, 12 bills, false `SKIP_ALREADY_PAID`); or skipped early-paid `$500` June bill | Probes bill balance prior to skip: unpaid June is `$0.00` (13 bills, `$0` past due); early-paid `$500` June stays `PAID` (12 bills, `SKIP_ALREADY_PAID`) across all 3 models | #110 |
| `RECALCULATE` with IO, `SKIP`, open `PAYMENT`, SCRA | `$10,000 @ 12%`, 12m, 30/360: 6 IO + 6% / +12; `AT_END` skip + rate / rate + skip; open `$1,000` `PAYMENT` + rate | IO/skip/open `PAYMENT` lost or applied twice (`$4,522.41` / `$2,089.91` last bill; `AMORTIZED` dropped `$84.15`; open `PAYMENT` ignored `RECALCULATE`) | All 5 exact cases match hand model across all 3 models (`$625.73`, `$1,576.77`, `$590.39`, `$501.69`, `$530.36` interest); open `PAYMENT` ends at later `RECALCULATE`; SCRA reduction persists across later non-recalc changes | #111 |
| `MODIFY` with missed bills (`CLEAR` / `KEEP` / `setAsideCents`) | `$10,000 @ 12%`, 12m, 4 paid, Jun & Jul missed, `MODIFY` `07-01` to 12 × 6% | `AMORTIZED` omitted `$127.76` missed-bill interest (`$128.40` owed at end); `CLEAR` failed cert; `KEEP` double-counted open bills; `setAsideCents` off by `$0.25` and uncollected on `AMORTIZED` | `ADD_TO_PRINCIPAL`/`CLEAR`: `$6,934.39` / `$596.82` (DSI), `$6,934.38` / `$596.82` (MOB), `$6,926.18` / `$596.11` (`AMORTIZED`); `KEEP`: `$5,157.40` / `$443.88` (`AMORTIZED`: `$5,149.20` / `$443.17`); binary-search solver excludes `setAsideCents`; all 3 models deduct `setAsideCents`, certify, and close at `$0.00` | #112 |
| `SET_ASIDE`, `ADD_TO_PRINCIPAL`, `FORGIVE(principal > 0)` | Mid-period `SET_ASIDE`, `ADD_TO_PRINCIPAL` after missed bill, `FORGIVE` principal | Future bills stayed stale; MOB mid-period moves ignored `BY_DAYS` split; `AMORTIZED` didn't lower missed-bill interest or deduct `setAsideCents` on all deposit paths | All 3 events update future bills and live schedules across all 3 models; MOB marks `ADD_TO_PRINCIPAL`/`SET_ASIDE` with `split = true`; `AMORTIZED` lowers missed-bill interest FIFO, splits stubs on exact `principal_moves` dates, and deducts `setAsideCents` across regular, near-payoff trigger, and post-near-payoff paths | #114 |
| Daily payoff continuity (`MOB BY_DAYS` & `AMORTIZED`) | `$10k @ 12%`, 12m: `$2k` extra `04-16`; May & Jun missed | `MOB BY_DAYS` `04-16`: `$5,638.85` (jumped `+$11.87` next day); `AMORTIZED` `04-30`: `$5,665.04` (jumped `+$21.87`); missed `06-30`: `$7,828.46` (dropped `-$13.79`) | `MOB BY_DAYS` `04-16`: `$5,648.85` (`d <= to_d`); `AMORTIZED` `04-30`: `$5,684.37`, `06-30`: `$7,812.68` (next bill's `openingBalanceCents` stub basis; matched in `formal_proofs` & `verifyLoan`) | #115 |
| Golden Loan B3 (`contracts/golden-servicing-17/v1/loans.json`) | Loan B3 on `2026-04-20` (`AMORTIZED`, missed Mar, paid Apr 20) | `unpaidInterestCents: 1558`, `payoffCents: 936296` | `unpaidInterestCents: 1479`, `payoffCents: 936217` (exact convergence to next scheduled bill) | #115 |
| `issue_73` Case 1 (`issues_65_to_78_suite.rs`) | `AMORTIZED` near-payoff on `2026-02-10` while Bill 1 unpaid | `payoffQuoteCents: 3000` | `payoffQuoteCents: 2763` | #115 |
| Waiting skip interest payoff, handoff & projection | `$10k @ 12%`, 12m, `SKIP` `04-01` (`$84.15` interest) with `AT_END` / `NEXT_BILL` / `NEXT_PAYMENTS` | `AMORTIZED` payoff dropped `$84.15` (`$8,415.14`); handoff lost/double-counted waiting interest; `AT_END` projected last payment `$979.59` (DSI) / `$888.47` (MOB); `AT_END` skipped independent cert check silently | Payoff `$8,499.29` (`04-01`) / `$7,694.95` (`05-01` `AT_END`) across all 3 models; projected last bill `$972.62`; exact `0¢`-drift handoff via `nextBillDeferredInterestCents` / `atEndDeferredInterestCents`; `AT_END` skips independently verified (`skippedChecks: []`) | #117 |
| `MONTHLY_ON_BALANCE` `RECALCULATE` rate freeze | `$10k @ 12%`, 12m, `R1 9% RECALCULATE` `03-01` + `R2 6% KEEP` `05-01` | April bill leaked May rate (`$868.91` / `$553.87` / `$873.71`) | `mob_period_rate_plan` freezes contract rate at `agreed_cutoff`: `$876.62` / `$571.76` / `$864.83` (matches DSI & `AMORTIZED`) | #118 |

### Performance Optimizations (#113 — Bit-Identical Outputs)

Repeatable benchmarks (`crates/twinpencils-core/examples/bench_servicing.rs` and `scripts/bench/bench-servicing-wasm.mjs`) comparing unmodified `v0.4.0` vs. `v0.5.0`:

| Workload | Native `v0.4.0` | Native `v0.5.0` | Native Speedup | WASM `v0.4.0` | WASM `v0.5.0` | WASM Speedup |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `latefee_360b_audit_antipyr` | `106.04 ms` | `2.73 ms` | **38.8×** | `161.04 ms` | `9.39 ms` | **17.2×** |
| `latefee_360b_apply_noap` | `171.65 ms` | `3.48 ms` | **49.3×** | — | — | — |
| `latefee_2080w_audit_antipyr` | `1285.86 ms` | `11.78 ms` | **109.2×** | — | — | — |
| `payoff_366d_dsi_per_payment` | `54.85 ms` | `0.37 ms` | **148.2×** | `86.08 ms` | `1.36 ms` | **63.3×** |
| `payoff_366d_dsi_wbp` | `56.15 ms` | `0.86 ms` | **65.3×** | `87.22 ms` | `2.10 ms` | **41.5×** |
| `payoff_366d_mob_whole` | `54.15 ms` | `0.21 ms` | **257.9×** | `75.42 ms` | `1.06 ms` | **71.2×** |
| `payoff_366d_mob_by_days` | `50.82 ms` | `0.18 ms` | **282.3×** | — | — | — |
| `payoff_366d_amortized` *(stub #115)* | `53.58 ms` | `0.25 ms` | **214.3×** | `73.38 ms` | `0.73 ms` | **100.5×** |
| `month_end_100_no_late_entries` | `24.45 ms` | `13.35 ms` | **1.8×** | `39.02 ms` | `20.67 ms` | **1.9×** |
| `month_end_100_mixed_late` | `27.80 ms` | `14.09 ms` | **2.0×** | — | — | — |
| `biguint_pmt_480m_200_calls` | `167.86 ms` | `12.63 ms` | **13.3×** | — | — | — |

### Added (Backward-Compatible Optional Fields)
- **`ServicingOpeningState.{nextBillDeferredInterestCents, atEndDeferredInterestCents}` (#117):** Preserves `NEXT_BILL` and `AT_END` waiting skip interest cleanly across `closingSnapshot -> opening` handoffs in all 3 billing models (default `0`, validated `0..=MAX_MONETARY_CENTS`).
- **`ProofCertificateV1.skippedChecks: string[]` (#117):** Explicitly names any independent check skipped for a loan (empty `[]` when all independent checks ran, including `AT_END` skip loans; e.g. `INV_PAYOFF_IDENTITY:independent_recompute(AMORTIZED_MODIFY)` or `INV_SCHEDULE_CONSERVATION:open_bills_closure_replay(...)`), and updates DSI/MOB `detail` strings honestly when skipped.
- **Native & WASM regression benchmarks (#113):** Added `crates/twinpencils-core/examples/bench_servicing.rs` and `scripts/bench/bench-servicing-wasm.mjs`.
- **Regression suite expansion:** Added `crates/twinpencils-core/tests/issues_110_to_118_suite.rs` (13 tests: exact issue tables, cross-model sweeps, #113 differential bit-identicality tests, and randomized property sweeps) plus live WASM assertions in `scripts/ci/test-overflow-boundaries.mjs` and `BigUint::div_rem` Knuth Algorithm D differential test (2,000 randomized pairs).

## [0.4.0] - 2026-12-23 *(Superseded by 0.5.0)*

### Behavioral & Numeric Changes (Before vs. After per #95)

| Area | Example Input | v0.3.0 Behavior | v0.4.0 Behavior | Issue |
| --- | --- | --- | --- | --- |
| `RECALCULATE` even final bill (Case 1) | `$10,000 @ 12%`, 12m, 30/360, DSI, `RATE 6%` on `2026-04-16` (`RECALCULATE`) | `$866.93 ×8, $886.68` | `$869.08 ×8, $869.10` | #105 |
| `RECALCULATE` + early-paid future bill (Case 2) | Same, May bill paid early on `2026-04-05` | `$0, $766.88 ×7, $1,572.91` | `$0, $865.88 ×7, $865.91` | #105 |
| `RECALCULATE` `TERM +12` + early-paid future bill (Case 3) | `TERM +12` on `2026-04-10`, May bill paid `2026-04-05` | `$0 ×2, $322.34, $357.03 ×17, $1,252.29` | `$0 ×2, $322.34, $402.67 ×17, $402.68` | #105 |
| `RECALCULATE` `TERM +12` on due date (Case 4) | `TERM +12` on `2026-04-01` (April bill due same day) | `$0, $395.60, $403.61 ×18, $904.76` | `$403.61 ×20, $403.52` | #105 |
| `RECALCULATE` temp rate future `until` | `6%` from `2026-04-01` until `2026-07-01`, viewed on `2026-04-01` | Final bill `$959.75` (missing return to `12%`) | Final bill `$882.01` | #105 |
| `RECALCULATE` + `balanceModifications` | `6%` from `02-01`, `+$1,000` on `03-16` | Bill 4 opened `$1,000` low (`$7,574.06`); `AMORTIZED` failed cert; others landed `$1,911.27` on last bill | Bill 4 opens `> $8,300`; all 3 models certify & close at `$0.00`; auto-recalc final bill `$962.92` (DSI/`AMORTIZED`) | #105 |
| `RECALCULATE` mid-period handoff | 4 paid, handoff `05-05`, `TERM +12` on `05-10` | June interest `$58.92` | June interest `$67.98` (matches single-piece loan across all 3 models) | #105 |
| Temporary rate vs. permanent rate | `$10,000 @ 12%`, temp `6%` `04-01..07-01`, perm `9%` `05-01` (or `04-01`) | May & June `$75.00` (9% cut temp short) | April, May & June `$50.00` (6%), July `$75.00` (9%) in either order & same-day tie | #106 |
| `MONTHLY_ON_BALANCE` mid-period rate change | `$10,000 @ 12%`, 12m, `RATE 6%` on `2026-03-16`, `WHOLE` | Bill & quote differed from trace/opening balance | Consistent `$84.15` (`WHOLE`) / `$63.12` (`BY_DAYS`) across bill, quote, trace, and May opening balance | #107 |
| `MONTHLY_ON_BALANCE` mid-period suspension | `ACCRUAL_SUSPEND` `03-06`; `03-06..03-16`; `03-01..03-06` | Bill, quote, and trace diverged | Consistent `$14.03`, `$56.11`, and `$70.13` across bill, quote, trace, and May opening balance (`WHOLE` & `BY_DAYS`) | #107 |
| Open bills sum to exact payoff (Cases 1–4) | `$10,000 @ 12%`, 12m, viewed `2026-07-15`: `$500` extra / `$3k` extra + missed Jun / 5d late / 5d early | Last open bill `$888.47` (`$552.31` / `$500.00` / `$914+` too much; `±$9.54`–`$9.61` drift) | Exact `$336.16` (DSI/MOB), `$388.47` (`AMORTIZED`), `$298.17` / `$293.87` / `$501.50` on `10-01`, `$898.01`, `$878.86` (closes at `$0.00` owed & `$0.00` overpaid) | #108 |
| DSI `SKIP NEXT_BILL` closing accuracy (`issue_51`) | `SKIP NEXT_BILL` on `DAILY_SIMPLE_INTEREST` | Final bill `$888.47` (1¢ over exact unsplit 60-day stretch) | Final bill `$888.46` (matches unsplit 60-day interest `$184.23` and closes at `$0.00`) | #108 |
| Prepaid future `MONTHLY_ON_BALANCE` projection (`issue_69`) | Overpayment prepays future MOB bill | Projection skipped prepaid due date and dropped 1 month of interest | Retains unassessed prepaid future MOB bill with `$0` cash flow so interest accrues cleanly | #108 |
| `DAILY_SIMPLE_INTEREST` IO mid-period projection (`issue_81`) | IO bill viewed mid-period | Projected payment used `period_int` instead of `remainingDueCents` | Uses `remainingDueCents` on non-zero IO bills | #108 |
| `THIRTY_360_US` `PER_PAYMENT` DSI projection (`case 68`) | Non-additive Feb/Aug span split at `snapshotDate` | Added 1 phantom day (`157¢` overpayment) | Preserves unsplit `dsi_closing_stretch_origin` when no event broke the stretch | #108 |

### Fixed & Hardened
- **Unified chronological `run_tail_bills` `RECALCULATE` solver (#105):** Replaced the dual-pass tail rebuilder with a ledger-aware trial solver using only events known on `ev_date` (`added_on`, `skip_agreed_on`, `rates_known`), preserving IO periods, skipped-payment rules (`AT_END`/`NEXT_BILL`/`NEXT_PAYMENTS`/`WAIVED`), `balanceModifications`, `opening_charged_through`, and unsplit `PER_PAYMENT` DSI for `$0`-remaining non-skipped bills.
- **Temporary-rate precedence (#106):** `EffectiveRateTimeline::contract_rate_at` now gives active bounded temporary rates precedence over permanent rates until `until` (including same-day ties and deferred permanent `RECALCULATE` batches), while `MODIFY` explicitly truncates/drops overlapping temporary rates.
- **Single `mob_period_rate_plan` across all `MONTHLY_ON_BALANCE` paths (#107):** Unified initial schedule, tail recalc, partial stub, bill assessment, future IO update, projected payoff, and `formal_proofs` MOB verifier so rate changes respect `WHOLE` vs. `BY_DAYS` and suspensions/resumptions always transition cleanly to/from `0%`.
- **Behavioral open-bills-to-payoff alignment (#108):** Open bills now unconditionally align (up or down, including trimming excess past-due bills and marking `PAID` at `$0`) so paying every listed open bill closes the loan at exact `$0.00` owed and `$0.00` extra overpayment across all 3 models, skips, extra principal, late/early histories, and maturity day.
- **Upgraded `ProofCertificate` (`formal_proofs.rs`):** Kept invariant count at **7** while adding:
  - `INV_BILL_CONSERVATION`: single-deposit-on-due-date `MONTHLY_ON_BALANCE` bill-vs-trace split parity check.
  - `INV_SCHEDULE_CONSERVATION`: unconditional behavioral open-bills-closure replay asserting `payoffQuoteCents === 0 && extraOverpayment === 0` (preserving `earlyInstallments`, future `rateOverrides`, and future `Rate`/`AccrualSuspend`/`AccrualResume` changes known as of `asKnownOnDate`).
- **Regression suite expansion:** Added `crates/twinpencils-core/tests/issues_105_to_108_suite.rs` (10 tests covering exact repro tables, cross-model sweeps, randomized property checks, `ACTUAL_365`, every-day handoffs, and 2 certificate tamper killers) plus live WASM regressions in `scripts/ci/test-overflow-boundaries.mjs`.

## [0.3.0] - 2026-12-23 *(Superseded by 0.4.0)*

### Behavioral & Numeric Changes (Before vs. After per #95)

| Area | Example Input | v0.2.3 Behavior | v0.3.0 Behavior | Issue |
| --- | --- | --- | --- | --- |
| `MONTHLY_ON_BALANCE` TILA disclosure | `$10,000 @ 12%`, 24m, `ACTUAL_365`, `MONTHLY_ON_BALANCE` | TILA used daily-interest bills (`$1,296.59` finance charge, `11.9912%` APR) | TILA uses exact monthly-on-balance bills matching `bills[]` to the cent (`$1,297.52` finance charge, `12.0000%` APR) | #79 |
| `AMORTIZED` early prepayment principal | `$10,000 @ 12%`, 12m, `AMORTIZED`, 2× regular payment on Bill 1 | `remainingPrincipalCents` subtracted unearned future interest (`$8,325.13`) | `remainingPrincipalCents` reflects actual principal (`$8,415.79`); unearned future interest reported separately in `summary.unearnedInterestPaidCents` (`$90.66`) | #80 |
| Real-date level-payment solver | `$10k @ 12%`, 36m, `$500` fee, `THIRTY_360` +15d odd first period; IO + actual-day; weekly/biweekly `THIRTY_360`; `RECALCULATE` | Fell back to equal-period formula (`15.5986%` APR; last bill jumped on IO / biweekly / `RECALCULATE`) | Solves exact level payment over real due dates (`15.5994%` APR; equal bills through final bill) | #82 |
| Projected payoff & final payment | Biweekly paid 9d early (`D4`), MOB moved due date `BY_DAYS` (`M5`), DSI mid-period snapshot (`D2`/`D3`) | Projection double-paid already-paid future bill (`D4`: `2027-12-24, $77.69`), ignored MOB `BY_DAYS` (`M5`: `$470.86`), lost DSI mid-period carry (`±1¢`) | Skips paid future bills (`D4`: `2028-01-07, $138.49`), honors MOB `BY_DAYS` (`M5`: `$531.68`), carries exact DSI fraction + includes `setAsideCents` & exposes `summary.currentPaymentCents` | #83, #96 |
| Frequency-aware early window & 30/360 Feb-EOM | Weekly `THIRTY_360` over Feb 28 (`$10k @ 18%`, 52w); biweekly/weekly extra payment 1 day after due date | Default 15-day early window treated next-day extra payment as upcoming bill interest; Feb 28 charged 3 days (`$15.00`) on weekly `THIRTY_360` | Default `earlyPaymentWindowDays` is frequency-aware (`15` monthly, `7` semi-monthly/biweekly, `3` weekly); Feb-EOM rule scoped to `MONTHLY`/`SEMI_MONTHLY` (weekly Feb 28 = 1 day, `$5.00`) | #87 |
| Dynamic interest-only bills | `$20k @ 12%`, 48m, 12 IO months + `$10k` extra principal in month 2 | IO bills stayed at `$200.00` on original principal; borrower paying `$100.00` showed `$100`–`$900` past due | IO bills reflect actual remaining principal (`$100.00`, `$0.00` past due); optional `recalculateAfterInterestOnly: true` recalculates post-IO payment | #97 |
| Same-day combined changes | `$10k @ 24%`, 12m, 6 paid, `RATE` (`12%`, `RECALCULATE`) + `TERM` (`+6`, `RECALCULATE`) on `2026-07-17`; `RE_AGE` + `RATE`/`TERM`/`PAYMENT`/bal-mod | Produced two different payments (`$500.85` then `$468.03`) or left remainder on old final bill before moved bills | Same-day changes combine order-independently into one plan (`12 × $470.91`); remainder lands only on the new final bill; optional `firstDueDate` on `RATE`/`TERM` | #98 |
| Strict input validation | Duplicate `id` in any input list; `snapshotDate < startDate`; `SKIP`/`DUE_DATE` targeting non-existent `dueDate` | Silently double-counted, ignored, or returned partial state | Fails closed with explicit errors; benign unused options emit structured `warnings[]` (counted in `ProofCertificateV1.warningCount`) | #102 |

### Added
- **Four new WASM & Rust APIs (29 WASM exports total):**
  - **`monthEndTotals` / `monthEndPortfolioTotals` (#89):** Monthly balance rollforwards (`openingCents`, `corrections`, `activity`, `closingCents` for principal, interest, and fees) with exact telescoping (`opening + corrections + activity == closing`) and `asKnownOnDate` / `enteredThrough` separation.
  - **`splitBetweenOwners` (#94):** Multi-investor / participation cash-flow splitter (`shareBps` totaling `10_000`, date-ranged ownership transfers `from`/`until`, optional pro-rata servicing-fee strip `servicingFeeAnnualBps`/`servicingFeeAnnualPct`, largest-remainder + running-total cent distribution, exact reversal symmetry).
  - **`findModificationTerms` (#99):** Hardship term solver finding the minimal combination of rate reduction (`minAnnualRatePct`), term extension (`maxAddedPayments`/`maxTotalPayments`), and non-interest-bearing set-aside (`maxSetAsideCents`) to reach `targetPaymentCents`, emitting a ready-to-apply `MODIFY` change.
- **Hardship `ADD_TO_PRINCIPAL`, `SET_ASIDE` & unified `MODIFY` changes (#96, #99):**
  - `ADD_TO_PRINCIPAL` (`interestCents: 'ALL' | number`, `feesCents?: 'ALL' | number`) capitalizes unpaid interest/fees atomically on `effectiveDate` without changing payoff on that date.
  - `SET_ASIDE` (`principalCents`, `interestCents?`, `dueOn: 'LAST_BILL'`) moves part of the balance to non-interest-bearing `summary.setAsideCents` / `closingSnapshot.setAsideCents` due on the last bill or payoff.
  - `MODIFY` (`firstDueDate`, `annualRatePct?`, `payments?`, `paymentCents?`, `unpaidInterest?: 'KEEP' | 'ADD_TO_PRINCIPAL' | 'FORGIVE'`, `pastDueBills?: 'KEEP' | 'CLEAR'`, `setAsideCents?`) applies a complete loan modification atomically and records agreed terms in `report.modifications[]`.
- **Automatic late-fee rules (`lateFeeRule` & `report.lateFees`, #92):** Evaluates grace periods (`graceDays`, `extendGraceToBusinessDay`), flat/percent/min/max calculations, per-period caps, anti-pyramiding (`16 CFR § 444.4`), returned-payment re-assessment, and optional auto-charging (`applyToLoan: true`), auditing charged fees (`MATCHES` / `MISSING` / `TOO_HIGH` / `NOT_DUE`).
- **Flexible scheduling (`firstDueDate`, `dueDay`, `dueDays`, #91) & 40-year payment limits (#86):** Raised servicing payment caps to 40 years (`480` monthly, `960` semi-monthly, `1,040` biweekly, `2,080` weekly) and added direct `firstDueDate`, `dueDay`, and semi-monthly `dueDays: [day1, day2]` (e.g. `[15, 31]`).
- **Mid-life handoff parity for interest-only & semi-monthly loans (#81, #85):** Added `opening.interestOnlyPeriodsLeft` and `opening.dueDays` (populated automatically in `closingSnapshot`).
- **Late-entered returns & fee waivers (`returnEnteredDate`, `waiveEnteredDate`, #84):** Separates when a return or fee waiver became known from its effective date under `asKnownOnDate`.
- **Portfolio section projection & aggregate totals (`include`, `ServicingPortfolioReport.totals`, #90):** Pass `include?: ServicingReportSection[]` on `ServicingLoanInput` or `evaluateServicingPortfolio(inputs, { include })` to strip heavy arrays (`bills`, `accrualLines`, `markdownExplanation`, etc.) and read pre-aggregated `totals` across all succeeded loans.
- **Full `ServicingLoanInput` support in `verifyLoan` / `verifyPortfolio` / `explainLoanDifferences` / `explainPortfolioDifferences` (#93) & expanded forensic causes (#88):**
  - Verify & explain any complex servicing loan directly via `{ servicingLoan, posted, toleranceCents? }`.
  - `explainLoanDifferences` now collects **all** matching `DAY_COUNT` and `ROUNDING_MODE` causes, widens `PAYMENT_DATE` to `±31` days and `RATE_CHANGE_DATE` across the full timeline, and adds `WRONG_RATE`, `RATE_CHANGE_MISSED`, `BOTH_ENDPOINTS_INCLUSIVE`, `DUPLICATE_PAYMENT`, and `INTEREST_CAPITALIZED`.
- **Per-loan JSON error isolation with field paths (#103):** Single-loan and batch JSON entrypoints (`evaluateServicingPortfolio`, `verifyPortfolio`, `explainPortfolioDifferences`, `monthEndPortfolioTotals`) parse each loan individually so one malformed loan reports its `loanId`, exact JSON path, and field error in `items[]`/`errors[]` without failing the rest of the batch.
- **Sub-basis-point `annualRatePct` everywhere + 7-convention `timing` + OPM holiday calendar (#104):** Added optional `annualRatePct` to `calculateLoanSchedule`, `compareCalendars`, `calculatePayoffQuote`, `simulateRoundingLifecycle`, `inferRoundingPolicy`, `evaluatePaymentTiming`, `inferPaymentTiming`, `evaluateDsiThreeView`, and `replayFeeLedger`; added `convention` (all 7 day-count conventions) and `holidayCalendar: 'FEDERAL_RESERVE' | 'FEDERAL_OFFICE_OPM'` to `TimingEvaluationInput`; exposed `bill.annualRatePct`.
- **25-loan second golden servicing corpus (`#100`):** Added `contracts/golden-servicing-25/v1/loans.json` (`D1`–`D4`, `E1`–`E2`, `F1`–`F3`, `G1`–`G2`, `H1`–`H8`, `K1`, `M1`–`M5`) and `crates/twinpencils-core/tests/golden_25_servicing_loans.rs` (25/25 exact-cent match and `CERTIFIED`; 43 golden servicing loans total alongside the 18 in `#39`).
- **Behavioral snapshot regression guard (#95):** Added explicit before/after numeric tables for both `0.2.2` and `0.3.0` plus an automated regression guard in `tests/issues_79_to_104_suite.rs`.

## [0.2.3] - 2026-12-23 *(Superseded by 0.3.0)*

### Fixed
- **Order-independent overlapping rate changes & accrual suspensions (#65):** Replaced flat `0%` rate-override injection with a two-list `EffectiveRateTimeline` separating contract rates (permanent changes + bounded temporary `until` overrides) from accrual suspension intervals (`ACCRUAL_SUSPEND` / `ACCRUAL_RESUME`). Reversing or permuting `changes[]` now produces identical interest across all 3 billing models, a temporary rate overlapping a suspension resumes at the temporary rate (or permanent rate if it expired during suspension), permanent rate changes during a temporary override take effect once the temporary rate expires, and suspensions never trigger payment recalculation. Independently cross-checked in `certifyServicingLoan`.
- **`MONTHLY_ON_BALANCE` dated fee before first payment & `verifyLoan` parity (#66):** Fixed `credit_dated_fee_gaps` in `servicing.rs` and `verify.rs` to stop after the first upcoming bill (`due > effectiveDate`), paid or not, so paying a late fee assessed before Bill 1 no longer bleeds forward onto Bill 2.
- **Past-due capped at payoff quote & extra-principal bill shortening (#67):** Enforced `summary.totalPastDueCents <= summary.payoffQuoteCents` in `servicing.rs` and `certifyServicingLoan`, and shortened remaining bills (capping the final needed bill and zeroing trailing unpaid bills) when curtailments or principal forgiveness reduce the loan ahead of schedule.
- **Live chronological `TERM` / `RATE` `RECALCULATE` & `closingSnapshot.paymentsLeft` (#68):** Implemented live chronological payment recalculation in all 3 billing models when `TERM` (`RECALCULATE`) or `RATE` (`RECALCULATE` / `REDUCE_BY_INTEREST_SAVED`) takes effect after prior missed, late, or extra payments, recalculating from `(remainingPrincipal - unpaidDueBilledPrincipal).max(0)` over remaining scheduled periods. `closingSnapshot.paymentsLeft` now counts all contractual periods from `nextDueDate` onward.
- **Complete `closingSnapshot` -> `opening` handoffs across all 7 edge cases + exact DSI carry (#69, #76):**
  - `MONTHLY_ON_BALANCE` `closingSnapshot.nextDueDate` never skips past an unassessed future bill and preserves prepaid future bills in `paidAheadCents` (restored FIFO on resume).
  - `ServicingOpeningUnpaidBill` now carries optional `remainingPrincipalCents` / `remainingInterestCents`, and `AMORTIZED` `closingSnapshot.unpaidInterestCents` excludes unpaid interest already represented inside `unpaidBills`.
  - Added `scheduledPrincipalCents`, `currentAnnualRatePct`, `permanentAnnualRatePct`, `temporaryRateUntil`, `accrualSuspended`, `dueDay`, `currentPeriodStart`, and `currentPeriodAnchorDay` to `ServicingOpeningState` so mid-life handoffs preserve amortized schedules, temporary/suspended rates, month-end due days, ICMA period anchors, and past-maturity states (`nextDueDate: ""`, `paymentsLeft: 0`).
  - Added exact rational DSI carry (`accrualCarryExactNum`, `accrualCarryExactDen`, `accrualCarryBookedCents`) so mid-month DSI handoffs round once across the combined stretch with `0¢` drift.
- **`verifyLoan` early payoff on `AMORTIZED` loans (#70):** Added early-payoff recognition (with `paid_interest`/`paid_principal` bill tracking and `stub_basis = balance + futurePrepaidPrincipal`) to `verify.rs` before FIFO allocation across future bills, honoring `toleranceCents` on closing payoffs.
- **`PER_PAYMENT` DSI invariance across due-date moves (#71):** `accrue_across_rates_and_anchors` no longer splits constant-rate accrual at moved due dates under non-anchor conventions (`ACTUAL_365`, `ACTUAL_360`, `ACTUAL_ACTUAL`, `THIRTY_ACTUAL`), and sums exact rational year fractions across anchor transitions inside each constant-rate span under anchor-dependent conventions (`ACTUAL_ACTUAL_ICMA`, `THIRTY_360`, `THIRTY_360_US`), rounding once per rate segment.
- **Last-bill `DUE_DATE` anchor under `ACTUAL_ACTUAL_ICMA` (#72):** Propagated post-last-bill anchor transitions in `servicing.rs` and `formal_proofs.rs` so moving the final due date updates post-maturity ICMA accrual anchors cleanly.
- **`certifyServicingLoan` false `INVARIANT_FAILED` on near-payoff & early `DUE_DATE` move (#73):** Distributed `AMORTIZED` near-payoff interest/principal onto due bills with an explicit `"Amortized near-payoff settlement"` accrual line, and derived `first_anchor` in `formal_proofs.rs` directly from loan origination/due-date rules rather than taking the maximum day of the first four bills.
- **`MONTHLY_ON_BALANCE` `creditUnusedDaysOnPayoff` quote & totals (#74):** Subtracted unused-day interest credit from `payoffQuoteCents`, `generatePayoffSchedule`, and `compareInterestMethods`, exposed `summary.unusedInterestCreditCents`, and applied the credit on closing payoff so total paid principal and total paid interest match exact net cash.
- **Compare cause labels, `AMORTIZED` `projectedFinalPaymentCents`, and `earlyInstallments: 'ON_DUE_DATE'` across all 3 models (#75):**
  - `compareInterestMethods` classifies payment causes against the oldest bill due date touched by the deposit (preventing paid-ahead future deposits from being mislabeled `EARLY`).
  - `AMORTIZED` `summary.projectedFinalPaymentCents` uses each future bill's actual remaining `scheduledInterestCents`.
  - `earlyInstallments: 'ON_DUE_DATE'` now holds early installments in `MONTHLY_ON_BALANCE` and `AMORTIZED` as well as `DAILY_SIMPLE_INTEREST`, exposing `summary.heldEarlyPaymentsCents`.
- **Small validation & payoff consistency fixes (#76):** Rejected deposit refunds summing above the deposit amount; aligned `compute_amortized_payoff_as_of` to include future prepaid principal in `stub_basis`; capped `MONTHLY_ON_BALANCE` `partialMonths: 'WHOLE'` payoff stubs at 1 whole month before the next unassessed due date; fixed Nightly Kani CLI flag (`cargo kani -Z unstable-options -p twinpencils-core --harness-timeout 120s`).

### Added
- **Separate `partialMonths` rules & per-deposit override (#77):** `partialMonths` now accepts either `'WHOLE' | 'BY_DAYS'` OR `{ periodLength?: 'WHOLE' | 'BY_DAYS', extraPrincipal?: 'WHOLE' | 'BY_DAYS' }`, and `ServicingDeposit.extraPrincipalRule?: 'WHOLE' | 'BY_DAYS'` overrides mid-month extra-principal pricing per deposit in `MONTHLY_ON_BALANCE`.
- **Explicit `dueDay` on `DUE_DATE` change (#78):** `ServicingChange` (`type: 'DUE_DATE'`) now accepts optional `dueDay?: number` (`1..=31`, validated against `newDueDate` clamped to month end) so moving a due date to e.g. `2026-02-28` with `dueDay: 31` schedules subsequent bills on `Mar 31`, `Apr 30`, `May 31`, etc.

## [0.2.2] - 2026-12-22 *(Superseded by 0.2.3)*

### Behavioral & Numeric Changes (Before vs. After per #95)

| Area | Example Input | v0.2.1 Behavior | v0.2.2 Behavior | Issue |
| --- | --- | --- | --- | --- |
| Unchanged baseline control | `$12,000 @ 18%`, 36m, `MONTHLY_ON_BALANCE`, 6 on-time payments, payoff `2026-07-20` | `$10,444.80` | `$10,444.80` (unchanged across 3,000/3,000 controls) | #95 |
| `MONTHLY_ON_BALANCE` rate change | Same loan + rate cut to `14%` on `2026-05-01` (`payment: 'KEEP'`) | `$10,327.88` (reached back over prior month) | `$10,366.28` (uses rate active at period start; up to `$128.48` delta) | #56 |
| Forgiven interest | Same loan + `$20.00` interest forgiven on `2026-05-01` | `$10,444.80` (unused credit dropped) | `$10,424.15` (carries full unused credit forward; up to `$21.68` delta) | #50 |
| Paid late fee in `AMORTIZED` | `AMORTIZED` loan with paid dated late fee (`feesCountTowardDelinquency: false`) | Carried fee credit onto later bill (up to `$15.00` delta) | Fills only the fee gap on due/next bill | #48 |
| Moved due date (`MOB` / `AMORTIZED`) | Loan with `DUE_DATE` change or `dueDateOverrides` | Did not track per-period anchor / `partialMonths` consistently (up to `$24.19` delta) | Tracks per-period anchor & consistent `partialMonths` rule | #53, #56 |

### Fixed
- **`perTermFees` early collection guard & certificate enforcement (#47):** Restored `bill.openDate <= effectiveDate` check in `DAILY_SIMPLE_INTEREST` and `MONTHLY_ON_BALANCE` fee loops so future bill fees are never collected from earlier payments, and enforced this invariant in `certifyServicingLoan`.
- **Dated fee double-counting fix (#48):** Dated fee cash paid under `feesCountTowardDelinquency: false` now fills **only** a gap that the fee itself created on due bills (or the single next bill when the payment was large enough to cover it in full) and is never carried forward onto a later bill, across all 3 billing models.
- **Payoff & near-payoff settlement across all 3 models (#49):** Comparing every non-principal-only payment against the day's payoff quote before early-window/regular logic ensures exact quotes close cleanly (including on due dates and before the last bill in `MONTHLY_ON_BALANCE`) and payments 1¢–$5 under the quote collect fees + interest to date first and leave the exact shortfall owed (never dropping interest, falsely closing, or re-accruing old bills).
- **Forgiven interest, interest credits, principal forgiveness & charge-off stability (#50):** Forgiveness now accrues interest up to `effectiveDate` whenever principal changes (never backdating principal forgiveness or shrinking charge-off `totalForgivenCents` on later snapshots), preserves full unused interest credit forward across all 3 billing models, and deducts interest credits/adjustments from the next bill's interest in `AMORTIZED`.
- **`changes` options (`SKIP`, `RATE RECALCULATE`, `RE_AGE`, #51):** Implemented distinct `SKIP` rules (`NEXT_BILL` raises next bill, `AT_END` defers to final bill, `WAIVED` suspends DSI/MOB accrual), enabled `RATE RECALCULATE` even when `contractPaymentCents` is supplied, and applied `RE_AGE` chronologically before later payments with `moveMissedToEnd: true` appending end bills.
- **Mid-month & paid-ahead `closingSnapshot` -> `opening` handoff (#52):** Separated billed `unpaidInterestCents` (now signed, preserving interest credits) from unbilled `accruedSinceDueDateCents` and `interestChargedThrough`, advanced `nextDueDate` / `paymentsLeft` past paid future bills, added `paidAheadCents`, and honored post-opening `dueDateOverrides`.
- **Per-period `ACTUAL_ACTUAL_ICMA` anchors (#53):** Tracked per-period anchor transitions across `DUE_DATE` changes, `dueDateOverrides`, and `opening.nextDueDate` in both servicing and `certifyServicingLoan`.
- **`THIRTY_360_US` 31st rule parity (#54):** Restored exact US/NASD 31st rule (`end.day == 31` becomes `30` only when `d1 == 30`) alongside the due-day Feb-EOM rule in `days_30u_360_anchored`, and aligned `replayDsiLoan` / `verifyLoan` / `evaluateServicingLoan` with `calculatePayoffQuote`.
- **`verifyLoan` `MONTHLY_ON_BALANCE` early-window parity (#55):** Tracked scheduled bill balances inside `verifyLoan` so early-window interest is never expected when an older bill is still partially unpaid.
- **`MONTHLY_ON_BALANCE` rate changes & partial-month consistency (#56):** Billing now uses the rate active at period start (never reaching back over the month before a rate change), and bills & payoff quotes follow the same `partialMonths` rule.
- **TypeScript declarations, optional fields, rate ergonomics & positional guards (#57):** Fixed `DatedFeeKind` to `'LATE' | 'RETURNED_PAYMENT' | 'OTHER'`, defaulted `opening.unpaidInterestCents = 0`, added `annualRatePct` and clear fraction hint to `verifyLoan` / `explainLoanDifferences`, added clean `TypeError` guards on positional JS functions (`compareCalendars`, etc.), and added a CI gate testing every value of every published enum against live WASM.
- **Held early installments under `earlyInstallments: 'ON_DUE_DATE'` (#60):** Early regular payments arriving before `nextDue > snapshotDate` now stay held (`heldUntilDueDate: nextDue`, `$0` allocated) until `nextDue` arrives.
- **`WITHIN_BILLING_PERIOD` real due dates across all 3 engines (#62):** Added `firstDueDate`, `dueDates`, and `dueDateOverrides` to `DsiInput` and `Loan` (keeping `dueDay` as short form) so `WITHIN_BILLING_PERIOD` resets only on actual scheduled due dates (no spurious resets before a long first bill or after a moved due date), and added `interestRoundingRule: 'PER_PAYMENT' | 'WITHIN_BILLING_PERIOD'` directly to `ServicingLoanInput` (`evaluateServicingLoan`, `certifyServicingLoan`, and `compareInterestMethods`).
- **`verifyLoan` closing-payoff overpayment tolerance & `principalOnly` payments (#63):** Closing payoffs above the library's exact figure no longer throw `"has unapplied cash"` across `DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, or `AMORTIZED` — overpayments within `toleranceCents` pass cleanly and larger overpayments surface as field differences instead of errors. Added `LoanPayment.principalOnly` across all 3 billing models.

### Added
- **`compareInterestMethods({ loan, deposits?, a, b, closeOn? })` (#58):** 25th WASM export comparing two interest-calculation rule sets side-by-side over the same payment history with per-payment diffs, totals, optional `closeOn` payoff comparison, and per-row cause classification.
- **Monthly-on-balance partial-month & window options (#56):** `partialMonths: 'WHOLE' | 'BY_DAYS'`, per-deposit `earlyPaymentWindowDays`, and `creditUnusedDaysOnPayoff`.
- **Projected payoff summary fields (#60):** `summary.projectedPayoffDate`, `summary.projectedFinalPaymentCents`, and `summary.projectedRemainingPayments`.
- **8 Universal Rules randomized test suite (#59):** Added `crates/twinpencils-core/tests/eight_universal_rules.rs` running all 8 universal rules across 300+ random loans per billing model (100% pass across all 24 cells) plus `tests/issues_47_to_60_suite.rs`.
- **Bundled npm spec & changelog (#60):** `@samemathco/twinpencils-core` now bundles `CALCULATION_SPEC.md` (updated with split-period rounding & same-day event ordering) and `CHANGELOG.md`.

## [0.2.1] - 2026-12-22 *(Superseded by 0.2.2)*

### Documentation & AI / LLM Package Guidance
- Published complete `v0.2.0` feature documentation, runnable integration recipes, enum references, and agent guardrails directly inside all published crate and npm packages (`crates/twinpencils-core/{README.md,llms.txt}`, `crates/twinpencils-wasm/{README.md,llms.txt}`, `packages/twinpencils-core/{README.md,llms.txt}`, root `llms.txt`, `README.md`, `ROADMAP.md`, `docs/{llms.txt,llms-full.txt,LLM_INSTRUCTIONS.md,INTEGRATION_GUIDE.md}`).
- No calculation or behavioral changes relative to `0.2.0`.

## [0.2.0] - 2026-12-22

### Behavioral & Numeric Changes (Before vs. After per #28)

| Area | Example Input | v0.1.3 Behavior | v0.2.0 Behavior | Issue |
| --- | --- | --- | --- | --- |
| Interest > payment capping | `$10,000 @ 36%`, `$200/mo` agreed payment, paid on time | Billed `$300.00` (above payment), marked borrower `$100.00` past due | Caps bill at `$200.00`, carries `$100.00` unpaid interest forward without compounding, `$0.00` past due | #23 |
| Real-date level payment solver | `$10,000 @ 12%`, 12m, `ACTUAL_365` from `2026-01-15` | Used 30/360 `$888.49`, leaving balloon/shortfall jump on bill 12 | Solves exact level payment on real due dates (`$888.45`), plus optional `contractPaymentCents` | #24 |
| Reg Z Appendix J month-end/Feb | `$10,000`, `2026-01-31`, 12x `$888.49` month-end series | Measured each date independently -> `11.88%` | Uses series measuring day per Appendix J `(b)(3)(iv)` -> exact `12.00%` (18/18 published CFR examples pass) | #27 |
| Excess-to-principal curtailment | `$10,000 @ 12%`, `convertExcessToPrincipal: true`, extra payment on Bill 1 then Bill 2 missed | DSI ignored flag & Amortized advanced future bills -> `$0.00` past due | Both DSI & Amortized curtail principal without advancing future bills -> Bill 2 past due; `$0` trailing bills excluded from `billsPaid` | #29 |
| Amortized early payoff settlement | `$10,000 @ 12%`, paid `$10,400` on `2026-02-01`, snapshot `2026-03-15` | Overpayment dropped from `$300.00` to `$206.66` as later snapshots re-accrued | Settles on payment date (`paidOffDate: "2026-02-01"`), overpayment stays `$300.00` & payoff stays `$0.00` on all later snapshots | #30 |
| Payment-date invariance | `LIFO` / `EQUAL_DISTRIBUTION` / `AMORTIZED` with later balance mod | Allocations and `loanPrincipalBeforeCents` shifted with `snapshotDate` | Anchored strictly to payment `effectiveDate`; immutable across later snapshot dates | #31 |
| Unpaid fee delinquency default | Loan with `$15.00` late fee, borrower pays full regular installment | Marked borrower `$15.00` past due (cascading delinquency) | Default `feesCountTowardDelinquency: false` (`16 CFR § 444.4`): `$0.00` past due, `$15.00` tracked in `summary.unpaidFeesCents` & payoff | #32 |
| Due-day 29th–31st Feb/Mar 30/360 | `$10,000 @ 12%`, 12m, made `2025-12-30` (`THIRTY_360` / `THIRTY_360_US`) | Billed `$85.97` Feb & `$89.70` Mar (28d/32d) | Due-day-aware Feb-EOM rule: exact `$92.12` Feb & `$84.15` Mar (30d/30d across all due days 1..=31, normal & leap years) | #42 |

### Added
- **Billing Model `MONTHLY_ON_BALANCE` ("Flexible Amortization", #44):** Added third billing model (`billingModel: 'MONTHLY_ON_BALANCE'`) with configurable `earlyPaymentWindowDays` (default `15`). Bills exact `1/12` of the yearly rate on the real unpaid principal on each due date (payment-date invariant between due dates), handles early payments within the configurable window, lowers next-bill interest immediately on extra principal, accrues partial-month payoff interest using the contract day-count convention (#37), honors skipped-bill rules (`WAIVED` vs 1 month), and is supported across `evaluateServicingLoan`, `certifyServicingLoan`, `verifyLoan`, and `verifyPortfolio`.
- **Day Count `ACTUAL_ACTUAL_ICMA` (#37):** Period-anchored Actual/Actual ICMA convention across `calendar`, `dsi`, `servicing`, `verify`, and `formal_proofs` (7 conventions total).
- **DSI Billing-Period Rounding & Principal-Only Payments (#26):** Added `interestRoundingRule: 'PER_PAYMENT' | 'WITHIN_BILLING_PERIOD'`, `dueDay`, `openingUnpaidInterestCents`, and `DsiReceipt.principalOnly` in `replayDsiLoan`.
- **Daily-Interest Portfolio Verification & Forensic Cause Explanation (#25, #38):**
  - Extended `verifyLoan` / `verifyPortfolio` with `billingModel`, `convention`, `roundingMode`, `contractPaymentCents`, `toleranceCents`, `dueDay`, `interestRoundingRule`, `rateChanges`, `fees`, 0-payment loan support, per-loan error isolation (`errors[]`), `checked`, `matched`, `largestDifference`, and `coreVersion`.
  - Added `explainLoanDifferences` and `explainPortfolioDifferences` identifying exact-to-the-cent root causes (`DAY_COUNT`, `PAYMENT_DATE`, `RATE_CHANGE_DATE`, `SPLIT_REVERSED`, `FEE_SKIPPED`, `ROUNDING_MODE`, `INPUT_LIMITATION`), continuing from reported balance after each divergence, ranking by `laterPaymentsExplained`, and grouping portfolio loans by cause.
- **Dated Fees, Dated Interest Adjustments, Mid-Life Onboarding, Dated Changes, Payment Rules & Batch APIs (#33, #34, #35, #36, #40, #41):**
  - Dated `fees` (`effectiveDate`, `waivedDate`, `kind`) and `feeLedger` output on servicing reports (#33).
  - Dated `interestAdjustments` (`id`, `effectiveDate`, signed `amountCents`, `reason`, `enteredDate`) plus optional `interestAdjustmentCreditToPrincipal`, `summary.totalInterestAdjustmentsCents`, and `report.interestAdjustments` (#41).
  - Dated `changes` (`SKIP`, `DUE_DATE`, `PAYMENT`, `RATE` including SCRA `REDUCE_BY_INTEREST_SAVED` + `until`, `TERM`, `ACCRUAL_SUSPEND`, `ACCRUAL_RESUME`, `FORGIVE`, `RE_AGE`, `CANCEL`) with `bill.changeIds` (#34, #40).
  - Mid-life onboarding `opening` input and handoff `closingSnapshot` output (#35).
  - `waterfallScope: 'PER_BILL' | 'ALL_DUE_BILLS'`, `earlyInstallments: 'ON_RECEIPT' | 'ON_DUE_DATE'`, per-deposit `applyTo`, `excessTo`, `returnedDate`, and `smallBalanceCents` write-off (#36, #40).
  - Hand-checkable `accrualLines`, two-date `enteredDate` / `asKnownOnDate`, sub-basis-point `annualRatePct`, daily payoff letter `generatePayoffSchedule`, and batch `evaluateServicingPortfolio` (#40).
- **Golden Test Vectors & Plain-Text Spec (#28, #39):**
  - Added `docs/CALCULATION_SPEC.md` describing every formula in plain text, `coreVersion` on servicing/verify reports, and `consistencyScope: 'SELF_CONSISTENT_RUNTIME_INVARIANTS'` on `ProofCertificateV1` (#28).
  - Fixed `THIRTY_360_US` documentation to accurately describe US / NASD Bond Basis with Feb EOM (#28).
  - Added all 18 golden servicing loans (`contracts/golden-servicing-17/v1/loans.json` + `tests/golden_17_servicing_loans.rs`, 18/18 exact-cent match & certified including Loan C1, #39), all 18 printed Reg Z Appendix J examples (`tests/appendix_j_published.rs`, #27), comprehensive `#23`–`#44` integration tests (`tests/issues_23_to_40_suite.rs`), and expanded property-based suite to 8 families.

## [0.1.3] - 2026-12-22 *(Superseded by 0.2.0)*

### Fixed
- **Amortized early-payoff overpayment conservation (#20):** When unearned future interest credit exceeds remaining principal on an early payoff, the full borrower credit difference is now reported in `summary.unallocatedOverpaymentCents` and `highlights.overpaymentCents` (never dropped), and independently enforced by `INV_PAYOFF_CONSERVATION` in `certifyServicingLoan`. Updated `INV_BILL_CONSERVATION` law text to document the paid-in-full bill-closure clause accurately.
- **DSI Three-View delinquency count after missed payments (#20):** Mark a term satisfied once its scheduled installment (`o_pmt`) has been received (matching `evaluateServicingLoan`), preventing borrowers who miss 2+ payments and resume from showing inflated delinquent term counts.
- **`SEMI_MONTHLY` month-end anchor stability (#20):** Anchor both monthly due dates directly to `start.day` (`start.day` and `start.day ± 15`), clamping only per target month so short months (e.g., February) never shift subsequent mid-month due dates.
- **Regression & mutation coverage (#20):** Added unit, WASM, and scaled property-test coverage for all three #20 fixes plus the 4 remaining mutation killers (monthly TILA APR month-end rule, half-month TILA odd-day divisor 15 vs 14, half-month 15-day spacing, and zero-balance bill interest).

## [0.1.2] - 2026-12-22 *(Yanked on crates.io / Deprecated on npm)*

### Added
- Scaled 7-family differential & property-based test suite (`crates/twinpencils-core/tests/property_scale_suite.rs`, 1,000 loans default / 10,000 loans via `TWINPENCILS_PROP_SCALE=10` with daily randomized `TWINPENCILS_PROP_SEED` in `nightly-formal.yml`).
- Golden test vectors for all 18 single-advance Regulation Z Appendix J `(c)` examples plus targeted regression tests killing all 13 remaining planted mutations (#18).
- Minimum Supported Rust Version (`rust-version = "1.85"`), `CHANGELOG.md`, `ROADMAP.md`, Clippy `-D warnings` CI gate, Rust unit tests in `twinpencils-cli` and `twinpencils-wasm`, and full-matrix OIDC `release.yml` workflow (#17).

### Fixed
- **Fee Ledger & Verify strictness (#14):** Added `#[serde(deny_unknown_fields)]` to all `fee_ledger.rs` and `verify.rs` input structs so misspelled optional rule caps/limits fail closed; fixed `retroactiveAudit` drift comparison to compare `endingPrincipal + unpaidInterest` so missed-month credits achieve `fullyRemediated: true`.
- **Servicing maturity, zero-balance accrual, amortized prepay, early payoff & semi-monthly (#15):**
  - Final bill now carries remaining DSI maturity balance (`totalPastDueCents` & `daysPastDue`) when late payments leave an unpaid balance at/past maturity.
  - Zero-balance accrual cursors now always advance across modifications in `servicing.rs` and `formal_proofs.rs` so balances added back after payoff accrue only from the re-advance date.
  - Amortized payoffs now credit unearned interest paid ahead across all bills due after `snapshotDate`, and early payoffs cleanly close all remaining bills (`remainingDueCents = 0`, `daysPastDue = 0`, `status = "PAID"`).
  - `SEMI_MONTHLY` schedules now use calendar half-months instead of fixed 15-day steps (eliminating year-end drift).
- **DSI Three-View (#16):** Allocated receipts FIFO to the oldest unpaid term (fixing late and catch-up borrowers marked delinquent) and accrued day-by-day between individual receipts within partial terms (matching `replayDsiLoan` bit-exact).
- **Kani & docs accuracy (#17, #18):** Covered all 12 rounding modes in bounded Kani harnesses with `--harness-timeout 120s`, corrected `README.md` / `ROADMAP.md` / `CHANGELOG.md` metadata, and replaced hardcoded `"0.1.0"` in `twinpencils-cli` usage output with `env!("CARGO_PKG_VERSION")`.

## [0.1.1] - 2026-12-22

### Fixed
- **Servicing & `ProofCertificate` (#1, #2):** Fixed `evaluateServicingLoan` payoff dropping unpaid interest on deposits/refunds, implemented true `DAILY_SIMPLE_INTEREST` replay, split bill accrual day-by-day across mid-period rate/balance modifications, excluded future balance modifications from earlier `snapshotDate` views, and upgraded `certifyServicingLoan` to 7 independent runtime invariants (`INV_BILL_CONSERVATION`, `INV_CASH_CONSERVATION`, `INV_NO_SILENT_NEG_AMORT`, `INV_PAYOFF_CONSERVATION`, `INV_SCHEDULE_CONSERVATION`, `INV_ROUNDING_12_MODE_BOUND`, `INV_CALENDAR_ADDITIVITY`).
- **TILA / Reg Z Appendix J (#3):** Implemented exact dated Appendix J unit-period APR across all payment frequencies, computed disclosures strictly from origination terms (`12 CFR § 1026.4(c)(2)`, `§ 1026.17(b)`), and fixed Markdown label to `initial note rate`.
- **Fee Ledger (#4):** Added chronological accrual across missed periods through `asOf`, `unpaidInterestCents`, `unappliedCashCents`, proportional counterfactual replay for partial refunds/waivers, and corrected `graceDays` (`<=`) boundary.
- **DSI Three-View (#5):** Added `endingUnpaidInterestCents` and `PARTIAL` status so partial payments never mark terms `PAID` or drop unpaid interest; aligned due-date delinquency boundary to `p_end < as_of`.
- **Payment Timing & Federal Reserve Holidays (#6):** Switched timing allocation to interest-first matching `replayDsiLoan`, neutralized diagnostic wording, separated Federal Reserve Bank vs OPM federal office calendars (fixing 2026–2030 Sat-observed Fridays and pre-2021 Juneteenth), and added optional `customHolidays`.
- **API, WASM & Packaging (#7, #8, #9):** Added `#[serde(deny_unknown_fields)]`, strict `customWaterfall` validation, sub-basis-point rate precision in `verifyLoan`, extra-period rejection in `inferRoundingPolicy`, real JS `Error` (`JsError`) throws, dynamic `coreVersion()`, Node 22.12+/24+ CommonJS `require()` exports, `SECURITY.md`, PR-scoped CI concurrency, 26 mutation-killing tests, and Verus `nonlinear_arith` proof hints.
- Published `@samemathco/twinpencils-core@0.1.1` directly from CI run `51141246194` artifact; yanked `0.1.0` on crates.io and deprecated `0.1.0` and `0.0.0-stage` on npm.

## [0.1.0] - 2026-12-22 *(Yanked on crates.io / Deprecated on npm)*

- Initial Apache-2.0 public release of `twinpencils-core`, `twinpencils-wasm`, `twinpencils-cli`, `@samemathco/twinpencils-core`, and `@samemathco/specs`.
