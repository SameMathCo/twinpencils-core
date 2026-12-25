// A loan handed over in the middle of a month through closingSnapshot -> opening must go on exactly as in one piece.
// $10,000 at 12%, 12 months from 2026-01-01, 30/360, $888.49 on the 1st, every bill paid on time unless a test says otherwise.
// Run: node --test hand-off-after-a-change.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01'];
const DAILY = 'DAILY_SIMPLE_INTEREST', MONTHLY = 'MONTHLY_ON_BALANCE', AMORTIZED = 'AMORTIZED';
const usd = c => (c < 0 ? '-' : '') + '$' + (Math.abs(c) / 100).toLocaleString('en-US', { minimumFractionDigits: 2 });
const pay = (id, effectiveDate, amountCents, more = {}) => ({ id, effectiveDate, amountCents, ...more });

function loan(billingModel, { extra = [], unpaid = [], ...more } = {}) {
  return {
    id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12,
    contractPaymentCents: 88849, billingModel, convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
    deposits: [...DUE.filter(d => !unpaid.includes(d)).map(d => pay('P' + d, d, 88849)), ...extra],
    ...more,
  };
}

function seen(input, day) {
  const r = tp.evaluateServicingLoan({ ...input, snapshotDate: day });
  const bills = r.bills.filter(b => b.dueDate > day && b.totalDueCents > b.totalPaidCents).map(b => `${b.dueDate} ${usd(b.totalDueCents)}`);
  return {
    report: r,
    facts: {
      payoff: usd(r.summary.payoffQuoteCents), principal: usd(r.summary.remainingPrincipalCents), pastDue: usd(r.summary.totalPastDueCents),
      daysLate: r.highlights.daysPastDue, nextBill: bills[0], lastBills: bills.slice(-2),
      lastPayment: `${r.summary.projectedPayoffDate} ${usd(r.summary.projectedFinalPaymentCents)}`,
    },
  };
}

// The same loan in one piece, and in two parts: up to the hand-off day, then on from that day's closingSnapshot.
function both(input, handOff, day) {
  const { contractPaymentCents, ...rest } = input; // the snapshot carries the payment (regularPaymentCents)
  const later = {};
  for (const list of ['deposits', 'changes', 'balanceModifications', 'interestAdjustments']) if (input[list]) later[list] = input[list].filter(x => x.effectiveDate > handOff);
  const opening = seen(input, handOff).report.closingSnapshot;
  return { one: seen(input, day).facts, two: seen({ ...rest, ...later, startDate: handOff, opening }, day).facts };
}

// `known` are numbers worked out by hand, so that nobody makes the two agree by moving the one that is right.
function same(input, handOff, day, known) {
  const { one, two } = both(input, handOff, day);
  for (const [k, v] of Object.entries(known)) assert.deepEqual(one[k], v, `one piece, seen ${day}: ${k}`);
  assert.deepEqual(two, one, `handed off ${handOff}, seen ${day}`);
}

test('MONTHLY: a month paid ahead doesn\'t make the December bill $1,757.55', () => {
  const l = loan(MONTHLY, { extra: [pay('ahead', '2026-02-01', 88849)] });
  same(l, '2026-02-15', '2026-02-15', { lastBills: ['2026-12-01 $888.49', '2027-01-01 $877.75'], lastPayment: '2027-01-01 $877.75' });
  same(l, '2026-02-15', '2026-04-15', { nextBill: '2026-06-01 $888.49' });
});

// The April bill is still open on 4/20, so the last payment settles it too: $888.49 a month up to 12/1, the rest on 1/1.
for (const [model, lastPayment] of [[DAILY, '2027-01-01 $969.48'], [MONTHLY, '2027-01-01 $966.83']]) {
  test(`${model}: extra principal, then a bill still open: the last payment isn't doubled`, () => {
    const l = loan(model, { extra: [pay('extra', '2026-02-10', 80000, { applyTo: ['PRINCIPAL'] })], unpaid: DUE.slice(2) });
    same(l, '2026-03-10', '2026-04-20', { lastPayment });
  });
}

test('AMORTIZED: $11.51 paid ahead is taken off the payoff once, not twice', () => {
  const l = loan(AMORTIZED, { extra: [pay('ahead', '2026-03-01', 1151)] });
  // $8,415.14 + 15 days of interest ($42.08) - $11.51
  same(l, '2026-03-16', '2026-03-16', { payoff: '$8,445.71' });
  same(l, '2026-03-16', '2026-03-31', {});
});

test('AMORTIZED: an interest credit that isn\'t used up yet is taken off the payoff once, not twice', () => {
  const l = loan(AMORTIZED, { interestAdjustments: [{ id: 'credit', effectiveDate: '2026-02-10', amountCents: -12000 }] });
  // without the credit $8,415.14 + 19 days ($53.30); less $120.00
  same(l, '2026-03-20', '2026-03-20', { payoff: '$8,348.44' });
  same(l, '2026-03-20', '2026-05-20', {});
});

