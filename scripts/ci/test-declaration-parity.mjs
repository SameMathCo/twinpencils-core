#!/usr/bin/env node
// CI/offline gate: Exhaustive TypeScript declaration <-> runtime WASM <-> JSON Schema parity test.
// Node 20+ compatible. Read-only (writes nothing).
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    if (argv[i].startsWith('--') && i + 1 < argv.length) {
      out[argv[i].slice(2)] = argv[++i];
    }
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
const npmCoreDir = args['npm-core'] ? path.resolve(args['npm-core']) : null;
const npmSpecsDir = args['npm-specs'] ? path.resolve(args['npm-specs']) : null;
assert(
  npmCoreDir && npmSpecsDir,
  'Usage: node scripts/ci/test-declaration-parity.mjs --npm-core <dir> --npm-specs <dir>',
);

const dtsPath = path.join(npmCoreDir, 'index.d.ts');
const dts = fs.readFileSync(dtsPath, 'utf8');

function parseInterfaces(src) {
  const map = {};
  const re = /export interface (\w+)(?: extends (\w+))?\s*\{([\s\S]*?)\n\}/g;
  for (const m of src.matchAll(re)) {
    const [, name, parent, body] = m;
    const fields = {};
    for (const line of body.split('\n')) {
      const fm = line.match(/^\s*(?:readonly\s+)?(\w+)(\??):\s*(.+?);?\s*$/);
      if (fm) fields[fm[1]] = { optional: fm[2] === '?', type: fm[3] };
    }
    map[name] = { parent, fields };
  }
  for (const info of Object.values(map)) {
    if (info.parent && map[info.parent]) {
      info.fields = { ...map[info.parent].fields, ...info.fields };
    }
  }
  return map;
}

function parseUnionObjectBranches(src, typeName) {
  const startIdx = src.indexOf(`export type ${typeName} =`);
  assert.ok(startIdx !== -1, `Missing type ${typeName} in index.d.ts`);
  const nextExport = src.indexOf('\nexport ', startIdx + 1);
  const block = nextExport === -1 ? src.slice(startIdx) : src.slice(startIdx, nextExport);

  const branches = [];
  let i = block.indexOf('=');
  while (i < block.length) {
    const open = block.indexOf('{', i);
    if (open === -1) break;
    let depth = 0;
    let close = open;
    for (; close < block.length; close++) {
      if (block[close] === '{') depth++;
      else if (block[close] === '}') {
        depth--;
        if (depth === 0) break;
      }
    }
    const body = block.slice(open + 1, close);
    const fields = {};
    let nest = 0;
    for (const line of body.split('\n')) {
      if (nest === 0) {
        const fm = line.match(/^\s*(?:readonly\s+)?(\w+)(\??):\s*(.+?);?\s*$/);
        if (fm) fields[fm[1]] = { optional: fm[2] === '?', type: fm[3] };
      }
      for (const ch of line) {
        if (ch === '{') nest++;
        else if (ch === '}') nest--;
      }
    }
    branches.push(fields);
    i = close + 1;
  }
  return branches;
}

function assertObjectMatchesFields(obj, fields, label) {
  assert.equal(typeof obj, 'object', `${label}: expected object`);
  assert.notEqual(obj, null, `${label}: expected non-null object`);
  const actualKeys = Object.keys(obj);
  const declaredKeys = Object.keys(fields);
  const extra = actualKeys.filter((k) => !(k in fields));
  const missing = declaredKeys.filter((k) => !fields[k].optional && !(k in obj));
  assert.deepEqual(extra, [], `${label}: runtime emitted undeclared key(s): ${extra.join(', ')}`);
  assert.deepEqual(missing, [], `${label}: runtime missing required declared key(s): ${missing.join(', ')}`);
}

const ifaces = parseInterfaces(dts);
const txResultBranches = parseUnionObjectBranches(dts, 'TransactionLogResult');
const feeResultBranches = parseUnionObjectBranches(dts, 'FeeLedgerResult');
assert.equal(txResultBranches.length, 2, 'TransactionLogResult must have 2 union branches');
assert.equal(feeResultBranches.length, 2, 'FeeLedgerResult must have 2 union branches');

const txFailureFields = txResultBranches.find((b) => 'code' in b);
const txSuccessFields = txResultBranches.find((b) => 'schedule' in b);
const feeFailureFields = feeResultBranches.find((b) => 'code' in b);
const feeSuccessFields = feeResultBranches.find((b) => 'steps' in b);

assert.equal(dts.includes('recastPaymentCents'), false, 'Stale field recastPaymentCents must not appear in index.d.ts');
assert.equal(dts.includes('appliedCount'), false, 'Stale field appliedCount must not appear in index.d.ts');
assert.ok('regularPaymentCents' in ifaces.TransactionLogChange.fields);
assert.ok('originalPaymentCents' in txSuccessFields);

const fmReqSchema = JSON.parse(fs.readFileSync(path.join(npmSpecsDir, 'contracts/fixed-monthly/v1/request.schema.json'), 'utf8'));
const fmResSchema = JSON.parse(fs.readFileSync(path.join(npmSpecsDir, 'contracts/fixed-monthly/v1/response.schema.json'), 'utf8'));
const vrSchema = JSON.parse(fs.readFileSync(path.join(npmSpecsDir, 'contracts/validation-result/v1/result.schema.json'), 'utf8'));

assert.deepEqual(Object.keys(ifaces.FixedMonthlyInput.fields).sort(), Object.keys(fmReqSchema.properties).sort());
assert.deepEqual(Object.keys(ifaces.FixedMonthlySchedule.fields).sort(), Object.keys(fmResSchema.oneOf[0].properties).sort());
assert.deepEqual(Object.keys(ifaces.FixedMonthlyPeriod.fields).sort(), Object.keys(fmResSchema.oneOf[0].properties.schedule.items.properties).sort());
assert.deepEqual(Object.keys(ifaces.FixedMonthlyError.fields).sort(), Object.keys(fmResSchema.oneOf[1].properties).sort());
assert.deepEqual(Object.keys(txSuccessFields).sort(), Object.keys(vrSchema.oneOf[0].properties).sort());
assert.deepEqual(Object.keys(txFailureFields).sort(), Object.keys(vrSchema.oneOf[1].properties).sort());
assert.deepEqual(Object.keys(ifaces.TransactionLogChange.fields).sort(), Object.keys(vrSchema.definitions.change.properties).sort());
assert.deepEqual(Object.keys(ifaces.TransactionLogRow.fields).sort(), Object.keys(vrSchema.definitions.row.properties).sort());

const core = await import(pathToFileURL(path.join(npmCoreDir, 'index.mjs')).href);
await core.init();

const testedFunctions = new Set();
assert.equal(typeof core.coreVersion(), 'string');
testedFunctions.add('coreVersion');

for (const rel of ['contracts/fixed-monthly/v1/examples.json', 'contracts/fixed-monthly/v1/errors.json']) {
  for (const v of JSON.parse(fs.readFileSync(path.join(npmSpecsDir, rel), 'utf8'))) {
    const out = core.calculateFixedMonthly(v.input);
    if (out.ok) {
      assertObjectMatchesFields(out, ifaces.FixedMonthlySchedule.fields, `calculateFixedMonthly(${v.name})`);
      for (const row of out.schedule) {
        assertObjectMatchesFields(row, ifaces.FixedMonthlyPeriod.fields, `calculateFixedMonthly(${v.name}).schedule[]`);
      }
    } else {
      assertObjectMatchesFields(out, ifaces.FixedMonthlyError.fields, `calculateFixedMonthly(${v.name})`);
    }
  }
}
testedFunctions.add('calculateFixedMonthly');

