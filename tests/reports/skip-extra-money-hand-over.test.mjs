// The April 1 payment is skipped (agreed on February 20). On March 12 the customer pays extra, or is behind. Then the loan moves to
// another system: `closingSnapshot` as `opening`. From then on the same must be owed and due as if the loan had never moved.
// Run:  node --test skip-extra-money-hand-over.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const pay = (id, day, amountCents = 88849) => ({ id, effectiveDate: day, amountCents });
const skip = (interest, dueDate = '2026-04-01', id = 'S') => ({ id, effectiveDate: '2026-02-20', type: 'SKIP', dueDate, interest });
const paid = extra => [pay('F', '2026-02-01'), pay('M', '2026-03-01'), pay('E', '2026-03-12', extra)]; // $8,415.14 is left on March 1
const see = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
const handOver = (loan, day) => {
  const s = see(loan, day).closingSnapshot;
  return { ...LOAN, billingModel: loan.billingModel, startDate: day, opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, contractPaymentCents: s.regularPaymentCents };
};
const open = (loan, day) => see(loan, day).bills.filter(b => b.remainingDueCents > 0).map(b => `${b.dueDate} ${usd(b.remainingDueCents)}`);
const DAYS = ['2026-03-20', '2026-03-31', '2026-04-01', '2026-04-10', '2026-04-20', '2026-05-01', '2026-06-10', '2026-07-15'];
function same(one, next, from) {
  assert.deepEqual(open(next, from).slice(0, 4), open(one, from).slice(0, 4), 'the next bills');
  for (const day of DAYS.filter(d => d >= from)) {
    const a = see(one, day).summary, b = see(next, day).summary;
    assert.ok(Math.abs(a.payoffQuoteCents - b.payoffQuoteCents) <= 1, `${day}: ${usd(b.payoffQuoteCents)} is owed instead of ${usd(a.payoffQuoteCents)}`);
    assert.equal(usd(b.totalPastDueCents), usd(a.totalPastDueCents), `past due on ${day}`);
    assert.equal(tp.certifyServicingLoan({ ...next, snapshotDate: day }).status, tp.certifyServicingLoan({ ...one, snapshotDate: day }).status, `certificate on ${day}`);
  }
}

// By hand: March is free (`WAIVED`), so the $500.00 pays principal only. $8,415.14 - $500.00 = $7,915.14 until April 1.
for (const billingModel of MODELS) test(`${billingModel}: April skipped and waived, $500.00 extra, handed over on March 20: $7,915.14 is owed`, () => {
  const next = handOver({ ...LOAN, billingModel, changes: [skip('WAIVED')], deposits: paid(50000) }, '2026-03-20');
  assert.deepEqual(['2026-03-20', '2026-03-31', '2026-04-01'].map(d => usd(see(next, d).summary.payoffQuoteCents)), ['$7915.14', '$7915.14', '$7915.14']);
});
// By hand: April asks nothing, May's $888.49 was paid on March 12. Nobody is late before June 1.
for (const billingModel of MODELS) test(`${billingModel}: April skipped, May paid on March 12, handed over on March 20: nothing is past due in May`, () => {
  const next = handOver({ ...LOAN, billingModel, changes: [skip('AT_END')], deposits: paid(88849) }, '2026-03-20');
  assert.equal(usd(see(next, '2026-05-20').summary.totalPastDueCents), '$0.00');
  assert.equal(open(next, '2026-05-20')[0], '2026-06-01 $888.49');
});

// By hand: March 1 is paid on March 15. The $888.49 pays February's $92.12 and $796.37 principal, March's interest waits for the end:
// 14 days on $9,211.51 = $42.99, 16 days on $8,415.14 = $44.88. On April 1 $8,415.14 + $42.99 + $44.88 = $8,503.01 is owed.
test('DAILY_SIMPLE_INTEREST: April skipped, March 1 paid on March 15, handed over on March 10: $8,503.01 is owed on April 1', () => {
  const late = pay('M', '2026-03-15'), one = { ...LOAN, billingModel: 'DAILY_SIMPLE_INTEREST', changes: [skip('AT_END')], deposits: [pay('F', '2026-02-01'), late] };
  assert.equal(usd(see({ ...handOver(one, '2026-03-10'), deposits: [late] }, '2026-04-01').summary.payoffQuoteCents), '$8503.01');
});

// By hand: April's interest is one month on $8,415.14 = $84.15, and the next bill asks for it. May is skipped too, so that is June: $888.49 + $84.15 = $972.64.
for (const billingModel of MODELS) test(`${billingModel}: April (NEXT_BILL) and May skipped, handed over on April 1: June asks for $972.64`, () => {
  const one = { ...LOAN, billingModel, changes: [skip('NEXT_BILL'), skip('NEXT_PAYMENTS', '2026-05-01', 'S2')], deposits: paid(0).slice(0, 2) };
  assert.equal(open(handOver(one, '2026-04-01'), '2026-04-01')[0], '2026-06-01 $972.64');
});

for (const billingModel of MODELS) for (const interest of ['NEXT_PAYMENTS', 'NEXT_BILL', 'AT_END', 'WAIVED']) {
  for (const [who, march] of [['March 1 not paid', []], ['only $400.00 paid on March 1', [pay('M', '2026-03-01', 40000)]], ['March 1 not paid, $1,200.00 on March 12', [pay('M', '2026-03-12', 120000)]]]) {
    test(`${billingModel}, ${interest}: ${who}, handed over on March 20`, () => {
      const one = { ...LOAN, billingModel, changes: [skip(interest)], deposits: [pay('F', '2026-02-01'), ...march] };
      same(one, handOver(one, '2026-03-20'), '2026-03-20');
    });
  }
  for (const extra of [5000, 50000, 88849, 200000]) for (const day of ['2026-03-20', '2026-04-10']) {
    test(`${billingModel}, ${interest}: ${usd(extra)} extra, handed over on ${day}`, () => {
      const one = { ...LOAN, billingModel, changes: [skip(interest)], deposits: paid(extra) };
      same(one, handOver(one, day), day);
    });
  }
  test(`${billingModel}, ${interest}: handed over twice, on March 20 and April 10`, () => {
    const one = { ...LOAN, billingModel, changes: [skip(interest)], deposits: paid(100000) };
    same(one, handOver(handOver(one, '2026-03-20'), '2026-04-10'), '2026-04-10');
  });
  test(`${billingModel}, ${interest}: April and May skipped, handed over on March 20 or April 1`, () => {
    for (const second of ['NEXT_PAYMENTS', 'NEXT_BILL', 'AT_END', 'WAIVED']) for (const day of ['2026-03-20', '2026-04-01']) {
      const one = { ...LOAN, billingModel, changes: [skip(interest), skip(second, '2026-05-01', 'S2')], deposits: paid(0).slice(0, 2) };
      same(one, handOver(one, day), day);
    }
  });
  test(`${billingModel}, ${interest}: April and June skipped, $1,000.00 extra`, () => {
    const one = { ...LOAN, billingModel, changes: [skip(interest), skip(interest, '2026-06-01', 'S2')], deposits: paid(100000) };
    same(one, handOver(one, '2026-03-20'), '2026-03-20');
  });
}
