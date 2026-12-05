fn main() {
    let mut out = std::io::stdout().lock();
    if let Err(e) = famulen_engram::cli::run(std::env::args_os(), &mut out) {
        // Help and version come through clap's error too, and print as is.
        if let Some(e) = e.downcast_ref::<clap::Error>() {
            e.exit();
        }
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}
