# LLM & Coding-Agent Instructions for SameMath / TwinPencils Core

Drop this snippet into `AGENTS.md`, `CLAUDE.md`, `.cursor/rules/`, or an agent system prompt whenever an AI assistant writes code or answers lending-math questions using TwinPencils Core.

---

## Rules for AI Agents

1. **Never do loan arithmetic in prose or JavaScript `Number` floats.**
   - Delegate amortization, interest accrual, payoff quotes, day-count year fractions, rounding forensics, DSI replay, fee ledgers, TILA APR, servicing allocation, verification, and discrepancy forensics to `twinpencils-core` (Rust) or `@samemathco/twinpencils-core` (JS/TS WASM).
2. **Enforce exact integer units at every call boundary:**
   - Money fields (`principalCents`, `amountCents`, `contractPaymentCents`, `unpaidFeesCents`, `originationFeeCents`, `balloonPaymentCents`, `smallBalanceCents`) are **integer cents** (`100000` = `$1,000.00`). Never pass dollar floats to `*Cents` fields.
   - Rate fields (`annualRateBps`, `rateFloorBps`, `rateCapBps`) are **integer basis points** (`1200` = `12.00%`, `525` = `5.25%`). When a contract needs sub-basis-point rates (e.g. `11.375%`), pass `annualRatePct: 11.375` (exact `10^-6` rate millionths; overrides `annualRateBps` when set).
   - Only `verifyLoan`, `verifyPortfolio`, `explainLoanDifferences`, and `explainPortfolioDifferences` accept USD dollar decimals (`loanAmount`, `amount`, `Posting`) and either fraction `annualInterestRate` (`0.09` = `9%`) OR percent `annualRatePct` (`9` = `9%`), rejecting sub-cent fractional values.
3. **Initialize WASM explicitly in portable JS/TS code:**
   - Call `await init()` once at application/worker startup before invoking calculation functions (auto-initializes synchronously on Node 20.16+/22+/24+, but `await init()` works uniformly across Node, browsers, and Web Workers).
4. **Always inspect fail-closed return envelopes:**
   - `calculateFixedMonthly(req)` returns `{ ok: true, ... }` or `{ ok: false, error: { code, field } }`.
   - `validateTransactionLog(log, catalog)` returns `{ status: 'CALCULATED', ... }` or `{ status: 'INVALID_INPUT' | 'AMBIGUOUS' | 'RULE_VIOLATION' | 'UNSUPPORTED' | 'INDETERMINATE', code, at }`.
   - `replayFeeLedger(input)` returns `{ status: 'CALCULATED', ... }` or `{ status: 'INVALID_INPUT' | 'RULE_VIOLATION' | 'UNSUPPORTED', code, at, message }`.
   - `verifyPortfolio` and `evaluateServicingPortfolio` isolate bad loans into `errors[]` instead of aborting the batch; always check `errors.length`.
   - Never silently ignore non-`CALCULATED` statuses or coerce rejected inputs.
