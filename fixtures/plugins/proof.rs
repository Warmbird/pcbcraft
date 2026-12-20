//! One Rust guest, packaged with separate read and edit grants. The component wrapper
//! lowers craft:plugin@0.2.0 commands.run and control.progress into these core imports.
#![no_std]

use core::arch::wasm32::unreachable;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    unreachable()
}

#[link(wasm_import_module = "env")]
unsafe extern "C" {
    fn commands_run(command: *const u8, len: usize, args: *const u8, size: usize, result: *mut u32);
    fn control_progress(fraction: f32, message: *const u8, len: usize);
}

// One invocation per store. Reserve enough aligned space for either canonical result
// arm; errors are passed straight through, successes contain a JSON string at +4.
static mut RESULT: [u32; 32] = [0; 32];

fn progress(fraction: f32, message: &str) {
    unsafe { control_progress(fraction, message.as_ptr(), message.len()) }
}

fn run(command: &str, args: &[u8]) -> Result<&'static [u8], ()> {
    let out = (&raw mut RESULT).cast::<u32>();
    unsafe {
        commands_run(command.as_ptr(), command.len(), args.as_ptr(), args.len(), out);
        if out.cast::<u8>().read() != 0 {
            return Err(());
        }
        // The wrapper's bump allocator keeps command replies alive until store teardown.
        Ok(core::slice::from_raw_parts(out.add(1).read() as *const u8, out.add(2).read() as usize))
    }
}

// Read the numeric revision from the outer object, not from nested project data.
fn revision(mut data: &[u8]) -> &[u8] {
    let mut depth = 0;
    let mut quoted = false;
    while let Some((&byte, tail)) = data.split_first() {
        if !quoted
            && depth == 1
            && let Some(rest) = data.strip_prefix(b"\"revision\":")
        {
            let n = rest.iter().take_while(|c| c.is_ascii_digit()).count();
            assert!((1..=20).contains(&n));
            return &rest[..n];
        }
        data = tail;
        match byte {
            b'\\' if quoted => data = &data[1..],
            b'"' => quoted = !quoted,
            b'{' | b'[' if !quoted => depth += 1,
            b'}' | b']' if !quoted => depth -= 1,
            _ => {}
        }
    }
    unreachable()
}

fn execute_entry(entry: &[u8]) -> Result<(), ()> {
    match entry {
        b"inspect-sheet" => {
            progress(0.5, "Reading sheet");
            run("schematic.inspect_sheet", b"{}")?;
        }
        b"rename-and-place" => {
            progress(0.25, "Renaming project");
            let reply = run("project.rename", br#"{"name":"Plugin Renamed"}"#)?;
            let rev = revision(reply);
            let prefix = br#"{"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":"#;
            let mut args = [0; 128];
            let end = prefix.len() + rev.len();
            args[..prefix.len()].copy_from_slice(prefix);
            args[prefix.len()..end].copy_from_slice(rev);
            args[end] = b'}';
            progress(0.75, "Placing symbol");
            run("schematic.place_symbol", &args[..=end])?;
            let ok = br#"{"renamed":"Plugin Renamed","placed":"resistor"}"#;
            unsafe {
                RESULT[1] = ok.as_ptr() as u32;
                RESULT[2] = ok.len() as u32;
            }
        }
        _ => unreachable(),
    }
    Ok(())
}

/// The canonical lift supplies a valid entry string and a JSON parameter string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn execute(entry: *const u8, len: usize, _: *const u8, _: usize) -> *mut u32 {
    let _ = execute_entry(unsafe { core::slice::from_raw_parts(entry, len) });
    (&raw mut RESULT).cast()
}
