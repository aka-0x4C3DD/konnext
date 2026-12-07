use std::collections::HashMap;
use std::path::PathBuf;

use konnext_platform::project_dirs;
use konnext_proto::phase4::DaemonMode;
use konnextd::{
    DaemonCliAction, DaemonIpcConfig, DaemonRunArgs, KonnextdServer, help_text,
    load_mode_from_core_store, load_or_create_ipc_secret, load_pinned_peers_from_core_store,
    parse_daemon_args, version_text,
};
use tracing_subscriber::EnvFilter;

fn resolve_config_dir(socket_path: Option<&PathBuf>) -> PathBuf {
    if let Some(dirs) = project_dirs() {
        return dirs.config_dir().to_path_buf();
    }
    socket_path
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("/run/konnextd"))
}

async fn run_daemon(opts: DaemonRunArgs) -> Result<(), String> {
    let config_dir = resolve_config_dir(opts.socket_path.as_ref());
    let mode = opts
        .mode
        .unwrap_or_else(|| load_mode_from_core_store(&config_dir).unwrap_or(DaemonMode::Off));
    let socket_path = opts
        .socket_path
        .unwrap_or_else(|| DaemonIpcConfig::default().socket_path);
    let secret_path = socket_path.parent().map_or_else(
        || PathBuf::from("konnextd.secret"),
        |p| p.join("konnextd.secret"),
    );

    let secret = load_or_create_ipc_secret(&secret_path).map_err(|e| e.to_string())?;
    let pinned_peers =
        load_pinned_peers_from_core_store(&config_dir).unwrap_or_else(|_| HashMap::new());
    let cfg = DaemonIpcConfig::with_token(mode, socket_path, &secret);
    let handle = KonnextdServer::start(cfg, secret, pinned_peers)
        .await
        .map_err(|e| e.to_string())?;

    tracing::info!(
        endpoint = handle.endpoint_display(),
        ?mode,
        "konnextd IPC server listening"
    );

    wait_for_shutdown_signal().await;
    tracing::info!("konnextd shutting down cleanly");
    handle.shutdown().await.map_err(|e| e.to_string())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = async {
                if let Some(s) = sigterm.as_mut() {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn main() {
    match parse_daemon_args(std::env::args().skip(1)) {
        Ok(DaemonCliAction::PrintVersion) => {
            println!("{}", version_text());
        }
        Ok(DaemonCliAction::PrintHelp) => {
            print!("{}", help_text());
        }
        Ok(DaemonCliAction::Run(opts)) => {
            let filter =
                EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
            let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();

            let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            else {
                eprintln!("konnextd error: failed to initialize Tokio runtime");
                std::process::exit(1);
            };
            if let Err(err) = rt.block_on(run_daemon(opts)) {
                eprintln!("konnextd error: {err}");
                std::process::exit(1);
            }
        }
        Err(err) => {
            eprintln!("konnextd error: {err}");
            std::process::exit(2);
        }
    }
}
