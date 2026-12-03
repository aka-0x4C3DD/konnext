use std::path::PathBuf;

use konnext_desktop::app::{LaunchOptions, run_gui};
use konnext_platform::logging::{DEFAULT_MAX_LOG_BYTES, RollingLogWriter};
use konnext_platform::project_dirs;
use konnext_platform::single_instance::SingleInstanceGuard;
use konnext_proto::{APP_ID, PROTOCOL_VERSION};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::writer::MakeWriterExt as _;

#[derive(Clone)]
struct RollingMakeWriter(RollingLogWriter);

impl<'a> MakeWriter<'a> for RollingMakeWriter {
    type Writer = RollingLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        self.0.clone()
    }
}

fn main() -> iced::Result {
    let mut config_dir: Option<PathBuf> = None;
    let mut port_override: Option<u16> = None;
    let mut notify_args: Option<(String, String)> = None;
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
            "--notify" => {
                let title = args.next().unwrap_or_else(|| "Task completed".to_string());
                let body = args.next().unwrap_or_default();
                notify_args = Some((title, body));
            }
            _ => {}
        }
    }

    let resolved_dir = config_dir.unwrap_or_else(|| {
        project_dirs().map_or_else(
            || PathBuf::from(".konnext-state"),
            |d| d.config_dir().to_path_buf(),
        )
    });

    if let Some((title, body)) = notify_args {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio notify runtime");
        let sock_path = resolved_dir.join("konnext.sock");
        if let Err(err) = rt.block_on(SingleInstanceGuard::send_task_alert(
            &sock_path, &title, &body,
        )) {
            eprintln!("Konnext daemon is not running ({err})");
            std::process::exit(1);
        }
        return Ok(());
    }

    init_logging(&resolved_dir);

    run_gui(LaunchOptions {
        config_dir: resolved_dir,
        port_override,
    })
}

fn init_logging(config_dir: &std::path::Path) {
    let logs_dir = config_dir.join("logs");
    let filter = tracing_subscriber::EnvFilter::from_default_env();
    if let Ok(rolling) = RollingLogWriter::new(&logs_dir, DEFAULT_MAX_LOG_BYTES) {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(std::io::stderr.and(RollingMakeWriter(rolling)))
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
    }
}
