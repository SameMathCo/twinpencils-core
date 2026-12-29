<?php
declare(strict_types=1);

require_once __DIR__ . '/../src/TwinPencils.php';

use TwinPencils\TwinPencils;
use TwinPencils\TwinPencilsException;

function canonicalize(mixed $v): mixed {
    if (!is_array($v)) {
        return $v;
    }
    if (array_is_list($v)) {
        return array_map('canonicalize', $v);
    }
    ksort($v, SORT_STRING);
    foreach ($v as $k => $item) {
        $v[$k] = canonicalize($item);
    }
    return $v;
}

function assertEq(mixed $expected, mixed $actual, string $label): void {
    if (canonicalize($expected) !== canonicalize($actual)) {
        fwrite(STDERR, "FAIL {$label}\n  expected: " . json_encode($expected) . "\n  actual:   " . json_encode($actual) . "\n");
        exit(1);
    }
}

function assertThrows(int $expectedStatus, callable $fn, string $label): void {
    try {
        $fn();
    } catch (TwinPencilsException $e) {
        assertEq($expectedStatus, $e->status, "{$label} status");
        return;
    }
    fwrite(STDERR, "FAIL {$label}: expected TwinPencilsException({$expectedStatus})\n");
    exit(1);
}

$repoRoot = realpath(__DIR__ . '/../../..');

// 1. Metadata
assertEq(1, TwinPencils::abiVersion(), 'abiVersion');
if (TwinPencils::maxMonetaryCents() <= 0) { fwrite(STDERR, "FAIL maxMonetaryCents\n"); exit(1); }
$ver = TwinPencils::coreVersion();
if (!str_contains($ver, 'twinpencils-core 0.26.0') || !str_contains($ver, 'Rust/FFI')) {
    fwrite(STDERR, "FAIL coreVersion: {$ver}\n"); exit(1);
}

// 2. All 30 golden installment fixtures (decode as objects to preserve {} vs [] distinction)
$rules = json_decode(file_get_contents("{$repoRoot}/products/fixed-installment/v1/rules.json"), false, 512, JSON_THROW_ON_ERROR);
$inputs = glob("{$repoRoot}/reference-data/installments/v1/inputs/*.json");
sort($inputs);
assertEq(30, count($inputs), 'installment fixture count');
foreach ($inputs as $path) {
    $name = basename($path);
    $log = json_decode(file_get_contents($path), false, 512, JSON_THROW_ON_ERROR);
    $expected = json_decode(file_get_contents("{$repoRoot}/reference-data/installments/v1/expected/{$name}"), true, 512, JSON_THROW_ON_ERROR);
    $actual = TwinPencils::validateTransactionLog($log, $rules);
    assertEq($expected, $actual, "installment {$name}");
}

// 3. All 21 fixed-monthly contract vectors
$examples = json_decode(file_get_contents("{$repoRoot}/contracts/fixed-monthly/v1/examples.json"), false, 512, JSON_THROW_ON_ERROR);
$errors = json_decode(file_get_contents("{$repoRoot}/contracts/fixed-monthly/v1/errors.json"), false, 512, JSON_THROW_ON_ERROR);
$vectors = array_merge($examples, $errors);
assertEq(21, count($vectors), 'fixed-monthly vector count');
foreach ($vectors as $tc) {
    $expArr = json_decode(json_encode($tc->expected, JSON_THROW_ON_ERROR), true, 512, JSON_THROW_ON_ERROR);
    $actual = TwinPencils::calculateFixedMonthly($tc->input);
    assertEq($expArr, $actual, "fixed-monthly {$tc->name}");
}

// 4. All remaining core APIs
$sched = TwinPencils::calculateLoanSchedule('2025-01-01', 1200000, 1200, 12);
assertEq(106619, $sched['regularPaymentCents'], 'regularPaymentCents');

$vcase = json_decode('{"loan":{"id":"php-verify-1","loanAmount":10000.0,"annualInterestRate":0.12,"term":12,"startDate":"2025-01-01","payments":[]},"reported":{}}', false, 512, JSON_THROW_ON_ERROR);
TwinPencils::verifyLoan($vcase, '2025-02-01');
TwinPencils::verifyPortfolio([$vcase], '2025-02-01');
TwinPencils::explainLoanDifferences($vcase, '2025-02-01');
TwinPencils::explainPortfolioDifferences([$vcase], '2025-02-01');

$flIn = json_decode('{"version":"fee-ledger.v1","loanId":"php-fl-1","asOf":"2025-03-01","contract":{"startDate":"2025-01-01","principalCents":100000,"annualRateBps":1200,"termMonths":3,"waterfall":"FEES_INTEREST_PRINCIPAL","feeRules":[]},"events":[]}', false, 512, JSON_THROW_ON_ERROR);
$flRes = TwinPencils::replayFeeLedger($flIn);
TwinPencils::compareFeeLedger($flRes, null);

TwinPencils::compareCalendars('2025-01-01', '2025-02-01', 1000000, 1200);
TwinPencils::checkCalendarAdditivity('2025-01-01', '2025-02-15', '2025-04-01');
$pq = TwinPencils::calculatePayoffQuote(1000000, 1200, '2025-01-01', '2025-01-16');
assertEq(1000000, $pq['principalCents'], 'payoff principalCents');

TwinPencils::compareRoundingModes('12.345', 2);
TwinPencils::simulateRoundingLifecycle(json_decode('{"principalCents":1000000,"annualRateBps":1200,"termMonths":12,"mode":"ROUND_HALF_UP","residuePolicy":"SWALLOWED"}', false, 512, JSON_THROW_ON_ERROR));
$obs = [$sched['schedule'][0]['interestCents'], $sched['schedule'][1]['interestCents'], $sched['schedule'][2]['interestCents']];
TwinPencils::inferRoundingPolicy(1200000, 1200, 12, $obs);

