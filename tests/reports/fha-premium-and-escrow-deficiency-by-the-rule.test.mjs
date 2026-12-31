// 1. FHA mortgage insurance. HUD's own example ("Monthly (Periodic) Mortgage Insurance Premium Calculation",
//    https://www.hud.gov/hud-partners/housing-premium-calculation): $106,605.00 at 7.5%, 360 months, 0.5% a year. The 12 months of the first
//    year start with $106,605.00, $106,525.88, ... $105,706.98: together $1,273,927.85, on average $106,160.65. Times 0.5% = $530.80 a year,
//    a twelfth is $44.23 a month. (24 CFR 203.284(g): "the average outstanding principal obligation of the mortgage for the first year ...")
// 2. Escrow. 12 CFR 1024.17(b): "Deficiency is the amount of a negative balance in an escrow account."
//    Taxes of $3,000.00 in May and November, insurance of $1,200.00 in August. With $500.00 in the account nothing is below zero.
// All loans made up, except HUD's example.  Run:  node --test fha-premium-and-escrow-deficiency-by-the-rule.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const round = (x) => Math.floor(x + 0.5 + 1e-9);
const FHA = (more) => ({ startDate: '2026-01-01', originalPropertyValueCents: 11_000_000, originalLoanAmountCents: 10_660_500, annualRatePct: 7.5, termMonths: 360, pmiAnnualRateBps: 50, pmiType: 'FHA_MIP', ...more });
const HUD_BALANCES = [10_660_500, 10_652_588, 10_644_627, 10_636_616, 10_628_555, 10_620_443, 10_612_281, 10_604_068, 10_595_803, 10_587_487, 10_579_119, 10_570_698];
/** The premium of a loan year from the balances its months start with, as on HUD's page. */
const byHand = (periods, year, bps) => {
  const months = periods.slice((year - 1) * 12, year * 12);
  const average = months.reduce((sum, m) => sum + m.openingBalanceCents, 0) / months.length;
  return round(round((average * bps) / 10_000) / 12);
};

test("HUD's example: the 12 balances of the first year, and $44.23 a month", () => {
  const { periods } = tp.evaluatePmiSchedule(FHA());
  assert.deepEqual(periods.slice(0, 12).map((p) => p.openingBalanceCents), HUD_BALANCES);
  assert.equal(byHand(periods, 1, 50), 4_423, 'by hand');
  assert.deepEqual([...new Set(periods.slice(0, 12).map((p) => p.monthlyPmiCents))], [4_423]);
});

test('$386,000.00 at 6.5%, 0.55% a year: the average balance of the year in all 30 years', () => {
  const report = tp.evaluatePmiSchedule(FHA({ originalPropertyValueCents: 40_000_000, originalLoanAmountCents: 38_600_000, annualRatePct: 6.5, pmiAnnualRateBps: 55 }));
  const asked = Array.from({ length: 30 }, (_, i) => report.periods[i * 12].monthlyPmiCents);
  const expected = Array.from({ length: 30 }, (_, i) => byHand(report.periods, i + 1, 55));
  assert.deepEqual([expected[0], expected[29]], [17_602, 709], 'by hand, the first and the last year');
  assert.deepEqual(asked, expected);
  assert.equal(report.totalPmiPaidCents, expected.reduce((a, b) => a + 12 * b, 0));
});

test('control: with 90% or less borrowed the FHA premium stops after 11 years; the premium of a conventional loan is level', () => {
  const fha = tp.evaluatePmiSchedule(FHA({ originalPropertyValueCents: 40_000_000, originalLoanAmountCents: 36_000_000 }));
  assert.deepEqual([fha.periods[131].monthlyPmiCents > 0, fha.periods[132].monthlyPmiCents], [true, 0]);
  const conventional = tp.evaluatePmiSchedule(FHA({ originalPropertyValueCents: 40_000_000, originalLoanAmountCents: 36_000_000, pmiType: 'BORROWER_PAID_CONVENTIONAL' }));
  assert.deepEqual([...new Set(conventional.periods.filter((p) => p.pmiActive).map((p) => p.monthlyPmiCents))], [15_000]);
});

const ESCROW = (startingBalanceCents) => ({ startingBalanceCents, disbursements: [{ month: 5, amountCents: 300_000 }, { month: 8, amountCents: 120_000 }, { month: 11, amountCents: 300_000 }] });
for (const [balance, words, deficiency] of [[50_000, '$500.00 in the account: no deficiency', 0], [0, 'an empty account: no deficiency', 0], [-50_000, 'the servicer has advanced $500.00: a deficiency of $500.00', 50_000]]) {
  test(`escrow, ${words}`, () => assert.equal(tp.analyzeRespaEscrow(ESCROW(balance)).deficiencyCents, deficiency));
}

test('control: shortage, surplus and the new payment stay as they are', () => {
  const look = (balance) => { const r = tp.analyzeRespaEscrow(ESCROW(balance)); return [r.requiredStartingBalanceCents, r.shortageCents, r.surplusCents, r.recommendedMonthlyPaymentCents]; };
  assert.deepEqual([look(-50_000), look(0), look(50_000), look(250_000)], [[180_000, 230_000, 0, 79_167], [180_000, 180_000, 0, 75_000], [180_000, 130_000, 0, 70_833], [180_000, 0, 70_000, 60_000]]);
  assert.equal(tp.certifyMortgageServicing({ escrow: ESCROW(50_000), pmi: FHA() }).status, 'CERTIFIED');
});
