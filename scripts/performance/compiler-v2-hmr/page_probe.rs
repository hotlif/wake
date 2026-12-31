//! Local edit-to-DOM fixture. Use the real dev server and its default watch,
//! publication and module-update pipeline with only the project root supplied.
use std::{
    env,
    io::{self, Write},
    net::TcpListener,
    path::PathBuf,
    sync::Arc,
};
use wake_dev_server::{ServeOptions, ServerEvent, start};

fn main() -> io::Result<()> {
    let root = PathBuf::from(env::args_os().nth(1).expect("project root")).canonicalize()?;
    // start() currently returns the requested port in the URL, even for port 0.
    let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
    let server = start(
        &root,
        port,
        ServeOptions {
            entry: root.join("src/index.js"),
            quiet: true,
            event_handler: Some(Arc::new(|event| match event {
                ServerEvent::Rebuilt {
                    initial,
                    modules,
                    updated_modules,
                    duration_ms,
                    ..
                } => {
                    println!("built {initial} {modules} {updated_modules} {duration_ms}");
                }
                ServerEvent::Diagnostics { diagnostics, .. } if !diagnostics.is_empty() => {
                    eprintln!("Wake diagnostics {diagnostics:?}");
                }
                _ => (),
            })),
            ..ServeOptions::default()
        },
    )?;
    println!("listen {}", server.url());
    io::stdout().flush()?;
    io::stdin().read_line(&mut String::new())?;
    server.close()
}
