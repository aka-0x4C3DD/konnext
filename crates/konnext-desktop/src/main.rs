use konnext_proto::{APP_ID, PROTOCOL_VERSION};

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--version") => {
            println!(
                "konnext {} ({APP_ID}, proto v{PROTOCOL_VERSION})",
                env!("CARGO_PKG_VERSION")
            );
        }
        Some("--app-id") => {
            println!("{APP_ID}");
        }
        // shortcut: Phase 0 prints CLI status; Phase 1 launches the Iced 0.14 desktop GUI here.
        _ => {
            println!("konnext {} ({APP_ID}) ready", env!("CARGO_PKG_VERSION"));
        }
    }
}
