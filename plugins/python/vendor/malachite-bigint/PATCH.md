# Replacement for crates.io malachite-bigint 0.12.0

This is a local compatibility package, **not** a copy of Malachite. `Cargo.toml`
provides the name and version the RustPython 0.6.0 crates request; `src/lib.rs`
re-exports [num-bigint 0.4.8](https://crates.io/crates/num-bigint/0.4.8).
Together with the rustpython-common patch it removes the LGPL-only implementation
and the base, nz and q dependencies without forking the VM or compiler.
