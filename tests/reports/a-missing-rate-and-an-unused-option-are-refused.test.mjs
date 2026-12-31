// 1. A loan without an interest rate. Percent and basis points are both optional, so nothing says that both are missing: the loan runs at 0%.
//    $10,000.00, first month January 1 to February 1, 2026: 31 days at 12%, 1,000,000 x 0.12 x 31 / 365 = 10,192 cents. Without the rate: 0.
// 2. An option that the billing model of the loan does not use. docs/QA.md, law 10: "Every value of an option gives other numbers in every
//    model, or the input is refused." These run without a word, and the option does nothing.
// All loans made up.  Run:  node --test a-missing-rate-and-an-unused-option-are-refused.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const NO_RATE = { id: 'EX', name: 'made up', startDate: '2026-01-01', snapshotDate: '2026-03-01', principalCents: 1_000_000, termMonths: 12, billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO' };
const servicing = (more) => tp.evaluateServicingLoan({ ...NO_RATE, ...more });
const PCT = ['annualRatePct', 'annualRateBps'];
/** name: [the two fields of the rate, the call, the interest that 12% gives (in cents)] */
const RATE_USERS = {
  'evaluateServicingLoan': [PCT, (r) => servicing(r).bills[0].scheduledInterestCents, 10_192],
  "evaluateServicingLoan, a change of the type 'RATE'": [PCT, (r) => servicing({ annualRatePct: 9, changes: [{ id: 'C', type: 'RATE', effectiveDate: '2026-02-01', ...r }] }).bills[1].scheduledInterestCents, 8_471],
  'evaluateServicingLoan, rateOverrides': [PCT, (r) => servicing({ annualRatePct: 9, rateOverrides: [{ effectiveDate: '2026-02-01', ...r }] }).bills[1].scheduledInterestCents, 8_471],
  'verifyLoan': [['annualRatePct', 'annualInterestRate'], (r) => { const { id, startDate, billingModel } = NO_RATE; return Math.round(100 * (tp.verifyLoan({ loan: { id, startDate, billingModel, loanAmount: 10_000, term: 12, payments: [{ id: 'P', date: '2026-02-01', amount: 900 }], ...r }, reported: { P: { interest: 0, fees: 0, principal: 900, balance: 9_100 } } }, '2026-02-01').firstDifference?.comparisons[0].expected ?? 0)); }, 10_192],
  'calculatePeriodInterest': [PCT, (r) => tp.calculatePeriodInterest({ principalCents: 1_000_000, startDate: '2026-01-01', endDate: '2026-02-01', convention: 'ACTUAL_365', ...r }).interestCents, 10_192],
  'evaluatePaymentTiming': [PCT, (r) => tp.evaluatePaymentTiming({ originationDate: '2026-01-01', periodEndDate: '2026-02-01', paymentCapturedAt: '2026-01-15T10:00:00-05:00', principalCents: 1_000_000, paymentAmountCents: 100_000, cutoffHour: 17, cutoffMinute: 0, accrualStart: 'DAY1_EXCLUSIVE_HALF_OPEN', ...r }).outcomes[0].totalInterestCents, 9_625],
  'replayDsiLoan': [PCT, (r) => tp.replayDsiLoan({ principalCents: 1_000_000, startDate: '2026-01-01', convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', payments: [{ id: 'P', date: '2026-02-01', amountCents: 100_000 }], ...r }).totalPaidInterestCents, 10_192],
  'evaluateDsiThreeView': [PCT, (r) => tp.evaluateDsiThreeView({ principalCents: 1_000_000, startDate: '2026-01-01', asOfDate: '2026-02-01', termMonths: 12, convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', payments: [], ...r }).originalTotalInterestCents, 65_891],
  'simulateRoundingLifecycle': [PCT, (r) => tp.simulateRoundingLifecycle({ principalCents: 1_000_000, termMonths: 12, mode: 'ROUND_HALF_UP', residuePolicy: 'SWALLOWED', ...r }).totalInterestCents, 66_186],
  'replayFeeLedger': [PCT, (r) => { const x = tp.replayFeeLedger({ version: 'fee-ledger.v1', loanId: 'EX', asOf: '2026-03-31', contract: { startDate: '2026-01-01', principalCents: 1_000_000, termMonths: 12, waterfall: 'INTEREST_FEES_PRINCIPAL', feeRules: tp.mergeFeeRules(), ...r }, events: [{ id: 'P', sequence: 1, effectiveDate: '2026-02-01', period: 1, type: 'payment', amountCents: 88_849 }] }); if (x.status !== 'CALCULATED') throw new Error(x.message); return x.totals.accruedInterestCents; }, 19_212],
  'evaluatePmiSchedule': [PCT, (r) => tp.evaluatePmiSchedule({ startDate: '2026-01-01', originalPropertyValueCents: 40_000_000, originalLoanAmountCents: 36_000_000, termMonths: 360, pmiAnnualRateBps: 50, pmiType: 'BORROWER_PAID_CONVENTIONAL', ...r }).periods[12].openingBalanceCents - 34_800_000, 1_069_357],
  'evaluateArmSchedule': [['initialAnnualRatePct', 'initialAnnualRateBps'], (r) => tp.evaluateArmSchedule({ startDate: '2026-01-01', principalCents: 30_000_000, termMonths: 360, fixedPeriods: 60, adjustmentIntervalPeriods: 12, marginBps: 250, indexRatesBps: [], initialCapBps: 200, periodicCapBps: 200, lifetimeCapBps: 500, ...r }).totalInterestCents, 81_090_106],
  'evaluateBuydownSchedule': [['noteAnnualRatePct', 'noteAnnualRateBps'], (r) => tp.evaluateBuydownSchedule({ startDate: '2026-01-01', principalCents: 30_000_000, termMonths: 360, yearlyReductionsBps: [200, 100], ...r }).totalSubsidyEscrowCents, 818_400],
  'evaluateRevolvingCycle': [PCT, (r) => tp.evaluateRevolvingCycle({ cycleStartDate: '2026-01-01', cycleEndDate: '2026-01-31', buckets: [{ id: 'B', kind: 'CASH_ADVANCE', openingBalanceCents: 100_000, ...r }], transactions: [] }).totalInterestCents, 1_019],
  'evaluateHelocSchedule': [PCT, (r) => tp.evaluateHelocSchedule({ startDate: '2026-01-01', creditLimitCents: 5_000_000, openingBalanceCents: 1_000_000, drawMonths: 12, repaymentMonths: 12, ...r }).periods[0].interestCents, 10_000],
  'evaluateHelocSchedule, rateResets': [PCT, (r) => tp.evaluateHelocSchedule({ startDate: '2026-01-01', creditLimitCents: 5_000_000, openingBalanceCents: 1_000_000, drawMonths: 12, repaymentMonths: 12, annualRatePct: 9, rateResets: [{ effectivePeriod: 3, ...r }] }).periods[2].interestCents, 10_000],
  'evaluateCreditFacility': [PCT, (r) => tp.evaluateCreditFacility({ startDate: '2026-01-01', commitmentMinorUnits: 100_000_000, termMonths: 12, draws: [{ period: 1, amountMinorUnits: 40_000_000 }], ...r }).totalInterestMinorUnits, 4_800_000],
  'evaluateLeaseSchedule': [['discountRatePct', 'discountRateBps'], (r) => tp.evaluateLeaseSchedule({ startDate: '2026-01-01', termMonths: 12, monthlyLeasePaymentMinorUnits: 100_000, ...r }).totalInterestExpenseMinorUnits, 74_492],
};
for (const [name, [[pct, other], interest, at12]] of Object.entries(RATE_USERS)) {
  // 12%, 1,200 basis points and 0% are what they were; nothing at all is refused.
  test(`no rate: ${name}`, () => {
    assert.deepEqual([{ [pct]: 12 }, { [other]: other === 'annualInterestRate' ? 0.12 : 1_200 }, { [pct]: 0 }].map(interest), [at12, at12, 0]);
    assert.throws(() => interest({}), /rate is missing/);
  });
}

test('no rate: a loan taken over goes on with the rate of the hand-over, in its bills and in its APR', () => {
  const opening = servicing({ annualRatePct: 12, deposits: [{ id: 'P', effectiveDate: '2026-02-01', amountCents: 88_849 }] }).closingSnapshot;
  const next = (more) => servicing({ snapshotDate: '2026-04-01', opening, ...more });
  assert.deepEqual(next({}).bills, next({ annualRatePct: 12 }).bills);
  assert.equal(next({}).tila.annualPercentageRateBps, next({ annualRatePct: 12 }).tila.annualPercentageRateBps);
});

test("control: 'MODIFY' without a rate keeps the rate", () => {
  const { bills } = servicing({ annualRatePct: 12, changes: [{ id: 'C', type: 'MODIFY', effectiveDate: '2026-02-01', firstDueDate: '2026-03-01', payments: 12 }] });
  assert.equal(bills.at(-1).annualRateBps, 1_200);
});

// $888.49 on January 20 (the bill of February 1, twelve days early), $2,000.00 on February 10 (more than the bill of March 1), then nothing
// until $888.49 on July 10, when four bills are open.
const MONEY = [{ id: 'P1', effectiveDate: '2026-01-20', amountCents: 88_849 }, { id: 'P2', effectiveDate: '2026-02-10', amountCents: 200_000 }, { id: 'P3', effectiveDate: '2026-07-10', amountCents: 88_849 }];
const report = (billingModel, day, more = {}, deposit = {}) => tp.evaluateServicingLoan({ ...NO_RATE, annualRatePct: 12, billingModel, snapshotDate: day, deposits: MONEY.map((d) => ({ ...d, ...deposit })), ...more });
/** The report without the places that only repeat the name of an option. */
const numbers = (...x) => JSON.stringify(report(...x), (key, value) => (['allocationStrategy', 'interestRoundingRule', 'markdownExplanation'].includes(key) ? undefined : value));
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const [DAILY, MONTHLY, AMORTIZED] = MODELS;
/** option: [the model that uses it, a day that shows it, options of the loan, options of the deposits] */
const OPTIONS = {
  earlyPaymentWindowDays: [MONTHLY, '2026-01-25', { earlyPaymentWindowDays: 3 }],
  creditUnusedDaysOnPayoff: [MONTHLY, '2026-01-25', { creditUnusedDaysOnPayoff: true }],
  partialMonths: [MONTHLY, '2026-02-15', { partialMonths: 'BY_DAYS' }],
  'deposits[].earlyPaymentWindowDays': [MONTHLY, '2026-01-25', {}, { earlyPaymentWindowDays: 3 }],
  'deposits[].extraPrincipalRule': [MONTHLY, '2026-02-15', {}, { extraPrincipalRule: 'BY_DAYS' }],
  interestRoundingRule: [DAILY, '2026-04-01', { interestRoundingRule: 'WITHIN_BILLING_PERIOD' }],
  EQUAL_DISTRIBUTION: [AMORTIZED, '2026-07-15', { allocationStrategy: 'EQUAL_DISTRIBUTION' }],
};
for (const [name, [user, day, ofLoan, ofDeposits]] of Object.entries(OPTIONS)) {
  test(`${name}: used by ${user}, refused on the others`, () => {
    assert.notEqual(numbers(user, day, ofLoan, ofDeposits), numbers(user, day));
    for (const model of MODELS.filter((m) => m !== user)) assert.throws(() => report(model, day, ofLoan, ofDeposits), (e) => String(e.message ?? e).includes(name), `${name} on ${model}`);
  });
}

test("'CUSTOM_ORDER' and customWaterfall belong together", () => {
  const customWaterfall = ['PRINCIPAL', 'INTEREST', 'FEES'];
  for (const model of MODELS) {
    assert.notEqual(numbers(model, '2026-04-01', { allocationStrategy: 'CUSTOM_ORDER', customWaterfall }), numbers(model, '2026-04-01'));
    assert.throws(() => report(model, '2026-04-01', { allocationStrategy: 'CUSTOM_ORDER' }), /customWaterfall/);
    assert.throws(() => report(model, '2026-04-01', { customWaterfall }), /CUSTOM_ORDER/);
  }
});

test('control: every model accepts an option with its default value', () => {
  const defaults = { earlyPaymentWindowDays: null, partialMonths: 'WHOLE', creditUnusedDaysOnPayoff: false, interestRoundingRule: 'PER_PAYMENT', customWaterfall: [] };
  for (const model of MODELS) assert.deepEqual(report(model, '2026-04-01', defaults), report(model, '2026-04-01'));
});

test('compareInterestMethods: each side with the options of its model, regularPaymentsCountFrom too (index.d.ts has it)', () => {
  const loan = { ...NO_RATE, annualRatePct: 12, billingModel: MONTHLY, partialMonths: 'BY_DAYS', earlyPaymentWindowDays: 15, snapshotDate: '2027-01-01', deposits: MONEY };
  const compare = (a, b) => tp.compareInterestMethods({ loan, a: { billingModel: MONTHLY, ...a }, b: { billingModel: DAILY, ...b } });
  assert.deepEqual(compare({ regularPaymentsCountFrom: 'RECEIVED' }, { interestRoundingRule: 'PER_PAYMENT' }), compare({}, {}));
  assert.throws(() => compare({}, { regularPaymentsCountFrom: 'DUE_DATE' }), /MONTHLY_ON_BALANCE/);
});
