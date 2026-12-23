#!/usr/bin/env node
// Repeatable Node.js WASM servicing throughput & regression benchmark (GitHub Issue #113).
//
// Run after building packages/twinpencils-core/pkg:
//   node scripts/bench/bench-servicing-wasm.mjs
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { performance } from 'node:perf_hooks';

const corePath = path.resolve(process.argv[2] ?? 'packages/twinpencils-core/index.mjs');
const tp = await import(pathToFileURL(corePath).href);
await tp.init();

function addMonthsIso(y, m, d, delta) {
  const total = y * 12 + (m - 1) + delta;
  const ny = Math.floor(total / 12);
  const nm = ((total % 12) + 12) % 12 + 1;
  return `${String(ny).padStart(4, '0')}-${String(nm).padStart(2, '0')}-${String(d).padStart(2, '0')}`;
}

function addDaysIso(iso, days) {
  const dt = new Date(`${iso}T00:00:00Z`);
  dt.setUTCDate(dt.getUTCDate() + days);
  return dt.toISOString().slice(0, 10);
}

function mkMonthlyLoan(id, billingModel, termMonths, snapMonths, paidMonths, lateEvery = null) {
  const sched = tp.calculateLoanSchedule('2020-01-15', 1_000_000, 1199, Math.min(termMonths, 360), 11.99);
  const pmt = sched.regularPaymentCents;
  const deposits = [];
  for (let k = 1; k <= paidMonths; k++) {
    if (lateEvery && k % lateEvery === 0) continue;
    deposits.push({
      id: `P${k}`,
      effectiveDate: addMonthsIso(2020, 1, 15, k),
      amountCents: pmt,
      active: true,
    });
  }
  return {
    id,
    name: id,
    startDate: '2020-01-15',
    snapshotDate: addMonthsIso(2020, 1, 15, snapMonths),
    principalCents: 1_000_000,
    annualRateBps: 1199,
    annualRatePct: 11.99,
    termMonths,
    billingModel,
    allocationStrategy: 'FIFO',
    convention: billingModel === 'DAILY_SIMPLE_INTEREST' ? 'ACTUAL_365' : 'THIRTY_360',
    roundingMode: 'ROUND_HALF_UP',
    deposits,
  };
}

console.log(`twinpencils-core bench-servicing-wasm (version ${tp.coreVersion()})`);
console.log('==============================================================');

// 1. Single loans
const models = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
let singleCk = 0;
for (const term of [36, 360]) {
  for (const bm of models) {
    const loan = mkMonthlyLoan('S', bm, term, term >> 1, term >> 1);
    const iters = term === 36 ? 25 : 5;
    const t0 = performance.now();
    for (let i = 0; i < iters; i++) {
      singleCk += tp.evaluateServicingLoan(loan).summary.payoffQuoteCents;
    }
    const ms = performance.now() - t0;
    console.log(`single_${String(term).padStart(3)}m_${bm.padEnd(21)}: ${ms.toFixed(2).padStart(8)} ms (${(ms / iters).toFixed(3).padStart(6)} ms/loan)  ck=${singleCk}`);
  }
}

// 2. Portfolio 200 mixed loans
const portfolio = Array.from({ length: 200 }, (_, i) => mkMonthlyLoan(`L${i}`, models[i % 3], 60, 24, 24, 8));
let t0 = performance.now();
const pfFull = tp.evaluateServicingPortfolio(portfolio);
console.log(`portfolio_200_default          : ${(performance.now() - t0).toFixed(2).padStart(8)} ms  payoff_total=${pfFull.totals.payoffQuoteCents}`);
t0 = performance.now();
const pfSum = tp.evaluateServicingPortfolio(portfolio, { include: ['SUMMARY'] });
console.log(`portfolio_200_summary_only     : ${(performance.now() - t0).toFixed(2).padStart(8)} ms  payoff_total=${pfSum.totals.payoffQuoteCents}`);

// 3. lateFeeRule on 360-bill loan (180 elapsed)
const lfLoan = {
  ...mkMonthlyLoan('LF360', 'DAILY_SIMPLE_INTEREST', 360, 180, 180, 10),
  fees: [{ id: 'EX1', effectiveDate: addMonthsIso(2020, 1, 15, 2), kind: 'LATE', amountCents: 1500, label: 'Late' }],
  lateFeeRule: {
    graceDays: 10,
    extendGraceToBusinessDay: false,
    calculation: { mode: 'PERCENT_OF_UNPAID', rateBps: 500, minCents: 500, maxCents: 2500 },
    maxOccurrencesPerPeriod: 1,
    antiPyramiding: true,
    applyToLoan: false,
    assessOnSkipped: false,
    assessWhileSuspended: false,
  },
};
t0 = performance.now();
const lfRep = tp.evaluateServicingLoan(lfLoan);
const lfSum = lfRep.lateFees.reduce((s, c) => s + c.expectedFeeCents, 0);
console.log(`latefee_360b_audit_antipyr     : ${(performance.now() - t0).toFixed(2).padStart(8)} ms  checks=${lfRep.lateFees.length} expected_sum=${lfSum}`);

// 4. 366-day generatePayoffSchedule
for (const [label, extra] of [
  ['payoff_366d_dsi_per_payment', { billingModel: 'DAILY_SIMPLE_INTEREST', interestRoundingRule: 'PER_PAYMENT' }],
  ['payoff_366d_dsi_wbp', { billingModel: 'DAILY_SIMPLE_INTEREST', interestRoundingRule: 'WITHIN_BILLING_PERIOD' }],
  ['payoff_366d_mob_whole', { billingModel: 'MONTHLY_ON_BALANCE', partialMonths: 'WHOLE' }],
  ['payoff_366d_amortized', { billingModel: 'AMORTIZED' }],
]) {
  const loan = { ...mkMonthlyLoan('PS', extra.billingModel, 60, 12, 12), ...extra };
  t0 = performance.now();
  const sched = tp.generatePayoffSchedule(loan, '2021-01-16', '2022-01-16');
  const ck = sched.days.reduce((s, d) => s + d.payoffQuoteCents, 0);
  console.log(`${label.padEnd(31)}: ${(performance.now() - t0).toFixed(2).padStart(8)} ms  days=${sched.days.length} sum_payoff=${ck}`);
}

// 5. monthEndPortfolioTotals (100 loans, no late entries)
const meLoans = Array.from({ length: 100 }, (_, i) => mkMonthlyLoan(`M${i}`, models[i % 3], 60, 18, 18));
t0 = performance.now();
const meRep = tp.monthEndPortfolioTotals({ loans: meLoans, from: '2021-06-01', through: '2021-06-30', enteredThrough: '2021-07-05' });
console.log(`month_end_100_no_late_entries  : ${(performance.now() - t0).toFixed(2).padStart(8)} ms  closing_prin=${meRep.principal.closingCents} closing_int=${meRep.interest.closingCents}`);

// sanity use of addDaysIso to avoid dead helper warnings
void addDaysIso;
