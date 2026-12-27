# rustpython-common 0.6.0 (MIT)

Source: [published crate](https://static.crates.io/crates/rustpython-common/rustpython-common-0.6.0.crate), `src/` and normalized `Cargo.toml`.

* `Cargo.toml`: remove malachite-base and malachite-q, depend on num-rational 0.4.2. The sibling shim supplies the bigint types. No Malachite implementation is linked.
* `src/int.rs`: use BigRational for true division and finite float ratios, preserving the sign of zero on division by a negative integer.
* `src/format.rs`: use `is_sign_negative` in the zero branch of complex formatting instead of the Malachite trait.
* Source files are formatted with the repository's `rustfmt.toml`; no other upstream files have semantic changes.

In the guest manifest pin rustpython-ruff_python_ast, python_parser, python_trivia,
source_file and text_size together at `=0.16.5`. The AST API changed in 0.16.10;
RustPython 0.6.0 needs the earlier API. Recheck these pins and the numeric tests
in `tools/rustpython/` together when upgrading. VM, codegen and compiler-core
are unmodified crates.io packages.
