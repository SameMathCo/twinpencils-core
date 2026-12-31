# Architecture for Maintainers

For people and agents who change the engine. Users of the library need [`INTEGRATION_GUIDE.md`](./INTEGRATION_GUIDE.md), and the rules themselves are in [`CALCULATION_SPEC.md`](./CALCULATION_SPEC.md).

## 1. How a call gets to the engine

`packages/twinpencils-core/index.mjs` → `crates/twinpencils-wasm` (JSON in, JSON out, 43 exports) → `crates/twinpencils-core`. The CLI (`crates/twinpencils-cli`) and C ABI shared library (`crates/twinpencils-ffi`, ABI v1, 48 `extern "C"` symbols = 43 core APIs + 3 metadata/lifecycle + 2 pointer-ABI helpers `twinpencils_call_json` / `twinpencils_result_clear`, backing the in-repo unpublished SDKs under `bindings/{python,go,java,dotnet,ruby,php,perl}/`, verified in CI `G8`/`G9`) call the same core. There is no math outside `twinpencils-core`.

| File in `crates/twinpencils-core/src` | What it holds |
|---|---|
| `servicing/` | A loan over its whole life: `mod.rs` (re-exports), `types.rs`, `helpers.rs`, `rate_timeline.rs`, `late_fees.rs` (cutoffs + contract late-fee eval), `schedule_state.rs` (typed `ScheduleState` & tail/modification methods, 0 `RefCell`/`Cell`), `setup.rs` (`LoanSetup`, `ScheduleStateInit`, `RunState`, `prepare_loan`, deposit queue helpers), `engine.rs` (concise orchestrator & `cancel_loan`), `engine_dsi.rs`, `engine_mob.rs`, `engine_amort.rs` (the 3 model engines, 0 `RefCell`/`Cell`, real `run_*_lifecycle_day` closures), `post_loop.rs` (boundary structs & markdown), `handoff.rs`, `projection.rs` (classify/payoff & forecast/summary), `refunds_and_reopen.rs`, `analytics.rs` |
| `formal_proofs/` | The certificate (`certifyServicingLoan` & `certify: true` single-call report certification; 7 invariants, 1 engine, incl. `#358` refund splits, `#359` recalc monotonicity, Law 2 `closingSnapshot` hand-over self-consistency, and `#370` `monthEndTotals` rollforward conservation): `mod.rs` (exports, `ProofCertificateV1`, shared helpers), `invariants.rs`, `payoff.rs`, `conservation.rs`, `tila_and_accrual.rs` |
| `dsi.rs` | A second, separate daily-interest calculator (`replayDsiLoan`) |
| `calendar.rs`, `date.rs` | Day counts and dates |
| `tila.rs` | APR and disclosure |
| `verify.rs` | Compares a loan with someone else's numbers |
| `closed_end.rs`, `mortgage.rs`, `revolving.rs`, `commercial.rs` | Phase A–D additive engines: odd-days/compounding/rebates, RESPA/PMI/ARM/buydown, CARD Act revolving/HELOC, commercial credit facilities/MCA/ASC 842 & IFRS 16 leasing |
| `fee_ledger.rs`, `timing.rs`, `rounding.rs`, `bigint.rs`, `fixed_monthly.rs`, `transaction_log.rs` | Fees, payment dates, rounding, exact fractions, and the two v1 contracts |

## 2. The stages of `evaluate_servicing_loan_inner`

One orchestrator in `servicing/engine.rs` dispatching `servicing/setup.rs` → `engine_{dsi,mob,amort}.rs` → `projection.rs` → `handoff.rs` → `late_fees.rs`. Search for the text below; line numbers move with every release, these comments don't.

