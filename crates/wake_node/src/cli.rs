//! Private process entry for the matching npm launcher. This symbol is not a
//! JavaScript export. Node loads the same library through napi_register_module_v1.

use std::ffi::OsString;
use std::io::Write;

#[cfg(windows)]
type ArgUnit = u16;
#[cfg(not(windows))]
type ArgUnit = u8;

#[cfg(windows)]
unsafe fn argument(ptr: *const ArgUnit) -> OsString {
    use std::os::windows::ffi::OsStringExt;

    let mut len = 0;
    // SAFETY: The launcher provides a live NUL-terminated UTF-16 argument.
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: The scan above established the extent of the buffer.
    OsString::from_wide(unsafe { std::slice::from_raw_parts(ptr, len) })
}

#[cfg(not(windows))]
unsafe fn argument(ptr: *const ArgUnit) -> OsString {
    use std::os::unix::ffi::OsStrExt;

    // SAFETY: Arguments are live NUL-terminated OS byte strings.
    let bytes = unsafe { std::ffi::CStr::from_ptr(ptr.cast()) }.to_bytes();
    std::ffi::OsStr::from_bytes(bytes).to_owned()
}

/// Run the CLI in a dedicated process. No Node environment is initialized.
///
/// # Safety
/// Call once on the main thread before starting workers. The launcher keeps
/// argc pointers (including argv[0]) and their NUL-terminated buffers alive
/// for this call. The library must stay loaded until process termination.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wake_cli_main_v1(argc: usize, argv: *const *const ArgUnit) -> i32 {
    if argc == 0 || argv.is_null() {
        return 2;
    }
    let code = std::panic::catch_unwind(|| {
        // SAFETY: The launcher owns an array of argc pointers for this call.
        let raw = unsafe { std::slice::from_raw_parts(argv, argc) };
        if raw.iter().any(|arg| arg.is_null()) {
            return 2;
        }
        // SAFETY: Each OS argument satisfies the entry point's contract.
        let args = raw.iter().map(|&arg| unsafe { argument(arg) }).collect();
        i32::from(wake_cli::run(args))
    })
    .unwrap_or(2);
    // The launcher and the library have separately linked Rust standard libraries.
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    code
}
