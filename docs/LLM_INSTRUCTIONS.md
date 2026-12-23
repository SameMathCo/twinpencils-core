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
   - **Comparing servicer reported postings vs expected ledgers** (`AMORTIZED`, `DAILY_SIMPLE_INTEREST`, or `MONTHLY_ON_BALANCE`, with `convention`, `roundingMode`, `contractPaymentCents`, `toleranceCents`, `dueDay`, `interestRoundingRule`, `rateChanges`, `fees`, `earlyPaymentWindowDays`, 0-payment loans): `verifyLoan` / `verifyPortfolio`.
   - **Explaining exact-to-the-cent root causes of payment history discrepancies** (`DAY_COUNT`, `PAYMENT_DATE`, `RATE_CHANGE_DATE`, `SPLIT_REVERSED`, `FEE_SKIPPED`, `ROUNDING_MODE`, `INPUT_LIMITATION`, ranked by `laterPaymentsExplained` and grouped by cause across a portfolio): `explainLoanDifferences` / `explainPortfolioDifferences`.
   - **Comparing 7 day-count conventions (including period-anchored `ACTUAL_ACTUAL_ICMA` and due-day-aware `THIRTY_360`), testing interval additivity, or computing a payoff quote:** `compareCalendars` / `checkCalendarAdditivity` / `calculatePayoffQuote`.
   - **Comparing 12 rounding modes or diagnosing hidden servicer rounding:** `compareRoundingModes` / `simulateRoundingLifecycle` / `inferRoundingPolicy`.
   - **Payment cutoff / Federal Reserve vs OPM holiday / custom holiday / timezone impact and posting-rule forensics:** `evaluatePaymentTiming` / `inferPaymentTiming`.
   - **Daily Simple Interest (DSI) receipts** (`interestRoundingRule: 'PER_PAYMENT' | 'WITHIN_BILLING_PERIOD'`, `dueDay`, `openingUnpaidInterestCents`, `principalOnly`, `annualRatePct`) **or 3-view re-amortization:** `replayDsiLoan` / `evaluateDsiThreeView`.
   - **Fee caps, anti-pyramiding, and retroactive phantom-interest audit:** `replayFeeLedger` / `compareFeeLedger`.
   - **Full loan servicing (`evaluateServicingLoan`):**
     - Choose `billingModel`: `'AMORTIZED'` (scheduled interest), `'DAILY_SIMPLE_INTEREST'` (daily accrual, `PER_PAYMENT` due-date invariant or `WITHIN_BILLING_PERIOD`), or `'MONTHLY_ON_BALANCE'` (flexible amortization: 1/12 monthly on real unpaid balance; set `earlyPaymentWindowDays` — default `15`, `0` disables; `partialMonths: 'WHOLE' | 'BY_DAYS' | { periodLength?, extraPrincipal? }` plus per-deposit `extraPrincipalRule`; `creditUnusedDaysOnPayoff` rebates unused days in `payoffQuoteCents` & `summary.unusedInterestCreditCents`).
     - Use `contractPaymentCents` when the promissory note specifies a signed regular payment; omit it to auto-solve exact level payments over real due dates.
     - Enter dated fees in `fees` (`effectiveDate`, `waivedDate`, `kind`) rather than only period-indexed `perTermFees`. Note `feesCountTowardDelinquency` defaults to `false` (FTC `16 CFR § 444.4`).
     - Enter dated interest credits/debits in `interestAdjustments` (negative lowers unpaid interest; set `interestAdjustmentCreditToPrincipal: true` to spill excess credits into principal).
     - Enter dated loan modifications in `changes` (`SKIP`, `DUE_DATE` with optional `dueDay`, `PAYMENT`, `RATE` incl. live `RECALCULATE` & SCRA `REDUCE_BY_INTEREST_SAVED` + `until`, `TERM` incl. live `RECALCULATE`, order-independent `ACCRUAL_SUSPEND` / `ACCRUAL_RESUME`, `FORGIVE`, `RE_AGE`, `CANCEL`).
     - Start a loan mid-life with `opening` and read `closingSnapshot` for `0¢`-drift handoff (including past-maturity `nextDueDate: ""`, rate/suspension state, `dueDay`/ICMA anchor, `scheduledPrincipalCents`, and exact DSI carry).
     - Configure payment rules with `waterfallScope: 'PER_BILL' | 'ALL_DUE_BILLS'`, `earlyInstallments: 'ON_RECEIPT' | 'ON_DUE_DATE'` across all 3 models (`heldUntilDueDate` & `summary.heldEarlyPaymentsCents`), `convertExcessToPrincipal`, per-deposit `applyTo: ['PRINCIPAL']`, `excessTo: 'PRINCIPAL' | 'NEXT_BILLS'`, `extraPrincipalRule`, `returnedDate`, and `smallBalanceCents` maturity write-off.
     - Use two-date `enteredDate` + `asKnownOnDate` for point-in-time "what we knew on date X" queries; read `accrualLines` for hand-checkable interest stretches.
   - **Comparing two interest-calculation rule sets on the same payment history** (e.g., daily interest vs `MONTHLY_ON_BALANCE` with optional `closeOn` payoff comparison and per-row cause classification): `compareInterestMethods`.
   - **Daily payoff letters & batch servicing:** `generatePayoffSchedule(input, fromDate, throughDate)` for exact day-by-day payoff quotes; `evaluateServicingPortfolio(inputs)` for error-isolated batch evaluation.
   - **Runtime 7-invariant self-consistency check (`proof-certificate.v1`, `consistencyScope: 'SELF_CONSISTENT_RUNTIME_INVARIANTS'`):** `certifyServicingLoan`.
6. **Do not invent unpublished SDKs or endpoints:**
   - Currently published & implemented: Rust (`twinpencils-core`), JS/TS WASM (`@samemathco/twinpencils-core`), Specs/Conformance (`@samemathco/specs`), Native CLI (`twinpencils-cli`).
   - Not yet released: Python (`pip`), Go, Java, C#/.NET, C ABI, MCP server. If a user asks for Python/Go/Java integration today, recommend invoking `twinpencils-cli` over JSON stdin/files or running the WASM module via a host WASM runtime until native bindings ship.
7. **Keep the core engine boundary clean:**
   - Depend only on the published core library, WASM bindings, CLI, or specification/conformance packages; do not reference deprecated legacy TypeScript engines or private hosted application layers.
8. **Respect Apache-2.0 conditions and limits:**
   - Core libraries are licensed under Apache-2.0 (commercial use, modification, and redistribution permitted subject to preserving `LICENSE`, `NOTICE`, and `THIRD_PARTY_NOTICES.md`, stating modifications, no trademark grant, and no warranty or regulatory certification).
