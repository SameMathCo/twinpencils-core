using System.Text.Json;

namespace TwinPencils.Core;

/// <summary>
/// Thread-safe static client wrapping all 29 TwinPencils Core v0.16.0 APIs plus ABI metadata.
/// </summary>
public static class TwinPencilsClient
{
    public static uint AbiVersion() => NativeMethods.twinpencils_abi_version();

    public static long MaxMonetaryCents() => NativeMethods.twinpencils_max_monetary_cents();

    // 1. Version, Fixed Monthly Contract & General Schedule (3)

    public static string CoreVersion() => NativeMethods.Consume(NativeMethods.twinpencils_core_version());

    public static string CalculateFixedMonthlyJson(string requestJson)
    {
        byte[] req = NativeMethods.EncodeUtf8(requestJson, nameof(requestJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_calculate_fixed_monthly_json(req, (nuint)req.Length));
    }

    public static string CalculateLoanScheduleJson(
        string startDate,
        long principalCents,
        long annualRateBps,
        uint termMonths,
        double? annualRatePct = null)
    {
        byte[] sd = NativeMethods.EncodeUtf8(startDate, nameof(startDate));
        byte hasPct = annualRatePct.HasValue ? (byte)1 : (byte)0;
        double pct = annualRatePct ?? 0.0;
        return NativeMethods.Consume(NativeMethods.twinpencils_calculate_loan_schedule_json(
            sd, (nuint)sd.Length, principalCents, annualRateBps, termMonths, hasPct, pct));
    }

    // 2. Transaction Log Conformance (1)

    public static string ValidateTransactionLogJson(string logJson, string catalogJson)
    {
        byte[] log = NativeMethods.EncodeUtf8(logJson, nameof(logJson));
        byte[] cat = NativeMethods.EncodeUtf8(catalogJson, nameof(catalogJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_validate_transaction_log_json(
            log, (nuint)log.Length, cat, (nuint)cat.Length));
    }

    // 3. Verification & Difference Explanation (4)

    public static string VerifyLoanJson(string caseJson, string asOf)
    {
        byte[] c = NativeMethods.EncodeUtf8(caseJson, nameof(caseJson));
        byte[] a = NativeMethods.EncodeUtf8(asOf, nameof(asOf));
        return NativeMethods.Consume(NativeMethods.twinpencils_verify_loan_json(
            c, (nuint)c.Length, a, (nuint)a.Length));
    }

    public static string VerifyPortfolioJson(string casesJson, string asOf)
    {
        byte[] c = NativeMethods.EncodeUtf8(casesJson, nameof(casesJson));
        byte[] a = NativeMethods.EncodeUtf8(asOf, nameof(asOf));
        return NativeMethods.Consume(NativeMethods.twinpencils_verify_portfolio_json(
            c, (nuint)c.Length, a, (nuint)a.Length));
    }

    public static string ExplainLoanDifferencesJson(string caseJson, string asOf)
    {
        byte[] c = NativeMethods.EncodeUtf8(caseJson, nameof(caseJson));
        byte[] a = NativeMethods.EncodeUtf8(asOf, nameof(asOf));
        return NativeMethods.Consume(NativeMethods.twinpencils_explain_loan_differences_json(
            c, (nuint)c.Length, a, (nuint)a.Length));
    }

    public static string ExplainPortfolioDifferencesJson(string casesJson, string asOf)
    {
        byte[] c = NativeMethods.EncodeUtf8(casesJson, nameof(casesJson));
        byte[] a = NativeMethods.EncodeUtf8(asOf, nameof(asOf));
        return NativeMethods.Consume(NativeMethods.twinpencils_explain_portfolio_differences_json(
            c, (nuint)c.Length, a, (nuint)a.Length));
    }

    // 4. Fee Ledger Replay & Comparison (2)

    public static string ReplayFeeLedgerJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_replay_fee_ledger_json(inp, (nuint)inp.Length));
    }

