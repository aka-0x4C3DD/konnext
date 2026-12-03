use std::path::PathBuf;

use konnext_desktop::app::{LaunchOptions, run_gui};
use konnext_platform::project_dirs;
use konnext_proto::{APP_ID, PROTOCOL_VERSION};

fn main() -> iced::Result {
    let mut config_dir: Option<PathBuf> = None;
    let mut port_override: Option<u16> = None;
    let mut args = std::env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" => {
                println!(
                    "konnext {} ({APP_ID}, proto v{PROTOCOL_VERSION})",
                    env!("CARGO_PKG_VERSION")
                );
                return Ok(());
            }
            "--app-id" => {
                println!("{APP_ID}");
                return Ok(());
            }
            "--config-dir" => {
                config_dir = args.next().map(PathBuf::from);
            }
            "--port" => {
                port_override = args.next().and_then(|v| v.parse::<u16>().ok());
            }
            _ => {}
        }
    }

    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let resolved_dir = config_dir.unwrap_or_else(|| {
        project_dirs().map_or_else(
            || PathBuf::from(".konnext-state"),
            |d| d.config_dir().to_path_buf(),
        )
    });

    run_gui(LaunchOptions {
        config_dir: resolved_dir,
        port_override,
    })
}
