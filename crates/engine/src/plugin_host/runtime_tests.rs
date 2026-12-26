//! End-to-end WebAssembly runtime proof tests for `plugin.inspect` and `plugin.run` (#100 PR D).

use std::path::{Path, PathBuf};

use super::*;
use crate::{SessionScope, persistence};

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod python;

fn open_session(scope: SessionScope) -> Session {
    let mut session = Session::with_scope(scope);
    let mut builder = Session::default();
    builder.execute("project.new", &json!({})).unwrap();
    let project = builder.snapshot().unwrap();
    session.open_snapshot(project);
    session
}

struct SnapshotBefore {
    project: Arc<Project>,
    revision: u64,
    undo: usize,
    redo: usize,
}

impl SnapshotBefore {
    fn capture(session: &Session) -> Self {
        Self { project: session.snapshot().unwrap(), revision: session.revision(), undo: session.undo.len(), redo: session.redo.len() }
    }

    fn assert_unchanged(&self, session: &Session) {
        let after = Self::capture(session);
        assert!(Arc::ptr_eq(&after.project, &self.project));
        assert_eq!((after.revision, after.undo, after.redo), (self.revision, self.undo, self.redo));
    }
}

fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/plugins").join(name)
}

fn load_fixture_package(name: &str) -> PackageBytes {
    let dir = fixture_dir(name);
    let manifest_bytes = std::fs::read(dir.join("manifest.json")).unwrap();
    let component_bytes = std::fs::read(dir.join("plugin.wasm")).unwrap();
    PackageBytes { folder: name.into(), manifest_bytes, component_bytes }
}

// ---------------------------------------------------------------------------
// Minimal pure-Rust WebAssembly Component Model builder for failure-mode tests
// ---------------------------------------------------------------------------

