<?php
declare(strict_types=1);

namespace TwinPencils;

use FFI;
use RuntimeException;
use stdClass;

final class TwinPencilsException extends RuntimeException
{
    public const STATUS_OK = 0;
    public const STATUS_ERR_NULL_POINTER = 1;
    public const STATUS_ERR_INVALID_UTF8 = 2;
    public const STATUS_ERR_INVALID_JSON = 3;
    public const STATUS_ERR_ENGINE = 4;
    public const STATUS_ERR_INTERNAL_PANIC = 5;

    public int $status;

    public function __construct(int $status, string $message)
    {
        parent::__construct($message, $status);
        $this->status = $status;
    }
}

final class TwinPencils
{
    public const EXPECTED_ABI_VERSION = 1;

    private const CDEF = <<<'C'
        typedef struct TwinPencilsResult {
            int32_t status;
            char *data;
            size_t data_len;
            char *error;
            size_t error_len;
        } TwinPencilsResult;

        uint32_t twinpencils_abi_version(void);
        int64_t twinpencils_max_monetary_cents(void);
        int32_t twinpencils_call_json(
            const uint8_t *op_ptr, size_t op_len,
            const uint8_t *args_json_ptr, size_t args_json_len,
            TwinPencilsResult *out_result
        );
        void twinpencils_result_clear(TwinPencilsResult *result);
    C;

    private static ?FFI $ffi = null;

    private static function ffi(): FFI
    {
        if (self::$ffi !== null) {
            return self::$ffi;
        }
        $envPath = getenv('TWINPENCILS_LIB_PATH');
        $candidates = [];
        if ($envPath !== false && $envPath !== '') {
            $candidates[] = $envPath;
        } elseif (PHP_OS_FAMILY === 'Darwin') {
            $candidates = ['libtwinpencils_ffi.dylib'];
        } elseif (PHP_OS_FAMILY === 'Windows') {
            $candidates = ['twinpencils_ffi.dll'];
        } else {
            $candidates = ['libtwinpencils_ffi.so.1', 'libtwinpencils_ffi.so'];
        }
        $lastErr = null;
        foreach ($candidates as $path) {
            try {
                $ffi = FFI::cdef(self::CDEF, $path);
                $abi = (int) $ffi->twinpencils_abi_version();
                if ($abi !== self::EXPECTED_ABI_VERSION) {
                    throw new TwinPencilsException(
                        TwinPencilsException::STATUS_ERR_ENGINE,
                        "Incompatible twinpencils-ffi ABI version {$abi}; expected " . self::EXPECTED_ABI_VERSION
                    );
                }
                self::$ffi = $ffi;
                return $ffi;
            } catch (FFI\Exception $e) {
                $lastErr = $e->getMessage();
            }
        }
        throw new TwinPencilsException(
            TwinPencilsException::STATUS_ERR_ENGINE,
            "Failed to load libtwinpencils_ffi. Set TWINPENCILS_LIB_PATH. Last error: {$lastErr}"
        );
    }

    private static function assertNoNul(string $s, string $name): void
    {
        if (str_contains($s, "\0")) {
            throw new TwinPencilsException(
                TwinPencilsException::STATUS_ERR_INVALID_UTF8,
                "Embedded NUL byte is not allowed in `{$name}`"
            );
        }
    }

    private static function normalizeArg(mixed $value): mixed
    {
        if (is_string($value)) {
            self::assertNoNul($value, 'json_arg');
            try {
                return json_decode($value, false, 512, JSON_THROW_ON_ERROR);
            } catch (\JsonException $e) {
                throw new TwinPencilsException(TwinPencilsException::STATUS_ERR_INVALID_JSON, $e->getMessage());
            }
        }
        return $value;
    }

    private static function assertNoNulDeep(mixed $val, string $name): void
    {
        if (is_string($val)) {
            self::assertNoNul($val, $name);
        } elseif (is_array($val)) {
            foreach ($val as $k => $v) {
                if (is_string($k)) { self::assertNoNul($k, $name); }
                self::assertNoNulDeep($v, $name);
            }
        } elseif (is_object($val)) {
            foreach (get_object_vars($val) as $k => $v) {
                self::assertNoNul((string) $k, $name);
                self::assertNoNulDeep($v, $name);
            }
        }
    }

