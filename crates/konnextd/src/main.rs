use konnextd::{DaemonCliAction, help_text, parse_daemon_args, version_text};
use tracing_subscriber::EnvFilter;

fn main() {
    match parse_daemon_args(std::env::args().skip(1)) {
        Ok(DaemonCliAction::PrintVersion) => {
            println!("{}", version_text());
        }
        Ok(DaemonCliAction::PrintHelp) => {
            print!("{}", help_text());
        }
        Ok(DaemonCliAction::Run) => {
            let filter =
                EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
            let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
            println!(
                "{} standby; IPC listener starts via DaemonIpcConfig",
                version_text()
            );
        }
        Err(err) => {
            eprintln!("konnextd error: {err}");
            std::process::exit(2);
        }
    }
}
