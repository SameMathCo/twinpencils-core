package TwinPencils;
use strict;
use warnings;
use Carp qw(croak);
use Config;
use Encode qw(encode_utf8 decode_utf8);
use FFI::Platypus;
use FFI::Platypus::Buffer qw(buffer_to_scalar);
use FFI::Platypus::Memory qw(calloc free);
use JSON::PP ();

croak "TwinPencils Perl FFI requires a 64-bit Perl" unless $Config{ptrsize} == 8;

our $VERSION = '0.26.0';
use constant {
    EXPECTED_ABI_VERSION      => 1,
    STATUS_OK                 => 0,
    STATUS_ERR_NULL_POINTER   => 1,
    STATUS_ERR_INVALID_UTF8   => 2,
    STATUS_ERR_INVALID_JSON   => 3,
    STATUS_ERR_ENGINE         => 4,
    STATUS_ERR_INTERNAL_PANIC => 5,
    RESULT_STRUCT_SIZE        => 40,
};

my $JSON = JSON::PP->new->utf8(0);
my $FFI;

sub _find_lib {
    return $ENV{TWINPENCILS_LIB_PATH} if defined $ENV{TWINPENCILS_LIB_PATH} && length $ENV{TWINPENCILS_LIB_PATH};
    return 'libtwinpencils_ffi.dylib' if $^O eq 'darwin';
    return 'twinpencils_ffi.dll'      if $^O eq 'MSWin32';
    return 'libtwinpencils_ffi.so.1';
}

sub _ffi {
    return $FFI if defined $FFI;
    my $lib = _find_lib();
    my $ffi = FFI::Platypus->new(api => 1, lib => $lib);
    $ffi->attach([ twinpencils_abi_version => '_abi_version' ] => [] => 'uint32');
    $ffi->attach([ twinpencils_max_monetary_cents => '_max_monetary_cents' ] => [] => 'sint64');
    $ffi->attach([ twinpencils_call_json => '_call_json' ] => [ 'string', 'size_t', 'string', 'size_t', 'opaque' ] => 'sint32');
    $ffi->attach([ twinpencils_result_clear => '_result_clear' ] => [ 'opaque' ] => 'void');
    my $abi = _abi_version();
    croak "Incompatible twinpencils-ffi ABI version $abi; expected " . EXPECTED_ABI_VERSION
        if $abi != EXPECTED_ABI_VERSION;
    $FFI = $ffi;
    return $FFI;
}

sub _check_no_nul {
    my ($bytes, $name) = @_;
    if (index($bytes, "\0") >= 0) {
        die "twinpencils FFI error (status=" . STATUS_ERR_INVALID_UTF8 . "): Embedded NUL byte is not allowed in `$name`\n";
    }
    return $bytes;
}

sub _normalize_json_arg {
    my ($val) = @_;
    return $val unless defined $val && !ref($val);
    return $JSON->decode($val);
}

sub _check_no_nul_deep {
    my ($val, $name) = @_;
    return unless defined $val;
    my $r = ref($val);
    if (!$r) {
        _check_no_nul($val, $name);
    } elsif ($r eq 'ARRAY') {
        _check_no_nul_deep($_, $name) for @$val;
    } elsif ($r eq 'HASH') {
        while (my ($k, $v) = each %$val) {
            _check_no_nul($k, $name);
            _check_no_nul_deep($v, $name);
        }
    }
}

sub _call_raw {
    my ($op, $args, $parse_json) = @_;
    $parse_json = 1 unless defined $parse_json;
    _ffi();
    my $op_b = _check_no_nul(encode_utf8($op), 'op');
    _check_no_nul_deep($args, 'args') if defined $args;
    my $args_s = defined $args ? $JSON->encode($args) : '{}';
    my $args_b = _check_no_nul(encode_utf8($args_s), 'args_json');

    my $res_ptr = calloc(1, RESULT_STRUCT_SIZE);
    croak "calloc failed for TwinPencilsResult" unless $res_ptr;
    my ($ret, $err);
    eval {
        my $status = _call_json($op_b, length($op_b), $args_b, length($args_b), $res_ptr);
        my $raw_struct = buffer_to_scalar($res_ptr, RESULT_STRUCT_SIZE);
        my (undef, $data_ptr, $data_len, $err_ptr, $err_len) = unpack('l x4 Q Q Q Q', $raw_struct);
        if ($status == STATUS_OK) {
            if (!$data_ptr || $data_len == 0) {
                $ret = $parse_json ? undef : '';
            } else {
                my $raw = buffer_to_scalar($data_ptr, $data_len);
                my $text = decode_utf8($raw);
                $ret = $parse_json ? $JSON->decode($text) : $text;
            }
        } else {
            my $msg = ($err_ptr && $err_len > 0)
                ? decode_utf8(buffer_to_scalar($err_ptr, $err_len))
                : "TwinPencils FFI error (status=$status)";
            die "twinpencils FFI error (status=$status): $msg\n";
        }
        1;
    } or do {
        $err = $@ || "unknown error\n";
    };
    _result_clear($res_ptr);
    free($res_ptr);
    die $err if defined $err;
    return $ret;
}