| Stage | Search for |
|---|---|
| Check the input | ``Issue #102: reject snapshotDate before loan startDate`` |
| Opening state of a loan that was handed over | ``Parse mid-life onboarding state`` |
| Rates and stopped interest | ``Build order-independent two-list rate & suspension timeline`` |
| Read the dated changes | ``Parse dated `changes` `` |
| Due dates, then the regular payment | ``Pre-build initial origination due-date schedule``, ``Solve origination regular payment`` |
| TILA, from the original terms only | ``Build TILA disclosure strictly from origination terms`` |
| Changes to the schedule | ``Apply structural dated changes`` |
| First version of the bills | ``1. Build scheduled bills``, ``Interest-only bills are written again from the real balance``, `servicing/schedule_state.rs` (`run_tail_bills`) |
| **Money and changes, day by day, one part per model** | ``2. Apply deposits chronologically`` |
| Status and payoff | `servicing/projection.rs` (`classify_bills_and_payoff`) |
| Hand-off | `servicing/handoff.rs` (`build_closing_handoff`) |
| Forecast | `servicing/projection.rs` (`build_forecast_and_summary` / `Projected payoff date & final payment`) |
| Late fees | `servicing/late_fees.rs` (`evaluate_contract_late_fees`) |

If a stage moves or splits, change this table in the same commit.

## 3. One place per rule

A rule that stands in the code three times gets fixed in one of them (#171). So:

- **A dated change gets one function,** called from the day loop of every model and from the refund loops (`run_dsi_lifecycle_day`, `run_mob_lifecycle_day`, `run_amort_lifecycle_day`). Don't copy a block to where it is also needed.
- **Interest between two dates** belongs in one place per model, for the bill, the payoff, the hand-off and the forecast. If you need it somewhere new, call it.

**Splitting the big function:** one stage at a time, in a pull request that changes no number. Old and new have to give the same output on at least 5,000 random loans per model ([`QA.md`](./QA.md#5-compare-with-the-last-release)). Never split and change a rule in the same pull request.

## 4. If you change this, also check that

| Your change | Also check | Learned from |
|---|---|---|
| moves principal (advance, forgiveness, set-aside, extra principal, credit to principal) | interest-only bills, bills that are already paid ahead, all later bills, the last bill, `projectedFinalPaymentCents`, the payoff before the next due date, the certificate | #164, #175 |
| starts in the middle of a month | `closingSnapshot`: hand the loan over the next day, and it goes on as in one piece | #168 |
| is agreed today and starts later | before its day it shows in the bills completely or not at all, and a hand-off before that day keeps it | #169, #174 |
| takes money back (refund, returned payment) | where the money is taken from, days late, and **everything that happened between the payment and the refund** | #163, #171 |
| changes interest (added, credited, forgiven, moved to principal) | a bill asks for it once, the payoff has it once, and the loan closes when every bill is paid | #167, #172 |
| changes the terms in the middle of a month | interest up to that day is settled first, in all three models | #170 |
| classifies a payment as payoff / near-payoff | early, on-time, and late payments covering only open bills when a later bill still has principal, plus both forecast loops | #179 |
| touches a day count | `calendar.rs` and `dsi.rs`, both halves of a split month, the 30th, the 31st and the end of February | #166 |
| adds a field or an option | `index.d.ts`, the wasm binding, the spec, `verifyLoan`. Every value gives other numbers in every model, or the input is refused | #170, #178 |
| adds a certificate check | it passes on every family of random loans with new seeds. Rejecting a right loan is a bug too | #173 |

## 5. Decision records

A rule that can be read in two ways gets a record in [`decisions/`](./decisions/0000-template.md): the rule in one sentence, where it comes from, an example worked by hand, the readings that were rejected, and which existing loans change. The spec keeps the rule. The record keeps the reason, so the next person or agent doesn't change it back.

Write one before the code when a rule is new, when two issues ask for opposite things, or when a number changes for loans nobody complained about. [`0001-money-sent-back.md`](./decisions/0001-money-sent-back.md) is an example.

## 6. Decisions for a person

An agent prepares these and stops:

- Two readings are possible, and neither the spec, a record nor a contract clause settles it.
- Numbers change for loans that nobody reported.
- A test or a certificate check would have to be loosened or removed.
- Anything that needs an account: registries, trusted publishing, yanking, repository settings.
