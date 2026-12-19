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
  opens a score (made if it isn't there; the one that was open last if none's given) in a window of its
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
    // With none given, the one that was open last
    let last = path.is_none().then(last_open).flatten().and_then(|p| Some((app::read(&p).ok()?, p)));
    let (score, path) = match last {
        Some(last) => last,
        None => {
            let path = path.unwrap_or_else(|| "scores/untitled.lstaff".into());
            (if path.exists() { app::read(&path)? } else { score::Score::new() }, path)
        }
    };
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
        let serving = app.clone();
        std::thread::spawn(move || server::serve(listener, serving));
        return window::run(&url, &app, &path);
    }
    if open {
        let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        let _ = std::process::Command::new(opener).arg(&url).spawn();
    }
    server::serve(listener, app);
    Ok(())
}

/// Where something's kept for next time, by its name
fn kept(name: &str) -> Option<PathBuf> {
    let home = |var: &str, rest: &str| Some(PathBuf::from(std::env::var_os(var)?).join(rest));
    let dir = if cfg!(target_os = "macos") {
        home("HOME", "Library/Application Support/LambdaStaff")
    } else if cfg!(windows) {
        home("APPDATA", "LambdaStaff")
    } else {
        home("HOME", ".local/state/lambdastaff")
    };
    Some(dir?.join(name))
}

fn last_open() -> Option<PathBuf> {
    Some(PathBuf::from(std::fs::read_to_string(kept("last-open")?).ok()?))
}

/// (If it can't be kept, the next time just starts without it)
fn keep(name: &str, what: &str) {
    if let Some(file) = kept(name)
        && let Some(dir) = file.parent()
        && std::fs::create_dir_all(dir).is_ok()
    {
        let _ = std::fs::write(&file, what);
    }
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn remember(path: &std::path::Path) {
    if let Ok(path) = std::path::absolute(path) {
        keep("last-open", &path.to_string_lossy());
    }
}

/// Whether the paper's dark. Kept here and not by the page, as the window's port, and so what the
/// page could keep, is a new one each time.
fn dark() -> bool {
    kept("paper").and_then(|f| std::fs::read_to_string(f).ok()).is_some_and(|s| s.trim() == "dark")
}

fn set_dark(on: bool) {
    keep("paper", if on { "dark" } else { "light" });
}