    private static function callRaw(string $op, ?array $args = null, bool $parseJson = true): mixed
    {
        $ffi = self::ffi();
        self::assertNoNul($op, 'op');
        if ($args !== null) {
            self::assertNoNulDeep($args, 'args');
        }
        $argsStr = $args === null ? '{}' : json_encode($args, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES);
        self::assertNoNul($argsStr, 'args_json');

        $opLen = strlen($op);
        $argsLen = strlen($argsStr);
        $opBuf = $ffi->new("uint8_t[{$opLen}]");
        FFI::memcpy($opBuf, $op, $opLen);
        $argsBuf = $ffi->new("uint8_t[{$argsLen}]");
        FFI::memcpy($argsBuf, $argsStr, $argsLen);

        $res = $ffi->new('TwinPencilsResult');
        try {
            $status = (int) $ffi->twinpencils_call_json($opBuf, $opLen, $argsBuf, $argsLen, FFI::addr($res));
            if ($status === TwinPencilsException::STATUS_OK) {
                if ($res->data === null || (int) $res->data_len === 0) {
                    return $parseJson ? null : '';
                }
                $text = FFI::string($res->data, (int) $res->data_len);
                return $parseJson ? json_decode($text, true, 512, JSON_THROW_ON_ERROR) : $text;
            }
            $msg = ($res->error !== null && (int) $res->error_len > 0)
                ? FFI::string($res->error, (int) $res->error_len)
                : "TwinPencils FFI error (status={$status})";
            throw new TwinPencilsException($status, $msg);
        } finally {
            $ffi->twinpencils_result_clear(FFI::addr($res));
        }
    }

    public static function abiVersion(): int { return (int) self::ffi()->twinpencils_abi_version(); }
    public static function maxMonetaryCents(): int { return (int) self::ffi()->twinpencils_max_monetary_cents(); }

    // 1. Version, Fixed Monthly & General Schedule (3)
    public static function coreVersion(): string { return (string) self::callRaw('core_version', null, false); }
    public static function calculateFixedMonthly(mixed $request): mixed {
        return self::callRaw('calculate_fixed_monthly_json', ['request' => self::normalizeArg($request)]);
    }
    public static function calculateLoanSchedule(string $startDate, int $principalCents, int $annualRateBps, int $termMonths, ?float $annualRatePct = null): mixed {
        if ($annualRatePct !== null && !is_finite($annualRatePct)) {
            throw new TwinPencilsException(TwinPencilsException::STATUS_ERR_ENGINE, 'annualRatePct must be finite');
        }
        $args = ['startDate' => $startDate, 'principalCents' => $principalCents, 'annualRateBps' => $annualRateBps, 'termMonths' => $termMonths];
        if ($annualRatePct !== null) { $args['annualRatePct'] = $annualRatePct; }
        return self::callRaw('calculate_loan_schedule_json', $args);
    }

    // 2. Transaction Log Conformance (1)
    public static function validateTransactionLog(mixed $log, mixed $catalog): mixed {
        return self::callRaw('validate_transaction_log_json', ['log' => self::normalizeArg($log), 'catalog' => self::normalizeArg($catalog)]);
    }

    // 3. Verification & Difference Explanation (4)
    public static function verifyLoan(mixed $case, string $asOf): mixed {
        return self::callRaw('verify_loan_json', ['case' => self::normalizeArg($case), 'asOf' => $asOf]);
    }
    public static function verifyPortfolio(mixed $cases, string $asOf): mixed {
        return self::callRaw('verify_portfolio_json', ['cases' => self::normalizeArg($cases), 'asOf' => $asOf]);
    }
    public static function explainLoanDifferences(mixed $case, string $asOf): mixed {
        return self::callRaw('explain_loan_differences_json', ['case' => self::normalizeArg($case), 'asOf' => $asOf]);
    }
    public static function explainPortfolioDifferences(mixed $cases, string $asOf): mixed {
        return self::callRaw('explain_portfolio_differences_json', ['cases' => self::normalizeArg($cases), 'asOf' => $asOf]);
    }

    // 4. Fee Ledger (2)
    public static function replayFeeLedger(mixed $input): mixed {
        return self::callRaw('replay_fee_ledger_json', ['input' => self::normalizeArg($input)]);
    }
    public static function compareFeeLedger(mixed $result, mixed $statement = null): mixed {
        $args = ['result' => self::normalizeArg($result)];
        if ($statement !== null) { $args['statement'] = self::normalizeArg($statement); }
        return self::callRaw('compare_fee_ledger_json', $args);
    }

