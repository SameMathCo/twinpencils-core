# TwinPencils Core — .NET 8 SDK (In-Repo, Unpublished)

Zero-dependency .NET 8 (`net8.0`) P/Invoke bindings for the hardened `twinpencils-ffi` C ABI (`v1`), exposing all **43** `twinpencils-core` `v0.21.0` APIs plus ABI metadata helpers.

> **Status:** In-repo and CI-verified; **not published to NuGet** (`<IsPackable>false</IsPackable>`).

## Build & Test

Build `crates/twinpencils-ffi` first:

```bash
cargo build --locked --release -p twinpencils-ffi
```

Then run the xUnit conformance suite:

```bash
TWINPENCILS_LIB_PATH="${PWD}/target/release/libtwinpencils_ffi.so" \
dotnet test bindings/dotnet/TwinPencils.sln --verbosity normal
```

## Guarantees

- Zero runtime NuGet dependencies (`System.Text.Json` and `System.Runtime.InteropServices` only).
- Custom `NativeLibrary.SetDllImportResolver` honoring `TWINPENCILS_LIB_PATH`.
- ABI version check (`== 1`) on first use.
- Rejects embedded NUL bytes before crossing P/Invoke.
- Always calls `twinpencils_result_free` in `finally`.

## License

Apache License 2.0 — see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
