use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Hidden foreground daemon entry: `deck daemon start --foreground`.
    if args.len() >= 3
        && args[0] == "daemon"
        && args[1] == "start"
        && args.iter().any(|a| a == "--foreground")
    {
        let mut audio_sink: Option<String> = None;
        let mut idle_timeout_secs: Option<u64> = None;
        let mut i = 2usize;
        while i < args.len() {
            match args[i].as_str() {
                "--audio-sink" if i + 1 < args.len() => {
                    audio_sink = Some(args[i + 1].clone());
                    i += 2;
                }
                "--idle-timeout" if i + 1 < args.len() => {
                    idle_timeout_secs = args[i + 1].parse().ok();
                    i += 2;
                }
                _ => i += 1,
            }
        }
        let paths = deck::config::Paths::from_env();
        let cfg = deck::daemon::DaemonConfig {
            paths,
            idle_timeout_secs: idle_timeout_secs.unwrap_or_else(deck::config::idle_timeout_secs),
            audio_sink: audio_sink.unwrap_or_else(|| {
                std::env::var("DECK_AUDIO_SINK").unwrap_or_else(|_| "coreaudio".to_string())
            }),
        };
        match deck::daemon::run_foreground(cfg) {
            Ok(()) => ExitCode::from(0),
            Err(e) => {
                eprintln!("deckd: {e}");
                ExitCode::from(1)
            }
        }
    } else {
        ExitCode::from(deck::cli::run(&args) as u8)
    }
}
