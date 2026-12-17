//! LambdaStaff: write sheet music, and hear it played by instruments written in a small functional
//! language. This serves the page it's used on (web/) and plays the score.

mod app;
mod notate;
mod player;
mod score;
mod server;
mod song;
#[cfg(not(target_os = "linux"))]
mod window;

use std::net::TcpListener;
use std::path::PathBuf;

const USAGE: &str = "usage: lambdastaff [SCORE.lstaff] [--browser] [--port N] [--no-open] [--silent]
  opens a score (made if it isn't there; scores/untitled.lstaff if none's given) in a window of its
  own. Every change is saved as it's made. --browser opens it in the browser instead, and --no-open
  in neither; --port is where it listens (any free one unless it's given or in the browser);
  --silent makes no sound.";

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let (mut path, mut port, mut open, mut silent) = (None, None, true, false);
    let mut browser = cfg!(target_os = "linux");
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--port" => port = Some(args.next().and_then(|p| p.parse::<u16>().ok()).ok_or(USAGE)?),
            "--browser" => browser = true,
            "--no-open" => open = false,
            "--silent" => silent = true,
            a if !a.starts_with('-') && path.is_none() => path = Some(PathBuf::from(a)),
            _ => return Err(USAGE.into()),
        }
    }
    let path = path.unwrap_or_else(|| "scores/untitled.lstaff".into());
    let score = if path.exists() { app::read(&path)? } else { score::Score::new() };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let port = port.unwrap_or(if browser || !open { 8030 } else { 0 });
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("can't use port {port}: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let output = player::Output::open(silent)?;
    let app = app::App::new(path.clone(), score, output.sample_rate())?;
    let _stream = output.start(app.player.clone())?;
    let url = format!("http://localhost:{port}/");
    println!("{} is open at {url}", path.display());
    #[cfg(not(target_os = "linux"))]
    if open && !browser {
        std::thread::spawn(move || server::serve(listener, app));
        return window::run(&url);
    }
    if open {
        let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        let _ = std::process::Command::new(opener).arg(&url).spawn();
    }
    server::serve(listener, app);
    Ok(())
}