    // 5. Day-Count Calendars & Payoff Quotes (3)
    public static function compareCalendars(string $startDate, string $endDate, int $principalCents, int $annualRateBps, string $roundingMode = 'ROUND_HALF_UP', ?float $annualRatePct = null): mixed {
        $args = ['startDate' => $startDate, 'endDate' => $endDate, 'principalCents' => $principalCents, 'annualRateBps' => $annualRateBps, 'roundingMode' => $roundingMode];
        if ($annualRatePct !== null) { $args['annualRatePct'] = $annualRatePct; }
        return self::callRaw('compare_calendars_json', $args);
    }
    public static function checkCalendarAdditivity(string $startDate, string $midDate, string $endDate): mixed {
        return self::callRaw('check_calendar_additivity_json', ['startDate' => $startDate, 'midDate' => $midDate, 'endDate' => $endDate]);
    }
    public static function calculatePayoffQuote(int $principalCents, int $annualRateBps, string $lastPaymentDate, string $payoffDate, string $convention = 'ACTUAL_365', string $roundingMode = 'ROUND_HALF_UP', int $unpaidFeesCents = 0, ?float $annualRatePct = null): mixed {
        $args = ['principalCents' => $principalCents, 'annualRateBps' => $annualRateBps, 'lastPaymentDate' => $lastPaymentDate, 'payoffDate' => $payoffDate, 'convention' => $convention, 'roundingMode' => $roundingMode, 'unpaidFeesCents' => $unpaidFeesCents];
        if ($annualRatePct !== null) { $args['annualRatePct'] = $annualRatePct; }
        return self::callRaw('calculate_payoff_quote_json', $args);
    }

    // 6. Rounding Matrix, Lifecycle & Forensics (3)
    public static function compareRoundingModes(string $inputDecimal, int $decimals = 2): mixed {
        return self::callRaw('compare_rounding_modes_json', ['inputDecimal' => $inputDecimal, 'decimals' => $decimals]);
    }
    public static function simulateRoundingLifecycle(mixed $input): mixed {
        return self::callRaw('simulate_rounding_lifecycle_json', ['input' => self::normalizeArg($input)]);
    }
    public static function inferRoundingPolicy(int $principalCents, int $annualRateBps, int $termMonths, mixed $observedInterestCents, ?float $annualRatePct = null, ?int $contractPaymentCents = null): mixed {
        $args = ['principalCents' => $principalCents, 'annualRateBps' => $annualRateBps, 'termMonths' => $termMonths, 'observedInterestCents' => self::normalizeArg($observedInterestCents)];
        if ($annualRatePct !== null) { $args['annualRatePct'] = $annualRatePct; }
        if ($contractPaymentCents !== null) { $args['contractPaymentCents'] = $contractPaymentCents; }
        return self::callRaw('infer_rounding_policy_json', $args);
    }

    // 7. Payment Timing & Forensics (2)
    public static function evaluatePaymentTiming(mixed $input): mixed {
        return self::callRaw('evaluate_payment_timing_json', ['input' => self::normalizeArg($input)]);
    }
    public static function inferPaymentTiming(mixed $input, int $observedInterestCents): mixed {
        return self::callRaw('infer_payment_timing_json', ['input' => self::normalizeArg($input), 'observedInterestCents' => $observedInterestCents]);
    }

    // 8. DSI Replay & 3-View Re-Amortization (2)
    public static function replayDsiLoan(mixed $input): mixed {
        return self::callRaw('replay_dsi_loan_json', ['input' => self::normalizeArg($input)]);
    }
    public static function evaluateDsiThreeView(mixed $input): mixed {
        return self::callRaw('evaluate_dsi_three_view_json', ['input' => self::normalizeArg($input)]);
    }

