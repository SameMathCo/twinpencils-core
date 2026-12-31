// A bill is paid ahead, the loan is handed over (closingSnapshot as opening), and after that a SKIP or a DUE_DATE names that bill.
// In one run both are accepted. After a hand-over they are refused, or the days between the old and the new due date get lost.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, THIRTY_360, FIFO, ROUND_HALF_UP. February and March are paid on time, and the
// April 1 bill ($888.49) is paid ahead in March. By hand:
//   March 1: 8,415.14 left
//   DAILY_SIMPLE_INTEREST, April paid on March 5: 11.22 for 4 days, 7,537.87 left. April 20: 45 days, 113.07, payoff $7,650.94
//   MONTHLY_ON_BALANCE, April paid on March 20: all of March, 84.15, so 7,610.80 left and interest runs again from April 1.
//     The bill moves to April 15. April 10: 9 days, 22.83, payoff $7,633.63. May 20: 49 days, 124.31, payoff $7,735.11
//   AMORTIZED, the bill moves to April 15: March 1 to April 15 are 44 days, 123.42, so 7,650.07 left.
//     Payoff on March 25: 20 days not used, 56.10 back, $7,593.97. On April 10: 5 days, 14.03 back, $7,636.05 (rounded once)
//
// All loans made up.  Run:  node --test a-change-for-a-bill-paid-before-the-hand-over.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const pay = (...list) => list.map(([effectiveDate, amountCents]) => ({ id: `P-${effectiveDate}`, effectiveDate, amountCents }));
const LOAN = (billingModel, deposits, change, more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', deposits, changes: [{ id: 'C', ...change }], ...more,
});
const until = (list, day) => list.filter((x) => x.effectiveDate <= day);
const later = (list, day) => list.filter((x) => x.effectiveDate > day);
const see = (loan, day) => tp.evaluateServicingLoan({ ...loan, deposits: until(loan.deposits, day), changes: until(loan.changes, day), snapshotDate: day });
// the hand-over: closingSnapshot -> opening, and only what happens after that day
const handOver = (loan, ...days) => days.reduce((l, day) => ({ ...l, opening: see(l, day).closingSnapshot, deposits: later(l.deposits, day), changes: later(l.changes, day) }), loan);
const payoff = (loan, day) => usd(see(loan, day).summary.payoffQuoteCents);
const open = (loan, day) => see(loan, day).bills.filter((b) => b.dueDate > day && b.remainingDueCents > 0).slice(0, 3).map((b) => `${b.dueDate} ${usd(b.remainingDueCents)}`).join(', ');

const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const AHEAD = (day) => pay(['2026-02-01', 88_849], ['2026-03-01', 88_849], [day, 88_849]);
const SKIP = (interest) => ({ type: 'SKIP', effectiveDate: '2026-03-25', dueDate: '2026-04-01', interest });
const MOVE = { type: 'DUE_DATE', effectiveDate: '2026-03-25', dueDate: '2026-04-01', newDueDate: '2026-04-15' };

test('SKIP of a bill that was paid before the hand-over: nothing to skip, the warning SKIP_ALREADY_PAID, as in one run', () => {
  const daily = handOver(LOAN('DAILY_SIMPLE_INTEREST', AHEAD('2026-03-05'), SKIP('WAIVED')), '2026-03-10');
  assert.equal(payoff(daily, '2026-04-20'), '7650.94');
  assert.equal(open(daily, '2026-04-20'), '2026-05-01 888.49, 2026-06-01 888.49, 2026-07-01 888.49');
  for (const model of MODELS) for (const paidOn of ['2026-03-05', '2026-03-20']) for (const interest of ['WAIVED', 'AT_END', 'NEXT_BILL', 'NEXT_PAYMENTS']) {
    const loan = LOAN(model, AHEAD(paidOn), SKIP(interest)), handed = handOver(loan, '2026-03-22');
    assert.equal(payoff(handed, '2026-04-20'), payoff(loan, '2026-04-20'), `${model}, paid on ${paidOn}, ${interest}`);
    assert.ok(see(handed, '2026-04-20').warnings.some((w) => w.code === 'SKIP_ALREADY_PAID'), `${model}, paid on ${paidOn}, ${interest}: warning`);
  }
  // agreed only after the due date: CHANGE_AFTER_DUE_DATE, as for any other bill
  for (const model of MODELS) {
    const loan = LOAN(model, AHEAD('2026-03-05'), { ...SKIP('WAIVED'), effectiveDate: '2026-04-05' });
    for (const l of [loan, handOver(loan, '2026-03-10')]) assert.deepEqual(see(l, '2026-04-20').warnings.map((w) => w.code).filter((c) => /SKIP|DUE/.test(c)), ['CHANGE_AFTER_DUE_DATE'], model);
  }
});

