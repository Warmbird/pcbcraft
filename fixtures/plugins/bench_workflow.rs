//! Original matched-benchmark Rust guest for #100 PR G.
//!
//! Runs `ops` operations in 4-step cycles (place_symbol, move_symbol, set_symbol_fields,
//! add_tracks) through `craft:plugin@0.2.0` `commands.run`, tracking the scratch `revision`
//! returned by each step so the final snapshot matches sequential MCP, ordered batch, and
//! direct engine runs.
#![no_std]

use core::arch::wasm32::unreachable;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    unreachable()
}

#[link(wasm_import_module = "env")]
unsafe extern "C" {
    fn commands_run(command: *const u8, len: usize, args: *const u8, size: usize, result: *mut u32);
    fn cabi_realloc(ptr: *const u8, len: usize, align: usize, size: usize) -> usize;
}

static mut RESULT: [u32; 32] = [0; 32];
static mut OUT: [u8; 64] = [0; 64];

struct Buf<const N: usize> {
    data: [u8; N],
    len: usize,
}

impl<const N: usize> Buf<N> {
    const fn new() -> Self {
        Self { data: [0; N], len: 0 }
    }

    fn push(&mut self, bytes: &[u8]) {
        let end = self.len + bytes.len();
        if end > N {
            unreachable();
        }
        self.data[self.len..end].copy_from_slice(bytes);
        self.len = end;
    }

    fn push_u32(&mut self, mut value: u32) {
        let mut digits = [0u8; 10];
        let mut count = 0;
        loop {
            digits[count] = b'0' + (value % 10) as u8;
            count += 1;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        while count > 0 {
            count -= 1;
            self.push(&digits[count..=count]);
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.data[..self.len]
    }
}

fn run(command: &str, args: &[u8]) -> Result<u32, ()> {
    let out = (&raw mut RESULT).cast::<u32>();
    unsafe {
        commands_run(command.as_ptr(), command.len(), args.as_ptr(), args.len(), out);
        if out.cast::<u8>().read() != 0 {
            return Err(());
        }
        // Only the revision survives this call. Return the lowered string to the
        // fixture allocator instead of retaining 1,000 whole-project inspections.
        let ptr = out.add(1).read() as *const u8;
        let len = out.add(2).read() as usize;
        let revision = find_u32(core::slice::from_raw_parts(ptr, len), b"\"revision\":");
        cabi_realloc(ptr, len, 1, 0);
        Ok(revision)
    }
}

fn find_u32(data: &[u8], key: &[u8]) -> u32 {
    let mut i = 0;
    let mut depth: i32 = 0;
    let mut quoted = false;
    while i < data.len() {
        if !quoted && depth == 1 && i + key.len() <= data.len() && &data[i..i + key.len()] == key {
            let mut j = i + key.len();
            while j < data.len() && data[j] == b' ' {
                j += 1;
            }
            let start = j;
            let mut value: u32 = 0;
            while j < data.len() && data[j].is_ascii_digit() {
                value = value * 10 + (data[j] - b'0') as u32;
                j += 1;
            }
            if j > start {
                return value;
            }
        }
        let byte = data[i];
        if quoted {
            if byte == b'\\' {
                i += 2;
                continue;
            }
            if byte == b'"' {
                quoted = false;
            }
        } else {
            match byte {
                b'"' => quoted = true,
                b'{' | b'[' => depth += 1,
                b'}' | b']' => depth -= 1,
                _ => {}
            }
        }
        i += 1;
    }
    unreachable()
}

fn find_str<'a>(data: &'a [u8], key: &[u8]) -> &'a [u8] {
    let mut i = 0;
    while i + key.len() <= data.len() {
        if &data[i..i + key.len()] == key {
            let start = i + key.len();
            let mut end = start;
            while end < data.len() && data[end] != b'"' {
                end += 1;
            }
            return &data[start..end];
        }
        i += 1;
    }
    unreachable()
}

fn execute_entry(entry: &[u8], params: &[u8]) -> Result<(), ()> {
    if entry != b"run-workflow" {
        unreachable();
    }
    let ops = find_u32(params, b"\"ops\":");
    let mut rev = find_u32(params, b"\"base_revision\":");
    let layer = find_str(params, b"\"layer\":\"");
    let mut sym_id: u32 = 0;

    let mut i: u32 = 0;
    while i < ops {
        let k = i / 4;
        let phase = i % 4;
        let col = k % 25;
        let row = k / 25;
        let mut args = Buf::<256>::new();
        let reply = match phase {
            0 => {
                args.push(br#"{"definition":"resistor","x_nm":"#);
                args.push_u32(col * 20_320_000);
                args.push(br#","y_nm":"#);
                args.push_u32(row * 20_320_000);
                args.push(br#","expected_revision":"#);
                args.push_u32(rev);
                args.push(b"}");
                sym_id = run("schematic.place_symbol", args.as_bytes())?;
                sym_id
            }
            1 => {
                args.push(br#"{"symbol":"symbol-"#);
                args.push_u32(sym_id);
                args.push(br#"","x_nm":"#);
                args.push_u32(col * 20_320_000 + 2_540_000);
                args.push(br#","y_nm":"#);
                args.push_u32(row * 20_320_000);
                args.push(br#","expected_revision":"#);
                args.push_u32(rev);
                args.push(b"}");
                run("schematic.move_symbol", args.as_bytes())?
            }
            2 => {
                args.push(br#"{"symbol":"symbol-"#);
                args.push_u32(sym_id);
                args.push(br#"","reference":"R"#);
                args.push_u32(k + 1);
                args.push(br#"","value":""#);
                args.push_u32(1000 + k * 10);
                args.push(br#"R","expected_revision":"#);
                args.push_u32(rev);
                args.push(b"}");
                run("schematic.set_symbol_fields", args.as_bytes())?
            }
            _ => {
                let x0 = col * 5_000_000;
                let x1 = x0 + 2_500_000;
                let y = row * 2_000_000;
                args.push(br#"{"layer":""#);
                args.push(layer);
                args.push(br#"","width_nm":250000,"points":[{"x_nm":"#);
                args.push_u32(x0);
                args.push(br#","y_nm":"#);
                args.push_u32(y);
                args.push(br#"},{"x_nm":"#);
                args.push_u32(x1);
                args.push(br#","y_nm":"#);
                args.push_u32(y);
                args.push(br#"}],"expected_revision":"#);
                args.push_u32(rev);
                args.push(b"}");
                run("pcb.add_tracks", args.as_bytes())?
            }
        };
        rev = reply;
        i += 1;
    }

    let mut out = Buf::<64>::new();
    out.push(br#"{"ops":"#);
    out.push_u32(ops);
    out.push(br#","revision":"#);
    out.push_u32(rev);
    out.push(b"}");
    unsafe {
        let len = out.len;
        let dst = (&raw mut OUT).cast::<u8>();
        core::ptr::copy_nonoverlapping(out.data.as_ptr(), dst, len);
        RESULT[0] = 0;
        RESULT[1] = dst as u32;
        RESULT[2] = len as u32;
    }
    Ok(())
}

/// The canonical lift supplies a valid entry string and a JSON parameter string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn execute(entry: *const u8, len: usize, params: *const u8, params_len: usize) -> *mut u32 {
    let _ = execute_entry(unsafe { core::slice::from_raw_parts(entry, len) }, unsafe { core::slice::from_raw_parts(params, params_len) });
    (&raw mut RESULT).cast()
}
