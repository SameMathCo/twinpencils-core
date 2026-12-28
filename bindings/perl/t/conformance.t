use strict;
use warnings;
use Test::More;
use JSON::PP ();
use File::Spec;
use Cwd qw(abs_path);
use File::Basename qw(dirname basename);
use TwinPencils;

my $json = JSON::PP->new->utf8(1);
my $root = abs_path(File::Spec->catdir(dirname(__FILE__), '..', '..', '..'));

sub slurp {
    my ($path) = @_;
    open my $fh, '<:raw', $path or die "open $path: $!";
    local $/;
    my $data = <$fh>;
    close $fh;
    return $data;
}

# 1. Metadata
is(TwinPencils::abi_version(), 1, 'abi_version == 1');
ok(TwinPencils::max_monetary_cents() > 0, 'max_monetary_cents > 0');
my $ver = TwinPencils::core_version();
like($ver, qr/twinpencils-core 0\.19\.0/, 'core_version contains 0.19.0');
like($ver, qr/Rust\/FFI/, 'core_version contains Rust/FFI');

# 2. All 30 golden installment fixtures
my $rules = $json->decode(slurp("$root/products/fixed-installment/v1/rules.json"));
my @inputs = sort glob("$root/reference-data/installments/v1/inputs/*.json");
is(scalar(@inputs), 30, '30 installment fixtures present');
for my $path (@inputs) {
    my $name = basename($path);
    my $log = $json->decode(slurp($path));
    my $expected = $json->decode(slurp("$root/reference-data/installments/v1/expected/$name"));
    my $actual = TwinPencils::validate_transaction_log($log, $rules);
    is_deeply($actual, $expected, "installment $name");
}

# 3. All 21 fixed-monthly contract vectors
my $examples = $json->decode(slurp("$root/contracts/fixed-monthly/v1/examples.json"));
my $errors   = $json->decode(slurp("$root/contracts/fixed-monthly/v1/errors.json"));
my @vectors  = (@$examples, @$errors);
is(scalar(@vectors), 21, '21 fixed-monthly vectors present');
for my $tc (@vectors) {
    my $actual = TwinPencils::calculate_fixed_monthly($tc->{input});
    is_deeply($actual, $tc->{expected}, "fixed-monthly $tc->{name}");
}

# 4. All remaining core APIs
my $sched = TwinPencils::calculate_loan_schedule('2025-01-01', 1200000, 1200, 12);
is($sched->{regularPaymentCents}, 106619, 'regularPaymentCents');

my $vcase = $json->decode('{"loan":{"id":"pl-verify-1","loanAmount":10000.0,"annualInterestRate":0.12,"term":12,"startDate":"2025-01-01","payments":[]},"reported":{}}');
ok(ref(TwinPencils::verify_loan($vcase, '2025-02-01')) eq 'HASH', 'verify_loan');
ok(ref(TwinPencils::verify_portfolio([$vcase], '2025-02-01')) eq 'HASH', 'verify_portfolio');
ok(ref(TwinPencils::explain_loan_differences($vcase, '2025-02-01')) eq 'HASH', 'explain_loan_differences');
ok(ref(TwinPencils::explain_portfolio_differences([$vcase], '2025-02-01')) eq 'HASH', 'explain_portfolio_differences');

my $fl_in = $json->decode('{"version":"fee-ledger.v1","loanId":"pl-fl-1","asOf":"2025-03-01","contract":{"startDate":"2025-01-01","principalCents":100000,"annualRateBps":1200,"termMonths":3,"waterfall":"FEES_INTEREST_PRINCIPAL","feeRules":[]},"events":[]}');
my $fl_res = TwinPencils::replay_fee_ledger($fl_in);
ok(ref(TwinPencils::compare_fee_ledger($fl_res)) eq 'HASH', 'compare_fee_ledger');

ok(defined TwinPencils::compare_calendars('2025-01-01', '2025-02-01', 1000000, 1200), 'compare_calendars');
ok(defined TwinPencils::check_calendar_additivity('2025-01-01', '2025-02-15', '2025-04-01'), 'check_calendar_additivity');
my $pq = TwinPencils::calculate_payoff_quote(1000000, 1200, '2025-01-01', '2025-01-16');
is($pq->{principalCents}, 1000000, 'calculate_payoff_quote');

ok(defined TwinPencils::compare_rounding_modes('12.345', 2), 'compare_rounding_modes');
ok(defined TwinPencils::simulate_rounding_lifecycle($json->decode('{"principalCents":1000000,"annualRateBps":1200,"termMonths":12,"mode":"ROUND_HALF_UP","residuePolicy":"SWALLOWED"}')), 'simulate_rounding_lifecycle');
my @obs = map { $_->{interestCents} } @{$sched->{schedule}}[0..2];
ok(defined TwinPencils::infer_rounding_policy(1200000, 1200, 12, \@obs), 'infer_rounding_policy');

