// $10,000.00 at 12% for 12 months from January 1, 2026, ACTUAL_365, $888.49 a month. A new servicer takes over on April 20:
// its first run gets `opening: report.closingSnapshot` and the payments after April 20. The numbers have to stay the same.
// 1. earlyInstallments: 'ON_DUE_DATE'. February, March and April are paid on time. The money for May comes on April 15 and is held.
//    May 1: 30 days on $7,606.97 = $75.03 interest, $813.46 principal, $6,793.51 left. May 10: 9 days on that = $20.10. Payoff $6,813.61, 0 days late.
// 2. originationFeeCents: 30_000 ($300.00). Paid off on April 20, the borrower gets back
//    PRO_RATA_TIME: 256 of 365 days = $210.41.  RULE_OF_78: 9 of 12 bills are left, (9 * 10) / (12 * 13) of $300.00 = $173.08.
// All loans made up.  Run:  node --test a-hand-over-keeps-held-money-and-the-fee-refund.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const BASE = (billingModel, more) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88_849,
  billingModel, convention: 'ACTUAL_365', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', ...more });
const pay = (day) => ({ id: `P-${day}`, effectiveDate: day, amountCents: 88_849 });
const THREE = ['2026-02-01', '2026-03-01', '2026-04-01'].map(pay);
const HANDED_OVER = '2026-04-20';

function run(input) {
  const report = tp.evaluateServicingLoan(input);
  const certificate = tp.certifyServicingLoan(input);
  assert.equal(certificate.status, 'CERTIFIED', JSON.stringify(certificate.invariants?.filter((i) => !i.passed)));
  return report;
}
/** The same loan with one hand-over after the other on `days`; every new servicer gets the state and the payments since then. */
function handedOver(loan, deposits, days, snapshotDate) {
  let opening, from = '';
  for (const day of [...days, snapshotDate]) {
    const input = { ...loan, snapshotDate: day, deposits: deposits.filter((d) => d.effectiveDate > from && d.effectiveDate <= day), ...(opening && { opening }) };
    const report = run(input);
    if (day === snapshotDate) return report;
    opening = JSON.parse(JSON.stringify(report.closingSnapshot));
    from = day;
  }
}
const look = (r) => ({ payoff: r.summary.payoffQuoteCents, principal: r.summary.remainingPrincipalCents, held: r.summary.heldEarlyPaymentsCents, daysLate: r.highlights.daysPastDue, may: r.bills.find((b) => b.dueDate === '2026-05-01')?.status });

for (const model of MODELS) {
  const loan = BASE(model, { earlyInstallments: 'ON_DUE_DATE' });
  const deposits = [...THREE, pay('2026-04-15')];

  test(`${model}: money that is held on the day of the hand-over pays the May bill`, () => {
    if (model === 'DAILY_SIMPLE_INTEREST') assert.deepEqual(look(run({ ...loan, snapshotDate: '2026-05-10', deposits })), { payoff: 681_361, principal: 679_351, held: 0, daysLate: 0, may: 'PAID' }, 'one run, by hand');
    for (const day of [HANDED_OVER, '2026-04-30', '2026-05-01', '2026-05-10']) assert.deepEqual(look(handedOver(loan, deposits, [HANDED_OVER], day)), look(run({ ...loan, snapshotDate: day, deposits })), `on ${day}`);
  });

  test(`${model}: the same after a second hand-over while the money is still held`, () => {
    assert.deepEqual(look(handedOver(loan, deposits, [HANDED_OVER, '2026-04-25'], '2026-05-10')), look(run({ ...loan, snapshotDate: '2026-05-10', deposits })));
  });

  test(`control: ${model}, a servicer that enters the held payment again under its id counts it once`, () => {
    const opening = run({ ...loan, snapshotDate: HANDED_OVER, deposits }).closingSnapshot;
    assert.deepEqual(look(run({ ...loan, snapshotDate: '2026-05-10', opening, deposits: [pay('2026-04-15')] })), look(run({ ...loan, snapshotDate: '2026-05-10', deposits })));
  });

  test(`control: ${model}, the hand-over after the due date, when the money is no longer held`, () => {
    assert.deepEqual(look(handedOver(loan, deposits, ['2026-05-05'], '2026-05-10')), { ...look(run({ ...loan, snapshotDate: '2026-05-10', deposits })), may: undefined });
  });

  for (const [method, back] of [['PRO_RATA_TIME', 21_041], ['RULE_OF_78', 17_308]]) {
    const withFee = BASE(model, { originationFeeCents: 30_000, originationFeeRebateMethod: method });
    const all = [...THREE, pay('2026-05-01'), pay('2026-06-01')];
    const refund = (r) => ({ refund: r.summary.originationFeeRebateCents, payoff: r.summary.payoffQuoteCents });

    test(`${model}, ${method}: the refund of the $300.00 fee goes by the whole loan, before and after the hand-over`, () => {
      assert.equal(refund(run({ ...withFee, snapshotDate: HANDED_OVER, deposits: THREE })).refund, back, 'one run, by hand');
      for (const day of [HANDED_OVER, '2026-05-10', '2026-06-15', '2026-12-20']) {
        const whole = refund(run({ ...withFee, snapshotDate: day, deposits: all.filter((d) => d.effectiveDate <= day) }));
        assert.deepEqual(refund(handedOver(withFee, all, [HANDED_OVER], day)), whole, `one hand-over, on ${day}`);
        if (day > '2026-06-01') assert.deepEqual(refund(handedOver(withFee, all, [HANDED_OVER, '2026-06-01'], day)), whole, `two hand-overs, on ${day}`);
      }
    });
  }
}
