# TwinPencils Core — Java 22+ FFM SDK (In-Repo, Unpublished)

Zero-runtime-dependency Java 22+ Foreign Function & Memory (`java.lang.foreign`) bindings for the hardened `twinpencils-ffi` C ABI (`v1`), exposing all **43** `twinpencils-core` `v0.17.0` APIs plus ABI metadata helpers.

> **Status:** In-repo and CI-verified; **not published to Maven Central**.

## Build & Test

Build `crates/twinpencils-ffi` first:

```bash
cargo build --locked --release -p twinpencils-ffi
```

Then run the JUnit 5 conformance suite (requires JDK 22+):

```bash
TWINPENCILS_LIB_PATH="${PWD}/target/release/libtwinpencils_ffi.so" \
mvn -B -f bindings/java/pom.xml test
```

## Runtime Flags

Consumers run with `--enable-native-access=ALL-UNNAMED` (or `--enable-native-access=<module>`).

## Guarantees

- Zero runtime dependencies (JUnit 5 and Jackson are `<scope>test</scope>` only).
- Stateless and thread-safe lazy `SymbolLookup` with ABI version check (`== 1`).
- Exact 64-bit `TwinPencilsResult` `StructLayout` with explicit padding.
- Confined `Arena` per call; always calls `twinpencils_result_free` in `finally`.
- Rejects embedded NUL bytes before crossing the FFM boundary.

## License

Apache License 2.0 — see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