mod wasm_builder {
    fn uleb(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                break;
            }
        }
    }

    fn sleb(mut value: i64, out: &mut Vec<u8>) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            let done = (value == 0 && (byte & 0x40) == 0) || (value == -1 && (byte & 0x40) != 0);
            out.push(if done { byte } else { byte | 0x80 });
            if done {
                break;
            }
        }
    }

    fn push_vec(items: &[Vec<u8>], out: &mut Vec<u8>) {
        uleb(items.len() as u64, out);
        for item in items {
            out.extend_from_slice(item);
        }
    }

    fn core_name(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        uleb(text.len() as u64, &mut out);
        out.extend_from_slice(text.as_bytes());
        out
    }

    fn comp_name(text: &str) -> Vec<u8> {
        let mut out = vec![0x00];
        out.extend(core_name(text));
        out
    }

    fn section(id: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![id];
        uleb(payload.len() as u64, &mut out);
        out.extend_from_slice(payload);
        out
    }

    fn core_fn_ty(params: &[u8], results: &[u8]) -> Vec<u8> {
        let mut out = vec![0x60];
        uleb(params.len() as u64, &mut out);
        out.extend_from_slice(params);
        uleb(results.len() as u64, &mut out);
        out.extend_from_slice(results);
        out
    }

    fn core_fn_body(locals: &[(u64, u8)], body: &[u8]) -> Vec<u8> {
        let mut inner = Vec::new();
        uleb(locals.len() as u64, &mut inner);
        for &(count, ty) in locals {
            uleb(count, &mut inner);
            inner.push(ty);
        }
        inner.extend_from_slice(body);
        inner.push(0x0b);
        let mut out = Vec::new();
        uleb(inner.len() as u64, &mut out);
        out.extend(inner);
        out
    }

    fn i32_const(v: i32, out: &mut Vec<u8>) {
        out.push(0x41);
        sleb(i64::from(v), out);
    }

    fn f32_const(v: f32, out: &mut Vec<u8>) {
        out.push(0x43);
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn build_mem_module() -> Vec<u8> {
        let mut payload = Vec::new();
        push_vec(&[core_fn_ty(&[0x7f, 0x7f, 0x7f, 0x7f], &[0x7f])], &mut payload);
        let type_sec = section(1, &payload);

        let mut func_p = Vec::new();
        push_vec(&[vec![0]], &mut func_p);
        let func_sec = section(3, &func_p);

        let mut mem_p = Vec::new();
        push_vec(&[vec![0x00, 0x01]], &mut mem_p);
        let mem_sec = section(5, &mem_p);

        let mut glob_item = vec![0x7f, 0x01];
        i32_const(4096, &mut glob_item);
        glob_item.push(0x0b);
        let mut glob_p = Vec::new();
        push_vec(&[glob_item], &mut glob_p);
        let glob_sec = section(6, &glob_p);

        let mut e1 = core_name("memory");
        e1.extend_from_slice(&[0x02, 0x00]);
        let mut e2 = core_name("cabi_realloc");
        e2.extend_from_slice(&[0x00, 0x00]);
        let mut exp_p = Vec::new();
        push_vec(&[e1, e2], &mut exp_p);
        let exp_sec = section(7, &exp_p);

        // Simple bump allocator inside the initial 64 KiB page.
        let mut body = Vec::new();
        body.extend_from_slice(&[0x23, 0x00, 0x20, 0x02, 0x41, 0x01, 0x6b, 0x6a, 0x20, 0x02, 0x41, 0x01, 0x6b]);
        i32_const(-1, &mut body);
        body.extend_from_slice(&[0x73, 0x71, 0x22, 0x04, 0x20, 0x03, 0x6a, 0x24, 0x00, 0x20, 0x04]);
        let mut code_p = Vec::new();
        push_vec(&[core_fn_body(&[(1, 0x7f)], &body)], &mut code_p);
        let code_sec = section(10, &code_p);

        let mut out = b"\x00asm\x01\x00\x00\x00".to_vec();
        out.extend(type_sec);
        out.extend(func_sec);
        out.extend(mem_sec);
        out.extend(glob_sec);
        out.extend(exp_sec);
        out.extend(code_sec);
        out
    }

    pub enum GuestBehavior {
        /// Run `project.rename` then spin forever (exhausts fuel or deadline).
        EditThenSpin,
        Spin,
        /// Run `project.rename` then `memory.grow 32` (exhausts 1 MiB memory budget).
        EditThenGrowMemory,
        /// Run `project.rename` then call `schematic.inspect_sheet` N times (exhausts host_calls).
        EditThenRepeatRead(u32),
        /// Run `project.rename` then `unreachable` trap.
        EditThenTrap,
        /// Run `project.rename` then call a forbidden command id (off allowlist / plugin.*).
        EditThenForbiddenCommand(String),
        /// Call `craft:plugin/files@0.2.0` `read-file` (no grants in v1).
        ImportFilesRead,
        /// Import forbidden `"fetch"` interface.
        ImportFetch,
        /// Emit progress, run `project.rename`, then spin polling `control.cancelled()`.
        EditThenWaitCancel,
    }

    fn comp_record(fields: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let items: Vec<Vec<u8>> = fields
            .iter()
            .map(|(n, ty)| {
                let mut v = core_name(n);
                v.extend_from_slice(ty);
                v
            })
            .collect();
        let mut out = vec![0x72];
        push_vec(&items, &mut out);
        out
    }

    fn comp_variant(cases: &[(&str, Option<Vec<u8>>)]) -> Vec<u8> {
        let items: Vec<Vec<u8>> = cases
            .iter()
            .map(|(n, payload)| {
                let mut v = core_name(n);
                match payload {
                    None => v.extend_from_slice(&[0x00, 0x00]),
                    Some(ty) => {
                        v.push(0x01);
                        v.extend_from_slice(ty);
                        v.push(0x00);
                    }
                }
                v
            })
            .collect();
        let mut out = vec![0x71];
        push_vec(&items, &mut out);
        out
    }

    fn comp_result(ok_idx: u64, err_idx: u64) -> Vec<u8> {
        let mut out = vec![0x6a, 0x01];
        uleb(ok_idx, &mut out);
        out.push(0x01);
        uleb(err_idx, &mut out);
        out
    }

    fn comp_func(params: &[(&str, Vec<u8>)], result: Option<Vec<u8>>) -> Vec<u8> {
        let items: Vec<Vec<u8>> = params
            .iter()
            .map(|(n, ty)| {
                let mut v = core_name(n);
                v.extend_from_slice(ty);
                v
            })
            .collect();
        let mut out = vec![0x40];
        push_vec(&items, &mut out);
        match result {
            None => out.extend_from_slice(&[0x01, 0x00]),
            Some(ty) => {
                out.push(0x00);
                out.extend(ty);
            }
        }
        out
    }

    fn inst_type_decl(ty: Vec<u8>) -> Vec<u8> {
        let mut out = vec![0x01];
        out.extend(ty);
        out
    }

    fn inst_alias_outer_type(depth: u64, idx: u64) -> Vec<u8> {
        let mut out = vec![0x02, 0x03, 0x02];
        uleb(depth, &mut out);
        uleb(idx, &mut out);
        out
    }

    fn inst_export_type_eq(name: &str, idx: u64) -> Vec<u8> {
        let mut out = vec![0x04];
        out.extend(comp_name(name));
        out.extend_from_slice(&[0x03, 0x00]);
        uleb(idx, &mut out);
        out
    }

    fn inst_export_func(name: &str, idx: u64) -> Vec<u8> {
        let mut out = vec![0x04];
        out.extend(comp_name(name));
        out.push(0x01);
        uleb(idx, &mut out);
        out
    }

    fn uleb_vec(v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        uleb(v, &mut out);
        out
    }

    /// Build a complete `craft:plugin@0.2.0` component binary for `behavior`.
    pub fn build(behavior: GuestBehavior) -> Vec<u8> {
        const RETPTR: i32 = 256;
        let use_files = matches!(behavior, GuestBehavior::ImportFilesRead);
        let use_fetch = matches!(behavior, GuestBehavior::ImportFetch);

        let mut strings = Vec::<u8>::new();
        let mut add_str = |s: &str| -> (i32, i32) {
            let off = 1024 + strings.len() as i32;
            strings.extend_from_slice(s.as_bytes());
            (off, s.len() as i32)
        };

        // Core module 1 imports:
        //   memory 0: env.memory
        //   func 0: env.commands_run(i32,i32,i32,i32,i32) -> ()
        //   func 1: env.control_progress(f32,i32,i32) -> ()
        //   func 2: env.control_cancelled() -> i32
        //   [optional func 3: env.files_read(i32,i32,i32,i32,i32) -> ()]
        let mut types = vec![
            core_fn_ty(&[0x7f, 0x7f, 0x7f, 0x7f, 0x7f], &[]),
            core_fn_ty(&[0x7d, 0x7f, 0x7f], &[]),
            core_fn_ty(&[], &[0x7f]),
            core_fn_ty(&[0x7f, 0x7f, 0x7f, 0x7f], &[0x7f]),
        ];
        let _ = &mut types;

        let mut imports = vec![
            [core_name("env"), core_name("memory"), vec![0x02, 0x00, 0x01]].concat(),
            [core_name("env"), core_name("commands_run"), vec![0x00, 0x00]].concat(),
            [core_name("env"), core_name("control_progress"), vec![0x00, 0x01]].concat(),
            [core_name("env"), core_name("control_cancelled"), vec![0x00, 0x02]].concat(),
        ];
        if use_files {
            imports.push([core_name("env"), core_name("files_read"), vec![0x00, 0x00]].concat());
        }
        let exec_core_func_idx: u64 = if use_files { 4 } else { 3 };

        let mut body = Vec::new();
        let emit_cmd = |cmd: &str, args: &str, body: &mut Vec<u8>, add: &mut dyn FnMut(&str) -> (i32, i32)| {
            let (cp, cl) = add(cmd);
            let (ap, al) = add(args);
            i32_const(cp, body);
            i32_const(cl, body);
            i32_const(ap, body);
            i32_const(al, body);
            i32_const(RETPTR, body);
            body.extend_from_slice(&[0x10, 0x00]); // call commands_run
        };

        let mut locals = Vec::<(u64, u8)>::new();
        match behavior {
            GuestBehavior::Spin => {
                body.extend_from_slice(&[0x03, 0x40, 0x0c, 0x00, 0x0b, 0x00]);
            }
            GuestBehavior::EditThenSpin => {
                emit_cmd("project.rename", r#"{"name":"Should Rollback"}"#, &mut body, &mut add_str);
                body.extend_from_slice(&[0x03, 0x40, 0x0c, 0x00, 0x0b, 0x00]); // loop br 0 end; unreachable
            }
            GuestBehavior::EditThenGrowMemory => {
                emit_cmd("project.rename", r#"{"name":"Should Rollback"}"#, &mut body, &mut add_str);
                i32_const(32, &mut body);
                body.extend_from_slice(&[0x40, 0x00]); // memory.grow 0
                i32_const(-1, &mut body);
                body.extend_from_slice(&[0x46, 0x04, 0x40, 0x00, 0x0b]); // i32.eq; if { unreachable }
                i32_const(RETPTR, &mut body);
            }
            GuestBehavior::EditThenRepeatRead(times) => {
                emit_cmd("project.rename", r#"{"name":"Should Rollback"}"#, &mut body, &mut add_str);
                locals.push((1, 0x7f)); // local 4 = counter
                i32_const(0, &mut body);
                body.extend_from_slice(&[0x21, 0x04]); // local.set 4
                body.extend_from_slice(&[0x03, 0x40]); // loop
                emit_cmd("schematic.inspect_sheet", "{}", &mut body, &mut add_str);
                body.extend_from_slice(&[0x20, 0x04]); // local.get 4
                i32_const(1, &mut body);
                body.push(0x6a); // i32.add
                body.extend_from_slice(&[0x22, 0x04]); // local.tee 4
                i32_const(times as i32, &mut body);
                body.extend_from_slice(&[0x49, 0x0d, 0x00, 0x0b]); // i32.lt_u; br_if 0; end loop
                i32_const(RETPTR, &mut body);
            }
            GuestBehavior::EditThenTrap => {
                emit_cmd("project.rename", r#"{"name":"Should Rollback"}"#, &mut body, &mut add_str);
                body.push(0x00); // unreachable
            }
            GuestBehavior::EditThenForbiddenCommand(cmd) => {
                emit_cmd("project.rename", r#"{"name":"Should Rollback"}"#, &mut body, &mut add_str);
                emit_cmd(&cmd, "{}", &mut body, &mut add_str);
                // Intentionally return ok({}) even after failure to prove poisoning still blocks commit!
                let (okp, okl) = add_str("{}");
                i32_const(RETPTR, &mut body);
                i32_const(0, &mut body);
                body.extend_from_slice(&[0x3a, 0x00, 0x00]);
                i32_const(RETPTR, &mut body);
                i32_const(okp, &mut body);
                body.extend_from_slice(&[0x36, 0x02, 0x04]);
                i32_const(RETPTR, &mut body);
                i32_const(okl, &mut body);
                body.extend_from_slice(&[0x36, 0x02, 0x08]);
                i32_const(RETPTR, &mut body);
            }
            GuestBehavior::ImportFilesRead => {
                let (gp, gl) = add_str("secret");
                let (pp, pl) = add_str("notes.txt");
                i32_const(gp, &mut body);
                i32_const(gl, &mut body);
                i32_const(pp, &mut body);
                i32_const(pl, &mut body);
                i32_const(RETPTR, &mut body);
                body.extend_from_slice(&[0x10, 0x03]); // call files_read
                i32_const(RETPTR, &mut body);
            }
            GuestBehavior::ImportFetch => {
                let (okp, okl) = add_str("{}");
                i32_const(RETPTR, &mut body);
                i32_const(0, &mut body);
                body.extend_from_slice(&[0x3a, 0x00, 0x00]);
                i32_const(RETPTR, &mut body);
                i32_const(okp, &mut body);
                body.extend_from_slice(&[0x36, 0x02, 0x04]);
                i32_const(RETPTR, &mut body);
                i32_const(okl, &mut body);
                body.extend_from_slice(&[0x36, 0x02, 0x08]);
                i32_const(RETPTR, &mut body);
            }
            GuestBehavior::EditThenWaitCancel => {
                let (mp, ml) = add_str("Working");
                f32_const(0.5, &mut body);
                i32_const(mp, &mut body);
                i32_const(ml, &mut body);
                body.extend_from_slice(&[0x10, 0x01]); // call control_progress
                emit_cmd("project.rename", r#"{"name":"Should Rollback"}"#, &mut body, &mut add_str);
                // Poll control.cancelled() in a loop until host marks cancelled.
                body.extend_from_slice(&[0x03, 0x40]); // loop
                body.extend_from_slice(&[0x10, 0x02]); // call control_cancelled
                body.extend_from_slice(&[0x45, 0x0d, 0x00, 0x0b]); // i32.eqz; br_if 0; end loop
                let (okp, okl) = add_str("{}");
                i32_const(RETPTR, &mut body);
                i32_const(0, &mut body);
                body.extend_from_slice(&[0x3a, 0x00, 0x00]);
                i32_const(RETPTR, &mut body);
                i32_const(okp, &mut body);
                body.extend_from_slice(&[0x36, 0x02, 0x04]);
                i32_const(RETPTR, &mut body);
                i32_const(okl, &mut body);
                body.extend_from_slice(&[0x36, 0x02, 0x08]);
                i32_const(RETPTR, &mut body);
            }
        }

        let mut logic = b"\x00asm\x01\x00\x00\x00".to_vec();
        let mut tp = Vec::new();
        push_vec(&types, &mut tp);
        logic.extend(section(1, &tp));
        let mut ip = Vec::new();
        push_vec(&imports, &mut ip);
        logic.extend(section(2, &ip));
        let mut fp = Vec::new();
        push_vec(&[vec![3]], &mut fp);
        logic.extend(section(3, &fp));
        let mut exp_item = core_name("execute");
        exp_item.push(0x00);
        uleb(exec_core_func_idx, &mut exp_item);
        let mut ep = Vec::new();
        push_vec(&[exp_item], &mut ep);
        logic.extend(section(7, &ep));
        let mut cp = Vec::new();
        push_vec(&[core_fn_body(&locals, &body)], &mut cp);
        logic.extend(section(10, &cp));
        if !strings.is_empty() {
            let mut seg = vec![0x00];
            i32_const(1024, &mut seg);
            seg.push(0x0b);
            uleb(strings.len() as u64, &mut seg);
            seg.extend_from_slice(&strings);
            let mut dp = Vec::new();
            push_vec(&[seg], &mut dp);
            logic.extend(section(11, &dp));
        }

        // Assemble component wrapper.
        let mut comp = b"\x00asm\x0d\x00\x01\x00".to_vec();
        comp.extend(section(1, &build_mem_module()));
        comp.extend(section(1, &logic));

        // Core instance 0 = instantiate core module 0.
        let mut ci0 = Vec::new();
        push_vec(&[vec![0x00, 0x00, 0x00]], &mut ci0);
        comp.extend(section(2, &ci0));

        // Alias core memory 0 & core func 0 (cabi_realloc).
        let mut a0 = Vec::new();
        push_vec(
            &[[vec![0x00, 0x02, 0x01, 0x00], core_name("memory")].concat(), [vec![0x00, 0x00, 0x01, 0x00], core_name("cabi_realloc")].concat()],
            &mut a0,
        );
        comp.extend(section(6, &a0));

        // Type 0: craft:plugin/types@0.2.0
        let types_decls = vec![
            inst_type_decl(vec![0x73]),
            inst_export_type_eq("json", 0),
            inst_type_decl(comp_record(&[("command", vec![0x73]), ("reason", vec![0x73])])),
            inst_export_type_eq("command-failure", 2),
            inst_type_decl(comp_record(&[("field", vec![0x73]), ("reason", vec![0x73])])),
            inst_export_type_eq("field-failure", 4),
            inst_type_decl(comp_variant(&[
                ("permission-denied", Some(vec![0x73])),
                ("command-failed", Some(uleb_vec(3))),
                ("limit-exceeded", Some(vec![0x73])),
                ("invalid-manifest", Some(uleb_vec(5))),
                ("invalid-input", Some(uleb_vec(5))),
                ("trap", Some(vec![0x73])),
                ("cancelled", None),
                ("unsupported", Some(vec![0x73])),
            ])),
            inst_export_type_eq("plugin-error", 6),
        ];
        let mut types_inst = vec![0x42];
        push_vec(&types_decls, &mut types_inst);
        let mut t0 = Vec::new();
        push_vec(&[types_inst], &mut t0);
        comp.extend(section(7, &t0));

        // Import instance 0: craft:plugin/types@0.2.0
        let mut imp0 = Vec::new();
        push_vec(&[[comp_name("craft:plugin/types@0.2.0"), vec![0x05, 0x00]].concat()], &mut imp0);
        comp.extend(section(10, &imp0));

        // Alias type 1 = json, type 2 = plugin-error
        let mut a1 = Vec::new();
        push_vec(&[[vec![0x03, 0x00, 0x00], core_name("json")].concat(), [vec![0x03, 0x00, 0x00], core_name("plugin-error")].concat()], &mut a1);
        comp.extend(section(6, &a1));

        // Type 3: commands, Type 4: control, [optional Type 5: files or fetch]
        let commands_decls = vec![
            inst_alias_outer_type(1, 1),
            inst_export_type_eq("json", 0),
            inst_alias_outer_type(1, 2),
            inst_export_type_eq("plugin-error", 2),
            inst_type_decl(comp_result(1, 3)),
            inst_type_decl(comp_func(&[("command", vec![0x73]), ("args", uleb_vec(1))], Some(uleb_vec(4)))),
            inst_export_func("run", 5),
        ];
        let mut cmd_inst = vec![0x42];
        push_vec(&commands_decls, &mut cmd_inst);

        let control_decls = vec![
            inst_type_decl(comp_func(&[("fraction", vec![0x76]), ("message", vec![0x73])], None)),
            inst_export_func("progress", 0),
            inst_type_decl(comp_func(&[], Some(vec![0x7f]))),
            inst_export_func("cancelled", 1),
        ];
        let mut ctrl_inst = vec![0x42];
        push_vec(&control_decls, &mut ctrl_inst);

        let mut extra_types = vec![cmd_inst, ctrl_inst];
        let mut next_type_idx: u64 = 5;
        if use_files {
            let files_decls = vec![
                inst_alias_outer_type(1, 2),
                inst_export_type_eq("plugin-error", 0),
                inst_type_decl(vec![0x70, 0x7d]), // list<u8>
                inst_type_decl(comp_result(2, 1)),
                inst_type_decl(comp_func(&[("grant", vec![0x73]), ("path", vec![0x73])], Some(uleb_vec(3)))),
                inst_export_func("read-file", 4),
            ];
            let mut f_inst = vec![0x42];
            push_vec(&files_decls, &mut f_inst);
            extra_types.push(f_inst);
            next_type_idx += 1;
        } else if use_fetch {
            let fetch_decls = vec![inst_type_decl(comp_func(&[], None)), inst_export_func("get", 0)];
            let mut f_inst = vec![0x42];
            push_vec(&fetch_decls, &mut f_inst);
            extra_types.push(f_inst);
            next_type_idx += 1;
        }
        let mut t1 = Vec::new();
        push_vec(&extra_types, &mut t1);
        comp.extend(section(7, &t1));

        // Import instances 1 (commands), 2 (control), [optional 3 (files or fetch)]
        let mut imp_items = vec![
            [comp_name("craft:plugin/commands@0.2.0"), vec![0x05, 0x03]].concat(),
            [comp_name("craft:plugin/control@0.2.0"), vec![0x05, 0x04]].concat(),
        ];
        let mut next_inst_idx: u64 = 3;
        if use_files {
            imp_items.push([comp_name("craft:plugin/files@0.2.0"), vec![0x05, 0x05]].concat());
            next_inst_idx += 1;
        } else if use_fetch {
            imp_items.push([comp_name("fetch"), vec![0x05, 0x05]].concat());
            next_inst_idx += 1;
        }
        let mut imp1 = Vec::new();
        push_vec(&imp_items, &mut imp1);
        comp.extend(section(10, &imp1));

        // Alias component funcs: 0=run, 1=progress, 2=cancelled, [3=read-file]
        let mut fn_aliases = vec![
            [vec![0x01, 0x00, 0x01], core_name("run")].concat(),
            [vec![0x01, 0x00, 0x02], core_name("progress")].concat(),
            [vec![0x01, 0x00, 0x02], core_name("cancelled")].concat(),
        ];
        let mut next_comp_func: u64 = 3;
        if use_files {
            fn_aliases.push([vec![0x01, 0x00, 0x03], core_name("read-file")].concat());
            next_comp_func += 1;
        }
        let mut a2 = Vec::new();
        push_vec(&fn_aliases, &mut a2);
        comp.extend(section(6, &a2));

        // Lower component funcs -> core funcs 1=run, 2=progress, 3=cancelled, [4=files_read]
        let mut lowers =
            vec![vec![0x01, 0x00, 0x00, 0x02, 0x03, 0x00, 0x04, 0x00], vec![0x01, 0x00, 0x01, 0x01, 0x03, 0x00], vec![0x01, 0x00, 0x02, 0x00]];
        let mut next_core_func: u64 = 4;
        if use_files {
            lowers.push(vec![0x01, 0x00, 0x03, 0x02, 0x03, 0x00, 0x04, 0x00]);
            next_core_func += 1;
        }
        let mut c0 = Vec::new();
        push_vec(&lowers, &mut c0);
        comp.extend(section(8, &c0));

        // Synthetic core instance 1 ("env") + core instance 2 (logic module)
        let mut env_exports = vec![
            [core_name("memory"), vec![0x02, 0x00]].concat(),
            [core_name("commands_run"), vec![0x00, 0x01]].concat(),
            [core_name("control_progress"), vec![0x00, 0x02]].concat(),
            [core_name("control_cancelled"), vec![0x00, 0x03]].concat(),
        ];
        if use_files {
            env_exports.push([core_name("files_read"), vec![0x00, 0x04]].concat());
        }
        let mut env_inst = vec![0x01];
        push_vec(&env_exports, &mut env_inst);
        let mut logic_args = Vec::new();
        push_vec(&[[core_name("env"), vec![0x12, 0x01]].concat()], &mut logic_args);
        let mut logic_inst = vec![0x00, 0x01];
        logic_inst.extend(logic_args);
        let mut ci1 = Vec::new();
        push_vec(&[env_inst, logic_inst], &mut ci1);
        comp.extend(section(2, &ci1));

        // Alias core func `next_core_func` = execute from core instance 2
        let mut a3 = Vec::new();
        push_vec(&[[vec![0x00, 0x00, 0x01, 0x02], core_name("execute")].concat()], &mut a3);
        comp.extend(section(6, &a3));

        // Types: next_type_idx = result<json, plugin-error>, next_type_idx+1 = execute func type
        let res_ty = comp_result(1, 2);
        let exec_ty = comp_func(&[("entry", vec![0x73]), ("params", uleb_vec(1))], Some(uleb_vec(next_type_idx)));
        let mut t2 = Vec::new();
        push_vec(&[res_ty, exec_ty], &mut t2);
        comp.extend(section(7, &t2));

        // Lift execute -> component func `next_comp_func`
        let mut lift = vec![0x00, 0x00];
        uleb(next_core_func, &mut lift);
        lift.extend_from_slice(&[0x02, 0x03, 0x00, 0x04, 0x00]);
        uleb(next_type_idx + 1, &mut lift);
        let mut c1 = Vec::new();
        push_vec(&[lift], &mut c1);
        comp.extend(section(8, &c1));

        // Component instance `next_inst_idx` exporting json, plugin-error, execute
        let mut entry_inst = vec![0x01];
        push_vec(
            &[
                [comp_name("json"), vec![0x03, 0x01]].concat(),
                [comp_name("plugin-error"), vec![0x03, 0x02]].concat(),
                [comp_name("execute"), vec![0x01], uleb_vec(next_comp_func)].concat(),
            ],
            &mut entry_inst,
        );
        let mut inst_p = Vec::new();
        push_vec(&[entry_inst], &mut inst_p);
        comp.extend(section(5, &inst_p));

        // Export craft:plugin/entry@0.2.0
        let mut exp = comp_name("craft:plugin/entry@0.2.0");
        exp.push(0x05);
        uleb(next_inst_idx, &mut exp);
        exp.push(0x00);
        let mut exp_sec = Vec::new();
        push_vec(&[exp], &mut exp_sec);
        comp.extend(section(11, &exp_sec));

        comp
    }
}

fn synthetic_package(id: &str, commands: &[&str], limits: Value, behavior: wasm_builder::GuestBehavior) -> PackageBytes {
    let manifest = json!({
        "id": id,
        "name": "Synthetic Proof Guest",
        "version": "0.1.0",
        "capabilities": ["commands@0.2"],
        "runtime": {
            "module": "plugin.wasm",
            "entries": [{
                "name": "run",
                "effect": "edit",
                "input_schema": {"type": "object", "properties": {}}
            }],
            "commands": commands,
            "limits": limits,
        }
    });
    PackageBytes { folder: id.into(), manifest_bytes: serde_json::to_vec(&manifest).unwrap(), component_bytes: wasm_builder::build(behavior) }
}

#[test]
fn read_fixture_returns_result_and_adds_no_history() {
    let mut session = open_session(SessionScope::Edit);
    let before = SnapshotBefore::capture(&session);
    let package = load_fixture_package("read-sheet");
    let inspected = inspect_package_bytes(&package.folder, &package.manifest_bytes, &package.component_bytes).unwrap();
    assert_eq!(inspected.manifest.id, "read-sheet");
    assert_eq!(inspected.approval.len(), 64);
    assert!(inspected.within_host_limits);
    assert_eq!(inspected.execution_supported, execution_supported());

    let progress = Arc::new(Mutex::new(Vec::<(f32, String)>::new()));
    let progress_sink = Arc::clone(&progress);
    let outcome = run_package_on_session(&mut session, &package, &inspected.approval, "inspect-sheet", &json!({}), Arc::default(), move |event| {
        if let Event::Progress(fraction, message) = event {
            progress_sink.lock().unwrap().push((fraction, message.to_owned()));
        }
    })
    .unwrap();

    assert!(!outcome.changed);
    assert!(outcome.result.is_object());
    let usage = outcome.report.usage.expect("run_usage must be populated");
    assert!(usage.fuel_consumed > 0);
    assert!(usage.host_calls >= 2);
    assert_eq!(*progress.lock().unwrap(), vec![(0.5, "Reading sheet".to_owned())]);
    before.assert_unchanged(&session);
}

#[test]
fn two_edit_fixture_adds_one_undo_and_one_redo_step() {
    let mut session = open_session(SessionScope::Edit);
    let original_name = session.project().unwrap().name.clone();
    let before = SnapshotBefore::capture(&session);
    let package = load_fixture_package("two-edits");
    let inspected = inspect_package_bytes(&package.folder, &package.manifest_bytes, &package.component_bytes).unwrap();

    let progress = Arc::new(Mutex::new(Vec::<(f32, String)>::new()));
    let progress_sink = Arc::clone(&progress);
    let outcome = run_package_on_session(&mut session, &package, &inspected.approval, "rename-and-place", &json!({}), Arc::default(), move |event| {
        if let Event::Progress(fraction, message) = event {
            progress_sink.lock().unwrap().push((fraction, message.to_owned()));
        }
    })
    .unwrap();

    assert!(outcome.changed);
    assert_eq!(outcome.result, json!({"renamed": "Plugin Renamed", "placed": "resistor"}));
    assert!(outcome.report.usage.is_some());
    assert_eq!(*progress.lock().unwrap(), vec![(0.25, "Renaming project".to_owned()), (0.75, "Placing symbol".to_owned())]);
    assert_eq!(session.project().unwrap().name, "Plugin Renamed");
    assert_eq!(session.project().unwrap().symbols().len(), 1);
    assert_eq!(session.undo.len(), before.undo + 1);
    assert_eq!(session.redo.len(), 0);
    assert!(session.revision() > before.revision);

    // One Undo step reverts both the rename and the symbol placement together.
    session.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().name, original_name);
    assert_eq!(session.project().unwrap().symbols().len(), 0);
    assert_eq!(session.undo.len(), before.undo);
    assert_eq!(session.redo.len(), 1);

    // One Redo step restores both edits together.
    session.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().name, "Plugin Renamed");
    assert_eq!(session.project().unwrap().symbols().len(), 1);
    assert_eq!(session.undo.len(), before.undo + 1);
    assert_eq!(session.redo.len(), 0);
}

#[test]
fn read_only_scope_admits_read_fixture_and_refuses_edit_fixture() {
    let mut session = open_session(SessionScope::ReadOnly);
    let before = SnapshotBefore::capture(&session);

    let read_pkg = load_fixture_package("read-sheet");
    let read_info = inspect_package_bytes(&read_pkg.folder, &read_pkg.manifest_bytes, &read_pkg.component_bytes).unwrap();
    let outcome = run_package_on_session(&mut session, &read_pkg, &read_info.approval, "inspect-sheet", &json!({}), Arc::default(), |_| {}).unwrap();
    assert!(!outcome.changed);
    before.assert_unchanged(&session);

    let edit_pkg = load_fixture_package("two-edits");
    let edit_info = inspect_package_bytes(&edit_pkg.folder, &edit_pkg.manifest_bytes, &edit_pkg.component_bytes).unwrap();
    let (err, _) =
        *run_package_on_session(&mut session, &edit_pkg, &edit_info.approval, "rename-and-place", &json!({}), Arc::default(), |_| {}).unwrap_err();
    assert!(matches!(err, HostError::CommandFailed { .. }), "expected CommandFailed, got {err:?}");
    before.assert_unchanged(&session);
}

#[test]
fn stale_approval_hash_refuses_and_leaves_project_unchanged() {
    let mut session = open_session(SessionScope::Edit);
    let before = SnapshotBefore::capture(&session);
    let mut pkg = load_fixture_package("two-edits");
    let inspected = inspect_package_bytes(&pkg.folder, &pkg.manifest_bytes, &pkg.component_bytes).unwrap();
    // Mutate component bytes after inspect.
    pkg.component_bytes.push(0x00);

    let (err, _) =
        *run_package_on_session(&mut session, &pkg, &inspected.approval, "rename-and-place", &json!({}), Arc::default(), |_| {}).unwrap_err();
    assert!(matches!(err, HostError::InvalidInput { ref field, .. } if field == "approval"), "got {err:?}");
    before.assert_unchanged(&session);
}

#[test]
fn fuel_memory_host_call_and_deadline_exhaustion_leave_project_unchanged() {
    let mut session = open_session(SessionScope::Edit);
    let before = SnapshotBefore::capture(&session);

    // 1. Fuel exhaustion
    let fuel_pkg = synthetic_package(
        "fuel-exhaust",
        &["project.rename"],
        json!({"fuel": 50_000, "memory_mib": 1, "deadline_ms": 5000, "host_calls": 16}),
        wasm_builder::GuestBehavior::EditThenSpin,
    );
    let fuel_hash = approval_hash(&fuel_pkg.manifest_bytes, &fuel_pkg.component_bytes);
    let (err, _) = *run_package_on_session(&mut session, &fuel_pkg, &fuel_hash, "run", &json!({}), Arc::default(), |_| {}).unwrap_err();
    assert!(matches!(err, HostError::Exhausted { ref limit, .. } if limit == "fuel"), "got {err:?}");
    before.assert_unchanged(&session);

    // 2. Memory exhaustion
    let mem_pkg = synthetic_package(
        "mem-exhaust",
        &["project.rename"],
        json!({"fuel": 2_000_000, "memory_mib": 1, "deadline_ms": 5000, "host_calls": 16}),
        wasm_builder::GuestBehavior::EditThenGrowMemory,
    );
    let mem_hash = approval_hash(&mem_pkg.manifest_bytes, &mem_pkg.component_bytes);
    let (err, _) = *run_package_on_session(&mut session, &mem_pkg, &mem_hash, "run", &json!({}), Arc::default(), |_| {}).unwrap_err();
    assert!(matches!(err, HostError::Exhausted { ref limit, .. } if limit == "memory_mib"), "got {err:?}");
    before.assert_unchanged(&session);

    // 3. Host-call exhaustion
    let calls_pkg = synthetic_package(
        "calls-exhaust",
        &["project.rename", "schematic.inspect_sheet"],
        json!({"fuel": 2_000_000, "memory_mib": 1, "deadline_ms": 5000, "host_calls": 2}),
        wasm_builder::GuestBehavior::EditThenRepeatRead(4),
    );
    let calls_hash = approval_hash(&calls_pkg.manifest_bytes, &calls_pkg.component_bytes);
    let (err, _) = *run_package_on_session(&mut session, &calls_pkg, &calls_hash, "run", &json!({}), Arc::default(), |_| {}).unwrap_err();
    assert!(matches!(err, HostError::Exhausted { ref limit, .. } if limit == "host_calls"), "got {err:?}");
    before.assert_unchanged(&session);

    // 4. Deadline exhaustion
    let deadline_pkg = synthetic_package(
        "deadline-exhaust",
        &["project.rename"],
        json!({"fuel": 100_000_000_000u64, "memory_mib": 1, "deadline_ms": 25, "host_calls": 16}),
        wasm_builder::GuestBehavior::EditThenSpin,
    );
    let spin = synthetic_package(
        "guest-only",
        &["project.rename"],
        json!({"fuel": 100_000_000_000u64, "memory_mib": 1, "deadline_ms": 25, "host_calls": 16}),
        wasm_builder::GuestBehavior::Spin,
    );
    let hash = approval_hash(&spin.manifest_bytes, &spin.component_bytes);
    let (error, timing) = *run_package_on_session(&mut session, &spin, &hash, "run", &json!({}), Arc::default(), |_| {}).unwrap_err();
    assert!(matches!(error, HostError::Exhausted { .. }), "{error:?}");
    assert!(timing.commands.is_zero());
    assert!(!timing.execution.is_zero());
    let deadline_hash = approval_hash(&deadline_pkg.manifest_bytes, &deadline_pkg.component_bytes);
    let (err, _) = *run_package_on_session(&mut session, &deadline_pkg, &deadline_hash, "run", &json!({}), Arc::default(), |_| {}).unwrap_err();
    assert!(matches!(err, HostError::Exhausted { ref limit, .. } if limit == "deadline_ms"), "got {err:?}");
    before.assert_unchanged(&session);
}

#[test]
fn trap_and_forbidden_calls_and_imports_leave_project_unchanged() {
    let mut session = open_session(SessionScope::Edit);
    let before = SnapshotBefore::capture(&session);

    // Trap after an edit.
    let trap_pkg = synthetic_package(
        "trap-guest",
        &["project.rename"],
        json!({"fuel": 2_000_000, "memory_mib": 1, "deadline_ms": 5000, "host_calls": 16}),
        wasm_builder::GuestBehavior::EditThenTrap,
    );
    let trap_hash = approval_hash(&trap_pkg.manifest_bytes, &trap_pkg.component_bytes);
    let (err, _) = *run_package_on_session(&mut session, &trap_pkg, &trap_hash, "run", &json!({}), Arc::default(), |_| {}).unwrap_err();
    assert!(matches!(err, HostError::Trap { .. }), "got {err:?}");
    before.assert_unchanged(&session);

    // Forbidden commands off PR C's allowlist (including plugin.*).
    for forbidden in ["project.new", INSPECT_COMMAND, RUN_COMMAND] {
        let pkg = synthetic_package(
            "forbidden-cmd",
            &["project.rename", forbidden],
            json!({"fuel": 2_000_000, "memory_mib": 1, "deadline_ms": 5000, "host_calls": 16}),
            wasm_builder::GuestBehavior::EditThenForbiddenCommand(forbidden.into()),
        );
        let hash = approval_hash(&pkg.manifest_bytes, &pkg.component_bytes);
        let (err, _) = *run_package_on_session(&mut session, &pkg, &hash, "run", &json!({}), Arc::default(), |_| {}).unwrap_err();
        assert!(matches!(err, HostError::PermissionDenied { .. }), "{forbidden}: got {err:?}");
        before.assert_unchanged(&session);
    }

    // Forbidden import: files (unserved in v1 — no folder grants).
    let files_pkg = synthetic_package(
        "forbidden-files",
        &[],
        json!({"fuel": 2_000_000, "memory_mib": 1, "deadline_ms": 5000, "host_calls": 16}),
        wasm_builder::GuestBehavior::ImportFilesRead,
    );
    let files_hash = approval_hash(&files_pkg.manifest_bytes, &files_pkg.component_bytes);
    let (err, _) = *run_package_on_session(&mut session, &files_pkg, &files_hash, "run", &json!({}), Arc::default(), |_| {}).unwrap_err();
    assert!(matches!(err, HostError::PermissionDenied { .. }), "files import: got {err:?}");
    before.assert_unchanged(&session);

    // Forbidden import: fetch (network import refused before instantiation).
    let fetch_pkg = synthetic_package(
        "forbidden-fetch",
        &[],
        json!({"fuel": 2_000_000, "memory_mib": 1, "deadline_ms": 5000, "host_calls": 16}),
        wasm_builder::GuestBehavior::ImportFetch,
    );
    let fetch_hash = approval_hash(&fetch_pkg.manifest_bytes, &fetch_pkg.component_bytes);
    let (err, _) = *run_package_on_session(&mut session, &fetch_pkg, &fetch_hash, "run", &json!({}), Arc::default(), |_| {}).unwrap_err();
    assert!(matches!(err, HostError::PermissionDenied { .. }), "fetch import: got {err:?}");
    before.assert_unchanged(&session);
}

#[test]
fn cancel_mid_run_leaves_project_unchanged() {
    let mut session = open_session(SessionScope::Edit);
    let before = SnapshotBefore::capture(&session);

    let pkg = synthetic_package(
        "cancel-guest",
        &["project.rename"],
        json!({"fuel": 100_000_000, "memory_mib": 1, "deadline_ms": 5000, "host_calls": 64}),
        wasm_builder::GuestBehavior::EditThenWaitCancel,
    );
    let hash = approval_hash(&pkg.manifest_bytes, &pkg.component_bytes);
    let cancelled = Arc::new(AtomicBool::new(false));
    let trigger = Arc::clone(&cancelled);
    let (err, _) = *run_package_on_session(&mut session, &pkg, &hash, "run", &json!({}), cancelled, move |event| {
        if matches!(event, Event::Progress(_, _)) {
            trigger.store(true, Ordering::Release);
        }
    })
    .unwrap_err();

    assert_eq!(err, HostError::Cancelled);
    before.assert_unchanged(&session);
}

#[test]
fn detached_adoption_refuses_stale_revision_after_concurrent_edit() {
    let mut session = open_session(SessionScope::Edit);
    let pkg = load_fixture_package("two-edits");
    let inspected = inspect_package_bytes(&pkg.folder, &pkg.manifest_bytes, &pkg.component_bytes).unwrap();

    let tx = DetachedTransaction::capture(&session).unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let completed = run_package_on_detached(tx, &pkg, &inspected.approval, "rename-and-place", &json!({}), Arc::clone(&cancelled), |_| {}).unwrap();
    assert!(completed.has_edits());

    // Simulate a concurrent human edit on the live session before adoption.
    session.execute("project.rename", &json!({"name": "Human Edit"})).unwrap();
    let human_before = SnapshotBefore::capture(&session);

    let (err, _) = *completed.adopt(&mut session, &cancelled).unwrap_err();
    assert!(matches!(err, HostError::StaleRevision { .. }), "got {err:?}");
    assert_eq!(session.project().unwrap().name, "Human Edit");
    assert_eq!(session.project().unwrap().symbols().len(), 0);
    human_before.assert_unchanged(&session);
}

#[test]
fn inline_manifest_objects_obey_the_same_byte_limit_as_text() {
    let pkg = load_fixture_package("read-sheet");
    let manifest: Value = serde_json::from_slice(&pkg.manifest_bytes).unwrap();
    let mut params = json!({
        "folder": pkg.folder,
        "manifest": manifest,
        "component_base64": base64::engine::general_purpose::STANDARD.encode(&pkg.component_bytes),
    });
    let inspected = inspect_from_inline_params(&params).unwrap();
    assert_eq!(inspected.approval, approval_hash(&serde_json::to_vec(&manifest).unwrap(), &pkg.component_bytes));
    params["manifest"]["description"] = Value::String("x".repeat(MAX_MANIFEST_BYTES));
    assert!(matches!(inspect_from_inline_params(&params), Err(HostError::LimitExceeded { .. })));
    params["manifest"] = Value::String("x".repeat(MAX_MANIFEST_BYTES + 1));
    assert!(matches!(inspect_from_inline_params(&params), Err(HostError::LimitExceeded { .. })));
}

#[test]
fn reopen_project_without_package_preserves_edits_and_inline_inspect_works() {
    let mut session = open_session(SessionScope::Edit);
    let pkg = load_fixture_package("two-edits");
    let inspected = inspect_package_bytes(&pkg.folder, &pkg.manifest_bytes, &pkg.component_bytes).unwrap();

    // Inline inspection matches filesystem inspection (same path wasm32 uses).
    let inline = inspect_from_inline_params(&json!({
        "folder": pkg.folder,
        "manifest": String::from_utf8(pkg.manifest_bytes.clone()).unwrap(),
        "component_base64": base64::engine::general_purpose::STANDARD.encode(&pkg.component_bytes),
    }))
    .unwrap();
    assert_eq!(inline.approval, inspected.approval);
    assert_eq!(inline.manifest.id, "two-edits");

    // Run edits, serialize project, reopen into a fresh session with no plugin reference.
    run_package_on_session(&mut session, &pkg, &inspected.approval, "rename-and-place", &json!({}), Arc::default(), |_| {}).unwrap();
    let saved = persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = persistence::decode_documents(&saved).unwrap();
    let mut fresh = Session::default();
    fresh.open_snapshot(reopened);
    assert_eq!(fresh.project().unwrap().name, "Plugin Renamed");
    assert_eq!(fresh.project().unwrap().symbols().len(), 1);
}