test('AMORTIZED: an advance keeps earning interest after the hand-off', () => {
  const l = loan(AMORTIZED, { balanceModifications: [{ id: 'adv', effectiveDate: '2026-03-10', amountCents: 50000 }] });
  // without the advance $6,798.42; the $500.00 adds 21 days in March ($3.50) and April (1% of $503.50)
  same(l, '2026-03-13', '2026-05-01', { payoff: '$7,306.96' });
  same(l, '2026-03-13', '2026-05-20', { payoff: '$7,353.24' });
  // made on a due date it counts from that day on: $8,915.14, $8,115.80 after April, $7,308.47 after May, then 19 days
  const onDueDate = loan(AMORTIZED, { balanceModifications: [{ id: 'adv', effectiveDate: '2026-03-01', amountCents: 50000 }] });
  same(onDueDate, '2026-03-13', '2026-05-20', { principal: '$7,308.47', payoff: '$7,354.76' });
});

test('MONTHLY: a rate change inside the month counts from the next month, also after a hand-off', () => {
  const l = loan(MONTHLY, { changes: [{ type: 'RATE', id: 'r', effectiveDate: '2026-03-12', annualRatePct: 18, payment: 'KEEP' }] });
  // March 1% of $8,415.14, April 1.5% of $7,610.80, then 19 days at 18% on $6,836.47
  same(l, '2026-03-20', '2026-05-20', { principal: '$6,836.47', payoff: '$6,901.42' });
});

test('AMORTIZED: a rate change inside the month counts from its own day, also after a hand-off', () => {
  const l = loan(AMORTIZED, { changes: [{ type: 'RATE', id: 'r', effectiveDate: '2026-03-12', annualRatePct: 18, payment: 'KEEP' }] });
  // March: 11 days at 12% ($30.86) and 19 days at 18% ($79.94)
  same(l, '2026-03-20', '2026-05-20', { principal: '$6,863.52', payoff: '$6,928.72' });
});

test('AMORTIZED: interest stopped 3/5 and restarted 4/10, handed off 4/20', () => {
  const l = loan(AMORTIZED, { changes: [{ type: 'ACCRUAL_SUSPEND', id: 's', effectiveDate: '2026-03-05' }, { type: 'ACCRUAL_RESUME', id: 'r', effectiveDate: '2026-04-10' }] });
  // March 4 days ($11.22), April 21 days ($52.77), May 19 days ($42.45)
  same(l, '2026-04-20', '2026-05-20', { payoff: '$6,744.60' });
});

for (const model of [MONTHLY, AMORTIZED]) {
  test(`${model}: handed off on the day interest restarts, the stopped days aren't charged`, () => {
    const l = loan(model, { changes: [{ type: 'ACCRUAL_SUSPEND', id: 's', effectiveDate: '2026-02-10' }, { type: 'ACCRUAL_RESUME', id: 'r', effectiveDate: '2026-03-12' }] });
    // February 9 days ($27.63), March 18 days up to 3/31 ($50.10)
    same(l, '2026-03-12', '2026-03-31', { payoff: '$8,400.75' });
    same(l, '2026-03-12', '2026-05-20', {});
  });
}

// March interest ($84.15) goes to the end or is waived. May 1: 1% of $8,415.14 is interest, the rest principal.
for (const [interest, payoff] of [['AT_END', '$7,743.15'], ['WAIVED', '$7,659.00']]) {
  test(`DAILY: a skip (${interest}) agreed after the hand-off covers the whole month, not only the days after it`, () => {
    const l = loan(DAILY, { unpaid: ['2026-04-01'], changes: [{ type: 'SKIP', id: 'k', effectiveDate: '2026-03-24', dueDate: '2026-04-01', interest }] });
    same(l, '2026-03-11', '2026-05-20', { principal: '$7,610.80', payoff });
  });
}

// Not covered by the patch in this issue, so it is marked as todo: the interest already paid for the open month isn't in the snapshot.
test('AMORTIZED: a whole bill paid ahead, seen before it is due', { todo: 'not covered by the patch' }, () => {
  same(loan(AMORTIZED, { extra: [pay('ahead', '2026-02-01', 88849)] }), '2026-02-15', '2026-02-15', { payoff: '$8,366.01' });
});

// These pass today and must keep passing.
test('keep: a hand-off on a due date, and a plain one in the middle of a month', () => {
  for (const model of [DAILY, MONTHLY, AMORTIZED]) for (const [handOff, day] of [['2026-03-01', '2026-05-20'], ['2026-03-17', '2026-05-20'], ['2026-04-01', '2026-04-01']]) same(loan(model), handOff, day, {});
});
test('keep: after the April bill is paid early, nextDueDate is May 1 (#52)', () => {
  const l = loan(AMORTIZED, { extra: [pay('april', '2026-03-10', 88849)] });
  l.deposits = l.deposits.filter(d => d.effectiveDate <= '2026-03-10');
  assert.equal(seen(l, '2026-03-20').report.closingSnapshot.nextDueDate, '2026-05-01');
});
