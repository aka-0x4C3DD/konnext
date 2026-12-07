use std::path::PathBuf;

use konnext_desktop::app::{LaunchOptions, run_gui};
use konnext_desktop::cli_send::{
    CliCommand, SendIpcRequest, parse_cli_args, resolve_launch_config_dir, send_over_ipc,
};
use konnext_platform::logging::{DEFAULT_MAX_LOG_BYTES, RollingLogWriter};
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
    let cmd = match parse_cli_args(std::env::args().skip(1)) {
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("konnext CLI error: {err}");
            std::process::exit(2);
        }
    };

    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("konnext"));
    let resolve_dir = |custom: Option<PathBuf>, portable: bool| {
        resolve_launch_config_dir(&exe_path, custom, portable)
    };

    match cmd {
        CliCommand::PrintVersion => {
            println!(
                "konnext {} ({APP_ID}, proto v{PROTOCOL_VERSION})",
                env!("CARGO_PKG_VERSION")
            );
            Ok(())
        }
        CliCommand::PrintAppId => {
            println!("{APP_ID}");
            Ok(())
        }
        CliCommand::Notify {
            config_dir,
            portable,
            title,
            body,
        } => {
            let cfg_dir = resolve_dir(config_dir, portable);
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio notify runtime");
            let sock_path = cfg_dir.join("konnext.sock");
            if let Err(err) = rt.block_on(SingleInstanceGuard::send_task_alert(
                &sock_path, &title, &body,
            )) {
                eprintln!("Konnext daemon is not running ({err})");
                std::process::exit(1);
            }
            Ok(())
        }
        CliCommand::Send {
            config_dir,
            portable,
            peer_fp,
            paths,
        } => {
            let cfg_dir = resolve_dir(config_dir, portable);
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio send runtime");
            let req = SendIpcRequest::new(peer_fp, paths);
            if let Err(err) = rt.block_on(send_over_ipc(&cfg_dir, &req)) {
                eprintln!("Konnext send failed: {err}");
                std::process::exit(1);
            }
            Ok(())
        }
        CliCommand::Gui {
            config_dir,
            port_override,
            portable,
        } => {
            let cfg_dir = resolve_dir(config_dir, portable);
            init_logging(&cfg_dir);
            run_gui(LaunchOptions {
                config_dir: cfg_dir,
                port_override,
            })
        }
    }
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
