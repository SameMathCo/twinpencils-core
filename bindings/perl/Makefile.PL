use strict;
use warnings;
use ExtUtils::MakeMaker;

WriteMakefile(
    NAME             => 'TwinPencils',
    VERSION          => '0.20.0',
    ABSTRACT         => 'Perl FFI::Platypus bindings for TwinPencils Core (in-repo, unpublished)',
    LICENSE          => 'apache_2_0',
    MIN_PERL_VERSION => '5.020',
    PREREQ_PM        => {
        'FFI::Platypus' => '1.00',
        'JSON::PP'      => 0,
    },
    TEST_REQUIRES => {
        'Test::More' => 0,
    },
);
