// MONTHLY_ON_BALANCE, partialMonths WHOLE: which principal a payment lowers a month's interest with must not depend on where FEES stand
// in the payment order when the loan has no fee, nor on whether the money comes as one payment or two on the same day (#149, #211, ADR 0009).
// $12,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, ROUND_HALF_UP, $1,066.19 a month. February's bill is paid late.
// All loans made up.
// Run:  node --test one-payment-or-two-with-fees-after-interest.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const P = 106_619, usd = (c) => `$${(c / 100).toFixed(2)}`;
const LOAN = (o) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_200_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE',
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', ...o });
const ORDER = (...customWaterfall) => ({ allocationStrategy: 'CUSTOM_ORDER', customWaterfall });
const FIFO = { allocationStrategy: 'FIFO' }, FIP = ORDER('FEES', 'INTEREST', 'PRINCIPAL'), IFP = ORDER('INTEREST', 'FEES', 'PRINCIPAL'), IPF = ORDER('INTEREST', 'PRINCIPAL', 'FEES');
/** What is owed on the day of the payment(s). The certificate must hold. */
function payoff(loan, day, ...cents) {
  const input = { ...loan, snapshotDate: day, deposits: cents.map((amountCents, i) => ({ id: `P${i + 1}`, effectiveDate: day, amountCents })) };
  const r = tp.evaluateServicingLoan(input), c = tp.certifyServicingLoan(input);
  assert.equal(c.status, 'CERTIFIED', c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '));
  return usd(r.summary.payoffQuoteCents);
}

// Fail on 0.25.0 (0.24.0 and 0.22.0 fail them too)

test('no fee on the loan: one payment on February 20, or on another day, leaves the same payoff in every order', () => {
  const rows = [['2026-02-20', P + 5_000, '$11114.35'], ['2026-02-20', 2 * P, '$10098.16'], ['2026-02-20', 2 * P + 5_000, '$10048.16'], ['2026-03-20', 3 * P, '$9142.51'], ['2026-02-14', P + 5_000, '$11114.35']];
  for (const [day, cents, owed] of rows) {
    assert.equal(payoff(LOAN(FIFO), day, cents), owed, `FIFO ${day} ${usd(cents)}`);
    for (const order of [FIP, IFP, IPF]) assert.equal(payoff(LOAN(order), day, cents), owed, `${order.customWaterfall.join(', ')}: ${usd(cents)} on ${day}`);
  }
});

test('one payment of $1,116.19 or two ($1,066.19 and $50.00) on February 20: the same payoff in every order', () => {
  for (const order of [FIFO, FIP, IFP, IPF]) assert.equal(payoff(LOAN(order), '2026-02-20', P + 5_000), payoff(LOAN(order), '2026-02-20', P, 5_000), JSON.stringify(order));
});

test('200 random loans without a fee: INTEREST, FEES, PRINCIPAL and INTEREST, PRINCIPAL, FEES give the payoff of FIFO', () => {
  let s = 25; const rnd = () => { s = (s * 1_103_515_245 + 12_345) % 2_147_483_648; return s / 2_147_483_648; }, pick = (a) => a[Math.floor(rnd() * a.length)];
  const wrong = [];
  for (let i = 0; i < 200; i++) {
    const loan = { principalCents: 100_000 * (3 + Math.floor(rnd() * 25)), annualRatePct: pick([6, 9.99, 12, 18, 24]), termMonths: pick([12, 24, 36]), convention: pick(['THIRTY_360', 'ACTUAL_365', 'ACTUAL_ACTUAL_ICMA']) };
    const bill = tp.evaluateServicingLoan({ ...LOAN({ ...loan, ...FIFO }), snapshotDate: '2026-01-01' }).bills[0].totalDueCents, day = `2026-0${2 + Math.floor(rnd() * 3)}-${10 + Math.floor(rnd() * 18)}`, cents = Math.round(bill * (0.5 + 2.5 * rnd()));
    const owed = [FIFO, IFP, IPF].map((order) => payoff(LOAN({ ...loan, ...order }), day, cents));
    if (owed[1] !== owed[0] || owed[2] !== owed[0]) wrong.push(`${usd(loan.principalCents)} at ${loan.annualRatePct}%, ${loan.termMonths} months, ${loan.convention}, ${usd(cents)} on ${day}: ${owed.join(' / ')}`);
  }
  assert.equal(wrong.length, 0, `${wrong.length} of 200 loans differ, the first: ${wrong[0]}`);
});

// Pass on 0.25.0, and must keep passing

test('the bill is paid on its due day: every order gives the same payoff', () => {
  for (const order of [FIFO, FIP, IFP, IPF]) assert.equal(payoff(LOAN(order), '2026-03-01', 2 * P), '$10107.62', JSON.stringify(order));
});

test('principal before interest stays its own order', () => {
  // the whole bill goes to principal first, so more interest is still open
  assert.notEqual(payoff(LOAN(ORDER('PRINCIPAL', 'INTEREST', 'FEES')), '2026-02-20', 2 * P), payoff(LOAN(FIFO), '2026-02-20', 2 * P));
});

test('a $25.00 fee is open: an order with FEES before PRINCIPAL pays it, one with FEES last does not', () => {
  const fee = { fees: [{ id: 'F', effectiveDate: '2026-02-10', amountCents: 2_500, kind: 'OTHER' }] };
  const feesOwed = (order) => tp.evaluateServicingLoan({ ...LOAN({ ...order, ...fee }), snapshotDate: '2026-02-20', deposits: [{ id: 'P1', effectiveDate: '2026-02-20', amountCents: P + 2_500 }] }).closingSnapshot.unpaidFeesCents;
  assert.deepEqual([FIFO, FIP, IFP, IPF].map(feesOwed), [0, 0, 0, 2_500]);
});