const sched = core.calculateLoanSchedule('2025-01-01', 1_200_000, 1200, 12);
assertObjectMatchesFields(sched, ifaces.FixedMonthlySchedule.fields, 'calculateLoanSchedule');
assertObjectMatchesFields(sched.schedule[0], ifaces.FixedMonthlyPeriod.fields, 'calculateLoanSchedule.schedule[0]');
testedFunctions.add('calculateLoanSchedule');

const rules = JSON.parse(fs.readFileSync(path.join(npmSpecsDir, 'products/fixed-installment/v1/rules.json'), 'utf8'));
const inputsDir = path.join(npmSpecsDir, 'reference-data/installments/v1/inputs');
let sawChange = false;
let sawFailure = false;
for (const f of fs.readdirSync(inputsDir).filter((x) => x.endsWith('.json')).sort()) {
  const res = core.validateTransactionLog(JSON.parse(fs.readFileSync(path.join(inputsDir, f), 'utf8')), rules);
  if (res.status === 'CALCULATED') {
    assertObjectMatchesFields(res, txSuccessFields, `validateTransactionLog(${f})`);
    if (res.change !== null) {
      sawChange = true;
      assertObjectMatchesFields(res.change, ifaces.TransactionLogChange.fields, `validateTransactionLog(${f}).change`);
    }
    for (const row of res.schedule) {
      assertObjectMatchesFields(row, ifaces.TransactionLogRow.fields, `validateTransactionLog(${f}).schedule[]`);
    }
  } else {
    sawFailure = true;
    assertObjectMatchesFields(res, txFailureFields, `validateTransactionLog(${f})`);
  }
}
assert.ok(sawChange && sawFailure);
testedFunctions.add('validateTransactionLog');

const sampleCase = {
  loan: {
    id: 'L1',
    loanAmount: 1000,
    annualInterestRate: 0.12,
    term: 3,
    startDate: '2024-01-01',
    payments: [{ id: 'P1', date: '2024-02-01', amount: 340.02 }],
  },
  reported: { P1: { interest: 10, fees: 0, principal: 330.02, balance: 669.98 } },
};
const vLoan = core.verifyLoan(sampleCase, '2024-02-01');
assertObjectMatchesFields(vLoan, ifaces.VerifiedLoan.fields, 'verifyLoan');
assertObjectMatchesFields(vLoan.rows[0], ifaces.VerifiedPaymentRow.fields, 'verifyLoan.rows[0]');
assertObjectMatchesFields(vLoan.endingBalance, ifaces.FieldComparison.fields, 'verifyLoan.endingBalance');
testedFunctions.add('verifyLoan');

const vPort = core.verifyPortfolio([sampleCase], '2024-02-01');
assertObjectMatchesFields(vPort, ifaces.PortfolioReport.fields, 'verifyPortfolio');
assertObjectMatchesFields(vPort.totals, ifaces.DashboardTotals.fields, 'verifyPortfolio.totals');
testedFunctions.add('verifyPortfolio');

const expLoan = core.explainLoanDifferences(sampleCase, '2024-02-01');
assertObjectMatchesFields(expLoan, ifaces.LoanDifferenceExplanation.fields, 'explainLoanDifferences');
testedFunctions.add('explainLoanDifferences');

const expPort = core.explainPortfolioDifferences([sampleCase], '2024-02-01');
assertObjectMatchesFields(expPort, ifaces.PortfolioExplanationReport.fields, 'explainPortfolioDifferences');
testedFunctions.add('explainPortfolioDifferences');

const feeInput = {
  version: 'fee-ledger.v1',
  loanId: 'FEE-1',
  asOf: '2025-03-01',
  contract: {
    startDate: '2025-01-01',
    principalCents: 100_000,
    annualRateBps: 1200,
    termMonths: 3,
    waterfall: 'INTEREST_FEES_PRINCIPAL',
    feeRules: core.BUILT_IN_FEE_CATALOG,
  },
  events: [
    { id: 'E1', sequence: 1, effectiveDate: '2025-02-20', period: 1, type: 'fee_assess', feeCode: 'LATE_FEE', amountCents: 1500 },
    { id: 'E2', sequence: 2, effectiveDate: '2025-02-21', period: 1, type: 'payment', amountCents: 35_502 },
  ],
};
const feeOk = core.replayFeeLedger(feeInput);
assert.equal(feeOk.status, 'CALCULATED');
assertObjectMatchesFields(feeOk, feeSuccessFields, 'replayFeeLedger(ok)');
assertObjectMatchesFields(feeOk.steps[0], ifaces.FeeLedgerStep.fields, 'replayFeeLedger.steps[0]');
assertObjectMatchesFields(feeOk.fees[0], ifaces.FeeInstance.fields, 'replayFeeLedger.fees[0]');
assertObjectMatchesFields(feeOk.retroactiveAudit, ifaces.RetroactiveInterestAudit.fields, 'replayFeeLedger.retroactiveAudit');
const feeFail = core.replayFeeLedger({ ...feeInput, version: 'fee-ledger.v99' });
assert.notEqual(feeFail.status, 'CALCULATED');
assertObjectMatchesFields(feeFail, feeFailureFields, 'replayFeeLedger(fail)');
testedFunctions.add('replayFeeLedger');

const feeCmp = core.compareFeeLedger(feeOk, {
  source: 'Servicer',
  reportedEndingPrincipalCents: feeOk.totals.endingPrincipalCents,
  reportedTotalInterestCents: feeOk.totals.netInterestCents,
  reportedNetFeesCents: feeOk.totals.paidFeesCents,
  reportedInterestAdjustCents: feeOk.totals.interestAdjustedCents,
});
assertObjectMatchesFields(feeCmp, ifaces.FeeComparisonVerdict.fields, 'compareFeeLedger');
testedFunctions.add('compareFeeLedger');

const calCmp = core.compareCalendars('2024-01-01', '2024-02-01', 100_000, 1200, 'ROUND_HALF_EVEN');
assertObjectMatchesFields(calCmp, ifaces.CalendarComparisonReport.fields, 'compareCalendars');
assertObjectMatchesFields(calCmp.rows[0], ifaces.CalendarComparisonRow.fields, 'compareCalendars.rows[0]');
testedFunctions.add('compareCalendars');

const calAdd = core.checkCalendarAdditivity('2024-01-01', '2024-01-15', '2024-02-01');
assertObjectMatchesFields(calAdd, ifaces.CalendarAdditivityReport.fields, 'checkCalendarAdditivity');
assertObjectMatchesFields(calAdd.rows[0], ifaces.AdditivityRow.fields, 'checkCalendarAdditivity.rows[0]');
testedFunctions.add('checkCalendarAdditivity');

const payoff = core.calculatePayoffQuote(3_660_000, 1000, '2024-01-01', '2024-02-01', 'ACTUAL_ACTUAL', 'ROUND_HALF_EVEN', 2500);
assertObjectMatchesFields(payoff, ifaces.PayoffQuoteReport.fields, 'calculatePayoffQuote');
testedFunctions.add('calculatePayoffQuote');

const rndCmp = core.compareRoundingModes('2.505', 2);
assertObjectMatchesFields(rndCmp, ifaces.RoundingComparisonReport.fields, 'compareRoundingModes');
assertObjectMatchesFields(rndCmp.rows[0], ifaces.RoundingComparisonRow.fields, 'compareRoundingModes.rows[0]');
testedFunctions.add('compareRoundingModes');

const rndSim = core.simulateRoundingLifecycle({
  principalCents: 100_000,
  annualRateBps: 777,
  termMonths: 6,
  mode: 'ROUND_HALF_EVEN',
  residuePolicy: 'SWALLOWED',
});
assertObjectMatchesFields(rndSim, ifaces.RoundingSimulationReport.fields, 'simulateRoundingLifecycle');
assertObjectMatchesFields(rndSim.periods[0], ifaces.RoundingSimulationPeriod.fields, 'simulateRoundingLifecycle.periods[0]');
testedFunctions.add('simulateRoundingLifecycle');