5. **Choose the right entry point & options for the task:**
   - **Strict synthetic `fixed-monthly.v1` contract** (1–12 months, USD, 30E/360, HALF_EVEN, 1st-of-month start): `calculateFixedMonthly`.
   - **General fixed monthly schedule** (1–360 months, 0–10000 bps, any start date): `calculateLoanSchedule`.
   - **Policy-gated payment + rate-change log conformance:** `validateTransactionLog`.
   - **Comparing servicer reported postings vs expected ledgers** (accepting simplified `Loan` OR full `{ servicingLoan, posted, toleranceCents? }` across `AMORTIZED`, `DAILY_SIMPLE_INTEREST`, and `MONTHLY_ON_BALANCE`, with per-loan JSON error isolation and field paths): `verifyLoan` / `verifyPortfolio`.
   - **Explaining exact-to-the-cent root causes of payment history discrepancies** (collecting all matching `DAY_COUNT`/`ROUNDING_MODE`, `PAYMENT_DATE` `±31d`, `RATE_CHANGE_DATE`, `WRONG_RATE`, `RATE_CHANGE_MISSED`, `BOTH_ENDPOINTS_INCLUSIVE`, `DUPLICATE_PAYMENT`, `INTEREST_CAPITALIZED`, `SPLIT_REVERSED`, `FEE_SKIPPED`, `INPUT_LIMITATION`, ranked by `laterPaymentsExplained` and grouped by cause across a portfolio): `explainLoanDifferences` / `explainPortfolioDifferences`.
   - **Comparing 7 day-count conventions (including period-anchored `ACTUAL_ACTUAL_ICMA` and due-day-aware `THIRTY_360`), testing interval additivity, or computing a payoff quote (all supporting optional `annualRatePct`):** `compareCalendars` / `checkCalendarAdditivity` / `calculatePayoffQuote`.
   - **Comparing 12 rounding modes or diagnosing hidden servicer rounding (with optional `annualRatePct`):** `compareRoundingModes` / `simulateRoundingLifecycle` / `inferRoundingPolicy`.
   - **Payment cutoff / 7 day-count conventions / `holidayCalendar: 'FEDERAL_RESERVE' | 'FEDERAL_OFFICE_OPM'` / custom holiday / timezone impact and posting-rule forensics:** `evaluatePaymentTiming` / `inferPaymentTiming`.
   - **Daily Simple Interest (DSI) receipts** (`interestRoundingRule: 'PER_PAYMENT' | 'WITHIN_BILLING_PERIOD'`, `dueDay`, `openingUnpaidInterestCents`, `principalOnly`, `annualRatePct`) **or 3-view re-amortization:** `replayDsiLoan` / `evaluateDsiThreeView`.
   - **Fee caps, anti-pyramiding, and retroactive phantom-interest audit:** `replayFeeLedger` / `compareFeeLedger`.
   - **Full loan servicing (`evaluateServicingLoan`):**
     - Choose `billingModel`: `'AMORTIZED'` (preserves real `remainingPrincipalCents` + separate `summary.unearnedInterestPaidCents`), `'DAILY_SIMPLE_INTEREST'`, or `'MONTHLY_ON_BALANCE'` (TILA matches bills to the cent; frequency-aware default `earlyPaymentWindowDays` — `15` monthly, `7` semi-monthly/biweekly, `3` weekly; `partialMonths`; `creditUnusedDaysOnPayoff`).
     - Supports up to 40-year schedules (`480` monthly, `960` semi-monthly, `1,040` biweekly, `2,080` weekly), optional `firstDueDate`, `dueDay`, semi-monthly `dueDays: [d1, d2]`, `contractPaymentCents`, dynamic IO bills + `recalculateAfterInterestOnly`, and `lateFeeRule` (`report.lateFees[]`).
     - Enter dated loan modifications in `changes` (13 variants, same-day changes combine order-independently): `SKIP`, `DUE_DATE` (`dueDay?`), `PAYMENT`, `RATE` (`firstDueDate?`, `until?`; bounded temporary rates take precedence over permanent rates until `until`, #106), `TERM` (`firstDueDate?`), `ACCRUAL_SUSPEND` / `ACCRUAL_RESUME` (split cleanly in `MONTHLY_ON_BALANCE` under both `WHOLE` and `BY_DAYS`, #107), `FORGIVE` (partial `forgiveRemaining: false` runs before same-day deposits; settlement `forgiveRemaining: true` runs after, #134; lowers missed IO bills FIFO across all 3 models, #131/#132), `RE_AGE` (runs before same-day deposits across all 3 models, #134; preserves moved missed interest at the end in `AMORTIZED`, #132), `ADD_TO_PRINCIPAL` (runs before same-day deposits across all 3 models, #134), `SET_ASIDE` (runs before same-day deposits and lowers missed bills' unpaid interest FIFO across all 3 models, #132/#134), `MODIFY` (atomic modification -> `report.modifications[]`, truncates overlapping temp rates), `CANCEL`.
     - `RECALCULATE` solves an even final bill using only events known on the change date (#105), and open `bills[]` align so paying every open bill closes at exact `$0.00` owed and `$0.00` extra overpayment (#108).
     - `applyTo: ['PRINCIPAL']` clearing remaining principal freezes `AMORTIZED` scheduled interest (refunding unearned future interest) and trims open bills to the exact remaining payoff across all 3 models (#127). Waiting `SKIP` `interest: 'AT_END'` interest is non-interest-bearing and paid strictly last (`FEES` → interest due → `PRINCIPAL` → `SET_ASIDE` → `AT_END`, #128).
     - Start a loan mid-life with `opening` and read `closingSnapshot` for `0¢`-drift handoff (including `interestOnlyPeriodsLeft`, `dueDays`, `setAsideCents`, `nextBillDeferredInterestCents`, `atEndDeferredInterestCents`, rate/suspension state, `dueDay`/ICMA anchor, `scheduledPrincipalCents`, and exact DSI carry; past-due `unpaidBills` principal is excluded from post-handoff schedules when `scheduledPrincipalCents` is omitted, and `SKIP` matches `billNo`, #130).
     - Use `enteredDate` + `returnEnteredDate` + `waiveEnteredDate` + `asKnownOnDate` for point-in-time queries; inspect `report.warnings[]`, `ProofCertificateV1.warningCount`, and `ProofCertificateV1.skippedChecks` (empty `[]` when all independent checks ran); use `include?: ServicingReportSection[]` on large batches.
   - **Accounting rollforwards, investor splits, hardship term solver & method comparison:** `monthEndTotals` / `monthEndPortfolioTotals` (telescoping monthly rollforwards), `splitBetweenOwners` (multi-owner cash-flow splits with balance-day servicing-fee carryover, exact reversal restoration, `servicingFeeConvention?`, and `lateFeesTo?: 'OWNERS' | 'SERVICER'`), `findModificationTerms` (exact live-`MODIFY` target-payment hardship solver), `compareInterestMethods` (side-by-side method diff).
   - **Daily payoff letters & batch servicing:** `generatePayoffSchedule(input, fromDate, throughDate)` for exact day-by-day payoff quotes; `evaluateServicingPortfolio(inputs, { include? })` for per-loan error-isolated batch runs with aggregate `totals`.
   - **Runtime 7-invariant self-consistency check (`proof-certificate.v1`, `consistencyScope: 'SELF_CONSISTENT_RUNTIME_INVARIANTS'`, `warningCount`):** `certifyServicingLoan`.
6. **Do not invent unpublished SDKs or endpoints:**
   - Currently published & implemented: Rust (`twinpencils-core`), JS/TS WASM (`@samemathco/twinpencils-core`), Specs/Conformance (`@samemathco/specs`), Native CLI (`twinpencils-cli`).
   - Not yet released: Python (`pip`), Go, Java, C#/.NET, C ABI, MCP server. If a user asks for Python/Go/Java integration today, recommend invoking `twinpencils-cli` over JSON stdin/files or running the WASM module via a host WASM runtime until native bindings ship.
7. **Keep the core engine boundary clean:**
   - Depend only on the published core library, WASM bindings, CLI, or specification/conformance packages; do not reference deprecated legacy TypeScript engines or private hosted application layers.
8. **Respect Apache-2.0 conditions and limits:**
   - Core libraries are licensed under Apache-2.0 (commercial use, modification, and redistribution permitted subject to preserving `LICENSE`, `NOTICE`, and `THIRD_PARTY_NOTICES.md`, stating modifications, no trademark grant, and no warranty or regulatory certification).