    // 9. Servicing, Certification & Analytics (9)
    public static function evaluateServicingLoan(mixed $input): mixed {
        return self::callRaw('evaluate_servicing_loan_json', ['input' => self::normalizeArg($input)]);
    }
    public static function certifyServicingLoan(mixed $input): mixed {
        return self::callRaw('certify_servicing_loan_json', ['input' => self::normalizeArg($input)]);
    }
    public static function generatePayoffSchedule(mixed $input, string $fromDate, string $throughDate): mixed {
        return self::callRaw('generate_payoff_schedule_json', ['input' => self::normalizeArg($input), 'fromDate' => $fromDate, 'throughDate' => $throughDate]);
    }
    public static function evaluateServicingPortfolio(mixed $inputs, mixed $options = null): mixed {
        $args = ['inputs' => self::normalizeArg($inputs)];
        if ($options !== null) { $args['options'] = self::normalizeArg($options); }
        return self::callRaw('evaluate_servicing_portfolio_json', $args);
    }
    public static function compareInterestMethods(mixed $input): mixed {
        return self::callRaw('compare_interest_methods_json', ['input' => self::normalizeArg($input)]);
    }
    public static function monthEndTotals(mixed $input): mixed {
        return self::callRaw('month_end_totals_json', ['input' => self::normalizeArg($input)]);
    }
    public static function monthEndPortfolioTotals(mixed $input): mixed {
        return self::callRaw('month_end_portfolio_totals_json', ['input' => self::normalizeArg($input)]);
    }
    public static function splitBetweenOwners(mixed $input): mixed {
        return self::callRaw('split_between_owners_json', ['input' => self::normalizeArg($input)]);
    }
    public static function findModificationTerms(mixed $input): mixed {
        return self::callRaw('find_modification_terms_json', ['input' => self::normalizeArg($input)]);
    }

    // 9b. Closed-End Extensions (3)
    public static function calculateDatedApr(mixed $input): mixed {
        return self::callRaw('calculate_dated_apr_json', ['input' => self::normalizeArg($input)]);
    }
    public static function calculatePeriodInterest(mixed $input): mixed {
        return self::callRaw('calculate_period_interest_json', ['input' => self::normalizeArg($input)]);
    }
    public static function calculatePrecomputedRebate(mixed $input): mixed {
        return self::callRaw('calculate_precomputed_rebate_json', ['input' => self::normalizeArg($input)]);
    }

    // 9c. Mortgage Servicing (5)
    public static function analyzeRespaEscrow(mixed $input): mixed {
        return self::callRaw('analyze_respa_escrow_json', ['input' => self::normalizeArg($input)]);
    }
    public static function evaluatePmiSchedule(mixed $input): mixed {
        return self::callRaw('evaluate_pmi_schedule_json', ['input' => self::normalizeArg($input)]);
    }
    public static function evaluateArmSchedule(mixed $input): mixed {
        return self::callRaw('evaluate_arm_schedule_json', ['input' => self::normalizeArg($input)]);
    }
    public static function evaluateBuydownSchedule(mixed $input): mixed {
        return self::callRaw('evaluate_buydown_schedule_json', ['input' => self::normalizeArg($input)]);
    }
    public static function certifyMortgageServicing(mixed $input): mixed {
        return self::callRaw('certify_mortgage_servicing_json', ['input' => self::normalizeArg($input)]);
    }

    // 9d. Revolving Credit, Credit Cards & HELOCs (3)
    public static function evaluateRevolvingCycle(mixed $input): mixed {
        return self::callRaw('evaluate_revolving_cycle_json', ['input' => self::normalizeArg($input)]);
    }
    public static function evaluateHelocSchedule(mixed $input): mixed {
        return self::callRaw('evaluate_heloc_schedule_json', ['input' => self::normalizeArg($input)]);
    }
    public static function certifyRevolvingAccount(mixed $input): mixed {
        return self::callRaw('certify_revolving_account_json', ['input' => self::normalizeArg($input)]);
    }

    // 9e. Commercial Credit Facilities, MCA & ASC 842 / IFRS 16 Leasing (3)
    public static function evaluateCreditFacility(mixed $input): mixed {
        return self::callRaw('evaluate_credit_facility_json', ['input' => self::normalizeArg($input)]);
    }
    public static function evaluateMcaFactorLoan(mixed $input): mixed {
        return self::callRaw('evaluate_mca_factor_loan_json', ['input' => self::normalizeArg($input)]);
    }
    public static function evaluateLeaseSchedule(mixed $input): mixed {
        return self::callRaw('evaluate_lease_schedule_json', ['input' => self::normalizeArg($input)]);
    }
}
