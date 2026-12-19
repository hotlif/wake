//! npm's native executable. Only the adjacent engine owns the command logic.

use libloading::Library;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[cfg(windows)]
type ArgUnit = u16;
#[cfg(not(windows))]
type ArgUnit = u8;
type Entry = unsafe extern "C" fn(usize, *const *const ArgUnit) -> i32;

fn engine_path(exe: &Path) -> Result<PathBuf, &'static str> {
    let name = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "wake.win32-x64-msvc.node",
        ("linux", "x86_64") => "wake.linux-x64-gnu.node",
        ("linux", "aarch64") => "wake.linux-arm64-gnu.node",
        ("macos", "x86_64") => "wake.darwin-x64.node",
        ("macos", "aarch64") => "wake.darwin-arm64.node",
        _ => return Err("unsupported npm platform"),
    };
    // Platform packages use bin/wake, local builds use dist/native-cli/wake.
    let root = exe
        .parent()
        .and_then(Path::parent)
        .ok_or("invalid package layout")?;
    Ok(root.join(name))
}

fn encode(arg: OsString) -> Vec<ArgUnit> {
    #[cfg(windows)]
    let mut units: Vec<_> = {
        use std::os::windows::ffi::OsStrExt;
        arg.encode_wide().collect()
    };
    #[cfg(not(windows))]
    let mut units = {
        use std::os::unix::ffi::OsStringExt;
        arg.into_vec()
    };
    units.push(0);
    units
}

fn launch() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let path = engine_path(&std::env::current_exe()?.canonicalize()?)?;
    // A direct invocation bypasses the npm wrapper. The full package keeps
    // test-host/ next to bin/ (native-cli/ in local builds). Core omits it.
    if std::env::var_os("WAKE_TEST_HOST_PATH").is_none_or(|value| value.is_empty()) {
        let host = path.with_file_name("test-host").join(if cfg!(windows) {
            "wake-test-host.exe"
        } else {
            "wake-test-host"
        });
        if host.is_file() {
            // SAFETY: This dedicated executable is still single-threaded.
            // Set the default before loading the engine or starting workers.
            unsafe { std::env::set_var("WAKE_TEST_HOST_PATH", host) };
        }
    }
    // SAFETY: Use only the version-matched library next to this executable.
    // Never look it up via PATH, the working directory or a Node API override.
    let engine = unsafe { Library::new(&path) }
        .map_err(|err| format!("cannot load {}: {err}", path.display()))?;
    // SAFETY: v1 receives OS strings and returns an exit status. No Rust objects
    // or allocator ownership cross this boundary.
    let entry = unsafe { engine.get::<Entry>(c"wake_cli_main_v1") }
        .map_err(|err| format!("incompatible engine {}: {err}", path.display()))?;
    let args: Vec<_> = std::env::args_os().map(encode).collect();
    let argv: Vec<_> = args.iter().map(|arg| arg.as_ptr()).collect();
    // SAFETY: Both arrays live until the call returns. This is a dedicated
    // native process and the entry is called exactly once.
    let code = unsafe { entry(argv.len(), argv.as_ptr()) };
    // Signal handlers, worker threads and TLS destructors can outlive run().
    std::mem::forget(engine);
    Ok(u8::try_from(code)?.into())
}

fn main() -> ExitCode {
    launch().unwrap_or_else(|error| {
        eprintln!("wake: WAKE_CLI_ENGINE: {error}");
        ExitCode::from(2)
    })
}
