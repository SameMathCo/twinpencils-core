// A new agreement (MODIFY) with a new rate that starts later: before its day, nothing of it may show in the bills.
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const loan = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
  deposits: [{ id: 'feb', effectiveDate: '2026-02-01', amountCents: 88849 }, { id: 'mar', effectiveDate: '2026-03-01', amountCents: 88849 }],
};
// Signed in March, starts on April 10: 6% instead of 12%, 10 payments from May 1.
const agreement = { type: 'MODIFY', id: 'new-terms', effectiveDate: '2026-04-10', firstDueDate: '2026-05-01', annualRatePct: 6, payments: 10 };
const bills = input => tp.evaluateServicingLoan(input).bills.map(b => [b.dueDate, b.totalDueCents]);

for (const billingModel of MODELS) {
  const seen = { ...loan, billingModel, snapshotDate: '2026-03-15' }, withIt = { ...seen, changes: [agreement] };

  test(`${billingModel}: on March 15 the bills are the ones of the old agreement, the last one $888.47`, () => {
    assert.deepEqual(bills(seen).at(-1), ['2027-01-01', 88847]);
    assert.deepEqual(bills(withIt), bills(seen));
  });
  test(`${billingModel}: on March 15 the certificate passes`, () => {
    const c = tp.certifyServicingLoan(withIt);
    assert.equal(c.status, 'CERTIFIED', c.invariants.filter(i => !i.passed).map(i => `${i.id}: ${i.detail}`).join('\n'));
  });
  test(`${billingModel}: the same with a new payment, and seen the day before it starts`, () => {
    const april = { id: 'apr', effectiveDate: '2026-04-01', amountCents: 88849 };
    const dayBefore = { ...seen, snapshotDate: '2026-04-09', deposits: [...loan.deposits, april] }, changes = [{ ...agreement, paymentCents: 80000 }];
    assert.deepEqual(bills({ ...dayBefore, changes }), bills(dayBefore));
    assert.equal(tp.certifyServicingLoan({ ...dayBefore, changes }).status, 'CERTIFIED');
  });
  // These two pass today and have to stay that way.
  test(`${billingModel}: from April 10 on, the new agreement counts: 10 even bills from May 1`, () => {
    const april = { id: 'apr', effectiveDate: '2026-04-01', amountCents: 88849 };
    const list = bills({ ...withIt, snapshotDate: '2026-04-10', deposits: [...loan.deposits, april] }).filter(([day]) => day > '2026-04-10');
    const pays = list[0][1]; // $783.33 in DAILY. The other two are $1.16 and $2.33 lower today, because they lose the nine days of April (#170).
    assert.equal(list.length, 10);
    assert.ok(pays >= 78000 && pays <= 78400, `first bill ${pays}`);
    assert.deepEqual(list.slice(0, 9).map(([, cents]) => cents), Array(9).fill(pays));
    assert.ok(Math.abs(list[9][1] - pays) <= 5, `last bill ${list[9][1]}`);
  });
  test(`${billingModel}: a new agreement without a new rate doesn't show early either`, () => {
    const { annualRatePct, ...sameRate } = agreement;
    assert.deepEqual(bills({ ...seen, changes: [sameRate] }), bills(seen));
  });
}

test('100 random loans per model: nothing shows before the agreement starts, and the certificate passes', () => {
  let s = 7;
  const rnd = (a, b) => { s = (s * 48271) % 2147483647; return a + (s % (b - a + 1)); };
  const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
  const wrong = [];
  for (const billingModel of MODELS) for (let i = 0; i < 100; i++) {
    const plain = { ...loan, billingModel, principalCents: rnd(20, 300) * 10000, annualRatePct: rnd(600, 2400) / 100, termMonths: rnd(9, 24), deposits: [], snapshotDate: '2026-01-01' };
    delete plain.contractPaymentCents;
    const plan = tp.evaluateServicingLoan(plain), due = plan.bills.map(b => b.dueDate), paid = rnd(1, 4);
    const seen = plus(due[paid - 1], rnd(0, 27));
    const now = { ...plain, snapshotDate: seen, contractPaymentCents: plan.summary.regularPaymentCents, deposits: due.slice(0, paid).map((effectiveDate, k) => ({ id: `p${k}`, effectiveDate, amountCents: plan.bills[k].totalDueCents })) };
    const change = { type: 'MODIFY', id: 'c', effectiveDate: plus(seen, rnd(1, 60)), firstDueDate: due[paid + 3], annualRatePct: rnd(300, 1200) / 100, payments: rnd(6, 24) };
    const a = bills({ ...now, changes: [change] }), b = bills(now);
    if (JSON.stringify(a) !== JSON.stringify(b)) wrong.push(`${billingModel} ${i}: last bill ${a.at(-1)} instead of ${b.at(-1)}`);
    else if (tp.certifyServicingLoan({ ...now, changes: [change] }).status !== 'CERTIFIED') wrong.push(`${billingModel} ${i}: certificate`);
  }
  assert.equal(wrong.length, 0, `${wrong.length} of 300, first: ${wrong.slice(0, 3).join('; ')}`);
});