const rndInf = core.inferRoundingPolicy(100_000, 777, 6, rndSim.periods.map((p) => p.billedInterestCents));
assertObjectMatchesFields(rndInf, ifaces.RoundingForensicsReport.fields, 'inferRoundingPolicy');
assertObjectMatchesFields(rndInf.exactMatches[0], ifaces.ForensicsCandidate.fields, 'inferRoundingPolicy.exactMatches[0]');
testedFunctions.add('inferRoundingPolicy');

const timingIn = {
  originationDate: '2025-07-01',
  periodEndDate: '2025-08-01',
  paymentCapturedAt: '2025-07-03T18:30:00-05:00',
  principalCents: 1_000_000,
  paymentAmountCents: 500_000,
  annualRateBps: 1200,
  cutoffHour: 17,
  cutoffMinute: 0,
  accrualStart: 'DAY0_INCLUSIVE_HALF_OPEN',
  ledgerTzOffsetMinutes: -300,
};
const timingOut = core.evaluatePaymentTiming(timingIn);
assertObjectMatchesFields(timingOut, ifaces.TimingEvaluationReport.fields, 'evaluatePaymentTiming');
assertObjectMatchesFields(timingOut.outcomes[0], ifaces.TimingRuleOutcome.fields, 'evaluatePaymentTiming.outcomes[0]');
assertObjectMatchesFields(timingOut.conventionMatrix[0], ifaces.AccrualConventionRow.fields, 'evaluatePaymentTiming.conventionMatrix[0]');
testedFunctions.add('evaluatePaymentTiming');

const timingInf = core.inferPaymentTiming(timingIn, timingOut.outcomes[0].totalInterestCents);
assertObjectMatchesFields(timingInf, ifaces.TimingForensicsReport.fields, 'inferPaymentTiming');
assertObjectMatchesFields(timingInf.candidates[0], ifaces.TimingForensicsCandidate.fields, 'inferPaymentTiming.candidates[0]');
testedFunctions.add('inferPaymentTiming');

const dsiOut = core.replayDsiLoan({
  startDate: '2025-01-01',
  principalCents: 1_000_000,
  annualRateBps: 1200,
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_EVEN',
  payments: [{ id: 'P1', date: '2025-02-01', amountCents: 90_000 }],
  asOf: '2025-03-01',
});
assertObjectMatchesFields(dsiOut, ifaces.DsiReport.fields, 'replayDsiLoan');
assertObjectMatchesFields(dsiOut.steps[0], ifaces.DsiStep.fields, 'replayDsiLoan.steps[0]');
testedFunctions.add('replayDsiLoan');

const dsi3 = core.evaluateDsiThreeView({
  startDate: '2025-01-01',
  asOfDate: '2025-03-01',
  principalCents: 1_000_000,
  annualRateBps: 1200,
  termMonths: 6,
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_EVEN',
  payments: [{ id: 'P1', date: '2025-02-01', amountCents: 175_000 }],
});
assertObjectMatchesFields(dsi3, ifaces.DsiReamortReport.fields, 'evaluateDsiThreeView');
assertObjectMatchesFields(dsi3.rows[0], ifaces.DsiThreeViewRow.fields, 'evaluateDsiThreeView.rows[0]');
testedFunctions.add('evaluateDsiThreeView');

const servIn = {
  id: 'SRV-1',
  name: 'Parity Check Loan',
  startDate: '2025-01-01',
  snapshotDate: '2025-03-01',
  principalCents: 1_000_000,
  annualRateBps: 1200,
  termMonths: 12,
  billingModel: 'AMORTIZED',
  allocationStrategy: 'FIFO',
  convention: 'THIRTY_360',
  roundingMode: 'ROUND_HALF_EVEN',
  deposits: [{ id: 'D1', effectiveDate: '2025-02-01', amountCents: 88_849 }],
};
const servOut = core.evaluateServicingLoan(servIn);
assert.equal('certificate' in servOut, false, 'evaluateServicingLoan omits certificate when certify is false');
assertObjectMatchesFields(servOut, ifaces.ServicingEvaluationReport.fields, 'evaluateServicingLoan');
const servCertified = core.evaluateServicingLoan({ ...servIn, certify: true });
assertObjectMatchesFields(servCertified, ifaces.ServicingEvaluationReport.fields, 'evaluateServicingLoan(certify:true)');
assertObjectMatchesFields(servCertified.certificate, ifaces.ProofCertificateV1.fields, 'evaluateServicingLoan.certificate');
assert.equal(servCertified.certificate.status, 'CERTIFIED');
assert.equal(servCertified.certificate.invariants.length, 7);
assertObjectMatchesFields(servOut.highlights, ifaces.ServicingHighlights.fields, 'evaluateServicingLoan.highlights');
assertObjectMatchesFields(servOut.summary, ifaces.ServicingSummary.fields, 'evaluateServicingLoan.summary');
assertObjectMatchesFields(servOut.tila, ifaces.TilaDisclosure.fields, 'evaluateServicingLoan.tila');
assertObjectMatchesFields(servOut.tila.paymentSchedule[0], ifaces.TilaPaymentRow.fields, 'evaluateServicingLoan.tila.paymentSchedule[0]');
assertObjectMatchesFields(servOut.bills[0], ifaces.ServicingBill.fields, 'evaluateServicingLoan.bills[0]');
assertObjectMatchesFields(servOut.bills[0].payments[0], ifaces.BillPaymentSlice.fields, 'evaluateServicingLoan.bills[0].payments[0]');
assertObjectMatchesFields(servOut.depositTraces[0], ifaces.DepositAllocationTrace.fields, 'evaluateServicingLoan.depositTraces[0]');
assertObjectMatchesFields(servOut.depositTraces[0].billAllocations[0], ifaces.DepositBillAllocation.fields, 'evaluateServicingLoan.depositTraces[0].billAllocations[0]');
assert.equal(typeof servOut.summary.lateFeeCreditCents, 'number');
assert.equal(typeof servOut.summary.payoffAccrualPrincipalCents, 'number');
assert.ok(
  servOut.summary.maturityDate === null || servOut.summary.maturityDate === undefined || typeof servOut.summary.maturityDate === 'string',
  'ServicingSummary.maturityDate must be string | null | undefined',
);
assert.equal(typeof servOut.bills[0].lateFeeCreditCents, 'number');
const servAsked = core.evaluateServicingLoan({
  ...servIn,
  amountsAsked: [
    { id: 'A1', date: '2025-02-01', amountCents: 88_849 },
    { id: 'A2', date: '2025-02-20', dueDate: '2025-03-01', amountCents: 88_849 },
  ],
});
assertObjectMatchesFields(servAsked, ifaces.ServicingEvaluationReport.fields, 'evaluateServicingLoan(amountsAsked)');
assert.equal(servAsked.amountsAsked.length, 2);
for (const row of servAsked.amountsAsked) {
  assertObjectMatchesFields(row, ifaces.ServicingAmountAskedCheck.fields, 'evaluateServicingLoan.amountsAsked[]');
}
testedFunctions.add('evaluateServicingLoan');

const servPort = core.evaluateServicingPortfolio([servIn]);
assertObjectMatchesFields(servPort, ifaces.ServicingPortfolioReport.fields, 'evaluateServicingPortfolio');
assertObjectMatchesFields(servPort.totals, ifaces.ServicingPortfolioTotals.fields, 'evaluateServicingPortfolio.totals');
testedFunctions.add('evaluateServicingPortfolio');

