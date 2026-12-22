# LLM & Coding-Agent Instructions for SameMath / TwinPencils Core

Drop this snippet into `AGENTS.md`, `CLAUDE.md`, `.cursor/rules/`, or an agent system prompt whenever an AI assistant writes code or answers lending-math questions using TwinPencils Core.

---

## Rules for AI Agents

1. **Never do loan arithmetic in prose or JavaScript `Number` floats.**
   - Delegate amortization, interest accrual, payoff quotes, day-count year fractions, rounding forensics, DSI replay, fee ledgers, TILA APR, and servicing allocation to `twinpencils-core` (Rust) or `@samemathco/twinpencils-core` (JS/TS WASM).
2. **Enforce exact integer units at every call boundary:**
   - Money fields (`principalCents`, `amountCents`, `unpaidFeesCents`, `originationFeeCents`, `balloonPaymentCents`) are **integer cents** (`100000` = `$1,000.00`). Never pass dollar floats to `*Cents` fields.
   - Rate fields (`annualRateBps`, `rateFloorBps`, `rateCapBps`) are **integer basis points** (`1200` = `12.00%`, `525` = `5.25%`).
   - Only `verifyLoan` / `verifyPortfolio` accept USD dollar decimals (`loanAmount`, `amount`, `Posting`) and decimal interest rates (`0.09` = `9%`), and they reject sub-cent fractional values.
3. **Initialize WASM explicitly in portable JS/TS code:**
   - Call `await init()` once at application/worker startup before invoking calculation functions.
4. **Always inspect fail-closed return envelopes:**
   - `calculateFixedMonthly(req)` returns `{ ok: true, ... }` or `{ ok: false, error: { code, field } }`.
   - `validateTransactionLog(log, catalog)` returns `{ status: 'CALCULATED', ... }` or `{ status: 'INVALID_INPUT' | 'AMBIGUOUS' | 'RULE_VIOLATION' | 'UNSUPPORTED' | 'INDETERMINATE', code, at }`.
   - `replayFeeLedger(input)` returns `{ status: 'CALCULATED', ... }` or `{ status: 'INVALID_INPUT' | 'RULE_VIOLATION' | 'UNSUPPORTED', code, at, message }`.
   - Never silently ignore non-`CALCULATED` statuses or coerce rejected inputs.
5. **Choose the right entry point for the task:**
   - Strict synthetic `fixed-monthly.v1` contract (1–12 months, USD, 30E/360, HALF_EVEN, 1st-of-month start): `calculateFixedMonthly`.
   - General fixed monthly schedule (1–360 months, 0–10000 bps, any start date): `calculateLoanSchedule`.
   - Policy-gated payment + rate-change log conformance: `validateTransactionLog`.
   - Comparing servicer reported postings vs expected amortized or daily-interest ledgers: `verifyLoan` / `verifyPortfolio`.
   - Explaining exact-to-the-cent root causes of payment history discrepancies: `explainLoanDifferences` / `explainPortfolioDifferences`.
   - Comparing 7 day-count conventions (including `ACTUAL_ACTUAL_ICMA`), testing interval additivity, or computing a payoff quote: `compareCalendars` / `checkCalendarAdditivity` / `calculatePayoffQuote`.
   - Comparing 12 rounding modes or diagnosing hidden servicer rounding: `compareRoundingModes` / `simulateRoundingLifecycle` / `inferRoundingPolicy`.
   - Payment cutoff / holiday / timezone impact and posting-rule forensics: `evaluatePaymentTiming` / `inferPaymentTiming`.
   - Daily Simple Interest (DSI) receipts or 3-view re-amortization: `replayDsiLoan` / `evaluateDsiThreeView`.
   - Fee caps, anti-pyramiding, and retroactive phantom-interest audit: `replayFeeLedger` / `compareFeeLedger`.
   - Full loan servicing (IO, balloon, collars, multi-frequency, dated fees/changes, mid-life opening, refunds, two-date `asKnownOnDate`, TILA APR): `evaluateServicingLoan` / `evaluateServicingPortfolio` / `generatePayoffSchedule`.
   - Runtime 7-invariant self-consistency check (`proof-certificate.v1`): `certifyServicingLoan`.
6. **Do not invent unpublished SDKs or endpoints:**
   - Currently implemented in source: Rust (`twinpencils-core`), JS/TS WASM (`@samemathco/twinpencils-core`), Specs/Conformance (`@samemathco/specs`), Native CLI (`twinpencils-cli`).
   - Not yet implemented in source: Python (`pip`), Go, Java, C#/.NET, C ABI, MCP server. If a user asks for Python/Go/Java integration today, recommend invoking `twinpencils-cli` over JSON stdin/files or running the WASM module via a host WASM runtime until native bindings ship.
7. **Keep the core engine boundary clean:**
   - Depend only on the published core library, WASM bindings, CLI, or specification/conformance packages; do not reference deprecated legacy TypeScript engines or private hosted application layers.
8. **Respect Apache-2.0 conditions and limits:**
   - Core libraries are licensed under Apache-2.0 (commercial use, modification, and redistribution permitted subject to preserving `LICENSE`, `NOTICE`, and `THIRD_PARTY_NOTICES.md`, stating modifications, no trademark grant, and no warranty or regulatory certification).