    public static string CompareFeeLedgerJson(string resultJson, string? statementJson = null)
    {
        byte[] r = NativeMethods.EncodeUtf8(resultJson, nameof(resultJson));
        byte[] s = NativeMethods.EncodeUtf8(statementJson, nameof(statementJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_compare_fee_ledger_json(
            r, (nuint)r.Length, s, (nuint)s.Length));
    }

    // 5. Day-Count Calendars & Payoff Quotes (3)

    public static string CompareCalendarsJson(
        string startDate,
        string endDate,
        long principalCents,
        long annualRateBps,
        string roundingMode = "ROUND_HALF_UP",
        double? annualRatePct = null)
    {
        byte[] sd = NativeMethods.EncodeUtf8(startDate, nameof(startDate));
        byte[] ed = NativeMethods.EncodeUtf8(endDate, nameof(endDate));
        byte[] rm = NativeMethods.EncodeUtf8(JsonSerializer.Serialize(roundingMode), nameof(roundingMode));
        byte hasPct = annualRatePct.HasValue ? (byte)1 : (byte)0;
        double pct = annualRatePct ?? 0.0;
        return NativeMethods.Consume(NativeMethods.twinpencils_compare_calendars_json(
            sd, (nuint)sd.Length, ed, (nuint)ed.Length,
            principalCents, annualRateBps, rm, (nuint)rm.Length, hasPct, pct));
    }

    public static string CheckCalendarAdditivityJson(string startDate, string midDate, string endDate)
    {
        byte[] s = NativeMethods.EncodeUtf8(startDate, nameof(startDate));
        byte[] m = NativeMethods.EncodeUtf8(midDate, nameof(midDate));
        byte[] e = NativeMethods.EncodeUtf8(endDate, nameof(endDate));
        return NativeMethods.Consume(NativeMethods.twinpencils_check_calendar_additivity_json(
            s, (nuint)s.Length, m, (nuint)m.Length, e, (nuint)e.Length));
    }

    public static string CalculatePayoffQuoteJson(
        long principalCents,
        long annualRateBps,
        string lastPaymentDate,
        string payoffDate,
        string convention = "ACTUAL_365",
        string roundingMode = "ROUND_HALF_UP",
        long unpaidFeesCents = 0,
        double? annualRatePct = null)
    {
        byte[] lp = NativeMethods.EncodeUtf8(lastPaymentDate, nameof(lastPaymentDate));
        byte[] po = NativeMethods.EncodeUtf8(payoffDate, nameof(payoffDate));
        byte[] cv = NativeMethods.EncodeUtf8(JsonSerializer.Serialize(convention), nameof(convention));
        byte[] rm = NativeMethods.EncodeUtf8(JsonSerializer.Serialize(roundingMode), nameof(roundingMode));
        byte hasPct = annualRatePct.HasValue ? (byte)1 : (byte)0;
        double pct = annualRatePct ?? 0.0;
        return NativeMethods.Consume(NativeMethods.twinpencils_calculate_payoff_quote_json(
            principalCents, annualRateBps,
            lp, (nuint)lp.Length, po, (nuint)po.Length,
            cv, (nuint)cv.Length, rm, (nuint)rm.Length,
            unpaidFeesCents, hasPct, pct));
    }

    // 6. Rounding Matrix, Lifecycle & Forensics (3)

    public static string CompareRoundingModesJson(string inputDecimal, uint decimals = 2)
    {
        byte[] dec = NativeMethods.EncodeUtf8(inputDecimal, nameof(inputDecimal));
        return NativeMethods.Consume(NativeMethods.twinpencils_compare_rounding_modes_json(dec, (nuint)dec.Length, decimals));
    }

    public static string SimulateRoundingLifecycleJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_simulate_rounding_lifecycle_json(inp, (nuint)inp.Length));
    }

    public static string InferRoundingPolicyJson(
        long principalCents,
        long annualRateBps,
        uint termMonths,
        string observedInterestJson,
        double? annualRatePct = null,
        long? contractPaymentCents = null)
    {
        byte[] obs = NativeMethods.EncodeUtf8(observedInterestJson, nameof(observedInterestJson));
        byte hasPct = annualRatePct.HasValue ? (byte)1 : (byte)0;
        double pct = annualRatePct ?? 0.0;
        byte hasCp = contractPaymentCents.HasValue ? (byte)1 : (byte)0;
        long cp = contractPaymentCents ?? 0L;
        return NativeMethods.Consume(NativeMethods.twinpencils_infer_rounding_policy_json(
            principalCents, annualRateBps, termMonths, obs, (nuint)obs.Length, hasPct, pct, hasCp, cp));
    }

    // 7. Payment Timing & Forensics (2)

    public static string EvaluatePaymentTimingJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_evaluate_payment_timing_json(inp, (nuint)inp.Length));
    }

    public static string InferPaymentTimingJson(string inputJson, long observedInterestCents)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_infer_payment_timing_json(
            inp, (nuint)inp.Length, observedInterestCents));
    }

    // 8. DSI Replay & 3-View Re-Amortization (2)

    public static string ReplayDsiLoanJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_replay_dsi_loan_json(inp, (nuint)inp.Length));
    }

    public static string EvaluateDsiThreeViewJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_evaluate_dsi_three_view_json(inp, (nuint)inp.Length));
    }

    // 9. Servicing, Certification & Analytics (9)

    public static string EvaluateServicingLoanJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_evaluate_servicing_loan_json(inp, (nuint)inp.Length));
    }

    public static string CertifyServicingLoanJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_certify_servicing_loan_json(inp, (nuint)inp.Length));
    }

    public static string GeneratePayoffScheduleJson(string inputJson, string fromDate, string throughDate)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        byte[] f = NativeMethods.EncodeUtf8(fromDate, nameof(fromDate));
        byte[] t = NativeMethods.EncodeUtf8(throughDate, nameof(throughDate));
        return NativeMethods.Consume(NativeMethods.twinpencils_generate_payoff_schedule_json(
            inp, (nuint)inp.Length, f, (nuint)f.Length, t, (nuint)t.Length));
    }

    public static string EvaluateServicingPortfolioJson(string inputsJson, string? optionsJson = null)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputsJson, nameof(inputsJson));
        byte[] opt = NativeMethods.EncodeUtf8(optionsJson, nameof(optionsJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_evaluate_servicing_portfolio_json(
            inp, (nuint)inp.Length, opt, (nuint)opt.Length));
    }

    public static string CompareInterestMethodsJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_compare_interest_methods_json(inp, (nuint)inp.Length));
    }

    public static string MonthEndTotalsJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_month_end_totals_json(inp, (nuint)inp.Length));
    }

    public static string MonthEndPortfolioTotalsJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_month_end_portfolio_totals_json(inp, (nuint)inp.Length));
    }

    public static string SplitBetweenOwnersJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_split_between_owners_json(inp, (nuint)inp.Length));
    }

    public static string FindModificationTermsJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_find_modification_terms_json(inp, (nuint)inp.Length));
    }

    // 9b. Closed-End Extensions (3)

    public static string CalculateDatedAprJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_calculate_dated_apr_json(inp, (nuint)inp.Length));
    }

    public static string CalculatePeriodInterestJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_calculate_period_interest_json(inp, (nuint)inp.Length));
    }

    public static string CalculatePrecomputedRebateJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_calculate_precomputed_rebate_json(inp, (nuint)inp.Length));
    }

    // 9c. Mortgage Servicing (5)

    public static string AnalyzeRespaEscrowJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_analyze_respa_escrow_json(inp, (nuint)inp.Length));
    }

    public static string EvaluatePmiScheduleJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_evaluate_pmi_schedule_json(inp, (nuint)inp.Length));
    }

    public static string EvaluateArmScheduleJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_evaluate_arm_schedule_json(inp, (nuint)inp.Length));
    }

    public static string EvaluateBuydownScheduleJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_evaluate_buydown_schedule_json(inp, (nuint)inp.Length));
    }

    public static string CertifyMortgageServicingJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_certify_mortgage_servicing_json(inp, (nuint)inp.Length));
    }

    // 9d. Revolving Credit, Credit Cards & HELOCs (3)

    public static string EvaluateRevolvingCycleJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_evaluate_revolving_cycle_json(inp, (nuint)inp.Length));
    }

    public static string EvaluateHelocScheduleJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_evaluate_heloc_schedule_json(inp, (nuint)inp.Length));
    }

    public static string CertifyRevolvingAccountJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_certify_revolving_account_json(inp, (nuint)inp.Length));
    }

    // 9e. Commercial Credit Facilities, MCA & ASC 842 / IFRS 16 Leasing (3)

    public static string EvaluateCreditFacilityJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_evaluate_credit_facility_json(inp, (nuint)inp.Length));
    }

    public static string EvaluateMcaFactorLoanJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_evaluate_mca_factor_loan_json(inp, (nuint)inp.Length));
    }

    public static string EvaluateLeaseScheduleJson(string inputJson)
    {
        byte[] inp = NativeMethods.EncodeUtf8(inputJson, nameof(inputJson));
        return NativeMethods.Consume(NativeMethods.twinpencils_evaluate_lease_schedule_json(inp, (nuint)inp.Length));
    }
}
