import assert from 'node:assert/strict';

export function runRegressionsV05ToV10(ctx) {
  const { core, rawWasm, args, MAX_MONETARY_CENTS, AUDIT_34T_CENTS, MAX_SAFE, expectThrows, expectThrowsMatching, pass } = ctx;
  // === v0.5.0 Issues #110, #111, #112, #113, #114, #115, #117, #118 live WASM regressions ===
  {
    const allModels = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
    const base11x = (bm, snap) => ({
      id: 'V05',
      name: 'V05',
      startDate: '2026-01-01',
      snapshotDate: snap,
      principalCents: 1_000_000,
      annualRateBps: 1200,
      annualRatePct: 12,
      termMonths: 12,
      billingModel: bm,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
    });
    const pay11x = (id, effectiveDate, amountCents, applyTo) => ({
      id,
      effectiveDate,
      amountCents,
      active: true,
      ...(applyTo ? { applyTo } : {}),
    });

    // #110: raised payment does not falsely trigger SKIP_ALREADY_PAID
    for (const bm of allModels) {
      const r110 = core.evaluateServicingLoan({
        ...base11x(bm, '2026-06-15'),
        changes: [
          { type: 'PAYMENT', id: 'P', effectiveDate: '2026-02-01', firstDueDate: '2026-03-01', paymentCents: 150_000 },
          { type: 'SKIP', id: 'S', effectiveDate: '2026-06-01', dueDate: '2026-06-01', interest: 'NEXT_PAYMENTS' },
        ],
        deposits: [
          pay11x('p0', '2026-02-01', 88_849),
          pay11x('p1', '2026-03-01', 150_000),
          pay11x('p2', '2026-04-01', 150_000),
          pay11x('p3', '2026-05-01', 150_000),
        ],
      });
      const june = r110.bills.find((b) => b.dueDate === '2026-06-01');
      assert.equal(june.totalDueCents, 0, `#110 ${bm}`);
      assert.equal(r110.warnings.some((w) => w.code === 'SKIP_ALREADY_PAID'), false, `#110 warn ${bm}`);
    }
    pass();

    // #112 & #117: MODIFY with missed bills clears cleanly & declares skippedChecks honestly
    const modifyInput = {
      ...base11x('AMORTIZED', '2026-07-01'),
      contractPaymentCents: 88_849,
      deposits: [1, 2, 3, 4].map((m) => pay11x(`p${m}`, `2026-0${m + 1}-01`, 88_849)),
      changes: [{
        type: 'MODIFY',
        id: 'M',
        effectiveDate: '2026-07-01',
        firstDueDate: '2026-08-01',
        payments: 12,
        annualRatePct: 6,
        unpaidInterest: 'ADD_TO_PRINCIPAL',
        pastDueBills: 'CLEAR',
      }],
    };
    const r112 = core.evaluateServicingLoan(modifyInput);
    assert.equal(r112.modifications[0].newPrincipalCents, 692_618);
    assert.equal(r112.modifications[0].paymentCents, 59_611);
    const cert112 = core.certifyServicingLoan(modifyInput);
    assert.equal(cert112.status, 'CERTIFIED');
    assert.ok(Array.isArray(cert112.skippedChecks) && cert112.skippedChecks.length > 0, '#117 skippedChecks MODIFY');
    pass();

    // #115: MOB BY_DAYS on-date extra principal & AMORTIZED continuous payoff stub
    const r115Mob = core.evaluateServicingLoan({
      ...base11x('MONTHLY_ON_BALANCE', '2026-04-16'),
      partialMonths: { periodLength: 'WHOLE', extraPrincipal: 'BY_DAYS' },
      deposits: [
        pay11x('p1', '2026-02-01', 88_849),
        pay11x('p2', '2026-03-01', 88_849),
        pay11x('p3', '2026-04-01', 88_849),
        pay11x('x', '2026-04-16', 200_000, ['PRINCIPAL']),
      ],
    });
    assert.equal(r115Mob.summary.payoffQuoteCents, 564_885, '#115 MOB 04-16');
    const r115Am = core.evaluateServicingLoan({
      ...base11x('AMORTIZED', '2026-04-30'),
      deposits: [
        pay11x('p1', '2026-02-01', 88_849),
        pay11x('p2', '2026-03-01', 88_849),
        pay11x('p3', '2026-04-01', 88_849),
        pay11x('x', '2026-04-16', 200_000, ['PRINCIPAL']),
      ],
    });
    assert.equal(r115Am.summary.payoffQuoteCents, 568_437, '#115 AMORTIZED 04-30');
    pass();

    // #117: AT_END & NEXT_BILL skip waiting interest handoff + empty skippedChecks on AT_END
    for (const [rule, field] of [
      ['AT_END', 'atEndDeferredInterestCents'],
      ['NEXT_BILL', 'nextBillDeferredInterestCents'],
    ]) {
      for (const bm of allModels) {
        const inp = {
          ...base11x(bm, '2026-04-01'),
          changes: [{ type: 'SKIP', id: 'S', effectiveDate: '2026-04-01', dueDate: '2026-04-01', interest: rule }],
          deposits: [pay11x('p1', '2026-02-01', 88_849), pay11x('p2', '2026-03-01', 88_849)],
        };
        const r = core.evaluateServicingLoan(inp);
        assert.equal(r.summary.payoffQuoteCents, 849_929, `#117 ${rule} ${bm}`);
        assert.equal(r.closingSnapshot[field], 8_415, `#117 ${rule} ${bm} closingSnapshot.${field}`);
        const cert = core.certifyServicingLoan(inp);
        assert.equal(cert.status, 'CERTIFIED', `#117 cert ${rule} ${bm}`);
        assert.deepEqual(cert.skippedChecks, [], `#117 empty skippedChecks ${rule} ${bm}`);
      }
    }
    pass();

    // #118: MOB RECALCULATE freezes contract rate at agreed_cutoff
    const r118 = core.evaluateServicingLoan({
      ...base11x('MONTHLY_ON_BALANCE', '2026-03-01'),
      deposits: [pay11x('p1', '2026-02-01', 88_849), pay11x('p2', '2026-03-01', 88_849)],
      changes: [
        { type: 'RATE', id: 'R1', effectiveDate: '2026-03-01', annualRatePct: 9, payment: 'RECALCULATE' },
        { type: 'RATE', id: 'R2', effectiveDate: '2026-05-01', annualRatePct: 6, payment: 'KEEP' },
      ],
    });
    assert.equal(r118.bills[3].totalDueCents, 87_662, '#118 MOB RECALCULATE');
    pass();

    // #113: generatePayoffSchedule, lateFeeRule single pass, monthEndTotals smoke in WASM
    const psFast = core.generatePayoffSchedule(
      { ...base11x('DAILY_SIMPLE_INTEREST', '2026-03-15'), deposits: [pay11x('p1', '2026-02-01', 88_849)] },
      '2026-03-15',
      '2026-04-15',
    );
    assert.equal(psFast.days.length, 32, '#113 payoffSchedule days');
    const lfFast = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-08-15'),
      deposits: [pay11x('p1', '2026-02-01', 88_849)],
      lateFeeRule: {
        graceDays: 10,
        extendGraceToBusinessDay: false,
        calculation: { mode: 'FLAT_CENTS', flatCents: 2500 },
        maxOccurrencesPerPeriod: 1,
        antiPyramiding: true,
        applyToLoan: false,
      },
    });
    assert.ok(lfFast.lateFees.length >= 5, '#113 lateFeeRule checks');
    const meFast = core.monthEndTotals({
      loan: { ...base11x('DAILY_SIMPLE_INTEREST', '2026-04-30'), deposits: [pay11x('p1', '2026-02-01', 88_849)] },
      from: '2026-04-01',
      through: '2026-04-30',
      enteredThrough: '2026-05-05',
    });
    assert.equal(meFast.principal.corrections.netChangeCents, 0, '#113 monthEndTotals short-circuit');
    pass();

    // #119: IO paid-ahead carry-forward, late fee pushed interest retention, extra principal bill refresh
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const r119Fee = core.evaluateServicingLoan({
        ...base11x(bm, '2026-02-01'),
        interestOnlyPeriods: 6,
        fees: [{ id: 'F', effectiveDate: '2026-02-01', amountCents: 2500, kind: 'LATE' }],
        deposits: [pay11x('p1', '2026-02-01', 10_000)],
      });
      assert.equal(r119Fee.summary.payoffQuoteCents, 1_002_500, `#119.2 ${bm} payoff`);
      const r119Extra = core.evaluateServicingLoan({
        ...base11x(bm, '2026-02-01'),
        interestOnlyPeriods: 6,
        deposits: [
          pay11x('p1', '2026-02-01', 10_000),
          { id: 'p2', effectiveDate: '2026-02-01', amountCents: 200_000, applyTo: ['PRINCIPAL'] },
        ],
      });
      assert.equal(r119Extra.bills[1].totalDueCents, 8_000, `#119.3 ${bm} bill 2`);
      const r119Ahead = core.evaluateServicingLoan({
        ...base11x(bm, '2026-02-01'),
        interestOnlyPeriods: 6,
        deposits: [pay11x('p1', '2026-02-01', 50_000)],
      });
      for (const b of r119Ahead.bills) {
        assert.ok(b.totalPaidCents <= b.totalDueCents, `#119.1 ${bm} bill ${b.billNo} paid<=due`);
      }
      assert.equal(
        core.certifyServicingLoan({
          ...base11x(bm, '2026-02-01'),
          interestOnlyPeriods: 6,
          deposits: [pay11x('p1', '2026-02-01', 50_000)],
        }).status,
        'CERTIFIED',
        `#119.1 ${bm} certified`,
      );
    }
    pass();

    // #120: MODIFY setAsideCents & findModificationTerms exact-engine search
    const r120 = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-06-01'),
      deposits: [1, 2, 3, 4, 5].map((m) => pay11x(`p${m}`, `2026-0${m + 1}-01`, 88_849)),
      changes: [{ type: 'MODIFY', id: 'M', effectiveDate: '2026-06-01', firstDueDate: '2026-07-01', payments: 7, setAsideCents: 100_000 }],
    });
    assert.equal(r120.modifications[0].paymentCents, 73_986, '#120.1 paymentCents');
    assert.equal(r120.modifications[0].lastPaymentCents, 173_986, '#120.1 lastPaymentCents');
    const fm120 = core.findModificationTerms({
      loan: {
        ...base11x('MONTHLY_ON_BALANCE', '2026-06-10'),
        deposits: [1, 2, 3].map((m) => pay11x(`p${m}`, `2026-0${m + 1}-01`, 88_849)),
      },
      effectiveDate: '2026-06-10',
      firstDueDate: '2026-07-01',
      targetPaymentCents: 74_000,
      maxAddedPayments: 12,
      pastDueBills: 'CLEAR',
    });
    assert.equal(fm120.reachedTarget, fm120.achievedPaymentCents <= 74_000, '#120.3 reachedTarget');
    assert.equal(fm120.payments, 12, '#120.3 payments');
    assert.equal(fm120.achievedPaymentCents, 68_960, '#120.3 achievedPaymentCents');
    assert.ok(
      Math.abs(fm120.lastPaymentCents - fm120.achievedPaymentCents) <= 5,
      `#120.3 spread ${fm120.lastPaymentCents} vs ${fm120.achievedPaymentCents}`,
    );
    pass();

    // #121: splitBetweenOwners balance-day carryover, servicingFeeConvention, lateFeesTo
    const r121 = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-03-01'),
      principalCents: 10_000_000,
      termMonths: 36,
      convention: 'ACTUAL_365',
      deposits: [
        pay11x('p1', '2026-02-01', 332_143),
        { id: 'x', effectiveDate: '2026-02-16', amountCents: 500_000, applyTo: ['PRINCIPAL'] },
        pay11x('p2', '2026-03-01', 332_143),
      ],
    });
    const sp121 = core.splitBetweenOwners({
      report: r121,
      owners: [{ id: 'bank', shareBps: 9000 }, { id: 'lender', shareBps: 1000 }],
      servicingFeeAnnualPct: 1,
    });
    assert.equal(sp121.totalServicingFeeCents, 15_810, '#121.1 fee carryover');
    const r121Fee = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-02-16'),
      principalCents: 10_000_000,
      termMonths: 36,
      convention: 'ACTUAL_365',
      fees: [{ id: 'F', effectiveDate: '2026-02-12', amountCents: 2500, kind: 'LATE' }],
      deposits: [
        pay11x('p1', '2026-02-01', 332_143),
        { id: 'f1', effectiveDate: '2026-02-16', amountCents: 2500, applyTo: ['FEES'] },
      ],
    });
    const sp121Serv = core.splitBetweenOwners({
      report: r121Fee,
      owners: [{ id: 'bank', shareBps: 9000 }, { id: 'lender', shareBps: 1000 }],
      servicingFeeAnnualPct: 1,
      servicingFeeConvention: 'THIRTY_360',
      lateFeesTo: 'SERVICER',
    });
    assert.equal(sp121Serv.totalServicerFeesCents, 2500, '#121 lateFeesTo SERVICER');
    assert.equal(sp121Serv.totalServicingFeeCents, 8333, '#121 servicingFeeConvention THIRTY_360');
    pass();

    // #122: applyTo: ['FEES'] never fills bill gaps
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const r122 = core.evaluateServicingLoan({
        ...base11x(bm, '2026-02-20'),
        contractPaymentCents: 88_849,
        fees: [{ id: 'L1', effectiveDate: '2026-02-03', amountCents: 2500, kind: 'LATE' }],
        deposits: [
          { id: 'F1', effectiveDate: '2026-02-10', amountCents: 2500, applyTo: ['FEES'] },
          pay11x('B1', '2026-02-20', 86_349),
        ],
      });
      assert.equal(r122.summary.totalPastDueCents, 2500, `#122 ${bm} past due`);
      assert.equal(r122.highlights.daysPastDue, 19, `#122 ${bm} dpd`);
    }
    pass();

    // #123: certificate passes on SKIP AT_END + late fee in MOB IO
    const c123 = core.certifyServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-03-20'),
      deposits: [pay11x('p1', '2026-02-01', 88_849), pay11x('p2', '2026-03-01', 88_849)],
      changes: [{ type: 'SKIP', id: 'S', effectiveDate: '2026-03-10', dueDate: '2026-04-01', interest: 'AT_END' }],
    });
    assert.equal(c123.status, 'CERTIFIED', '#123.3 cert');
    pass();

    // #124: lateFeeRule handoff past grace, returned payment, billDueDate, maxOccurrencesPerPeriod > 1 error
    const lfRule124 = { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 2500 }, applyToLoan: true };
    const r124Ret = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-02-20'),
      contractPaymentCents: 88_849,
      lateFeeRule: lfRule124,
      deposits: [{ id: 'p1', effectiveDate: '2026-02-01', amountCents: 88_849, returnedDate: '2026-02-16' }],
    });
    assert.equal(r124Ret.summary.unpaidFeesCents, 2500, '#124.2 returned fee');
    assert.equal(r124Ret.lateFees[0].feeDate, '2026-02-16', '#124.2 feeDate');
    const r124Bdd = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-03-20'),
      contractPaymentCents: 88_849,
      lateFeeRule: lfRule124,
      deposits: [pay11x('p1', '2026-02-12', 88_849), pay11x('p2', '2026-03-01', 88_849)],
      fees: [{ id: 'F', kind: 'LATE', effectiveDate: '2026-03-02', amountCents: 2500, billDueDate: '2026-02-01' }],
    });
    assert.equal(r124Bdd.lateFees[0].status, 'MATCHES', '#124.3 billDueDate');
    assert.throws(
      () => core.evaluateServicingLoan({
        ...base11x('DAILY_SIMPLE_INTEREST', '2026-03-20'),
        lateFeeRule: { ...lfRule124, maxOccurrencesPerPeriod: 2 },
      }),
      /maxOccurrencesPerPeriod/,
      '#124 maxOccurrencesPerPeriod > 1 rejects',
    );
    pass();

    // #125: later firstDueDate on RATE/TERM + SCRA FIRST_DUE_DATE_IGNORED warning
    const r125Rate = core.evaluateServicingLoan({
      ...base11x('AMORTIZED', '2026-03-10'),
      contractPaymentCents: 88_849,
      deposits: [pay11x('p1', '2026-02-01', 88_849), pay11x('p2', '2026-03-01', 88_849)],
      changes: [{ type: 'RATE', id: 'C', effectiveDate: '2026-03-10', firstDueDate: '2026-07-01', annualRatePct: 18, payment: 'RECALCULATE' }],
    });
    assert.equal(r125Rate.bills[4].totalDueCents, 88_849, '#125.2 June old payment');
    assert.equal(r125Rate.bills[5].totalDueCents, 92_159, '#125.2 July new payment');
    const r125Scra = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-03-10'),
      contractPaymentCents: 88_849,
      deposits: [pay11x('p1', '2026-02-01', 88_849), pay11x('p2', '2026-03-01', 88_849)],
      changes: [{ type: 'RATE', id: 'S', effectiveDate: '2026-03-10', firstDueDate: '2026-07-01', annualRatePct: 6, payment: 'REDUCE_BY_INTEREST_SAVED' }],
    });
    assert.ok(r125Scra.warnings.some((w) => w.code === 'FIRST_DUE_DATE_IGNORED'), '#125 SCRA warning');
    pass();

    // #127: principal paid off early via applyTo: ['PRINCIPAL']
    const base127 = (billingModel, snapshotDate, deposits) => ({
      id: 'A',
      name: 'A',
      startDate: '2026-01-01',
      snapshotDate,
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      billingModel,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      deposits,
    });
    const askedDue127 = (rep, snap) =>
      rep.bills.filter((b) => b.dueDate <= snap).reduce((s, b) => s + b.remainingDueCents, 0);
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const c1 = core.evaluateServicingLoan(
        base127(bm, '2027-01-01', [
          pay11x('p0', '2026-02-01', 88_849),
          pay11x('p1', '2026-03-01', 88_849),
          { id: 'p2', effectiveDate: '2026-03-01', amountCents: 841_514, applyTo: ['PRINCIPAL'] },
        ]),
      );
      assert.equal(c1.summary.payoffQuoteCents, 0, `#127 case1 ${bm} payoff`);
      assert.equal(askedDue127(c1, '2027-01-01'), 0, `#127 case1 ${bm} asked`);
    }
    for (const [bm, want] of [
      ['DAILY_SIMPLE_INTEREST', 13_817],
      ['MONTHLY_ON_BALANCE', 9_212],
      ['AMORTIZED', 13_420],
    ]) {
      const c2 = core.evaluateServicingLoan(
        base127(bm, '2027-01-01', [
          pay11x('p0', '2026-02-01', 88_849),
          { id: 'p1', effectiveDate: '2026-03-16', amountCents: 921_151, applyTo: ['PRINCIPAL'] },
        ]),
      );
      assert.equal(c2.summary.payoffQuoteCents, want, `#127 case2 ${bm} payoff`);
      assert.equal(askedDue127(c2, '2027-01-01'), want, `#127 case2 ${bm} asked`);
    }
    pass();

    // #128: SKIP with AT_END when the loan ends early
    const day128 = (n) => `${2026 + Math.floor(n / 12)}-${String((n % 12) + 1).padStart(2, '0')}-01`;
    const run128 = (bm, changes, more) => {
      const deposits = [];
      let lastAsked = 0;
      for (let n = 1; n <= 25; n++) {
        const snap = day128(n);
        const rep = core.evaluateServicingLoan({
          id: 'A',
          name: 'A',
          startDate: '2026-01-01',
          snapshotDate: snap,
          principalCents: 1_000_000,
          annualRatePct: 12,
          termMonths: 24,
          billingModel: bm,
          changes,
          allocationStrategy: 'FIFO',
          convention: 'THIRTY_360',
          roundingMode: 'ROUND_HALF_UP',
          deposits: [...deposits, ...more].filter((d) => d.effectiveDate <= snap),
        });
        const asked = askedDue127(rep, snap);
        if (asked > 0) {
          lastAsked = asked;
          deposits.push({ id: `p${n}`, effectiveDate: snap, amountCents: asked });
        }
      }
      const fin = core.evaluateServicingLoan({
        id: 'A',
        name: 'A',
        startDate: '2026-01-01',
        snapshotDate: day128(26),
        principalCents: 1_000_000,
        annualRatePct: 12,
        termMonths: 24,
        billingModel: bm,
        changes,
        allocationStrategy: 'FIFO',
        convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP',
        deposits: [...deposits, ...more],
      });
      const total = [...deposits, ...more].reduce((s, d) => s + d.amountCents, 0);
      return { lastAsked, total, overpay: fin.summary.unallocatedOverpaymentCents, payoff: fin.summary.payoffQuoteCents };
    };
    const skip128 = { type: 'SKIP', id: 'S', effectiveDate: '2026-02-01', dueDate: '2026-03-01', interest: 'AT_END' };
    const r128MobExtra = run128('MONTHLY_ON_BALANCE', [skip128], [{ id: 'x', effectiveDate: '2026-05-01', amountCents: 200_000, applyTo: ['PRINCIPAL'] }]);
    assert.equal(r128MobExtra.lastAsked, 3_592, '#128 extra MOB last bill');
    assert.equal(r128MobExtra.total, 1_097_979, '#128 extra MOB total');
    assert.equal(r128MobExtra.overpay, 0, '#128 extra MOB overpay');
    assert.equal(r128MobExtra.payoff, 0, '#128 extra MOB payoff');
    const raise128 = { type: 'PAYMENT', id: 'P', effectiveDate: '2026-02-01', firstDueDate: '2026-02-01', paymentCents: 65_000 };
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const r128P = run128(bm, [skip128, raise128], []);
      assert.equal(r128P.lastAsked, 60_776, `#128 raise ${bm} last bill`);
      assert.equal(r128P.total, 1_100_776, `#128 raise ${bm} total`);
      assert.equal(r128P.overpay, 0, `#128 raise ${bm} overpay`);
      assert.equal(r128P.payoff, 0, `#128 raise ${bm} payoff`);
    }
    pass();

    // #130: SKIP on a loan taken over with past-due bills
    const base130 = {
      id: 'A',
      name: 'A',
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      contractPaymentCents: 88_849,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
    };
    const day130 = (n) => (n < 12 ? `2026-${String(n + 1).padStart(2, '0')}-01` : `2027-${String(n - 11).padStart(2, '0')}-01`);
    const run130 = (bm, interest) => {
      const paid = [pay11x('p1', day130(1), 88_849)];
      const opening = core.evaluateServicingLoan({ ...base130, billingModel: bm, snapshotDate: day130(3), deposits: paid }).closingSnapshot;
      const out = [];
      for (const takenOver of [false, true]) {
        const deps = takenOver ? [] : [...paid];
        let june = 0;
        let july = 0;
        let last = 0;
        for (let n = 4; n <= 13; n++) {
          const snap = day130(n);
          const rep = core.evaluateServicingLoan({
            ...base130,
            billingModel: bm,
            ...(takenOver && { opening }),
            snapshotDate: snap,
            deposits: deps,
            changes: [{ type: 'SKIP', id: 'S', effectiveDate: '2026-04-10', dueDate: '2026-06-01', interest }],
          });
          const asked = askedDue127(rep, snap);
          if (n === 5) june = rep.summary.payoffQuoteCents;
          if (n === 6) july = asked;
          if (n === 13) last = asked;
          if (asked > 0) deps.push({ id: `q${n}`, effectiveDate: snap, amountCents: asked });
        }
        out.push({ june, july, last });
      }
      assert.deepEqual(out[1], out[0], `#130 ${bm} ${interest} taken_over vs one_piece`);
      return out[0];
    };
    const r130W = run130('MONTHLY_ON_BALANCE', 'WAIVED');
    assert.equal(r130W.june, 682_240);
    assert.equal(r130W.last, 91_443);
    const r130AE = run130('MONTHLY_ON_BALANCE', 'AT_END');
    assert.equal(r130AE.last, 98_265);
    for (const bm of ['MONTHLY_ON_BALANCE', 'DAILY_SIMPLE_INTEREST']) {
      const r130NB = run130(bm, 'NEXT_BILL');
      assert.equal(r130NB.july, 95_647, `#130 NEXT_BILL ${bm} july`);
      assert.equal(r130NB.last, 91_468, `#130 NEXT_BILL ${bm} last`);
    }
    pass();

    // #131, #132, #134: IO bill tracking, AMORTIZED hardship changes, same-day ordering
    const base131 = {
      id: 'A',
      name: 'A',
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
    };
    const paid131 = [pay11x('p1', '2026-02-01', 10_000)];
    const extra131 = [...paid131, { id: 'x', effectiveDate: '2026-02-01', amountCents: 100_000, applyTo: ['PRINCIPAL'] }];
    const cases131 = [
      ['1. skip NEXT_BILL', paid131, { type: 'SKIP', effectiveDate: '2026-02-10', dueDate: '2026-03-01', interest: 'NEXT_BILL' }, 20_000],
      ['2. skip extra', extra131, { type: 'SKIP', effectiveDate: '2026-02-10', dueDate: '2026-03-01', interest: 'NEXT_BILL' }, 18_000],
      ['3. ADD_TO_PRINCIPAL', paid131, { type: 'ADD_TO_PRINCIPAL', effectiveDate: '2026-03-01', interestCents: 'ALL' }, 10_100],
      ['4. FORGIVE', paid131, { type: 'FORGIVE', effectiveDate: '2026-03-01', interestCents: 10_000 }, 10_000],
      ['5. SET_ASIDE', paid131, { type: 'SET_ASIDE', effectiveDate: '2026-03-01', interestCents: 10_000 }, 10_000],
      ['6. RE_AGE false', paid131, { type: 'RE_AGE', effectiveDate: '2026-03-16', moveMissedToEnd: false }, 10_000],
    ];
    for (const [label, deps, ch, want] of cases131) {
      for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
        const rep = core.evaluateServicingLoan({
          ...base131,
          interestOnlyPeriods: 5,
          billingModel: bm,
          snapshotDate: '2026-04-01',
          deposits: deps,
          changes: [{ id: 'C', ...ch }],
        });
        assert.equal(askedDue127(rep, '2026-04-01'), want, `#131 ${label} ${bm}`);
      }
    }
    {
      const deps = [pay11x('p1', '2026-02-01', 10_000)];
      let aug = 0;
      let last = 0;
      for (let n = 3; n <= 13; n++) {
        const snap = day130(n);
        const rep = core.evaluateServicingLoan({
          ...base131,
          interestOnlyPeriods: 5,
          billingModel: 'DAILY_SIMPLE_INTEREST',
          snapshotDate: snap,
          deposits: deps,
          changes: [{ id: 'C', type: 'SKIP', effectiveDate: '2026-02-10', dueDate: '2026-03-01', interest: 'NEXT_BILL' }],
        });
        const a = askedDue127(rep, snap);
        if (snap === '2026-08-01') aug = a;
        if (a > 0) {
          last = a;
          deps.push(pay11x(`q${n}`, snap, a));
        }
      }
      assert.equal(aug, 148_628, '#131 DSI 2026-08-01');
      assert.equal(last, 3, '#131 DSI last bill');
    }
    pass();

    // #132: AMORTIZED RE_AGE, SET_ASIDE $50 all 3 models, IO FORGIVE $100
    {
      const deps = [pay11x('p1', '2026-02-01', 88_849)];
      const ch = { id: 'C', type: 'RE_AGE', effectiveDate: '2026-04-01' };
      const r0 = core.evaluateServicingLoan({ ...base131, billingModel: 'AMORTIZED', snapshotDate: '2026-04-01', deposits: deps, changes: [ch] });
      assert.equal(r0.summary.payoffQuoteCents, 938_778, '#132 AMORTIZED RE_AGE payoff');
      let last = 0;
      for (let n = 3; n <= 15; n++) {
        const snap = n === 3 ? '2026-04-02' : day130(n);
        const r = core.evaluateServicingLoan({ ...base131, billingModel: 'AMORTIZED', snapshotDate: snap, deposits: deps, changes: [ch] });
        const a = askedDue127(r, snap);
        if (a > 0) {
          last = a;
          deps.push(pay11x(`q${n}`, snap, a));
        }
      }
      assert.equal(last, 106_474, '#132 AMORTIZED RE_AGE last');
    }
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const deps = [pay11x('p1', '2026-02-01', 88_849)];
      const ch = { id: 'C', type: 'SET_ASIDE', effectiveDate: '2026-03-01', interestCents: 5_000 };
      const r0 = core.evaluateServicingLoan({ ...base131, billingModel: bm, snapshotDate: '2026-03-01', deposits: deps, changes: [ch] });
      assert.equal(r0.summary.setAsideCents, 5_000, `#132 SET_ASIDE ${bm}`);
      assert.equal(r0.bills[1].remainingDueCents, 83_849, `#132 SET_ASIDE ${bm} March`);
      let last = 0;
      for (let n = 2; n <= 13; n++) {
        const snap = n === 2 ? '2026-03-02' : day130(n);
        const r = core.evaluateServicingLoan({ ...base131, billingModel: bm, snapshotDate: snap, deposits: deps, changes: [ch] });
        const a = askedDue127(r, snap);
        if (a > 0) {
          last = a;
          deps.push(pay11x(`q${n}`, snap, a));
        }
      }
      assert.equal(last, bm === 'DAILY_SIMPLE_INTEREST' ? 93_880 : 93_847, `#132 SET_ASIDE ${bm} last`);

      const rForg = core.evaluateServicingLoan({
        ...base131,
        interestOnlyPeriods: 5,
        billingModel: bm,
        snapshotDate: '2026-03-01',
        deposits: [pay11x('p1', '2026-02-01', 10_000)],
        changes: [{ id: 'C', type: 'FORGIVE', effectiveDate: '2026-03-01', interestCents: 10_000 }],
      });
      assert.equal(rForg.summary.payoffQuoteCents, 1_000_000, `#132 IO FORGIVE ${bm} payoff`);
      assert.equal(rForg.bills[1].remainingDueCents, 0, `#132 IO FORGIVE ${bm} March`);
    }
    pass();

    // #134: same-day ADD_TO_PRINCIPAL / SET_ASIDE + same-day payment, and TERM recalc after deposit
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      for (const ch of [
        { id: 'C', type: 'ADD_TO_PRINCIPAL', effectiveDate: '2026-03-01', interestCents: 5_000 },
        { id: 'C', type: 'SET_ASIDE', effectiveDate: '2026-03-01', interestCents: 5_000 },
      ]) {
        const input = {
          ...base131,
          billingModel: bm,
          snapshotDate: '2026-03-01',
          deposits: [pay11x('p1', '2026-02-01', 88_849), pay11x('p2', '2026-03-01', 83_849)],
          changes: [ch],
        };
        const r = core.evaluateServicingLoan(input);
        assert.equal(r.bills[1].remainingDueCents, 0, `#134 ${ch.type} ${bm} March`);
        assert.equal(core.certifyServicingLoan(input).status, 'CERTIFIED', `#134 ${ch.type} ${bm} cert`);
      }
    }
    const run134Recalc = (extraDate) =>
      core.evaluateServicingLoan({
        ...base131,
        billingModel: 'MONTHLY_ON_BALANCE',
        snapshotDate: '2026-04-01',
        deposits: [pay11x('p1', '2026-02-01', 88_849), { id: 'x', effectiveDate: extraDate, amountCents: 200_000, applyTo: ['PRINCIPAL'] }],
        changes: [{ id: 'T', type: 'TERM', effectiveDate: '2026-03-16', addPayments: 6, payment: 'RECALCULATE' }],
      }).bills[3].totalDueCents;
    assert.equal(run134Recalc('2026-03-16'), 43_587, '#134 same-day extra + TERM recalc');
    assert.equal(run134Recalc('2026-03-17'), 57_176, '#134 next-day extra + TERM recalc');
    pass();

    // #135: post-payoff per-term fees stay $0, preBillDays payoff exact, post-payoff dated fee/int adj/advance reopen & certify, negative int adj warns
    const everyFee = (feeCents) => Array.from({ length: 12 }, (_, i) => ({ period: i + 1, feeCents, label: 'Service' }));
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      // 1. Per-term $5 fee after 03-01 payoff
      const mk135 = (snap, deps, extra = {}) => ({
        ...base131,
        billingModel: bm,
        snapshotDate: snap,
        deposits: deps,
        ...extra,
      });
      const feb135 = [pay11x('p1', '2026-02-01', 88_849)];
      const qFee = core.evaluateServicingLoan(mk135('2026-03-01', feb135, { perTermFees: everyFee(500) })).summary.payoffQuoteCents;
      const depsFee = [...feb135, pay11x('p2', '2026-03-01', qFee)];
      for (const d of ['2026-04-16', '2026-05-01', '2026-11-01']) {
        const l = mk135(d, depsFee, { perTermFees: everyFee(500) });
        const r = core.evaluateServicingLoan(l);
        assert.equal(r.summary.payoffQuoteCents, 0, `#135 fee ${bm} ${d}`);
        assert.equal(r.highlights.isPaidInFull, true, `#135 fee ${bm} ${d} paid`);
        assert.equal(core.certifyServicingLoan(l).status, 'CERTIFIED', `#135 fee ${bm} ${d} cert`);
      }

      // 2. preBillDays: 15 + $25 per-term fee paid off on 2026-02-20
      const qPb = core.evaluateServicingLoan(mk135('2026-02-20', feb135, { preBillDays: 15, perTermFees: everyFee(2500) })).summary.payoffQuoteCents;
      const lPb = mk135('2026-02-20', [...feb135, pay11x('p2', '2026-02-20', qPb)], { preBillDays: 15, perTermFees: everyFee(2500) });
      const rPb = core.evaluateServicingLoan(lPb);
      assert.equal(rPb.summary.payoffQuoteCents, 0, `#135 preBillDays ${bm}`);
      assert.equal(rPb.highlights.isPaidInFull, true, `#135 preBillDays ${bm} paid`);
      assert.equal(core.certifyServicingLoan(lPb).status, 'CERTIFIED', `#135 preBillDays ${bm} cert`);

      // 3. Post-payoff dated fee ($25), +$20 int adj, -$20 int adj warning, and +$500 advance ($502.50/$505/$535)
      const qBase = core.evaluateServicingLoan(mk135('2026-03-01', feb135)).summary.payoffQuoteCents;
      const depsBase = [...feb135, pay11x('p2', '2026-03-01', qBase)];
      const lDf = mk135('2026-04-30', depsBase, { fees: [{ id: 'F', effectiveDate: '2026-04-10', amountCents: 2500, kind: 'OTHER' }] });
      assert.equal(core.evaluateServicingLoan(lDf).summary.payoffQuoteCents, 2500, `#135 dated fee ${bm}`);
      assert.equal(core.certifyServicingLoan(lDf).status, 'CERTIFIED', `#135 dated fee ${bm} cert`);

      const lIaPos = mk135('2026-04-30', depsBase, { interestAdjustments: [{ id: 'IA', effectiveDate: '2026-04-01', amountCents: 2000 }] });
      assert.equal(core.evaluateServicingLoan(lIaPos).summary.payoffQuoteCents, 2000, `#135 +intAdj ${bm}`);
      assert.equal(core.certifyServicingLoan(lIaPos).status, 'CERTIFIED', `#135 +intAdj ${bm} cert`);

      const lIaNeg = mk135('2026-04-30', depsBase, { interestAdjustments: [{ id: 'IAN', effectiveDate: '2026-04-01', amountCents: -2000 }] });
      const rIaNeg = core.evaluateServicingLoan(lIaNeg);
      assert.equal(rIaNeg.summary.payoffQuoteCents, 0, `#135 -intAdj ${bm}`);
      assert.ok(rIaNeg.warnings.some((w) => w.code === 'POST_PAYOFF_INTEREST_CREDIT'), `#135 -intAdj warning ${bm}`);

      for (const [d, exp] of [['2026-04-16', 50_250], ['2026-05-01', 50_500], ['2026-11-01', 53_500]]) {
        const lAdv = mk135(d, depsBase, { balanceModifications: [{ id: 'B', effectiveDate: '2026-04-01', amountCents: 50_000 }] });
        assert.equal(core.evaluateServicingLoan(lAdv).summary.payoffQuoteCents, exp, `#135 advance ${bm} ${d}`);
        assert.equal(core.certifyServicingLoan(lAdv).status, 'CERTIFIED', `#135 advance ${bm} ${d} cert`);
      }
    }
    pass();

    // #136: AMORTIZED mid-month balance mods/rebuild & MOB BY_DAYS initial schedule
    const paid3x = ['2026-02-01', '2026-03-01', '2026-04-01'].map((d, i) => pay11x(`p${i}`, d, 88_849));
    const l136Adv = {
      ...base131,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-04-30',
      partialMonths: 'BY_DAYS',
      deposits: paid3x,
      balanceModifications: [{ id: 'B', effectiveDate: '2026-04-11', amountCents: 500_000 }],
    };
    const r136Adv = core.evaluateServicingLoan(l136Adv);
    assert.equal(r136Adv.summary.payoffQuoteCents, 1_271_604, '#136 AMORTIZED advance payoff 04-30');
    assert.equal(r136Adv.bills[3].scheduledInterestCents, 10_944, '#136 AMORTIZED advance May int');
    assert.equal(core.certifyServicingLoan(l136Adv).status, 'CERTIFIED', '#136 AMORTIZED advance cert');

    const l136Reb = {
      ...base131,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-05-01',
      partialMonths: 'BY_DAYS',
      deposits: paid3x,
      balanceModifications: [{ id: 'B', effectiveDate: '2026-04-16', amountCents: 500_000 }],
      rateOverrides: [{ effectiveDate: '2026-04-16', annualRatePct: 6 }],
    };
    const r136Reb = core.evaluateServicingLoan(l136Reb);
    assert.equal(r136Reb.bills[3].scheduledInterestCents, 6_958, '#136 AMORTIZED rebuild May int');
    assert.equal(r136Reb.summary.payoffQuoteCents, 1_268_038, '#136 AMORTIZED rebuild payoff 05-01');
    assert.equal(core.certifyServicingLoan(l136Reb).status, 'CERTIFIED', '#136 AMORTIZED rebuild cert');

    const l136Mob = { ...l136Adv, billingModel: 'MONTHLY_ON_BALANCE' };
    const r136Mob = core.evaluateServicingLoan(l136Mob);
    assert.equal(r136Mob.bills[3].scheduledInterestCents, 10_944, '#136 MOB BY_DAYS May int');
    assert.equal(r136Mob.summary.payoffQuoteCents, 1_271_604, '#136 MOB BY_DAYS payoff 04-30');
    assert.equal(core.certifyServicingLoan(l136Mob).status, 'CERTIFIED', '#136 MOB BY_DAYS cert');
    pass();

    // #138: Row B ($25/bill inside, NO hidden_future_fee skip, exact interest) & Row C (customWaterfall CERTIFIED all 3 models)
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const l138B = { ...base131, billingModel: bm, snapshotDate: '2026-01-01', perTermFees: everyFee(2500) };
      const r138B = core.evaluateServicingLoan(l138B);
      const expLast = bm === 'AMORTIZED' ? 118_847 : 120_553;
      assert.equal(r138B.bills.at(-1).totalDueCents, expLast, `#138 B ${bm} last bill`);
      if (bm === 'AMORTIZED') {
        assert.equal(r138B.summary.totalScheduledInterestCents, 66_186, '#138 B AMORTIZED scheduled int');
      }
      const c138B = core.certifyServicingLoan(l138B);
      assert.equal(c138B.status, 'CERTIFIED', `#138 B ${bm} cert`);
      assert.ok(!(c138B.skippedChecks ?? []).some((s) => s.includes('hidden_future_fee')), `#138 B ${bm} no hidden_future_fee skip`);

      const l138C = {
        ...base131,
        billingModel: bm,
        snapshotDate: '2026-04-01',
        deposits: paid3x,
        allocationStrategy: 'CUSTOM_ORDER',
        customWaterfall: ['PRINCIPAL', 'INTEREST', 'FEES'],
      };
      const r138C = core.evaluateServicingLoan(l138C);
      if (bm !== 'AMORTIZED') {
        assert.equal(r138C.bills.at(-1).totalDueCents, 84_023, `#138 C ${bm} last bill`);
        assert.equal(r138C.bills[0].paidInterestCents, 0, `#138 C ${bm} bill 1 int`);
        assert.equal(r138C.bills[0].paidPrincipalCents, 88_849, `#138 C ${bm} bill 1 prin`);
      }
      assert.equal(core.certifyServicingLoan(l138C).status, 'CERTIFIED', `#138 C ${bm} cert`);
    }
    pass();

    // #139: TILA includes perTermFees & explicit financeCharge/kind classification
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      for (const onTop of [true, false]) {
        const l139 = {
          ...base131,
          billingModel: bm,
          snapshotDate: '2026-01-01',
          perTermFees: everyFee(2500),
          feesCountTowardDelinquency: onTop,
        };
        const r139 = core.evaluateServicingLoan(l139);
        const expFc = onTop ? 96_186 : bm === 'AMORTIZED' ? 96_186 : 97_892;
        const expApr = onTop ? 17.3035 : bm === 'AMORTIZED' ? 16.9078 : 17.1783;
        assert.equal(r139.tila.financeChargeCents, expFc, `#139 ${bm} onTop=${onTop} FC`);
        assert.ok(
          Math.abs(r139.tila.annualPercentageRatePct - expApr) <= 0.001,
          `#139 ${bm} onTop=${onTop} APR ${r139.tila.annualPercentageRatePct} vs ${expApr}`,
        );
        assert.ok(
          r139.warnings.some((w) => w.code === 'PER_TERM_FEE_FINANCE_CHARGE_ASSUMED'),
          `#139 ${bm} onTop=${onTop} warning`,
        );
      }
    }
    const r139Explicit = core.evaluateServicingLoan({
      ...base131,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      snapshotDate: '2026-01-01',
      perTermFees: Array.from({ length: 12 }, (_, i) => ({
        period: i + 1,
        feeCents: 2500,
        label: 'Non-FC fee',
        financeCharge: false,
        kind: 'OTHER',
      })),
    });
    assert.equal(r139Explicit.tila.financeChargeCents, 66_186, '#139 explicit financeCharge=false');
    assert.ok(
      !r139Explicit.warnings.some((w) => w.code === 'PER_TERM_FEE_FINANCE_CHARGE_ASSUMED'),
      '#139 explicit financeCharge=false suppresses warning',
    );
    pass();

    // #140: Bill paidInterestCents / paidPrincipalCents match deposit traces across payoff, late, and double payments
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const l140Base = {
        ...base131,
        billingModel: bm,
        snapshotDate: '2026-05-16',
        deposits: [
          ...paid3x,
          { id: 'p4', effectiveDate: '2026-05-01', amountCents: 88_849 },
        ],
      };
      const po140 = core.evaluateServicingLoan(l140Base).summary.payoffQuoteCents;
      const l140 = { ...l140Base, deposits: [...l140Base.deposits, { id: 'po', effectiveDate: '2026-05-16', amountCents: po140 }] };
      const r140 = core.evaluateServicingLoan(l140);
      assert.equal(
        r140.bills.reduce((a, b) => a + b.paidInterestCents, 0),
        r140.summary.totalPaidInterestCents,
        `#140 A ${bm} bill interest sum`,
      );
      assert.equal(
        r140.bills.reduce((a, b) => a + b.totalPaidCents, 0),
        r140.summary.totalPaidCents,
        `#140 A ${bm} bill total paid sum`,
      );
      assert.equal(core.certifyServicingLoan(l140).status, 'CERTIFIED', `#140 A ${bm} cert`);
    }
    pass();

    // #141: Post-maturity part & applyTo payments across all 3 models
    const paid11 = Array.from({ length: 11 }, (_, i) => ({
      id: `p${i + 1}`,
      effectiveDate: `2026-${String(i + 2).padStart(2, '0')}-01`,
      amountCents: 88_849,
    }));
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      for (const [applyTo, exp0701, exp0901] of [
        [undefined, 44_125, 45_008],
        [['PRINCIPAL'], 44_125, 44_884],
        [['INTEREST'], 87_967, 89_726],
      ]) {
        const l141 = {
          ...base131,
          billingModel: bm,
          snapshotDate: '2027-07-01',
          deposits: [...paid11, { id: 'x', effectiveDate: '2027-07-01', amountCents: 50_000, ...(applyTo ? { applyTo } : {}) }],
        };
        assert.equal(core.evaluateServicingLoan(l141).summary.payoffQuoteCents, exp0701, `#141 ${bm} ${applyTo ?? 'reg'} 07-01`);
        assert.equal(core.evaluateServicingLoan({ ...l141, snapshotDate: '2027-09-01' }).summary.payoffQuoteCents, exp0901, `#141 ${bm} ${applyTo ?? 'reg'} 09-01`);
        assert.equal(core.certifyServicingLoan(l141).status, 'CERTIFIED', `#141 ${bm} ${applyTo ?? 'reg'} cert`);
      }
    }
    pass();

    // #142: applyTo ignored on payoff/near-payoff & MOB late payment near-payoff threshold
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const r7 = core.evaluateServicingLoan({
        ...base131,
        billingModel: bm,
        snapshotDate: '2026-08-01',
        deposits: [...paid3x, { id: 'x', effectiveDate: '2026-04-16', amountCents: 700_000, applyTo: ['INTEREST'] }],
      });
      const l8 = {
        ...base131,
        billingModel: bm,
        snapshotDate: '2026-08-01',
        deposits: [...paid3x, { id: 'x', effectiveDate: '2026-04-16', amountCents: 800_000, applyTo: ['INTEREST'] }],
      };
      const r8 = core.evaluateServicingLoan(l8);
      assert.equal(r7.summary.payoffQuoteCents, r8.summary.payoffQuoteCents, `#142 T1 ${bm} 7k vs 8k`);
      assert.equal(core.certifyServicingLoan(l8).status, 'CERTIFIED', `#142 T1 ${bm} cert`);
    }
    // #149: $8,884.90 settles overdue bills; the rest pays the December bill ($21.15 on $2,115.10 left).
    for (const [amts, exp] of [[[999_999], 102_116], [[1_000_000], 102_115], [[500_000, 500_000], 102_115]]) {
      const l142b = {
        ...base131,
        billingModel: 'MONTHLY_ON_BALANCE',
        snapshotDate: '2026-12-01',
        deposits: amts.map((amountCents, i) => ({ id: `x${i}`, effectiveDate: '2026-11-16', amountCents })),
      };
      assert.equal(core.evaluateServicingLoan(l142b).summary.payoffQuoteCents, exp, `#142 T2 ${amts.join('+')}`);
      assert.equal(core.certifyServicingLoan(l142b).status, 'CERTIFIED', `#142 T2 ${amts.join('+')} cert`);
    }
    pass();

    // #143: MOB BY_DAYS firstDueDate & semi-monthly certificate
    for (const [startDate, firstDueDate, expInt, expFc] of [
      ['2026-01-10', '2026-02-15', 11_667, 68_046],
      ['2026-01-01', '2026-02-15', 14_667, 71_391],
      ['2026-01-15', '2026-02-01', 5_333, 60_978],
    ]) {
      const l143 = {
        ...base131,
        startDate,
        firstDueDate,
        snapshotDate: firstDueDate,
        billingModel: 'MONTHLY_ON_BALANCE',
        partialMonths: 'BY_DAYS',
      };
      const r143 = core.evaluateServicingLoan(l143);
      assert.equal(r143.bills[0].scheduledInterestCents, expInt, `#143 ${startDate}->${firstDueDate} int`);
      assert.equal(r143.tila.financeChargeCents, expFc, `#143 ${startDate}->${firstDueDate} FC`);
      assert.equal(core.certifyServicingLoan(l143).status, 'CERTIFIED', `#143 ${startDate}->${firstDueDate} cert`);
    }
    const l143Sm = {
      ...base131,
      startDate: '2026-01-10',
      snapshotDate: '2026-03-15',
      billingModel: 'MONTHLY_ON_BALANCE',
      paymentFrequency: 'SEMI_MONTHLY',
      dueDays: [1, 15],
      partialMonths: 'BY_DAYS',
    };
    assert.equal(core.certifyServicingLoan(l143Sm).status, 'CERTIFIED', '#143 semi-monthly BY_DAYS cert');
    pass();

    // #145 v0.10.0 Small #1/#4/#9/#10/#14/#15/#17 & payment-deferral recipe
    const s1Base = {
      ...base131,
      billingModel: 'MONTHLY_ON_BALANCE',
      snapshotDate: '2026-04-16',
      deposits: paid3x,
      fees: [{ id: 'f', effectiveDate: '2026-04-03', amountCents: 2_500, kind: 'OTHER' }],
    };
    assert.equal(core.evaluateServicingLoan(s1Base).summary.payoffQuoteCents, 767_385, '#145 #1 before');
    assert.equal(
      core.evaluateServicingLoan({
        ...s1Base,
        deposits: [...paid3x, { id: 'x', effectiveDate: '2026-04-16', amountCents: 2_500, applyTo: ['FEES'] }],
      }).summary.payoffQuoteCents,
      764_885,
      '#145 #1 after',
    );
    assert.equal(
      core.certifyServicingLoan({
        ...base131,
        billingModel: 'AMORTIZED',
        snapshotDate: '2026-04-20',
        deposits: [...paid3x, { id: 'x', effectiveDate: '2026-04-16', amountCents: 764_785 }],
      }).status,
      'CERTIFIED',
      '#145 #4 cert',
    );
    const s9 = core.evaluateServicingLoan({
      ...base131,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-04-01',
      rateFloorBps: 800,
      deposits: paid3x,
      changes: [{ id: 'c', type: 'RATE', effectiveDate: '2026-04-01', annualRatePct: 6, payment: 'KEEP' }],
    });
    assert.ok(s9.warnings.some((w) => w.code === 'RATE_CLAMPED_TO_FLOOR'), '#145 #9 floor warning');
    const s10Snap = core.evaluateServicingLoan({ ...base131, billingModel: 'AMORTIZED', snapshotDate: '2026-04-01', deposits: paid3x }).closingSnapshot;
    const s10 = core.evaluateServicingLoan({
      ...base131,
      billingModel: 'AMORTIZED',
      startDate: '2026-04-01',
      snapshotDate: '2026-04-01',
      annualRatePct: 9,
      termMonths: 9,
      opening: s10Snap,
    });
    assert.ok(s10.warnings.some((w) => w.code === 'OPENING_RATE_OVERRIDES_CONTRACT_RATE'), '#145 #10 warning');
    const s14 = {
      ...base131,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-03-15',
      fees: [{ id: 'f', effectiveDate: '2026-02-18', amountCents: 1_500, kind: 'LATE' }],
      changes: [{ id: 't', type: 'TERM', effectiveDate: '2026-03-15', addPayments: 6, payment: 'RECALCULATE' }],
    };
    assert.equal(core.certifyServicingLoan(s14).status, 'CERTIFIED', '#145 #14 cert');
    const s15 = {
      ...base131,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-12-15',
      balanceModifications: [{ id: 'a', effectiveDate: '2026-12-10', amountCents: -300_000 }],
    };
    assert.equal(
      core.evaluateServicingLoan(s15).bills.reduce((a, b) => a + b.scheduledPrincipalCents, 0),
      700_000,
      '#145 #15 scheduled principal sum',
    );
    assert.equal(core.certifyServicingLoan(s15).status, 'CERTIFIED', '#145 #15 cert');
    const poMar17 = core.evaluateServicingLoan({
      ...base131,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-03-01',
      deposits: [paid3x[0]],
    }).summary.payoffQuoteCents;
    assert.equal(
      core.certifyServicingLoan({
        ...base131,
        billingModel: 'AMORTIZED',
        snapshotDate: '2026-05-16',
        balanceModifications: [{ id: 'a', effectiveDate: '2026-04-01', amountCents: 50_000 }],
        deposits: [
          paid3x[0],
          { id: 'po', effectiveDate: '2026-03-01', amountCents: poMar17 },
          { id: 'y', effectiveDate: '2026-05-01', amountCents: 20_000 },
        ],
      }).status,
      'CERTIFIED',
      '#145 #17 cert',
    );
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const defBase = { ...base131, billingModel: bm, snapshotDate: '2026-03-01', deposits: [paid3x[0]] };
      const pre = core.evaluateServicingLoan(defBase);
      const missed = pre.bills[1];
      const defLoan = {
        ...defBase,
        changes: [
          {
            id: 'sa',
            type: 'SET_ASIDE',
            effectiveDate: '2026-03-01',
            principalCents: missed.scheduledPrincipalCents,
            interestCents: missed.scheduledInterestCents,
          },
          { id: 'ra', type: 'RE_AGE', effectiveDate: '2026-03-01', moveMissedToEnd: false },
        ],
      };
      const post = core.evaluateServicingLoan(defLoan);
      assert.equal(post.summary.payoffQuoteCents, pre.summary.payoffQuoteCents, `#145 deferral ${bm} payoff`);
      assert.equal(post.bills[11].totalDueCents, 177_696, `#145 deferral ${bm} last bill`);
      assert.equal(core.certifyServicingLoan(defLoan).status, 'CERTIFIED', `#145 deferral ${bm} cert`);
    }
    pass();
  }

}