sub abi_version        { _ffi(); return _abi_version(); }
sub max_monetary_cents { _ffi(); return _max_monetary_cents(); }

# 1. Version, Fixed Monthly & General Schedule (3)
sub core_version { return _call_raw('core_version', undef, 0); }
sub calculate_fixed_monthly { my ($req) = @_; return _call_raw('calculate_fixed_monthly_json', { request => _normalize_json_arg($req) }); }
sub calculate_loan_schedule {
    my ($start_date, $principal_cents, $annual_rate_bps, $term_months, $annual_rate_pct) = @_;
    if (defined $annual_rate_pct && ($annual_rate_pct != $annual_rate_pct || $annual_rate_pct == 9**9**9 || $annual_rate_pct == -9**9**9)) {
        die "twinpencils FFI error (status=" . STATUS_ERR_ENGINE . "): annualRatePct must be finite\n";
    }
    my %args = (startDate => $start_date, principalCents => 0 + $principal_cents, annualRateBps => 0 + $annual_rate_bps, termMonths => 0 + $term_months);
    $args{annualRatePct} = 0 + $annual_rate_pct if defined $annual_rate_pct;
    return _call_raw('calculate_loan_schedule_json', \%args);
}

# 2. Transaction Log Conformance (1)
sub validate_transaction_log { my ($log, $cat) = @_; return _call_raw('validate_transaction_log_json', { log => _normalize_json_arg($log), catalog => _normalize_json_arg($cat) }); }

# 3. Verification & Difference Explanation (4)
sub verify_loan                   { my ($c, $as_of) = @_; return _call_raw('verify_loan_json', { case => _normalize_json_arg($c), asOf => $as_of }); }
sub verify_portfolio              { my ($c, $as_of) = @_; return _call_raw('verify_portfolio_json', { cases => _normalize_json_arg($c), asOf => $as_of }); }
sub explain_loan_differences      { my ($c, $as_of) = @_; return _call_raw('explain_loan_differences_json', { case => _normalize_json_arg($c), asOf => $as_of }); }
sub explain_portfolio_differences { my ($c, $as_of) = @_; return _call_raw('explain_portfolio_differences_json', { cases => _normalize_json_arg($c), asOf => $as_of }); }

# 4. Fee Ledger (2)
sub replay_fee_ledger { my ($in) = @_; return _call_raw('replay_fee_ledger_json', { input => _normalize_json_arg($in) }); }
sub compare_fee_ledger {
    my ($res, $stmt) = @_;
    my %args = (result => _normalize_json_arg($res));
    $args{statement} = _normalize_json_arg($stmt) if defined $stmt;
    return _call_raw('compare_fee_ledger_json', \%args);
}

