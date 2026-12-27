# rustpython-derive-impl 0.6.0 (MIT, build only)

Source: [published crate](https://static.crates.io/crates/rustpython-derive-impl/rustpython-derive-impl-0.6.0.crate), `src/` and normalized `Cargo.toml`.

The Python hash seed cannot control randomized HashMap iteration in native
procedural macros. Two clean builds produced different Wasm even before Wizer.

* `src/pyclass.rs`: sort the getter/setter table by property name and cfg tokens
  before generating `class.set_str_attr` calls. Otherwise both the instruction
  stream and interpreter allocation order depend on the build process.
* `src/compile_bytecode.rs`: use a BTreeMap for module names so frozen bytecode
  is serialized in name order rather than filesystem or randomized map order.
* Source files are formatted with the repository's `rustfmt.toml`; no other
  upstream files have semantic changes.

No changes to the VM, compiler-core or codegen. Remove once upstream emits stable
output and `python3 plugins/python/build.py --verify` passes without this patch.
