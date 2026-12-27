//! Build tool only. No WASI, preload or custom linker: Wizer 10 supplies trapping
//! dummy functions for unresolved imports. Reject anything else before execution.
use anyhow::{Context, Result, ensure};
use std::{env, fs, path::PathBuf};
use wasmparser::{Parser, Payload, TypeRef};

/// Require exactly the two Craft functions. This also excludes WASI, host time,
/// environment and entropy imports, even if the guest never actually calls them.
fn check_imports(bytes: &[u8]) -> Result<()> {
    let mut imports = Vec::new();
    for section in Parser::new(0).parse_all(bytes) {
        if let Payload::ImportSection(reader) = section? {
            for item in reader {
                let item = item?;
                ensure!(matches!(item.ty, TypeRef::Func(_)), "non-function import");
                imports.push((item.module, item.name));
            }
        }
    }
    imports.sort_unstable();
    ensure!(imports == [("craft:plugin/commands@0.2.0", "run"), ("craft:plugin/log@0.2.0", "log")], "unexpected imports: {imports:?}");
    Ok(())
}

/// Run two fresh instances, proving both snapshot state and the seed/order probe.
fn verify(bytes: &[u8], warm: bool) -> Result<i64> {
    use wizer::wasmtime::{Config, Engine, Linker, Module, Store};
    let engine = Engine::new(Config::new().consume_fuel(true))?;
    let module = Module::new(&engine, bytes)?;
    let mut linker = Linker::new(&engine);
    linker.define_unknown_imports_as_traps(&module)?;
    let run = || -> Result<i64> {
        let mut store = Store::new(&engine, ());
        store.set_fuel(1_000_000_000)?;
        let instance = linker.instantiate(&mut store, &module)?;
        ensure!(instance.get_func(&mut store, "wizer.initialize").is_none() == warm);
        let hash = instance.get_typed_func::<(), i64>(&mut store, "verify.seed")?.call(&mut store, ())?;
        println!("snapshot={warm} seed=42 hash(x)={hash} probe fuel={}", 1_000_000_000 - store.get_fuel()?);
        Ok(hash)
    };
    let first = run()?;
    ensure!(first == run()?, "different hashes in fresh instances");
    Ok(first)
}

fn component(bytes: &[u8]) -> Result<Vec<u8>> {
    let wrapped = wit_component::ComponentEncoder::default().module(bytes)?.validate(true).encode()?;
    ensure!(wrapped.len() <= 16 * 1024 * 1024, "component exceeds 16 MiB");
    Ok(wrapped)
}

/// Never package a plain module as the plugin, even when snapshotting fails.
fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let plain = fs::read(args.next().context("missing core module")?)?;
    let out = PathBuf::from(args.next().context("missing output directory")?);
    check_imports(&plain)?;
    let snapshot = wizer::Wizer::new().run(&plain)?;
    check_imports(&snapshot)?;
    ensure!(verify(&plain, false)? == verify(&snapshot, true)?, "seed changed during snapshot");
    fs::create_dir_all(&out)?;
    fs::write(out.join("snapshot.core.wasm"), &snapshot)?;
    fs::write(out.join("plain.wasm"), component(&plain)?)?;
    fs::write(out.join("plugin.wasm"), component(&snapshot)?)?;
    println!("Craft imports only; no WASI or initialization calls");
    Ok(())
}