test('DUE_DATE for a bill that was paid before the hand-over: the bills after it move too, as in one run', () => {
  const daily = handOver(LOAN('DAILY_SIMPLE_INTEREST', AHEAD('2026-03-05'), MOVE), '2026-03-10');
  assert.equal(payoff(daily, '2026-04-20'), '7650.94');
  assert.equal(open(daily, '2026-04-20'), '2026-05-15 888.49, 2026-06-15 888.49, 2026-07-15 888.49');
  for (const model of MODELS) for (const paidOn of ['2026-03-05', '2026-03-20']) for (const day of ['2026-04-10', '2026-04-20', '2026-05-20']) {
    const loan = LOAN(model, AHEAD(paidOn), MOVE), handed = handOver(loan, '2026-03-22');
    assert.equal(`${payoff(handed, day)}, ${open(handed, day)}`, `${payoff(loan, day)}, ${open(loan, day)}`, `${model}, paid on ${paidOn}, ${day}`);
  }
});

test('MONTHLY_ON_BALANCE by days: April 1 to 15 are not free, $7,633.63 on April 10 and $7,735.11 on May 20', () => {
  const loan = LOAN('MONTHLY_ON_BALANCE', AHEAD('2026-03-20'), MOVE, { partialMonths: 'BY_DAYS' }), handed = handOver(loan, '2026-03-22');
  assert.deepEqual([payoff(loan, '2026-04-10'), payoff(loan, '2026-05-20')], ['7633.63', '7735.11'], 'one run');
  assert.deepEqual([payoff(handed, '2026-04-10'), payoff(handed, '2026-05-20')], ['7633.63', '7735.11'], 'handed over');
});

test('AMORTIZED: the bill moves between two hand-overs, $7,593.97 on March 25 and $7,636.05 on April 10', () => {
  const loan = LOAN('AMORTIZED', AHEAD('2026-03-05'), { ...MOVE, effectiveDate: '2026-03-15' });
  for (const days of [[], ['2026-03-10'], ['2026-03-20'], ['2026-03-10', '2026-03-20']]) {
    const handed = handOver(loan, ...days);
    assert.deepEqual([payoff(handed, '2026-03-25'), payoff(handed, '2026-04-10')], ['7593.97', '7636.05'], `handed over: ${days.join(' and ') || 'never'}`);
  }
  const s = see(handOver(loan, '2026-03-10'), '2026-03-20').closingSnapshot;
  assert.deepEqual(s.prepaidFuturePeriods.map((p) => p.dueDate), ['2026-04-15'], 'the second snapshot knows the new due date');
});

test('AMORTIZED, due on the 31st: the February 28 bill, paid on February 5, moves to March 21: $8,533.32 on April 10', () => {
  // January 31: 9,211.51 left. January 31 to March 21 are 51 days, 156.60, so 731.89 of principal and 8,479.62 left. 19 days more: 53.70
  const loan = LOAN('AMORTIZED', pay(['2026-01-31', 88_849], ['2026-02-05', 88_849]), { type: 'DUE_DATE', effectiveDate: '2026-02-22', dueDate: '2026-02-28', newDueDate: '2026-03-21' }, { startDate: '2025-12-31' });
  assert.equal(payoff(loan, '2026-04-10'), '8533.32', 'one run');
  assert.equal(payoff(handOver(loan, '2026-02-18'), '2026-04-10'), '8533.32', 'handed over');
});

test('two or three months ahead, handed over twice, all three models: the numbers of one run', () => {
  for (const model of MODELS) for (const months of [2, 3]) for (const [dueDate, newDueDate] of [['2026-04-01', '2026-04-15'], ['2026-05-01', '2026-05-15']]) {
    const loan = LOAN(model, pay(['2026-02-01', 88_849], ['2026-03-01', 88_849], ['2026-03-05', 88_849 * months]), { type: 'DUE_DATE', effectiveDate: '2026-03-15', dueDate, newDueDate });
    for (const day of ['2026-03-25', '2026-04-20', '2026-05-20']) assert.equal(payoff(handOver(loan, '2026-03-10', '2026-03-20'), day), payoff(loan, day), `${model}, ${months} months ahead, ${dueDate}, ${day}`);
  }
});

test('the certificate accepts these loans after the hand-over', () => {
  for (const model of MODELS) for (const change of [SKIP('WAIVED'), MOVE]) {
    const c = tp.certifyServicingLoan({ ...handOver(LOAN(model, AHEAD('2026-03-05'), change), '2026-03-10'), snapshotDate: '2026-04-20' });
    assert.deepEqual(c.invariants.filter((i) => !i.passed).map((i) => i.id), [], `${model}, ${change.type}`);
  }
});

test('control: a day that is no due date is still refused, and a bill that is open can be skipped or moved', () => {
  for (const model of MODELS) {
    for (const change of [SKIP('WAIVED'), MOVE]) assert.throws(() => see(handOver(LOAN(model, AHEAD('2026-03-05'), { ...change, dueDate: '2026-04-02' }), '2026-03-10'), '2026-04-20'), /not a scheduled due date/, model);
    for (const change of [{ ...SKIP('NEXT_BILL'), dueDate: '2026-05-01' }, { ...MOVE, dueDate: '2026-05-01', newDueDate: '2026-05-15' }]) {
      const loan = LOAN(model, AHEAD('2026-03-05'), change);
      assert.equal(payoff(handOver(loan, '2026-03-10'), '2026-05-20'), payoff(loan, '2026-05-20'), `${model}, ${change.type}`);
    }
  }
});