$tIn = json_decode('{"originationDate":"2025-01-01","periodEndDate":"2025-02-01","paymentCapturedAt":"2025-01-15T18:00:00Z","principalCents":1000000,"paymentAmountCents":100000,"annualRateBps":1200,"cutoffHour":17,"cutoffMinute":0,"accrualStart":"DAY0_INCLUSIVE_HALF_OPEN"}', false, 512, JSON_THROW_ON_ERROR);
$tEv = TwinPencils::evaluatePaymentTiming($tIn);
TwinPencils::inferPaymentTiming($tIn, (int) ($tEv['interestCents'] ?? 0));

$dsi = TwinPencils::replayDsiLoan(json_decode('{"startDate":"2026-01-01","principalCents":1000000,"annualRateBps":1200,"convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","asOf":"2026-04-01","payments":[{"id":"short","date":"2026-02-01","amountCents":5000},{"id":"full","date":"2026-03-01","amountCents":50000}]}', false, 512, JSON_THROW_ON_ERROR));
if (!isset($dsi['steps'])) { fwrite(STDERR, "FAIL replayDsiLoan steps\n"); exit(1); }
TwinPencils::evaluateDsiThreeView(json_decode('{"startDate":"2026-01-01","asOfDate":"2026-04-01","principalCents":1000000,"annualRateBps":1200,"termMonths":12,"convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","payments":[{"id":"p1","date":"2026-02-01","amountCents":88849}]}', false, 512, JSON_THROW_ON_ERROR));

$loanJson = '{"id":"php-smoke-1","name":"PHP Smoke Loan","billingModel":"DAILY_SIMPLE_INTEREST","allocationStrategy":"FIFO","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","paymentFrequency":"MONTHLY","startDate":"2025-01-01","snapshotDate":"2025-03-01","principalCents":1000000,"annualRateBps":1200,"termMonths":12,"deposits":[{"id":"d1","effectiveDate":"2025-02-01","amountCents":88849}]}';
$loan = json_decode($loanJson, false, 512, JSON_THROW_ON_ERROR);
$ev = TwinPencils::evaluateServicingLoan($loan);
assertEq('php-smoke-1', $ev['loanId'], 'servicing loanId');
$cert = TwinPencils::certifyServicingLoan($loan);
assertEq('CERTIFIED', $cert['status'], 'cert status');
assertEq(7, count($cert['invariants']), 'cert invariants');
$po = TwinPencils::generatePayoffSchedule($loan, '2025-03-01', '2025-03-05');
assertEq(5, count($po['days']), 'payoff days');
assertEq(1, count(TwinPencils::evaluateServicingPortfolio([$loan])['items']), 'portfolio items');
TwinPencils::compareInterestMethods(json_decode('{"loan":{"startDate":"2025-01-01","principalCents":1000000,"annualRateBps":1200,"termMonths":12},"a":{"billingModel":"DAILY_SIMPLE_INTEREST","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP"},"b":{"billingModel":"MONTHLY_ON_BALANCE","convention":"THIRTY_360","roundingMode":"ROUND_HALF_UP"},"closeOn":"2025-04-01"}', false, 512, JSON_THROW_ON_ERROR));
assertEq('php-smoke-1', TwinPencils::monthEndTotals(['loan' => $loan, 'from' => '2025-01-01', 'through' => '2025-02-28'])['loanId'], 'monthEndTotals');
assertEq(1, count(TwinPencils::monthEndPortfolioTotals(['loans' => [$loan], 'from' => '2025-01-01', 'through' => '2025-02-28'])['items']), 'monthEndPortfolioTotals');
TwinPencils::splitBetweenOwners(['report' => $ev, 'owners' => [['id' => 'A', 'shareBps' => 6000], ['id' => 'B', 'shareBps' => 4000]]]);
TwinPencils::findModificationTerms(['loan' => $loan, 'effectiveDate' => '2025-03-01', 'firstDueDate' => '2025-04-01', 'targetPaymentCents' => 50000]);

// 5. Negative & adversarial guards
assertThrows(TwinPencilsException::STATUS_ERR_INVALID_UTF8, fn() => TwinPencils::calculateLoanSchedule("2025-01-01\0", 1000000, 1200, 12), 'embedded NUL');
assertThrows(TwinPencilsException::STATUS_ERR_INVALID_JSON, fn() => TwinPencils::calculateFixedMonthly('{not-json'), 'malformed JSON');
assertThrows(TwinPencilsException::STATUS_ERR_ENGINE, fn() => TwinPencils::calculateLoanSchedule('2025-01-01', 1000000, 1200, 12, NAN), 'NaN rate');
assertThrows(TwinPencilsException::STATUS_ERR_ENGINE, fn() => TwinPencils::calculateLoanSchedule('2025-01-01', 1000000, 1200, 12, INF), 'Inf rate');
assertThrows(TwinPencilsException::STATUS_ERR_ENGINE, fn() => TwinPencils::calculateLoanSchedule('2025-01-01', TwinPencils::maxMonetaryCents() + 1, 1200, 12), 'overflow');
assertThrows(TwinPencilsException::STATUS_ERR_ENGINE, fn() => TwinPencils::calculateLoanSchedule('2025-01-01', 1000000, 1200, 0), 'zero term');

echo "PASS php-ffi: metadata + 30 installments + 21 fixed-monthly + 29 APIs + guards\n";
