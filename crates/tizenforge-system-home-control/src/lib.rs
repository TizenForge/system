//! Reads and changes the Home app of the TV as the SDK user. The owner service of System runs it over the SDB loopback,
//! so the Home change needs no root. The arguments are `<out> get` or `<out> set <app id>`, and the result goes to the
//! file `<out>` as one line: `ok <operation>` or `err <code>`.
use std::ffi::CStr;
use std::fs;
use std::os::raw::c_int;
use tizenforge_app::{ABI, Host};
use tizenforge_system_home::{Settings, Tv, change};

/// The SDK user. The TV lets only this user change the Home app with a public certificate.
const SDK_USER: u32 = 901;

fn run(args: &[String]) -> Result<String, String> {
    // SAFETY: getuid takes no arguments and always succeeds.
    if unsafe { libc::getuid() } != SDK_USER {
        return Err("home-control must run as the SDK user".into());
    }
    match args.get(1).map(String::as_str) {
        Some("get") if args.len() == 2 => Tv.read().map(|state| state.operation),
        Some("set") if args.len() == 3 => change(&Tv, &args[2]).map(|()| args[2].clone()).map_err(|code| code.to_string()),
        _ => Err("use: <out> get | <out> set <app id>".into()),
    }
}

/// Writes `ok <operation>` or `err <code>` to the output file that the first argument names.
fn run_main(args: &[String]) -> c_int {
    let Some(out) = args.first() else {
        eprintln!("home-control: no output file");
        return 2;
    };
    let line = match run(args) {
        Ok(value) => format!("ok {value}\n"),
        Err(error) => format!("err {}\n", error.replace('\n', " ")),
    };
    match fs::write(out, line) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("home-control: cannot write {out}: {error}");
            1
        }
    }
}

/// # Safety
///
/// `host` must point to a valid [`Host`] whose pointers are valid until the call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tizenforge_app_main(host: *const Host) -> c_int {
    if host.is_null() {
        eprintln!("home-control received no host");
        return 1;
    }
    // SAFETY: the caller gives a valid host.
    let host = unsafe { &*host };
    if host.abi != ABI {
        eprintln!("the loader has interface {}, the crate has {ABI}", host.abi);
        return 1;
    }
    let mut args = Vec::new();
    if !host.argv.is_null() && host.argc > 0 {
        // SAFETY: argv has argc valid entries until the call returns.
        for &entry in unsafe { std::slice::from_raw_parts(host.argv, host.argc as usize) } {
            if !entry.is_null() {
                // SAFETY: each entry is a valid C string.
                args.push(unsafe { CStr::from_ptr(entry) }.to_string_lossy().into_owned());
            }
        }
    }
    if !args.is_empty() {
        // The loader passes the program name first.
        args.remove(0);
    }
    run_main(&args)
}