const meOut = core.monthEndTotals({ loan: servIn, from: '2025-02-01', through: '2025-02-28' });
assertObjectMatchesFields(meOut, ifaces.MonthEndTotalsReport.fields, 'monthEndTotals');
assertObjectMatchesFields(meOut.principal, ifaces.MonthEndBucketRollforward.fields, 'monthEndTotals.principal');
assertObjectMatchesFields(meOut.principal.activity, ifaces.MonthEndBucketActivity.fields, 'monthEndTotals.principal.activity');
testedFunctions.add('monthEndTotals');

const mePort = core.monthEndPortfolioTotals({ loans: [servIn], from: '2025-02-01', through: '2025-02-28' });
assertObjectMatchesFields(mePort, ifaces.MonthEndPortfolioTotalsReport.fields, 'monthEndPortfolioTotals');
testedFunctions.add('monthEndPortfolioTotals');

const splitOut = core.splitBetweenOwners({
  report: servOut,
  owners: [{ id: 'O1', shareBps: 6000 }, { id: 'O2', shareBps: 4000 }],
  servicingFeeAnnualBps: 100,
  servicingFeeConvention: 'THIRTY_360',
  lateFeesTo: 'SERVICER',
});
assertObjectMatchesFields(splitOut, ifaces.SplitBetweenOwnersReport.fields, 'splitBetweenOwners');
assertObjectMatchesFields(splitOut.payments[0], ifaces.OwnerSplitPaymentRow.fields, 'splitBetweenOwners.payments[0]');
assert.equal(typeof splitOut.totalServicerFeesCents, 'number');
assert.equal(typeof splitOut.payments[0].servicerFeesCents, 'number');
assertObjectMatchesFields(splitOut.payments[0].shares[0], ifaces.OwnerPaymentShare.fields, 'splitBetweenOwners.payments[0].shares[0]');
assertObjectMatchesFields(splitOut.ownerTotals[0], ifaces.OwnerTotalSummary.fields, 'splitBetweenOwners.ownerTotals[0]');
testedFunctions.add('splitBetweenOwners');

const modTermsOut = core.findModificationTerms({
  loan: servIn,
  effectiveDate: '2025-03-01',
  firstDueDate: '2025-04-01',
  targetPaymentCents: 60_000,
  minAnnualRatePct: 6,
  maxAddedPayments: 12,
});
assertObjectMatchesFields(modTermsOut, ifaces.FindModificationTermsReport.fields, 'findModificationTerms');
testedFunctions.add('findModificationTerms');

const payoffSched = core.generatePayoffSchedule(servIn, '2025-03-01', '2025-03-03');
assertObjectMatchesFields(payoffSched, ifaces.PayoffScheduleReport.fields, 'generatePayoffSchedule');
assertObjectMatchesFields(payoffSched.days[0], ifaces.PayoffScheduleDay.fields, 'generatePayoffSchedule.days[0]');
testedFunctions.add('generatePayoffSchedule');

const certOut = core.certifyServicingLoan(servIn);
assertObjectMatchesFields(certOut, ifaces.ProofCertificateV1.fields, 'certifyServicingLoan');
assert.ok(Array.isArray(certOut.skippedChecks), 'ProofCertificateV1.skippedChecks must be an array');
assert.equal(typeof certOut.closureChecked, 'boolean', 'ProofCertificateV1.closureChecked must be boolean');
assertObjectMatchesFields(certOut.invariants[0], ifaces.FormalInvariantCheck.fields, 'certifyServicingLoan.invariants[0]');
assertObjectMatchesFields(certOut.engines[0], ifaces.ProofEngineCapability.fields, 'certifyServicingLoan.engines[0]');
testedFunctions.add('certifyServicingLoan');