# 5. Day-Count Calendars & Payoff Quotes (3)
sub compare_calendars {
    my ($sd, $ed, $p, $bps, $mode, $pct) = @_;
    my %args = (startDate => $sd, endDate => $ed, principalCents => 0 + $p, annualRateBps => 0 + $bps, roundingMode => $mode // 'ROUND_HALF_UP');
    $args{annualRatePct} = 0 + $pct if defined $pct;
    return _call_raw('compare_calendars_json', \%args);
}
sub check_calendar_additivity { my ($s, $m, $e) = @_; return _call_raw('check_calendar_additivity_json', { startDate => $s, midDate => $m, endDate => $e }); }
sub calculate_payoff_quote {
    my ($p, $bps, $lp, $po, $conv, $mode, $fees, $pct) = @_;
    my %args = (principalCents => 0 + $p, annualRateBps => 0 + $bps, lastPaymentDate => $lp, payoffDate => $po, convention => $conv // 'ACTUAL_365', roundingMode => $mode // 'ROUND_HALF_UP', unpaidFeesCents => 0 + ($fees // 0));
    $args{annualRatePct} = 0 + $pct if defined $pct;
    return _call_raw('calculate_payoff_quote_json', \%args);
}

# 6. Rounding Matrix, Lifecycle & Forensics (3)
sub compare_rounding_modes      { my ($dec, $d) = @_; return _call_raw('compare_rounding_modes_json', { inputDecimal => $dec, decimals => 0 + ($d // 2) }); }
sub simulate_rounding_lifecycle { my ($in) = @_; return _call_raw('simulate_rounding_lifecycle_json', { input => _normalize_json_arg($in) }); }
sub infer_rounding_policy {
    my ($p, $bps, $term, $obs, $pct, $cp) = @_;
    my %args = (principalCents => 0 + $p, annualRateBps => 0 + $bps, termMonths => 0 + $term, observedInterestCents => _normalize_json_arg($obs));
    $args{annualRatePct} = 0 + $pct if defined $pct;
    $args{contractPaymentCents} = 0 + $cp if defined $cp;
    return _call_raw('infer_rounding_policy_json', \%args);
}

# 7. Payment Timing & Forensics (2)
sub evaluate_payment_timing { my ($in) = @_; return _call_raw('evaluate_payment_timing_json', { input => _normalize_json_arg($in) }); }
sub infer_payment_timing    { my ($in, $obs) = @_; return _call_raw('infer_payment_timing_json', { input => _normalize_json_arg($in), observedInterestCents => 0 + $obs }); }

# 8. DSI Replay & 3-View Re-Amortization (2)
sub replay_dsi_loan          { my ($in) = @_; return _call_raw('replay_dsi_loan_json', { input => _normalize_json_arg($in) }); }
sub evaluate_dsi_three_view  { my ($in) = @_; return _call_raw('evaluate_dsi_three_view_json', { input => _normalize_json_arg($in) }); }

# 9. Servicing, Certification & Analytics (9)
sub evaluate_servicing_loan    { my ($in) = @_; return _call_raw('evaluate_servicing_loan_json', { input => _normalize_json_arg($in) }); }
sub certify_servicing_loan     { my ($in) = @_; return _call_raw('certify_servicing_loan_json', { input => _normalize_json_arg($in) }); }
sub generate_payoff_schedule   { my ($in, $from, $thru) = @_; return _call_raw('generate_payoff_schedule_json', { input => _normalize_json_arg($in), fromDate => $from, throughDate => $thru }); }
sub evaluate_servicing_portfolio {
    my ($ins, $opts) = @_;
    my %args = (inputs => _normalize_json_arg($ins));
    $args{options} = _normalize_json_arg($opts) if defined $opts;
    return _call_raw('evaluate_servicing_portfolio_json', \%args);
}
sub compare_interest_methods   { my ($in) = @_; return _call_raw('compare_interest_methods_json', { input => _normalize_json_arg($in) }); }
sub month_end_totals           { my ($in) = @_; return _call_raw('month_end_totals_json', { input => _normalize_json_arg($in) }); }
sub month_end_portfolio_totals { my ($in) = @_; return _call_raw('month_end_portfolio_totals_json', { input => _normalize_json_arg($in) }); }
sub split_between_owners       { my ($in) = @_; return _call_raw('split_between_owners_json', { input => _normalize_json_arg($in) }); }
sub find_modification_terms    { my ($in) = @_; return _call_raw('find_modification_terms_json', { input => _normalize_json_arg($in) }); }

# 9b. Closed-End Extensions (3)
sub calculate_dated_apr          { my ($in) = @_; return _call_raw('calculate_dated_apr_json', { input => _normalize_json_arg($in) }); }
sub calculate_period_interest    { my ($in) = @_; return _call_raw('calculate_period_interest_json', { input => _normalize_json_arg($in) }); }
sub calculate_precomputed_rebate { my ($in) = @_; return _call_raw('calculate_precomputed_rebate_json', { input => _normalize_json_arg($in) }); }

# 9c. Mortgage Servicing (5)
sub analyze_respa_escrow       { my ($in) = @_; return _call_raw('analyze_respa_escrow_json', { input => _normalize_json_arg($in) }); }
sub evaluate_pmi_schedule      { my ($in) = @_; return _call_raw('evaluate_pmi_schedule_json', { input => _normalize_json_arg($in) }); }
sub evaluate_arm_schedule      { my ($in) = @_; return _call_raw('evaluate_arm_schedule_json', { input => _normalize_json_arg($in) }); }
sub evaluate_buydown_schedule  { my ($in) = @_; return _call_raw('evaluate_buydown_schedule_json', { input => _normalize_json_arg($in) }); }
sub certify_mortgage_servicing { my ($in) = @_; return _call_raw('certify_mortgage_servicing_json', { input => _normalize_json_arg($in) }); }

# 9d. Revolving Credit, Credit Cards & HELOCs (3)
sub evaluate_revolving_cycle   { my ($in) = @_; return _call_raw('evaluate_revolving_cycle_json', { input => _normalize_json_arg($in) }); }
sub evaluate_heloc_schedule    { my ($in) = @_; return _call_raw('evaluate_heloc_schedule_json', { input => _normalize_json_arg($in) }); }
sub certify_revolving_account  { my ($in) = @_; return _call_raw('certify_revolving_account_json', { input => _normalize_json_arg($in) }); }

# 9e. Commercial Credit Facilities, MCA & ASC 842 / IFRS 16 Leasing (3)
sub evaluate_credit_facility   { my ($in) = @_; return _call_raw('evaluate_credit_facility_json', { input => _normalize_json_arg($in) }); }
sub evaluate_mca_factor_loan   { my ($in) = @_; return _call_raw('evaluate_mca_factor_loan_json', { input => _normalize_json_arg($in) }); }
sub evaluate_lease_schedule    { my ($in) = @_; return _call_raw('evaluate_lease_schedule_json', { input => _normalize_json_arg($in) }); }

1;
