import assert from 'node:assert/strict';

export function runBoundariesAndAudit(ctx) {
  const { core, rawWasm, args, MAX_MONETARY_CENTS, AUDIT_34T_CENTS, MAX_SAFE, expectThrows, expectThrowsMatching, pass } = ctx;
// 1. Positive boundary checks at MAX_MONETARY_CENTS ($1T)
{
  const sched = core.calculateLoanSchedule('2025-01-01', MAX_MONETARY_CENTS, 10000, 360);
  assert.ok(sched.regularPaymentCents > 0);
  assert.ok(sched.totalInterestCents > 0);
  assert.ok(sched.totalPaymentCents > MAX_MONETARY_CENTS);
  pass();

  const payoff = core.calculatePayoffQuote(
    MAX_MONETARY_CENTS,
    100000,
    '2025-01-01',
    '2025-02-01',
    'THIRTY_360',
    'ROUND_HALF_EVEN',
    MAX_MONETARY_CENTS,
  );
  assert.ok(payoff.perDiemMicroCents > 0);
  assert.ok(payoff.accruedInterestCents > 0);
  assert.ok(payoff.totalPayoffCents > MAX_MONETARY_CENTS);
  pass();

  const rounding = core.simulateRoundingLifecycle({
    principalCents: MAX_MONETARY_CENTS,
    annualRateBps: 10000,
    termMonths: 360,
    mode: 'ROUND_HALF_EVEN',
    residuePolicy: 'FLUSH_AT_THRESHOLD',
  });
  assert.ok(rounding.totalInterestCents > 0);
  assert.ok(rounding.periods.every((p) => p.exactInterestMicroCents >= 0));
  pass();
}

// 2. Previously-wrapping JS safe integer and non-finite/fractional/negative scalar WASM inputs must fail closed
for (const [name, bad] of [
  ['MAX_MONETARY_CENTS+1', MAX_MONETARY_CENTS + 1],
  ['AUDIT_34T_CENTS', AUDIT_34T_CENTS],
  ['MAX_SAFE_INTEGER', MAX_SAFE],
  ['1e19', 1e19],
  ['1e20', 1e20],
  ['Infinity', Infinity],
  ['-Infinity', -Infinity],
  ['NaN', NaN],
  ['fractional 10000.5', 10000.5],
  ['negative -100000', -100000],
]) {
  expectThrows(`calculateLoanSchedule(${name})`, () =>
    core.calculateLoanSchedule('2025-01-01', bad, 1200, 12),
  );
  expectThrows(`calculatePayoffQuote(${name}, 10000bps, 1m)`, () =>
    core.calculatePayoffQuote(bad, 10000, '2024-01-01', '2024-02-01', 'THIRTY_360', 'ROUND_HALF_EVEN', 0),
  );
  expectThrows(`calculatePayoffQuote(${name}, 100000bps, 105yr)`, () =>
    core.calculatePayoffQuote(bad, 100000, '2024-01-01', '2129-01-01', 'THIRTY_360', 'ROUND_HALF_EVEN', 0),
  );
  expectThrows(`compareCalendars(${name}, 105yr)`, () =>
    core.compareCalendars('2024-01-01', '2129-01-01', bad, 100000, 'ROUND_HALF_EVEN'),
  );
  expectThrows(`inferRoundingPolicy(${name})`, () =>
    core.inferRoundingPolicy(bad, 1200, 12, [100]),
  );
}

// Specific audit vectors: zero term, negative rate, NaN/Infinity rates, extreme 10,000-year additivity
expectThrows('calculateLoanSchedule(term=0)', () =>
  core.calculateLoanSchedule('2025-01-01', 100000, 0, 0),
);
expectThrows('calculateLoanSchedule(term=361)', () =>
  core.calculateLoanSchedule('2025-01-01', 100000, 1200, 361),
);
expectThrows('calculateLoanSchedule(bps=-1)', () =>
  core.calculateLoanSchedule('2025-01-01', 100000, -1, 12),
);
expectThrows('calculateLoanSchedule(bps=NaN)', () =>
  core.calculateLoanSchedule('2025-01-01', 100000, NaN, 12),
);
expectThrows('calculateLoanSchedule(bps=Infinity)', () =>
  core.calculateLoanSchedule('2025-01-01', 100000, Infinity, 12),
);
expectThrows('calculatePayoffQuote(SAFE_MAX, 4000bps, 1m)', () =>
  core.calculatePayoffQuote(MAX_SAFE, 4000, '2024-01-01', '2024-02-01', 'THIRTY_360', 'ROUND_HALF_EVEN', 0),
);
{
  const add10k = core.checkCalendarAdditivity('0001-01-01', '5000-01-01', '9999-12-31');
  assert.equal(add10k.rows.length, 7);
  pass();
}

// Non-finite / fractional rates and unpaid fees
expectThrows('calculateLoanSchedule(fractional bps)', () =>
  core.calculateLoanSchedule('2025-01-01', 100000, 1200.5, 12),
);
expectThrows('calculatePayoffQuote(unpaidFees=MAX_SAFE)', () =>
  core.calculatePayoffQuote(100000, 1200, '2025-01-01', '2025-02-01', 'THIRTY_360', 'ROUND_HALF_EVEN', MAX_SAFE),
);
expectThrows('inferPaymentTiming(observed=1e19)', () =>
  core.inferPaymentTiming(
    {
      originationDate: '2025-01-01',
      periodEndDate: '2025-02-01',
      principalCents: 1000000,
      annualRateBps: 1200,
      paymentAmountCents: 100000,
      paymentCapturedAt: '2025-01-15T12:00:00Z',
      ledgerTzOffsetMinutes: 0,
      cutoffHour: 17,
      cutoffMinute: 0,
      accrualStart: 'DAY0_INCLUSIVE_HALF_OPEN',
    },
    1e19,
  ),
);

// 3. Previously-wrapping JSON-object WASM inputs (MAX_SAFE_INTEGER / MAX_MONETARY_CENTS+1)
for (const bad of [MAX_MONETARY_CENTS + 1, MAX_SAFE]) {
  expectThrows(`simulateRoundingLifecycle(${bad})`, () =>
    core.simulateRoundingLifecycle({
      principalCents: bad,
      annualRateBps: 10000,
      termMonths: 360,
      mode: 'ROUND_HALF_EVEN',
      residuePolicy: 'SWALLOWED',
    }),
  );
  expectThrows(`replayDsiLoan(${bad})`, () =>
    core.replayDsiLoan({
      startDate: '2025-01-01',
      principalCents: bad,
      annualRateBps: 1200,
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_EVEN',
      rateChanges: [],
      payments: [],
      asOf: '2025-02-01',
    }),
  );
  expectThrows(`evaluateDsiThreeView(${bad})`, () =>
    core.evaluateDsiThreeView({
      startDate: '2025-01-01',
      asOfDate: '2025-02-01',
      principalCents: bad,
      annualRateBps: 1200,
      termMonths: 12,
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_EVEN',
      rateChanges: [],
      payments: [],
    }),
  );
  expectThrows(`evaluatePaymentTiming(${bad})`, () =>
    core.evaluatePaymentTiming({
      originationDate: '2025-01-01',
      periodEndDate: '2025-02-01',
      principalCents: bad,
      annualRateBps: 1200,
      paymentAmountCents: 10000,
      paymentCapturedAt: '2025-01-15T12:00:00Z',
      ledgerTzOffsetMinutes: 0,
      cutoffHour: 17,
      cutoffMinute: 0,
      accrualStart: 'DAY0_INCLUSIVE_HALF_OPEN',
    }),
  );
  expectThrows(`evaluateServicingLoan(${bad})`, () =>
    core.evaluateServicingLoan({
      id: 'OVF-JS',
      name: 'Overflow JS Test',
      description: 'Boundary check',
      startDate: '2025-01-01',
      snapshotDate: '2025-02-01',
      principalCents: bad,
      annualRateBps: 10000,
      termMonths: 360,
      termExtensionMonths: 0,
      originationFeeCents: 0,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_EVEN',
      customWaterfall: [],
      rateOverrides: [],
      paymentOverrides: [],
      balanceModifications: [],
      perTermFees: [],
      deposits: [],
      paymentFrequency: 'MONTHLY',
      interestOnlyPeriods: 0,
      balloonPaymentCents: null,
      rateFloorBps: null,
      rateCapBps: null,
      skippedPeriods: [],
      dueDateOverrides: [],
      convertExcessToPrincipal: false,
      preBillDays: 0,
    }),
  );
  expectThrows(`certifyServicingLoan(${bad}) must NEVER certify`, () =>
    core.certifyServicingLoan({
      id: 'OVF-CERT',
      name: 'Overflow Cert Test',
      description: 'Must reject instead of CERTIFIED',
      startDate: '2025-01-01',
      snapshotDate: '2025-02-01',
      principalCents: bad,
      annualRateBps: 10000,
      termMonths: 360,
      termExtensionMonths: 0,
      originationFeeCents: 0,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_EVEN',
      customWaterfall: [],
      rateOverrides: [],
      paymentOverrides: [],
      balanceModifications: [],
      perTermFees: [],
      deposits: [],
      paymentFrequency: 'MONTHLY',
      interestOnlyPeriods: 0,
      balloonPaymentCents: null,
      rateFloorBps: null,
      rateCapBps: null,
      skippedPeriods: [],
      dueDateOverrides: [],
      convertExcessToPrincipal: false,
      preBillDays: 0,
    }),
  );
}

// 3b. Raw ./wasm JSON entrypoints with literal i64::MAX (9223372036854775807) must fail closed
const RAW_I64_MAX = '9223372036854775807';
expectThrows('raw evaluate_servicing_loan_json(i64::MAX)', () =>
  rawWasm.evaluate_servicing_loan_json(
    `{"id":"RAW-1","name":"Raw","description":"Raw","startDate":"2025-01-01","snapshotDate":"2025-02-01","principalCents":${RAW_I64_MAX},"annualRateBps":1200,"termMonths":12,"termExtensionMonths":0,"originationFeeCents":0,"billingModel":"AMORTIZED","allocationStrategy":"FIFO","convention":"THIRTY_360","roundingMode":"ROUND_HALF_EVEN"}`,
  ),
);
expectThrows('raw certify_servicing_loan_json(i64::MAX)', () =>
  rawWasm.certify_servicing_loan_json(
    `{"id":"RAW-2","name":"Raw","description":"Raw","startDate":"2025-01-01","snapshotDate":"2025-02-01","principalCents":${RAW_I64_MAX},"annualRateBps":1200,"termMonths":12,"termExtensionMonths":0,"originationFeeCents":0,"billingModel":"AMORTIZED","allocationStrategy":"FIFO","convention":"THIRTY_360","roundingMode":"ROUND_HALF_EVEN"}`,
  ),
);
expectThrows('raw replay_dsi_loan_json(i64::MAX)', () =>
  rawWasm.replay_dsi_loan_json(
    `{"startDate":"2025-01-01","principalCents":${RAW_I64_MAX},"annualRateBps":1200,"convention":"ACTUAL_365","roundingMode":"ROUND_HALF_EVEN","payments":[],"asOf":"2025-03-01"}`,
  ),
);
expectThrows('raw simulate_rounding_lifecycle_json(i64::MAX)', () =>
  rawWasm.simulate_rounding_lifecycle_json(
    `{"principalCents":${RAW_I64_MAX},"annualRateBps":1200,"termMonths":12,"mode":"ROUND_HALF_EVEN","residuePolicy":"SWALLOWED"}`,
  ),
);
{
  // Strict v1 contract preserves exact INVALID_INTEGER error envelope on raw i64::MAX
  const fmRaw = JSON.parse(
    rawWasm.calculate_fixed_monthly_json(
      `{"version":"fixed-monthly.v1","currency":"USD","dayCount":"30E/360","rounding":"HALF_EVEN","startDate":"2024-01-01","principalCents":${RAW_I64_MAX},"annualRateBps":1200,"termMonths":3}`,
    ),
  );
  assert.equal(fmRaw.ok, false);
  assert.equal(fmRaw.error.code, 'INVALID_INTEGER');
  pass();
}

// 3c. verifyLoan rejects non-finite, negative, zero-term, and >$1T USD inputs
for (const [label, amt, rate, term] of [
  ['loanAmount=1e14 USD (>$1T)', 1e14, 0.12, 12],
  ['loanAmount=Infinity', Infinity, 0.12, 12],
  ['loanAmount=NaN', NaN, 0.12, 12],
  ['loanAmount=-1000', -1000, 0.12, 12],
  ['term=0', 1000, 0.12, 0],
]) {
  expectThrows(`verifyLoan(${label})`, () =>
    core.verifyLoan(
      {
        loan: {
          id: 'V-OVF',
          loanAmount: amt,
          annualInterestRate: rate,
          term,
          startDate: '2025-01-01',
          payments: [{ id: 'P1', date: '2025-02-01', amount: 100 }],
        },
        reported: { P1: { interest: 10, fees: 0, principal: 90, balance: 910 } },
      },
      '2025-03-01',
    ),
  );
}

// 3d. v4 independent-audit residual defects (P1-1..P1-4, P2-6, P2-7)
{
  // P1-1: compareRoundingModes 35-digit tiny fraction (no WASM trap, exact delta) & near-i128::MAX fails closed
  const tiny = core.compareRoundingModes('0.00000000000000000000000000000000001', 0);
  assert.equal(tiny.rows.length, 12);
  assert.ok(tiny.rows.every((r) => !r.delta.includes('+-')));
  const upRow = tiny.rows.find((r) => r.mode === 'ROUND_UP');
  assert.equal(upRow.rounded, '1');
  assert.equal(upRow.delta, '+1.0000');
  pass();

  expectThrows('compareRoundingModes(1.70e37, 0) fails closed without WASM trap', () =>
    core.compareRoundingModes('17014118346046923173168730371588410572.7', 0),
  );
  expectThrows('compareRoundingModes(39 frac digits, 0) fails closed', () =>
    core.compareRoundingModes('0.000000000000000000000000000000000000001', 0),
  );

  // P1-2: compareFeeLedger with i64::MIN statement returns POLICY_BLOCKED (no WASM trap, no wrap)
  const fl = core.replayFeeLedger({
    version: 'fee-ledger.v1',
    loanId: 'FL-MIN',
    asOf: '2025-02-01',
    contract: {
      startDate: '2025-01-01',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      waterfall: 'INTEREST_FEES_PRINCIPAL',
      feeRules: [],
    },
    events: [],
  });
  const cmpRaw = JSON.parse(
    rawWasm.compare_fee_ledger_json(
      JSON.stringify(fl),
      '{"source":"S","reportedEndingPrincipalCents":-9223372036854775808,"reportedTotalInterestCents":-9223372036854775808,"reportedNetFeesCents":0,"reportedInterestAdjustCents":0}',
    ),
  );
  assert.equal(cmpRaw.status, 'POLICY_BLOCKED');
  assert.match(cmpRaw.headline, /ARITHMETIC_OVERFLOW/);
  assert.equal(cmpRaw.endingPrincipalDeltaCents, null);
  assert.equal(cmpRaw.interestDeltaCents, null);
  pass();

  // P1-3: WebIDL ToUint32 wrap/truncation on WASM u32 params must fail closed
  for (const [label, badU32] of [
    ['2^32+1', 4294967297],
    ['12.9', 12.9],
    ['NaN', NaN],
    ['Infinity', Infinity],
    ['-1', -1],
  ]) {
    expectThrows(`calculateLoanSchedule(term=${label})`, () =>
      core.calculateLoanSchedule('2025-01-01', 100000, 1200, badU32),
    );
    expectThrows(`raw calculate_loan_schedule_json(term=${label})`, () =>
      rawWasm.calculate_loan_schedule_json('2025-01-01', 100000, 1200, badU32),
    );
  }
  for (const [label, badDec] of [
    ['2^32+2', 4294967298],
    ['2.9', 2.9],
    ['NaN', NaN],
    ['Infinity', Infinity],
    ['-1', -1],
  ]) {
    expectThrows(`compareRoundingModes(decimals=${label})`, () =>
      core.compareRoundingModes('1.235', badDec),
    );
    expectThrows(`raw compare_rounding_modes_json(decimals=${label})`, () =>
      rawWasm.compare_rounding_modes_json('1.235', badDec),
    );
  }
  for (const [label, badTerm] of [
    ['2^32+6', 4294967302],
    ['6.5', 6.5],
    ['NaN', NaN],
    ['Infinity', Infinity],
    ['-1', -1],
  ]) {
    expectThrows(`inferRoundingPolicy(term=${label})`, () =>
      core.inferRoundingPolicy(100000, 1200, badTerm, [1000]),
    );
  }

  // P1-4: Multi-deposit overpayment accumulator overflow (95,000 $1T deposits) fails closed (no WASM trap)
  const manyDeposits = Array.from({ length: 95_000 }, (_, i) => ({
    id: `D${i}`,
    effectiveDate: '2025-02-01',
    amountCents: MAX_MONETARY_CENTS,
    channel: 'ACH',
    active: true,
    isAdhocRefund: false,
    refunds: [],
    note: '',
  }));
  expectThrows('evaluateServicingLoan(95,000 $1T deposits) fails closed cleanly', () =>
    core.evaluateServicingLoan({
      id: 'OVP-WASM',
      name: 'OVP',
      description: 'OVP',
      startDate: '2025-01-01',
      snapshotDate: '2025-03-01',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      termExtensionMonths: 0,
      originationFeeCents: 0,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_EVEN',
      deposits: manyDeposits,
    }),
  );

  // P2-6: verifyLoan & verifyPortfolio boundary consistency ($600B loan with -$600B reported)
  const v600b = {
    loan: {
      id: 'V600B',
      loanAmount: 600_000_000_000,
      annualInterestRate: 0.12,
      term: 12,
      startDate: '2025-01-01',
      payments: [{ id: 'P1', date: '2025-02-01', amount: 53_309_273_171.73 }],
    },
    reported: {
      P1: { interest: 6_000_000_000, fees: 0, principal: 47_309_273_171.73, balance: -600_000_000_000 },
    },
  };
  const vl600 = core.verifyLoan(v600b, '2025-03-01');
  const vp600 = core.verifyPortfolio([v600b], '2025-03-01');
  assert.ok(Math.abs(Math.abs(vl600.endingBalanceDelta) - vp600.affected) < 0.01);
  pass();

  // P2-7: custom flatCents > MAX_MONETARY_CENTS & negative refund amountCents fail closed
  const badFlat = JSON.parse(
    rawWasm.replay_fee_ledger_json(
      `{"version":"fee-ledger.v1","loanId":"BF","asOf":"2025-02-01","contract":{"startDate":"2025-01-01","principalCents":100000,"annualRateBps":1200,"termMonths":12,"waterfall":"INTEREST_FEES_PRINCIPAL","feeRules":[{"code":"CUSTOM:HUGE","label":"Huge","category":"OTHER","policy":"PERMIT","calculation":{"mode":"FLAT_CENTS","flatCents":${RAW_I64_MAX}},"capitalizesToPrincipal":false,"accruesInterest":false}]},"events":[]}`,
    ),
  );
  assert.equal(badFlat.status, 'INVALID_INPUT');
  assert.equal(badFlat.code, 'CUSTOM_RULE');
  pass();

  expectThrows('evaluateServicingLoan(negative refund -5000)', () =>
    core.evaluateServicingLoan({
      id: 'NEG-REF-WASM',
      name: 'NegRef',
      description: 'NegRef',
      startDate: '2025-01-01',
      snapshotDate: '2025-03-01',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      termExtensionMonths: 0,
      originationFeeCents: 0,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_EVEN',
      deposits: [
        {
          id: 'D1',
          effectiveDate: '2025-02-01',
          amountCents: 10000,
          channel: 'ACH',
          active: true,
          isAdhocRefund: false,
          refunds: [{ id: 'R1', effectiveDate: '2025-02-02', amountCents: -5000, reason: 'bad' }],
          note: '',
        },
      ],
    }),
  );
}

// 3e. v4-boundary-inventory.md cases (C3, C4b, C6a/b, C7, C9, C10a/b, C11a/b)
{
  // C3 (D-03): fee_ledger period out of 1..=termMonths returns INVALID_INPUT without WASM trap
  for (const badPeriod of [0, 13, 2147483647]) {
    const flBadPeriod = core.replayFeeLedger({
      version: 'fee-ledger.v1',
      loanId: `FL-P-${badPeriod}`,
      asOf: '2025-02-01',
      contract: {
        startDate: '2025-01-01',
        principalCents: 100000,
        annualRateBps: 1200,
        termMonths: 12,
        waterfall: 'INTEREST_FEES_PRINCIPAL',
        feeRules: [],
      },
      events: [
        {
          type: 'payment',
          id: 'P1',
          sequence: 1,
          effectiveDate: '2025-02-01',
          period: badPeriod,
          amountCents: 10000,
        },
      ],
    });
    assert.equal(flBadPeriod.status, 'INVALID_INPUT');
    assert.equal(flBadPeriod.code, 'CONTRACT');
    pass();
  }

  // C4b (D-10): retroactiveAudit clean-pass error propagates (no silent triggered=false / fullyRemediated=true)
  const flCleanFail = core.replayFeeLedger({
    version: 'fee-ledger.v1',
    loanId: 'FL-CLEAN-FAIL',
    asOf: '2025-03-01',
    contract: {
      startDate: '2025-01-01',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      waterfall: 'INTEREST_FEES_PRINCIPAL',
      feeRules: [
        {
          code: 'CUSTOM:CAP',
          label: 'Cap Fee',
          category: 'OTHER',
          policy: 'PERMIT',
          calculation: { mode: 'FLAT_CENTS', flatCents: 50000 },
          capitalizesToPrincipal: true,
          accruesInterest: false,
        },
      ],
    },
    events: [
      {
        type: 'fee_assess',
        id: 'F1',
        sequence: 1,
        effectiveDate: '2025-01-15',
        period: 1,
        feeCode: 'CUSTOM:CAP',
        amountCents: 50000,
      },
      {
        type: 'interest_adjust',
        id: 'IA1',
        sequence: 2,
        effectiveDate: '2025-02-01',
        period: 1,
        amountCents: -110000,
        reason: 'Credit',
      },
      {
        type: 'fee_refund',
        id: 'R1',
        sequence: 3,
        effectiveDate: '2025-02-15',
        period: 2,
        feeId: 'F1',
        amountCents: 50000,
        mode: 'CASH_REFUND',
        reason: 'Refund',
      },
    ],
  });
  assert.equal(flCleanFail.status, 'RULE_VIOLATION');
  assert.equal(flCleanFail.code, 'NEGATIVE_BALANCE');
  pass();

  // C6a & C6b (D-05, D-15b): non-ASCII timestamp and +-500 offset fail closed cleanly in parse_timestamp
  // (assert specific parser error so serde deserialization cannot pass vacuously!)
  for (const [badTs, pattern] of [
    ['2025-07-03T12:00:00+€€', /Timestamp must be ASCII ISO-8601/i],
    ['2025-07-03T€0:00:00Z', /Timestamp must be ASCII ISO-8601/i],
    ['2025-07-03T12:00:00+-500', /Invalid timezone offset/i],
  ]) {
    expectThrowsMatching(`evaluatePaymentTiming(${badTs})`, pattern, () =>
      core.evaluatePaymentTiming({
        originationDate: '2025-07-01',
        periodEndDate: '2025-08-01',
        principalCents: 100000,
        annualRateBps: 1200,
        paymentAmountCents: 10000,
        paymentCapturedAt: badTs,
        ledgerTzOffsetMinutes: 0,
        cutoffHour: 17,
        cutoffMinute: 0,
        accrualStart: 'DAY0_INCLUSIVE_HALF_OPEN',
      }),
    );
  }

  // C7 (D-06): year 9999 -> 10000 fails closed cleanly across servicing, fixed_monthly, and dsi
  expectThrows('evaluateServicingLoan(9999-12-01, 12m)', () =>
    core.evaluateServicingLoan({
      id: 'Y9999',
      name: 'Y9999',
      description: 'Y9999',
      startDate: '9999-12-01',
      snapshotDate: '9999-12-15',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      termExtensionMonths: 0,
      originationFeeCents: 0,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_EVEN',
    }),
  );
  expectThrows('calculateLoanSchedule(9999-12-01, 12m)', () =>
    core.calculateLoanSchedule('9999-12-01', 100000, 1200, 12),
  );
  expectThrows('evaluateDsiThreeView(9999-12-01, 12m)', () =>
    core.evaluateDsiThreeView({
      startDate: '9999-12-01',
      asOfDate: '9999-12-15',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_EVEN',
      rateChanges: [],
      payments: [],
    }),
  );

  // C9 (D-15a): payoff accrued interest honors rateCapBps collar
  const col = core.evaluateServicingLoan({
    id: 'COLLAR-WASM',
    name: 'Collar',
    description: 'Collar',
    startDate: '2025-01-01',
    snapshotDate: '2025-02-01',
    principalCents: 1000000,
    annualRateBps: 2000,
    termMonths: 12,
    termExtensionMonths: 0,
    originationFeeCents: 0,
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_EVEN',
    rateCapBps: 1000,
  });
  assert.equal(col.bills[0].scheduledInterestCents, 8333);
  assert.equal(col.summary.accruedInterestToSnapshotCents, 8333);
  pass();

  // C10a (D-08 + Issue #1): THIRTY_360_US NEVER falsely reports INV_CALENDAR_ADDITIVITY passed;
  // valid THIRTY_360_US loans verify ISDA 30U/360 semantics under INV_CALENDAR_ISDA_30U360 and certify cleanly.
  const us30Cert = core.certifyServicingLoan({
    id: 'US30-WASM',
    name: 'US30',
    description: 'US30',
    startDate: '2025-02-27',
    snapshotDate: '2025-03-15',
    principalCents: 100000,
    annualRateBps: 1200,
    termMonths: 12,
    termExtensionMonths: 0,
    originationFeeCents: 0,
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360_US',
    roundingMode: 'ROUND_HALF_EVEN',
  });
  assert.equal(us30Cert.status, 'CERTIFIED');
  assert.equal(us30Cert.allInvariantsProved, true);
  assert.equal(us30Cert.invariants.find((i) => i.id === 'INV_CALENDAR_ADDITIVITY'), undefined);
  assert.equal(us30Cert.invariants.find((i) => i.id === 'INV_CALENDAR_ISDA_30U360').passed, true);
  pass();

  // C10b (D-09): valid overpayment ($1,500 on $1,000 loan) passes INV_CASH_CONSERVATION & certifies
  const ovpCert = core.certifyServicingLoan({
    id: 'OVP-CERT-WASM',
    name: 'OVP Cert',
    description: 'Valid overpayment',
    startDate: '2025-01-01',
    snapshotDate: '2025-02-05',
    principalCents: 100000,
    annualRateBps: 1200,
    termMonths: 12,
    termExtensionMonths: 0,
    originationFeeCents: 0,
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_EVEN',
    deposits: [
      {
        id: 'D1',
        effectiveDate: '2025-02-01',
        amountCents: 150000,
        channel: 'ACH',
        active: true,
        isAdhocRefund: false,
        refunds: [],
        note: 'Overpayment',
      },
    ],
  });
  assert.equal(ovpCert.status, 'CERTIFIED');
  assert.equal(ovpCert.invariants.find((i) => i.id === 'INV_CASH_CONSERVATION').passed, true);
  pass();

  // C11a (D-12a): unbracketed extreme TILA APR fails closed instead of silently clamping at 76,800%
  expectThrows('evaluateServicingLoan(extreme unbracketed TILA APR)', () =>
    core.evaluateServicingLoan({
      id: 'EXTREME-APR',
      name: 'Extreme APR',
      description: 'Origination fee leaves $0.01 amount financed',
      startDate: '2025-01-01',
      snapshotDate: '2025-01-15',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 1,
      termExtensionMonths: 0,
      originationFeeCents: 99999,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_EVEN',
    }),
  );

  // C11b (D-12b): weekly 12% 52-week loan reports ~12% APR (not 2.7618%)
  const wk = core.evaluateServicingLoan({
    id: 'WEEKLY-WASM',
    name: 'Weekly',
    description: 'Weekly',
    startDate: '2025-01-01',
    snapshotDate: '2025-01-15',
    principalCents: 1000000,
    annualRateBps: 1200,
    termMonths: 52,
    termExtensionMonths: 0,
    originationFeeCents: 0,
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_EVEN',
    paymentFrequency: 'WEEKLY',
  });
  assert.ok(
    Math.abs(wk.tila.annualPercentageRatePct - 12.0) < 0.25,
    `weekly 12% APR expected ~12%, got ${wk.tila.annualPercentageRatePct}`,
  );
  pass();
}

}