const cmpMethods = core.compareInterestMethods({
  loan: {
    id: 'CMP-1',
    name: 'Compare Methods',
    startDate: '2026-01-01',
    principalCents: 1_000_000,
    annualRatePct: 12,
    termMonths: 12,
    contractPaymentCents: 88_849,
    allocationStrategy: 'FIFO',
    roundingMode: 'ROUND_HALF_UP',
  },
  deposits: [
    { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
    { id: 'P2', effectiveDate: '2026-03-11', amountCents: 88_849 },
  ],
  a: { billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365' },
  b: { billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', earlyPaymentWindowDays: 3 },
  closeOn: '2026-03-20',
});
assertObjectMatchesFields(cmpMethods, ifaces.CompareInterestMethodsReport.fields, 'compareInterestMethods');
assertObjectMatchesFields(cmpMethods.payments[0], ifaces.ComparedPaymentRow.fields, 'compareInterestMethods.payments[0]');
assertObjectMatchesFields(cmpMethods.payoff, ifaces.ComparedPayoffSummary.fields, 'compareInterestMethods.payoff');
testedFunctions.add('compareInterestMethods');

// Phase A closed-end extensions
const datedAprOut = core.calculateDatedApr({
  advances: [{ date: '1978-01-10', amountCents: 100_000 }],
  payments: [{ date: '1978-02-10', amountCents: 101_000 }],
});
assertObjectMatchesFields(datedAprOut, ifaces.DatedAprReport.fields, 'calculateDatedApr');
testedFunctions.add('calculateDatedApr');

const datedAprSingleDays = core.calculateDatedApr({
  advances: [{ date: '2027-02-01', amountCents: 100_000 }],
  payments: [{ date: '2027-03-01', amountCents: 102_000 }],
  singlePaymentBasis: 'ACTUAL_DAYS',
});
assertObjectMatchesFields(datedAprSingleDays, ifaces.DatedAprReport.fields, 'calculateDatedApr(singlePaymentBasis)');
assert.equal(datedAprSingleDays.annualPercentageRatePct, 26.0714);

const periodIntOut = core.calculatePeriodInterest({
  startDate: '2027-01-10',
  endDate: '2027-03-01',
  principalCents: 1_000_000,
  annualRateBps: 1200,
  convention: 'THIRTY_360',
  oddDaysPlacement: 'BEFORE_FULL_MONTHS',
});
assertObjectMatchesFields(periodIntOut, ifaces.PeriodInterestReport.fields, 'calculatePeriodInterest');
assert.equal(periodIntOut.interestCents, 17_333);
testedFunctions.add('calculatePeriodInterest');

const rebateOut = core.calculatePrecomputedRebate({
  principalCents: 1_000_000,
  totalPrecomputedInterestCents: 100_000,
  totalMonths: 72,
  elapsedMonths: 12,
  method: 'RULE_OF_78',
});
assertObjectMatchesFields(rebateOut, ifaces.PrecomputedRebateReport.fields, 'calculatePrecomputedRebate');
assert.deepEqual(rebateOut.warnings, ['RULE_OF_78_PROHIBITED_OVER_61_MONTHS']);
testedFunctions.add('calculatePrecomputedRebate');

// Phase B mortgage servicing
const escrowIn = {
  startingBalanceCents: 60_000,
  disbursements: [
    { month: 6, amountCents: 180_000 },
    { month: 12, amountCents: 180_000 },
  ],
};
const escrowOut = core.analyzeRespaEscrow(escrowIn);
assertObjectMatchesFields(escrowOut, ifaces.RespaEscrowReport.fields, 'analyzeRespaEscrow');
assertObjectMatchesFields(escrowOut.months[0], ifaces.RespaEscrowMonthRow.fields, 'analyzeRespaEscrow.months[0]');
testedFunctions.add('analyzeRespaEscrow');

const pmiIn = {
  startDate: '2026-01-01',
  originalPropertyValueCents: 50_000_000,
  originalLoanAmountCents: 45_000_000,
  annualRateBps: 650,
  termMonths: 360,
  pmiAnnualRateBps: 50,
};
const pmiOut = core.evaluatePmiSchedule(pmiIn);
assertObjectMatchesFields(pmiOut, ifaces.PmiScheduleReport.fields, 'evaluatePmiSchedule');
assertObjectMatchesFields(pmiOut.periods[0], ifaces.PmiPeriodRow.fields, 'evaluatePmiSchedule.periods[0]');
testedFunctions.add('evaluatePmiSchedule');

const armIn = {
  startDate: '2026-01-01',
  principalCents: 40_000_000,
  termMonths: 360,
  initialAnnualRateBps: 500,
  fixedPeriods: 60,
  adjustmentIntervalPeriods: 12,
  marginBps: 275,
  indexRatesBps: [{ effectivePeriod: 61, indexBps: 900 }],
  initialCapBps: 500,
  periodicCapBps: 100,
  lifetimeCapBps: 500,
};
const armOut = core.evaluateArmSchedule(armIn);
assertObjectMatchesFields(armOut, ifaces.ArmScheduleReport.fields, 'evaluateArmSchedule');
assertObjectMatchesFields(armOut.periods[0], ifaces.ArmPeriodRow.fields, 'evaluateArmSchedule.periods[0]');
testedFunctions.add('evaluateArmSchedule');

const buydownIn = {
  startDate: '2026-01-01',
  principalCents: 40_000_000,
  termMonths: 360,
  noteAnnualRateBps: 700,
  yearlyReductionsBps: [200, 100],
};
const buydownOut = core.evaluateBuydownSchedule(buydownIn);
assertObjectMatchesFields(buydownOut, ifaces.BuydownScheduleReport.fields, 'evaluateBuydownSchedule');
assertObjectMatchesFields(buydownOut.periods[0], ifaces.BuydownPeriodRow.fields, 'evaluateBuydownSchedule.periods[0]');
testedFunctions.add('evaluateBuydownSchedule');

const mortCertOut = core.certifyMortgageServicing({
  escrow: escrowIn,
  pmi: pmiIn,
  arm: armIn,
  buydown: buydownIn,
});
assertObjectMatchesFields(mortCertOut, ifaces.MortgageCertificationReport.fields, 'certifyMortgageServicing');
assertObjectMatchesFields(mortCertOut.invariants[0], ifaces.MortgageInvariantCheck.fields, 'certifyMortgageServicing.invariants[0]');
assert.equal(mortCertOut.status, 'CERTIFIED');
testedFunctions.add('certifyMortgageServicing');

// Phase C revolving credit & HELOC
const revIn = {
  cycleStartDate: '2026-01-01',
  cycleEndDate: '2026-01-30',
  priorStatementBalanceCents: 100_000,
  priorMinPaymentDueCents: 5_000,
  buckets: [
    { id: 'purch', kind: 'PURCHASE', openingBalanceCents: 100_000, annualRateBps: 1800 },
    { id: 'cash', kind: 'CASH_ADVANCE', openingBalanceCents: 50_000, annualRateBps: 2800 },
  ],
  transactions: [{ date: '2026-01-01', kind: 'PAYMENT', amountCents: 50_000 }],
};
const revOut = core.evaluateRevolvingCycle(revIn);
assertObjectMatchesFields(revOut, ifaces.RevolvingCycleReport.fields, 'evaluateRevolvingCycle');
assertObjectMatchesFields(revOut.buckets[0], ifaces.RevolvingBucketResult.fields, 'evaluateRevolvingCycle.buckets[0]');
testedFunctions.add('evaluateRevolvingCycle');

const helocIn = {
  startDate: '2026-01-01',
  creditLimitCents: 10_000_000,
  openingBalanceCents: 2_000_000,
  drawMonths: 12,
  repaymentMonths: 60,
  annualRateBps: 800,
  draws: [{ period: 6, amountCents: 3_000_000 }],
};
const helocOut = core.evaluateHelocSchedule(helocIn);
assertObjectMatchesFields(helocOut, ifaces.HelocScheduleReport.fields, 'evaluateHelocSchedule');
assertObjectMatchesFields(helocOut.periods[0], ifaces.HelocPeriodRow.fields, 'evaluateHelocSchedule.periods[0]');
testedFunctions.add('evaluateHelocSchedule');

const revCertOut = core.certifyRevolvingAccount({ cycle: revIn, heloc: helocIn });
assertObjectMatchesFields(revCertOut, ifaces.RevolvingCertificationReport.fields, 'certifyRevolvingAccount');
assertObjectMatchesFields(revCertOut.invariants[0], ifaces.RevolvingInvariantCheck.fields, 'certifyRevolvingAccount.invariants[0]');
assert.equal(revCertOut.status, 'CERTIFIED');
testedFunctions.add('certifyRevolvingAccount');

// Phase D commercial credit facilities, MCA & ASC 842 / IFRS 16 leasing
const facIn = {
  startDate: '2026-01-01',
  commitmentMinorUnits: 100_000_000,
  currencyMinorUnits: 2,
  termMonths: 6,
  annualRateBps: 800,
  undrawnFeeBps: 50,
  interestReserveMinorUnits: 1_000_000,
  draws: [{ period: 1, amountMinorUnits: 40_000_000 }],
  repayments: [{ period: 5, amountMinorUnits: 40_000_000 }],
  tranches: [
    { id: 'senior', priority: 1, principalMinorUnits: 30_000_000 },
    { id: 'mezz', priority: 2, principalMinorUnits: 10_000_000 },
  ],
};
const facOut = core.evaluateCreditFacility(facIn);
assertObjectMatchesFields(facOut, ifaces.CreditFacilityReport.fields, 'evaluateCreditFacility');
assertObjectMatchesFields(facOut.periods[0], ifaces.CreditFacilityPeriodRow.fields, 'evaluateCreditFacility.periods[0]');
assertObjectMatchesFields(facOut.periods[4].trancheAllocations[0], ifaces.TrancheAllocation.fields, 'evaluateCreditFacility.periods[4].trancheAllocations[0]');
testedFunctions.add('evaluateCreditFacility');

const mcaIn = {
  startDate: '2026-01-01',
  advanceAmountMinorUnits: 10_000_000,
  factorRateMillionths: 1_250_000,
  paymentCount: 100,
  paymentFrequencyDays: 7,
  originationFeeMinorUnits: 300_000,
  currencyMinorUnits: 2,
};
const mcaOut = core.evaluateMcaFactorLoan(mcaIn);
assertObjectMatchesFields(mcaOut, ifaces.McaFactorLoanReport.fields, 'evaluateMcaFactorLoan');
assertObjectMatchesFields(mcaOut.schedule[0], ifaces.McaPaymentRow.fields, 'evaluateMcaFactorLoan.schedule[0]');
testedFunctions.add('evaluateMcaFactorLoan');

const leaseIn = {
  startDate: '2026-01-01',
  termMonths: 36,
  monthlyLeasePaymentMinorUnits: 100_000,
  discountRateBps: 600,
  classification: 'FINANCE',
  currencyMinorUnits: 2,
};
const leaseOut = core.evaluateLeaseSchedule(leaseIn);
assertObjectMatchesFields(leaseOut, ifaces.LeaseScheduleReport.fields, 'evaluateLeaseSchedule');
assertObjectMatchesFields(leaseOut.periods[0], ifaces.LeasePeriodRow.fields, 'evaluateLeaseSchedule.periods[0]');
const leaseDueOut = core.evaluateLeaseSchedule({ ...leaseIn, paymentTiming: 'BEGINNING_OF_PERIOD' });
assertObjectMatchesFields(leaseDueOut, ifaces.LeaseScheduleReport.fields, 'evaluateLeaseSchedule(BEGINNING_OF_PERIOD)');
assert.equal(leaseDueOut.paymentTiming, 'BEGINNING_OF_PERIOD');
assert.equal(leaseDueOut.initialLeaseLiabilityMinorUnits, 3_303_537);
const leaseDueRes = core.evaluateLeaseSchedule({
  ...leaseIn,
  startDate: '2027-01-01',
  termMonths: 12,
  paymentTiming: 'BEGINNING_OF_PERIOD',
  guaranteedResidualMinorUnits: 200_000,
});
assert.equal(leaseDueRes.periods.length, 13);
assert.equal(leaseDueRes.periods[11].dueDate, '2027-12-01');
assert.equal(leaseDueRes.periods[11].leasePaymentMinorUnits, 100_000);
assert.equal(leaseDueRes.periods[12].dueDate, '2028-01-01');
assert.equal(leaseDueRes.periods[12].leasePaymentMinorUnits, 200_000);
assert.equal(typeof servOut.highlights.maturedBalanceCents, 'number');
testedFunctions.add('evaluateLeaseSchedule');

// Issue #57 & #159 CI gate: parse EVERY published string-literal enum from index.d.ts and send EVERY value to the live WASM engine,
// plus verify omitted optional opening fields and positional TypeError guards!
const testedEnumTypes = new Set();
function parseStringEnum(src, typeName) {
  const m = src.match(new RegExp(`export type ${typeName} =([\\s\\S]*?);`));
  assert.ok(m, `Missing enum type ${typeName} in index.d.ts`);
  testedEnumTypes.add(typeName);
  return [...m[1].matchAll(/'([^']+)'/g)].map((x) => x[1]);
}
let enumValuesVerified = 0;
for (const kind of parseStringEnum(dts, 'DatedFeeKind')) {
  const r = core.evaluateServicingLoan({ ...servIn, fees: [{ id: 'F', effectiveDate: '2025-02-10', amountCents: 1500, kind }] });
  assert.equal(r.feeLedger[0].kind, kind);
  enumValuesVerified += 1;
}
for (const billingModel of parseStringEnum(dts, 'BillingModel')) {
  core.evaluateServicingLoan({ ...servIn, billingModel });
  enumValuesVerified += 1;
}
for (const allocationStrategy of parseStringEnum(dts, 'AllocationStrategy')) {
  core.evaluateServicingLoan({
    ...servIn,
    allocationStrategy,
    ...(allocationStrategy === 'CUSTOM_ORDER' ? { customWaterfall: ['FEES', 'INTEREST', 'PRINCIPAL'] } : {}),
    ...(allocationStrategy === 'EQUAL_DISTRIBUTION' ? { billingModel: 'AMORTIZED' } : {}),
  });
  enumValuesVerified += 1;
}
for (const paymentFrequency of parseStringEnum(dts, 'PaymentFrequency')) {
  core.evaluateServicingLoan({ ...servIn, paymentFrequency });
  enumValuesVerified += 1;
}
for (const convention of parseStringEnum(dts, 'DayCountConvention')) {
  core.evaluateServicingLoan({ ...servIn, convention });
  enumValuesVerified += 1;
}
for (const roundingMode of parseStringEnum(dts, 'RoundingMode')) {
  core.evaluateServicingLoan({ ...servIn, roundingMode });
  enumValuesVerified += 1;
}
for (const waterfallScope of parseStringEnum(dts, 'WaterfallScope')) {
  core.evaluateServicingLoan({ ...servIn, waterfallScope });
  enumValuesVerified += 1;
}
for (const earlyInstallments of parseStringEnum(dts, 'EarlyInstallmentRule')) {
  core.evaluateServicingLoan({ ...servIn, earlyInstallments });
  enumValuesVerified += 1;
}
for (const excessTo of parseStringEnum(dts, 'DepositExcessPolicy')) {
  core.evaluateServicingLoan({ ...servIn, deposits: [{ id: 'D1', effectiveDate: '2025-02-01', amountCents: 88_849, excessTo }] });
  enumValuesVerified += 1;
}
for (const interest of parseStringEnum(dts, 'SkipInterestRule')) {
  core.evaluateServicingLoan({ ...servIn, changes: [{ type: 'SKIP', id: 'S', effectiveDate: '2025-01-20', dueDate: '2025-02-01', interest }] });
  enumValuesVerified += 1;
}
for (const payment of parseStringEnum(dts, 'RateChangePaymentRule')) {
  core.evaluateServicingLoan({ ...servIn, changes: [{ type: 'RATE', id: 'R', effectiveDate: '2025-02-01', annualRatePct: 10, payment }] });
  enumValuesVerified += 1;
}
for (const payment of parseStringEnum(dts, 'TermChangePaymentRule')) {
  core.evaluateServicingLoan({ ...servIn, changes: [{ type: 'TERM', id: 'T', effectiveDate: '2025-02-01', addPayments: 2, payment }] });
  enumValuesVerified += 1;
}
for (const partialMonths of parseStringEnum(dts, 'PartialMonthMode')) {
  core.evaluateServicingLoan({ ...servIn, billingModel: 'MONTHLY_ON_BALANCE', partialMonths });
  enumValuesVerified += 1;
}
core.evaluateServicingLoan({
  ...servIn,
  billingModel: 'MONTHLY_ON_BALANCE',
  partialMonths: { periodLength: 'BY_DAYS', extraPrincipal: 'WHOLE' },
});
enumValuesVerified += 1;
for (const interestRoundingRule of parseStringEnum(dts, 'DsiInterestRoundingRule')) {
  core.replayDsiLoan({ startDate: '2025-01-01', principalCents: 100_000, annualRateBps: 1200, convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', payments: [], interestRoundingRule });
  enumValuesVerified += 1;
}
for (const holidayCalendar of parseStringEnum(dts, 'HolidayCalendar')) {
  core.evaluatePaymentTiming({ ...timingIn, holidayCalendar, convention: 'ACTUAL_365' });
  enumValuesVerified += 1;
}
for (const sec of parseStringEnum(dts, 'ServicingReportSection')) {
  core.evaluateServicingLoan({ ...servIn, include: [sec] });
  enumValuesVerified += 1;
}
for (const mode of parseStringEnum(dts, 'LateFeeCalcMode')) {
  const calculation = mode === 'FLAT_CENTS' ? { mode, flatCents: 1500 } : { mode, rateBps: 500 };
  core.evaluateServicingLoan({ ...servIn, lateFeeRule: { graceDays: 10, calculation } });
  enumValuesVerified += 1;
}
for (const dueOn of parseStringEnum(dts, 'SetAsideDueOn')) {
  core.evaluateServicingLoan({ ...servIn, changes: [{ type: 'SET_ASIDE', id: 'SA', effectiveDate: '2025-02-15', principalCents: 100_000, dueOn }] });
  enumValuesVerified += 1;
}
for (const unpaidInterest of parseStringEnum(dts, 'ModifyUnpaidInterestRule')) {
  core.evaluateServicingLoan({ ...servIn, changes: [{ type: 'MODIFY', id: 'MOD', effectiveDate: '2025-02-15', firstDueDate: '2025-03-15', payments: 12, unpaidInterest }] });
  enumValuesVerified += 1;
}
for (const pastDueBills of parseStringEnum(dts, 'ModifyPastDueBillsRule')) {
  core.evaluateServicingLoan({ ...servIn, changes: [{ type: 'MODIFY', id: 'MOD', effectiveDate: '2025-02-15', firstDueDate: '2025-03-15', payments: 12, pastDueBills }] });
  enumValuesVerified += 1;
}
for (const originationFeeRebateMethod of parseStringEnum(dts, 'OriginationFeeRebateMethod')) {
  core.evaluateServicingLoan({ ...servIn, originationFeeCents: 50_000, originationFeeRebateMethod });
  enumValuesVerified += 1;
}
for (const mode of parseStringEnum(dts, 'RefundMode')) {
  core.evaluateServicingLoan({
    ...servIn,
    deposits: [{ id: 'D1', effectiveDate: '2025-02-01', amountCents: 88_849, refunds: [{ id: 'R1', effectiveDate: '2025-02-15', amountCents: 1_000, mode }] }],
  });
  enumValuesVerified += 1;
}
for (const lateFeesTo of parseStringEnum(dts, 'OwnerSplitFeesRecipient')) {
  core.splitBetweenOwners({
    report: servOut,
    owners: [{ id: 'O1', shareBps: 10000 }],
    servicingFeeAnnualBps: 100,
    servicingFeeConvention: 'THIRTY_360',
    lateFeesTo,
  });
  enumValuesVerified += 1;
}
for (const residuePolicy of parseStringEnum(dts, 'ResiduePolicy')) {
  core.simulateRoundingLifecycle({ principalCents: 100_000, annualRateBps: 777, termMonths: 6, mode: 'ROUND_HALF_EVEN', residuePolicy });
  enumValuesVerified += 1;
}
const timingOutcomes = core.evaluatePaymentTiming(timingIn).outcomes.map((o) => o.rule);
for (const effectiveDateRule of parseStringEnum(dts, 'EffectiveDateRule')) {
  assert.ok(timingOutcomes.includes(effectiveDateRule), `EffectiveDateRule ${effectiveDateRule} missing from evaluatePaymentTiming().outcomes`);
  enumValuesVerified += 1;
}
for (const accrualStart of parseStringEnum(dts, 'AccrualStartConvention')) {
  core.evaluatePaymentTiming({ ...timingIn, accrualStart });
  enumValuesVerified += 1;
}
for (const category of parseStringEnum(dts, 'FeeCategory')) {
  const rule = {
    code: 'TEST_FEE',
    label: 'Test',
    category,
    policy: 'PERMIT',
    calculation: { mode: 'FLAT_CENTS', flatCents: 500 },
    capitalizesToPrincipal: false,
    accruesInterest: false,
  };
  core.replayFeeLedger({
    ...feeInput,
    contract: { ...feeInput.contract, feeRules: [rule] },
    events: [{ id: 'E1', sequence: 1, effectiveDate: '2025-02-20', period: 1, type: 'fee_assess', feeCode: 'TEST_FEE', amountCents: 500 }],
  });
  enumValuesVerified += 1;
}
for (const channel of parseStringEnum(dts, 'PaymentChannel')) {
  core.replayFeeLedger({
    ...feeInput,
    events: [{ id: 'E1', sequence: 1, effectiveDate: '2025-02-21', period: 1, type: 'payment', amountCents: 1000, channel }],
  });
  enumValuesVerified += 1;
}
for (const waterfall of parseStringEnum(dts, 'WaterfallOrder')) {
  core.replayFeeLedger({ ...feeInput, contract: { ...feeInput.contract, waterfall } });
  enumValuesVerified += 1;
}
for (const mode of parseStringEnum(dts, 'FeeCalculationMode')) {
  const calc = mode === 'TIERED_BY_BALANCE'
    ? { mode, tiers: [{ upToBalanceCents: null, feeCents: 500 }] }
    : { mode, flatCents: 500, rateBps: 500 };
  const rule = {
    code: 'TEST_FEE',
    label: 'Test',
    category: 'SERVICING',
    policy: 'PERMIT',
    calculation: calc,
    capitalizesToPrincipal: false,
    accruesInterest: false,
  };
  core.replayFeeLedger({ ...feeInput, contract: { ...feeInput.contract, feeRules: [rule] }, events: [] });
  enumValuesVerified += 1;
}
for (const mode of parseStringEnum(dts, 'FeeRefundMode')) {
  const r = core.replayFeeLedger({
    ...feeInput,
    events: [
      { id: 'E1', sequence: 1, effectiveDate: '2025-02-20', period: 1, type: 'fee_assess', feeCode: 'LATE_FEE', amountCents: 1500 },
      { id: 'E2', sequence: 2, effectiveDate: '2025-02-21', period: 1, type: 'payment', amountCents: 35_502 },
      { id: 'E3', sequence: 3, effectiveDate: '2025-02-22', period: 1, type: 'fee_refund', feeId: 'E1', amountCents: 500, mode },
    ],
  });
  assert.equal(r.status, 'CALCULATED', `FeeRefundMode ${mode}`);
  enumValuesVerified += 1;
}
for (const reason of parseStringEnum(dts, 'InterestAdjustReason')) {
  const r = core.replayFeeLedger({
    ...feeInput,
    events: [
      { id: 'E1', sequence: 1, effectiveDate: '2025-02-22', period: 1, type: 'interest_adjust', amountCents: -100, reason },
    ],
  });
  assert.equal(r.status, 'CALCULATED', `InterestAdjustReason ${reason}`);
  enumValuesVerified += 1;
}
for (const rule of parseStringEnum(dts, 'RegularPaymentCountRule')) {
  const r = core.evaluateServicingLoan({
    ...servIn,
    billingModel: 'MONTHLY_ON_BALANCE',
    regularPaymentsCountFrom: rule,
  });
  assert.ok(r.summary.payoffQuoteCents > 0, `RegularPaymentCountRule ${rule}`);
  enumValuesVerified += 1;
}
for (const unitPeriod of parseStringEnum(dts, 'AprUnitPeriod')) {
  const payments = unitPeriod === 'SINGLE_PAYMENT'
    ? [{ date: '2025-07-01', amountCents: 105_000 }]
    : [{ date: '2025-02-01', amountCents: 51_000 }, { date: '2025-03-01', amountCents: 51_000 }];
  const customPeriodLength = unitPeriod === 'CUSTOM_DAYS' ? 10 : unitPeriod === 'CUSTOM_MONTHS' ? 3 : undefined;
  const r = core.calculateDatedApr({
    advances: [{ date: '2025-01-01', amountCents: 100_000 }],
    payments,
    unitPeriod,
    ...(customPeriodLength !== undefined ? { customPeriodLength } : {}),
  });
  assert.ok(r.annualPercentageRatePct >= 0, `AprUnitPeriod ${unitPeriod}`);
  enumValuesVerified += 1;
}
for (const oddDaysPlacement of parseStringEnum(dts, 'OddDaysPlacement')) {
  const r = core.calculatePeriodInterest({
    startDate: '2027-01-10',
    endDate: '2027-03-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    oddDaysPlacement,
  });
  assert.ok(r.interestCents > 0, `OddDaysPlacement ${oddDaysPlacement}`);
  enumValuesVerified += 1;
}
for (const interestCompounding of parseStringEnum(dts, 'InterestCompounding')) {
  const r = core.calculatePeriodInterest({
    startDate: '2025-01-01',
    endDate: '2026-01-01',
    principalCents: 1_000_000,
    annualRateBps: 1000,
    interestCompounding,
  });
  assert.ok(r.interestCents > 0, `InterestCompounding ${interestCompounding}`);
  enumValuesVerified += 1;
}
for (const method of parseStringEnum(dts, 'PrecomputedRebateMethod')) {
  const r = core.calculatePrecomputedRebate({
    principalCents: 1_000_000,
    totalPrecomputedInterestCents: 78_000,
    totalMonths: 12,
    elapsedMonths: 1,
    annualRateBps: 1200,
    method,
  });
  assert.ok(r.unearnedRebateCents > 0, `PrecomputedRebateMethod ${method}`);
  enumValuesVerified += 1;
}
for (const pmiType of parseStringEnum(dts, 'PmiType')) {
  const r = core.evaluatePmiSchedule({ ...pmiIn, pmiType });
  assert.equal(r.pmiType, pmiType);
  enumValuesVerified += 1;
}
for (const balanceMethod of parseStringEnum(dts, 'RevolvingBalanceMethod')) {
  const r = core.evaluateRevolvingCycle({ ...revIn, balanceMethod });
  assert.equal(r.balanceMethod, balanceMethod);
  enumValuesVerified += 1;
}
for (const kind of parseStringEnum(dts, 'RevolvingBucketKind')) {
  const r = core.evaluateRevolvingCycle({
    ...revIn,
    buckets: [{ id: 'b', kind, openingBalanceCents: 10_000, annualRateBps: 1800 }],
    transactions: [],
  });
  assert.equal(r.buckets[0].kind, kind);
  enumValuesVerified += 1;
}
for (const kind of parseStringEnum(dts, 'RevolvingTxKind')) {
  const r = core.evaluateRevolvingCycle({
    ...revIn,
    transactions: [{ date: '2026-01-05', kind, amountCents: 1000, ...(kind === 'PAYMENT' ? {} : { bucketId: 'purch' }) }],
  });
  assert.ok(r.closingTotalCents >= 0);
  enumValuesVerified += 1;
}
for (const classification of parseStringEnum(dts, 'LeaseClassification')) {
  const r = core.evaluateLeaseSchedule({ ...leaseIn, classification });
  assert.equal(r.classification, classification);
  enumValuesVerified += 1;
}
for (const paymentTiming of parseStringEnum(dts, 'LeasePaymentTiming')) {
  const r = core.evaluateLeaseSchedule({ ...leaseIn, paymentTiming });
  assert.equal(r.paymentTiming, paymentTiming);
  enumValuesVerified += 1;
}
for (const singlePaymentBasis of parseStringEnum(dts, 'SinglePaymentBasis')) {
  const r = core.calculateDatedApr({
    advances: [{ date: '2027-02-01', amountCents: 100_000 }],
    payments: [{ date: '2027-03-01', amountCents: 102_000 }],
    singlePaymentBasis,
  });
  assert.ok(r.annualPercentageRatePct > 0, `SinglePaymentBasis ${singlePaymentBasis}`);
  enumValuesVerified += 1;
}
// Auto-audit (#159): ensure EVERY string-literal union enum type in index.d.ts is tested against live WASM.
const outputOnlyEnums = new Set([
  'FixedMonthlyErrorCode',
  'TransactionLogFailureStatus',
  'FeeFailureStatus',
  'FeeFailureCode',
  'PostingField',
]);
const discoveredStringEnums = [];
for (const m of dts.matchAll(/^export type (\w+) =\s*([\s\S]*?);/gm)) {
  const [, name, rhs] = m;
  const trimmed = rhs.trim();
  if (/^\|?\s*'[^']+'(\s*\|\s*'[^']+')*$/.test(trimmed)) {
    discoveredStringEnums.push(name);
  }
}
const untestedEnums = discoveredStringEnums.filter((n) => !testedEnumTypes.has(n) && !outputOnlyEnums.has(n));
assert.deepEqual(untestedEnums, [], `Untested string-literal enum(s) in index.d.ts: ${untestedEnums.join(', ')}`);
// Omitting optional opening.unpaidInterestCents must succeed (#57), and closingSnapshot + unpaidBills parity (#69)
const openingMin = core.evaluateServicingLoan({
  ...servIn,
  opening: { asOf: '2025-02-01', principalCents: 900_000, nextDueDate: '2025-03-01', paymentsLeft: 11 },
});
assertObjectMatchesFields(openingMin.closingSnapshot, ifaces.ServicingOpeningState.fields, 'evaluateServicingLoan.closingSnapshot');
assert.equal(typeof openingMin.closingSnapshot.nextBillDeferredInterestCents, 'number');
assert.equal(typeof openingMin.closingSnapshot.atEndDeferredInterestCents, 'number');
if (openingMin.closingSnapshot.unpaidBills && openingMin.closingSnapshot.unpaidBills.length > 0) {
  assertObjectMatchesFields(
    openingMin.closingSnapshot.unpaidBills[0],
    ifaces.ServicingOpeningUnpaidBill.fields,
    'evaluateServicingLoan.closingSnapshot.unpaidBills[0]',
  );
}
// Passing an object to positional compareCalendars must throw TypeError, not WASM OOB (#57)
assert.throws(() => core.compareCalendars({ startDate: '2025-01-01' }), TypeError);
// verifyLoan with annualRatePct and fraction hint (#57)
const vlPct = core.verifyLoan({ ...sampleCase, loan: { ...sampleCase.loan, annualInterestRate: undefined, annualRatePct: 12 } }, '2024-02-01');
assert.equal(vlPct.firstDifference, undefined);
assert.throws(
  () => core.verifyLoan({ ...sampleCase, loan: { ...sampleCase.loan, annualInterestRate: 12 } }, '2024-02-01'),
  /annualInterestRate is a fraction: use 0\.12 for 12%/,
);

// Auto-audit (#298.14): ensure enum literal lists in llms.txt & docs/llms-full.txt match index.d.ts unions exactly.
const parseUnionLiterals = (typeName) => {
  const m = dts.match(new RegExp(`^export type ${typeName} =\\s*([\\s\\S]*?);`, 'm'));
  if (!m || m[1].includes('{')) return null;
  return [...m[1].matchAll(/'([^']+)'/g)].map((x) => x[1]);
};
const parseServicingChangeTypes = () => {
  const m = dts.match(/^export type ServicingChange =([\s\S]*?)^export /m);
  if (!m) return null;
  return [...m[1].matchAll(/type:\s*'([^']+)'/g)].map((x) => x[1]);
};
const parseDifferenceCauseCodes = () => {
  const m = dts.match(/^export type DifferenceCause =([\s\S]*?)^export /m);
  if (!m) return null;
  return [...m[1].matchAll(/code:\s*'([^']+)'/g)].map((x) => x[1]);
};
const getExpectedEnumSet = (name) => {
  if (name === 'ServicingChange.type') return parseServicingChangeTypes();
  if (name === 'DifferenceCause.code') return parseDifferenceCauseCodes();
  return parseUnionLiterals(name);
};
const llmsFiles = [
  { file: 'packages/twinpencils-core/llms.txt', re: /^- `([\w.]+)`: (.+)$/gm },
  { file: 'docs/llms-full.txt', re: /^- \*\*`([\w.]+)`\*\*[^\n]*\n\s+([^\n]+)$/gm },
];
const repoRootForLlms = path.resolve(path.dirname(new URL(import.meta.url).pathname), '../..');
let llmsEnumsChecked = 0;
for (const { file, re } of llmsFiles) {
  const text = fs.readFileSync(path.join(repoRootForLlms, file), 'utf8');
  for (const m of text.matchAll(re)) {
    const [, enumName, line] = m;
    const expected = getExpectedEnumSet(enumName);
    if (!expected) continue;
    // Strip explanatory parentheticals while keeping "(alias `REVERSAL`)" notes.
    const cleaned = line.replace(/\((?!alias\b)[^)]*\)/gi, '');
    const actual = [...cleaned.matchAll(/`([A-Z0-9_]+)`/g)].map((x) => x[1]);
    const expSet = [...new Set(expected)].sort();
    const actSet = [...new Set(actual)].sort();
    assert.deepEqual(
      actSet,
      expSet,
      `${file} enum ${enumName} drifted from index.d.ts: docs=[${actSet.join(', ')}] vs dts=[${expSet.join(', ')}]`,
    );
    llmsEnumsChecked += 1;
  }
}
assert.ok(llmsEnumsChecked >= 20, `Expected >= 20 enum checks across llms files, got ${llmsEnumsChecked}`);

assert.equal(testedFunctions.size, 43);

console.log(
  JSON.stringify(
    {
      test: 'test-declaration-parity',
      status: 'PASS',
      nodeVersion: process.version,
      schemaParityChecksPassed: 8,
      wasmFunctionsParityTested: testedFunctions.size,
      enumValuesVerified,
      llmsEnumsChecked,
      goldenCasesChecked: 30,
      fixedMonthlyVectorsChecked: 21,
      staleFieldsAbsent: ['recastPaymentCents', 'appliedCount'],
      correctedFieldsVerified: ['TransactionLogChange.regularPaymentCents', 'TransactionLogResult.originalPaymentCents'],
    },
    null,
    2,
  ),
);
