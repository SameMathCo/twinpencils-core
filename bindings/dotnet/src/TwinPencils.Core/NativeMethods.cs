using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;

namespace TwinPencils.Core;

[StructLayout(LayoutKind.Sequential)]
internal struct TwinPencilsResult
{
    public int Status;
    public nint Data;
    public nuint DataLen;
    public nint Error;
    public nuint ErrorLen;
}

internal static class NativeMethods
{
    internal const string LibName = "twinpencils_ffi";
    internal const uint ExpectedAbiVersion = 1;

    static NativeMethods()
    {
        NativeLibrary.SetDllImportResolver(typeof(NativeMethods).Assembly, ResolveLibrary);
        uint abi = twinpencils_abi_version();
        if (abi != ExpectedAbiVersion)
        {
            throw new TwinPencilsException(
                TwinPencilsException.StatusErrEngine,
                $"Incompatible twinpencils-ffi ABI version {abi}; expected {ExpectedAbiVersion}");
        }
    }

    private static nint ResolveLibrary(string libraryName, Assembly assembly, DllImportSearchPath? searchPath)
    {
        if (libraryName != LibName)
        {
            return nint.Zero;
        }
        string? envPath = Environment.GetEnvironmentVariable("TWINPENCILS_LIB_PATH");
        if (!string.IsNullOrEmpty(envPath) && NativeLibrary.TryLoad(envPath, out nint envHandle))
        {
            return envHandle;
        }
        string[] names = OperatingSystem.IsMacOS()
            ? ["libtwinpencils_ffi.dylib"]
            : OperatingSystem.IsWindows()
                ? ["twinpencils_ffi.dll"]
                : ["libtwinpencils_ffi.so.1", "libtwinpencils_ffi.so"];
        foreach (string name in names)
        {
            if (NativeLibrary.TryLoad(name, assembly, searchPath, out nint handle))
            {
                return handle;
            }
        }
        return nint.Zero;
    }

    internal static byte[] EncodeUtf8(string? value, string name)
    {
        if (string.IsNullOrEmpty(value))
        {
            return [];
        }
        byte[] bytes = Encoding.UTF8.GetBytes(value);
        if (Array.IndexOf(bytes, (byte)0) >= 0)
        {
            throw new TwinPencilsException(
                TwinPencilsException.StatusErrInvalidUtf8,
                $"Embedded NUL byte is not allowed in `{name}`");
        }
        return bytes;
    }

    internal static string Consume(TwinPencilsResult res)
    {
        try
        {
            if (res.Status == TwinPencilsException.StatusOk)
            {
                if (res.Data == nint.Zero || res.DataLen == 0)
                {
                    return string.Empty;
                }
                return Marshal.PtrToStringUTF8(res.Data, checked((int)res.DataLen));
            }
            string msg = res.Error != nint.Zero && res.ErrorLen > 0
                ? Marshal.PtrToStringUTF8(res.Error, checked((int)res.ErrorLen))
                : $"TwinPencils FFI error (status={res.Status})";
            throw new TwinPencilsException(res.Status, msg);
        }
        finally
        {
            twinpencils_result_free(res);
        }
    }

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern uint twinpencils_abi_version();

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern long twinpencils_max_monetary_cents();

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void twinpencils_result_free(TwinPencilsResult result);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_core_version();

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_calculate_fixed_monthly_json(byte[]? reqPtr, nuint reqLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_calculate_loan_schedule_json(
        byte[]? startDatePtr, nuint startDateLen,
        long principalCents, long annualRateBps, uint termMonths,
        byte hasAnnualRatePct, double annualRatePct);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_validate_transaction_log_json(
        byte[]? logPtr, nuint logLen, byte[]? catalogPtr, nuint catalogLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_verify_loan_json(
        byte[]? casePtr, nuint caseLen, byte[]? asOfPtr, nuint asOfLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_verify_portfolio_json(
        byte[]? casesPtr, nuint casesLen, byte[]? asOfPtr, nuint asOfLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_explain_loan_differences_json(
        byte[]? casePtr, nuint caseLen, byte[]? asOfPtr, nuint asOfLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_explain_portfolio_differences_json(
        byte[]? casesPtr, nuint casesLen, byte[]? asOfPtr, nuint asOfLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_replay_fee_ledger_json(byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_compare_fee_ledger_json(
        byte[]? resultPtr, nuint resultLen, byte[]? statementPtr, nuint statementLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_compare_calendars_json(
        byte[]? startDatePtr, nuint startDateLen,
        byte[]? endDatePtr, nuint endDateLen,
        long principalCents, long annualRateBps,
        byte[]? roundingModeJsonPtr, nuint roundingModeJsonLen,
        byte hasAnnualRatePct, double annualRatePct);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_check_calendar_additivity_json(
        byte[]? startDatePtr, nuint startDateLen,
        byte[]? midDatePtr, nuint midDateLen,
        byte[]? endDatePtr, nuint endDateLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_calculate_payoff_quote_json(
        long principalCents, long annualRateBps,
        byte[]? lastPaymentDatePtr, nuint lastPaymentDateLen,
        byte[]? payoffDatePtr, nuint payoffDateLen,
        byte[]? conventionJsonPtr, nuint conventionJsonLen,
        byte[]? roundingModeJsonPtr, nuint roundingModeJsonLen,
        long unpaidFeesCents, byte hasAnnualRatePct, double annualRatePct);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_compare_rounding_modes_json(
        byte[]? inputDecimalPtr, nuint inputDecimalLen, uint decimals);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_simulate_rounding_lifecycle_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_infer_rounding_policy_json(
        long principalCents, long annualRateBps, uint termMonths,
        byte[]? obsPtr, nuint obsLen,
        byte hasAnnualRatePct, double annualRatePct,
        byte hasContractPaymentCents, long contractPaymentCents);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_evaluate_payment_timing_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_infer_payment_timing_json(
        byte[]? inputPtr, nuint inputLen, long observedInterestCents);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_replay_dsi_loan_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_evaluate_dsi_three_view_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_evaluate_servicing_loan_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_certify_servicing_loan_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_generate_payoff_schedule_json(
        byte[]? inputPtr, nuint inputLen,
        byte[]? fromDatePtr, nuint fromDateLen,
        byte[]? throughDatePtr, nuint throughDateLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_evaluate_servicing_portfolio_json(
        byte[]? inputsPtr, nuint inputsLen, byte[]? optionsPtr, nuint optionsLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_compare_interest_methods_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_month_end_totals_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_month_end_portfolio_totals_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_split_between_owners_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_find_modification_terms_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_calculate_dated_apr_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_calculate_period_interest_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_calculate_precomputed_rebate_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_analyze_respa_escrow_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_evaluate_pmi_schedule_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_evaluate_arm_schedule_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_evaluate_buydown_schedule_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_certify_mortgage_servicing_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_evaluate_revolving_cycle_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_evaluate_heloc_schedule_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_certify_revolving_account_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_evaluate_credit_facility_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_evaluate_mca_factor_loan_json(
        byte[]? inputPtr, nuint inputLen);

    [DllImport(LibName, CallingConvention = CallingConvention.Cdecl)]
    internal static extern TwinPencilsResult twinpencils_evaluate_lease_schedule_json(
        byte[]? inputPtr, nuint inputLen);
}