my $t_in = $json->decode('{"originationDate":"2025-01-01","periodEndDate":"2025-02-01","paymentCapturedAt":"2025-01-15T18:00:00Z","principalCents":1000000,"paymentAmountCents":100000,"annualRateBps":1200,"cutoffHour":17,"cutoffMinute":0,"accrualStart":"DAY0_INCLUSIVE_HALF_OPEN"}');
my $t_ev = TwinPencils::evaluate_payment_timing($t_in);
ok(defined TwinPencils::infer_payment_timing($t_in, $t_ev->{interestCents} // 0), 'infer_payment_timing');

my $dsi = TwinPencils::replay_dsi_loan($json->decode('{"startDate":"2026-01-01","principalCents":1000000,"annualRateBps":1200,"convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","asOf":"2026-04-01","payments":[{"id":"short","date":"2026-02-01","amountCents":5000},{"id":"full","date":"2026-03-01","amountCents":50000}]}'));
ok(exists $dsi->{steps}, 'replay_dsi_loan');
ok(defined TwinPencils::evaluate_dsi_three_view($json->decode('{"startDate":"2026-01-01","asOfDate":"2026-04-01","principalCents":1000000,"annualRateBps":1200,"termMonths":12,"convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","payments":[{"id":"p1","date":"2026-02-01","amountCents":88849}]}')), 'evaluate_dsi_three_view');

my $loan = $json->decode('{"id":"pl-smoke-1","name":"Perl Smoke Loan","billingModel":"DAILY_SIMPLE_INTEREST","allocationStrategy":"FIFO","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","paymentFrequency":"MONTHLY","startDate":"2025-01-01","snapshotDate":"2025-03-01","principalCents":1000000,"annualRateBps":1200,"termMonths":12,"deposits":[{"id":"d1","effectiveDate":"2025-02-01","amountCents":88849}]}');
my $ev = TwinPencils::evaluate_servicing_loan($loan);
is($ev->{loanId}, 'pl-smoke-1', 'evaluate_servicing_loan');
my $cert = TwinPencils::certify_servicing_loan($loan);
is($cert->{status}, 'CERTIFIED', 'certify status');
is(scalar(@{$cert->{invariants}}), 7, 'certify 7 invariants');
my $po = TwinPencils::generate_payoff_schedule($loan, '2025-03-01', '2025-03-05');
is(scalar(@{$po->{days}}), 5, 'payoff 5 days');
is(scalar(@{TwinPencils::evaluate_servicing_portfolio([$loan])->{items}}), 1, 'portfolio items');
ok(defined TwinPencils::compare_interest_methods($json->decode('{"loan":{"startDate":"2025-01-01","principalCents":1000000,"annualRateBps":1200,"termMonths":12},"a":{"billingModel":"DAILY_SIMPLE_INTEREST","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP"},"b":{"billingModel":"MONTHLY_ON_BALANCE","convention":"THIRTY_360","roundingMode":"ROUND_HALF_UP"},"closeOn":"2025-04-01"}')), 'compare_interest_methods');
is(TwinPencils::month_end_totals({ loan => $loan, from => '2025-01-01', through => '2025-02-28' })->{loanId}, 'pl-smoke-1', 'month_end_totals');
is(scalar(@{TwinPencils::month_end_portfolio_totals({ loans => [$loan], from => '2025-01-01', through => '2025-02-28' })->{items}}), 1, 'month_end_portfolio_totals');
ok(defined TwinPencils::split_between_owners({ report => $ev, owners => [{ id => 'A', shareBps => 6000 }, { id => 'B', shareBps => 4000 }] }), 'split_between_owners');
ok(defined TwinPencils::find_modification_terms({ loan => $loan, effectiveDate => '2025-03-01', firstDueDate => '2025-04-01', targetPaymentCents => 50000 }), 'find_modification_terms');

# 5. Negative & adversarial guards
eval { TwinPencils::calculate_loan_schedule("2025-01-01\0", 1000000, 1200, 12); };
like($@, qr/status=2/, 'embedded NUL rejected');
eval { TwinPencils::calculate_loan_schedule('2025-01-01', TwinPencils::max_monetary_cents() + 1, 1200, 12); };
like($@, qr/status=4/, 'overflow rejected');
eval { TwinPencils::calculate_loan_schedule('2025-01-01', 1000000, 1200, 0); };
like($@, qr/status=4/, 'zero term rejected');

done_testing();
