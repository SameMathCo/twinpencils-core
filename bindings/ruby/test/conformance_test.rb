# frozen_string_literal: true

require "json"
require "minitest/autorun"
require "twinpencils"

class TwinPencilsConformanceTest < Minitest::Test
  REPO_ROOT = File.expand_path("../../..", __dir__)

  def test_metadata
    assert_equal 1, TwinPencils.abi_version
    assert_operator TwinPencils.max_monetary_cents, :>, 0
    ver = TwinPencils.core_version
    assert_includes ver, "twinpencils-core 0.27.0"
    assert_includes ver, "Rust/FFI"
  end

  def test_all_30_golden_installment_fixtures
    rules = JSON.parse(File.read(File.join(REPO_ROOT, "products/fixed-installment/v1/rules.json")))
    inputs = Dir.glob(File.join(REPO_ROOT, "reference-data/installments/v1/inputs/*.json")).sort
    assert_equal 30, inputs.length
    inputs.each do |input_path|
      name = File.basename(input_path)
      log = JSON.parse(File.read(input_path))
      expected = JSON.parse(File.read(File.join(REPO_ROOT, "reference-data/installments/v1/expected", name)))
      actual = TwinPencils.validate_transaction_log(log, rules)
      assert_equal expected, actual, "mismatch on #{name}"
    end
  end

  def test_all_21_fixed_monthly_contract_vectors
    examples = JSON.parse(File.read(File.join(REPO_ROOT, "contracts/fixed-monthly/v1/examples.json")))
    errors = JSON.parse(File.read(File.join(REPO_ROOT, "contracts/fixed-monthly/v1/errors.json")))
    vectors = examples + errors
    assert_equal 21, vectors.length
    vectors.each do |tc|
      actual = TwinPencils.calculate_fixed_monthly(tc["input"])
      assert_equal tc["expected"], actual, "mismatch on #{tc['name']}"
    end
  end

  def test_all_remaining_core_apis
    sched = TwinPencils.calculate_loan_schedule("2025-01-01", 1_200_000, 1_200, 12)
    assert_equal 106_619, sched["regularPaymentCents"]

    vcase = {
      "loan" => {
        "id" => "rb-verify-1", "loanAmount" => 10_000.0, "annualInterestRate" => 0.12,
        "term" => 12, "startDate" => "2025-01-01", "payments" => []
      },
      "reported" => {}
    }
    assert_kind_of Hash, TwinPencils.verify_loan(vcase, "2025-02-01")
    assert_kind_of Hash, TwinPencils.verify_portfolio([vcase], "2025-02-01")
    assert_kind_of Hash, TwinPencils.explain_loan_differences(vcase, "2025-02-01")
    assert_kind_of Hash, TwinPencils.explain_portfolio_differences([vcase], "2025-02-01")

    fl_in = {
      "version" => "fee-ledger.v1", "loanId" => "rb-fl-1", "asOf" => "2025-03-01",
      "contract" => {
        "startDate" => "2025-01-01", "principalCents" => 100_000, "annualRateBps" => 1_200,
        "termMonths" => 3, "waterfall" => "FEES_INTEREST_PRINCIPAL", "feeRules" => []
      },
      "events" => []
    }
    fl_res = TwinPencils.replay_fee_ledger(fl_in)
    assert_kind_of Hash, TwinPencils.compare_fee_ledger(fl_res)

    refute_nil TwinPencils.compare_calendars("2025-01-01", "2025-02-01", 1_000_000, 1_200)
    refute_nil TwinPencils.check_calendar_additivity("2025-01-01", "2025-02-15", "2025-04-01")
    pq = TwinPencils.calculate_payoff_quote(1_000_000, 1_200, "2025-01-01", "2025-01-16")
    assert_equal 1_000_000, pq["principalCents"]

    refute_nil TwinPencils.compare_rounding_modes("12.345", 2)
    refute_nil TwinPencils.simulate_rounding_lifecycle({
      "principalCents" => 1_000_000, "annualRateBps" => 1_200, "termMonths" => 12,
      "mode" => "ROUND_HALF_UP", "residuePolicy" => "SWALLOWED"
    })
    obs = sched["schedule"][0, 3].map { |r| r["interestCents"] }
    refute_nil TwinPencils.infer_rounding_policy(1_200_000, 1_200, 12, obs)

    t_in = {
      "originationDate" => "2025-01-01", "periodEndDate" => "2025-02-01",
      "paymentCapturedAt" => "2025-01-15T18:00:00Z", "principalCents" => 1_000_000,
      "paymentAmountCents" => 100_000, "annualRateBps" => 1_200, "cutoffHour" => 17,
      "cutoffMinute" => 0, "accrualStart" => "DAY0_INCLUSIVE_HALF_OPEN"
    }
    t_ev = TwinPencils.evaluate_payment_timing(t_in)
    refute_nil TwinPencils.infer_payment_timing(t_in, t_ev.fetch("interestCents", 0))

    dsi = TwinPencils.replay_dsi_loan({
      "startDate" => "2026-01-01", "principalCents" => 1_000_000, "annualRateBps" => 1_200,
      "convention" => "ACTUAL_365", "roundingMode" => "ROUND_HALF_UP", "asOf" => "2026-04-01",
      "payments" => [
        { "id" => "short", "date" => "2026-02-01", "amountCents" => 5_000 },
        { "id" => "full", "date" => "2026-03-01", "amountCents" => 50_000 }
      ]
    })
    assert dsi.key?("steps")
    refute_nil TwinPencils.evaluate_dsi_three_view({
      "startDate" => "2026-01-01", "asOfDate" => "2026-04-01", "principalCents" => 1_000_000,
      "annualRateBps" => 1_200, "termMonths" => 12, "convention" => "ACTUAL_365",
      "roundingMode" => "ROUND_HALF_UP",
      "payments" => [{ "id" => "p1", "date" => "2026-02-01", "amountCents" => 88_849 }]
    })

    loan = {
      "id" => "rb-smoke-1", "name" => "Ruby Smoke Loan",
      "billingModel" => "DAILY_SIMPLE_INTEREST", "allocationStrategy" => "FIFO",
      "convention" => "ACTUAL_365", "roundingMode" => "ROUND_HALF_UP",
      "paymentFrequency" => "MONTHLY", "startDate" => "2025-01-01",
      "snapshotDate" => "2025-03-01", "principalCents" => 1_000_000,
      "annualRateBps" => 1_200, "termMonths" => 12,
      "deposits" => [{ "id" => "d1", "effectiveDate" => "2025-02-01", "amountCents" => 88_849 }]
    }
    ev = TwinPencils.evaluate_servicing_loan(loan)
    assert_equal "rb-smoke-1", ev["loanId"]
    cert = TwinPencils.certify_servicing_loan(loan)
    assert_equal "CERTIFIED", cert["status"]
    assert_equal 7, cert["invariants"].length
    po = TwinPencils.generate_payoff_schedule(loan, "2025-03-01", "2025-03-05")
    assert_equal 5, po["days"].length
    assert_equal 1, TwinPencils.evaluate_servicing_portfolio([loan])["items"].length
    refute_nil TwinPencils.compare_interest_methods({
      "loan" => { "startDate" => "2025-01-01", "principalCents" => 1_000_000, "annualRateBps" => 1_200, "termMonths" => 12 },
      "a" => { "billingModel" => "DAILY_SIMPLE_INTEREST", "convention" => "ACTUAL_365", "roundingMode" => "ROUND_HALF_UP" },
      "b" => { "billingModel" => "MONTHLY_ON_BALANCE", "convention" => "THIRTY_360", "roundingMode" => "ROUND_HALF_UP" },
      "closeOn" => "2025-04-01"
    })
    assert_equal "rb-smoke-1", TwinPencils.month_end_totals({ "loan" => loan, "from" => "2025-01-01", "through" => "2025-02-28" })["loanId"]
    assert_equal 1, TwinPencils.month_end_portfolio_totals({ "loans" => [loan], "from" => "2025-01-01", "through" => "2025-02-28" })["items"].length
    refute_nil TwinPencils.split_between_owners({
      "report" => ev, "owners" => [{ "id" => "A", "shareBps" => 6_000 }, { "id" => "B", "shareBps" => 4_000 }]
    })
    refute_nil TwinPencils.find_modification_terms({
      "loan" => loan, "effectiveDate" => "2025-03-01", "firstDueDate" => "2025-04-01", "targetPaymentCents" => 50_000
    })

    # Phase A closed-end extensions
    c7ii_pmts = (0...50).map do |i|
      m = 6 + i
      { "date" => format("%04d-%02d-01", 1978 + m / 12, (m % 12) + 1), "amountCents" => 24_000 }
    end
    apr_c7ii = TwinPencils.calculate_dated_apr({
      "advances" => [
        { "date" => "1978-09-05", "amountCents" => 180_000 },
        { "date" => "1979-09-05", "amountCents" => 180_000 },
        { "date" => "1980-09-05", "amountCents" => 180_000 },
        { "date" => "1981-09-05", "amountCents" => 180_000 },
        { "date" => "1979-01-05", "amountCents" => 100_000 },
        { "date" => "1980-01-05", "amountCents" => 100_000 },
        { "date" => "1981-01-05", "amountCents" => 100_000 },
        { "date" => "1982-01-05", "amountCents" => 100_000 }
      ],
      "payments" => c7ii_pmts,
      "unitPeriod" => "MONTHLY"
    })
    assert_in_delta 32.04, apr_c7ii["annualPercentageRatePct"], 0.005
    ny = TwinPencils.calculate_period_interest({
      "startDate" => "2027-01-10", "endDate" => "2027-03-01",
      "principalCents" => 1_000_000, "annualRateBps" => 1_200,
      "convention" => "THIRTY_360",
      "oddDaysPlacement" => "BEFORE_FULL_MONTHS"
    })
    assert_equal 17_333, ny["interestCents"]
    reb = TwinPencils.calculate_precomputed_rebate({
      "principalCents" => 1_000_000, "totalPrecomputedInterestCents" => 100_000,
      "totalMonths" => 72, "elapsedMonths" => 12, "method" => "RULE_OF_78"
    })
    assert_includes reb["warnings"], "RULE_OF_78_PROHIBITED_OVER_61_MONTHS"

    # Phase B mortgage servicing
    esc_in = {
      "startingBalanceCents" => 60_000,
      "disbursements" => [
        { "month" => 6, "amountCents" => 180_000 },
        { "month" => 12, "amountCents" => 180_000 }
      ]
    }
    assert_equal 0, TwinPencils.analyze_respa_escrow(esc_in)["shortageCents"]
    bd_in = {
      "startDate" => "2026-01-01", "principalCents" => 40_000_000,
      "termMonths" => 360, "noteAnnualRateBps" => 700, "yearlyReductionsBps" => [200, 100]
    }
    assert_equal 0, TwinPencils.evaluate_buydown_schedule(bd_in)["endingSubsidyBalanceCents"]
    assert_equal "CERTIFIED", TwinPencils.certify_mortgage_servicing({ "escrow" => esc_in, "buydown" => bd_in })["status"]

    # Phase C revolving credit & HELOC
    rev_in = {
      "cycleStartDate" => "2026-01-01", "cycleEndDate" => "2026-01-30",
      "priorStatementBalanceCents" => 100_000, "priorMinPaymentDueCents" => 5_000,
      "buckets" => [
        { "id" => "p", "kind" => "PURCHASE", "openingBalanceCents" => 100_000, "annualRateBps" => 1_800 },
        { "id" => "c", "kind" => "CASH_ADVANCE", "openingBalanceCents" => 50_000, "annualRateBps" => 2_800 }
      ],
      "transactions" => [{ "date" => "2026-01-01", "kind" => "PAYMENT", "amountCents" => 50_000 }]
    }
    assert_equal 45_000, TwinPencils.evaluate_revolving_cycle(rev_in)["excessPaymentAllocatedCents"]
    assert_equal "CERTIFIED", TwinPencils.certify_revolving_account({ "cycle" => rev_in })["status"]

    # Phase D commercial facilities, MCA & ASC 842 leasing
    fac = TwinPencils.evaluate_credit_facility({
      "startDate" => "2026-01-01", "commitmentMinorUnits" => 100_000_000, "termMonths" => 6,
      "annualRateBps" => 800, "undrawnFeeBps" => 50,
      "draws" => [{ "period" => 1, "amountMinorUnits" => 40_000_000 }],
      "repayments" => [{ "period" => 5, "amountMinorUnits" => 40_000_000 }]
    })
    assert_equal 0, fac["endingDrawnMinorUnits"]
    mca = TwinPencils.evaluate_mca_factor_loan({
      "startDate" => "2026-01-01", "advanceAmountMinorUnits" => 10_000_000,
      "factorRateMillionths" => 1_250_000, "paymentCount" => 100, "paymentFrequencyDays" => 7
    })
    assert_equal 12_500_000, mca["paybackAmountMinorUnits"]
    lease = TwinPencils.evaluate_lease_schedule({
      "startDate" => "2026-01-01", "termMonths" => 36, "monthlyLeasePaymentMinorUnits" => 100_000,
      "discountRateBps" => 600, "classification" => "FINANCE"
    })
    assert_equal 0, lease["periods"][-1]["closingLiabilityMinorUnits"]
    assert_equal 0, lease["periods"][-1]["closingRouAssetMinorUnits"]
  end

  def test_negative_and_adversarial_guards
    assert_raises(TwinPencils::InvalidUtf8Error) do
      TwinPencils.calculate_loan_schedule("2025-01-01\0", 1_000_000, 1_200, 12)
    end
    assert_raises(TwinPencils::InvalidJsonError) do
      TwinPencils.calculate_fixed_monthly("{not-json")
    end
    assert_raises(TwinPencils::EngineError) do
      TwinPencils.calculate_loan_schedule("2025-01-01", 1_000_000, 1_200, 12, annual_rate_pct: Float::NAN)
    end
    assert_raises(TwinPencils::EngineError) do
      TwinPencils.calculate_loan_schedule("2025-01-01", 1_000_000, 1_200, 12, annual_rate_pct: Float::INFINITY)
    end
    assert_raises(TwinPencils::EngineError) do
      TwinPencils.calculate_loan_schedule("2025-01-01", TwinPencils.max_monetary_cents + 1, 1_200, 12)
    end
    assert_raises(TwinPencils::EngineError) do
      TwinPencils.calculate_loan_schedule("2025-01-01", 1_000_000, 1_200, 0)
    end
  end

  def test_multithreaded_concurrency
    threads = 8.times.map do |i|
      Thread.new do
        20.times do
          s = TwinPencils.calculate_loan_schedule("2025-01-01", 1_200_000 + i * 100, 1_200, 12)
          assert_operator s["regularPaymentCents"], :>, 100_000
        end
      end
    end
    threads.each(&:join)
  end
end
