# TwinPencils Core — Perl SDK (In-Repo, Unpublished)

Perl `FFI::Platypus` bindings for `twinpencils-ffi` ABI v1 (via the portable pointer-ABI dispatcher `twinpencils_call_json` + `twinpencils_result_clear`), exposing all **43** `twinpencils-core` `v0.22.0` APIs plus metadata. Zero custom XS.

> **Status:** In-repo and CI-verified; **not published to CPAN**.

## Test

```bash
TWINPENCILS_LIB_PATH="${PWD}/target/release/libtwinpencils_ffi.so" \
prove -v -Ibindings/perl/lib bindings/perl/t/conformance.t
```

## License

Apache License 2.0 — see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
