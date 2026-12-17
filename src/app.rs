//! The score being worked on: edits with undo, saving, and keeping what's heard up with it

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::player::{Pair, Player};
use crate::score::{Done, Edit, Pitch, Score};
use crate::{notate, song};

/// How many edits back it goes
const UNDOS: usize = 500;

struct Doc {
    path: PathBuf,
    score: Score,
    undo: Vec<Score>,
    redo: Vec<Score>,
    click: bool,
    /// The instrument on the keys, to hear notes as they're entered
    keys: String,
}

/// A score's file: its extension, and the name it has till it's given one
pub const KIND: &str = "lstaff";
const UNTITLED: &str = "Untitled";

/// A file to be asked for
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    Open,
    SaveAs,
    Export,
}

/// The app's window, as far as the score's concerned
pub trait Window: Send + Sync {
    /// Asks for a file, starting from a folder and a name for it; none if it's cancelled
    fn pick(&self, what: Ask, dir: &Path, name: &str) -> Option<PathBuf>;
    /// The score's file is this one now
    fn named(&self, path: &Path);
}

pub struct App {
    /// None in a browser
    pub window: OnceLock<Box<dyn Window>>,
    doc: Mutex<Doc>,
    pub player: Arc<Mutex<Player>>,
    sr: f32,
    /// Wakes the thread that makes the song again
    changed: Sender<()>,
    trouble: Mutex<Option<String>>,
    /// Counts notes tried, so an earlier one's end doesn't stop a later one
    tried: AtomicU64,
}

/// A stave's place in the mix: heard at once, and not something to undo
#[derive(Deserialize)]
pub struct Mix {
    stave: usize,
    volume: Option<f64>,
    mute: Option<bool>,
    solo: Option<bool>,
}

fn pair(score: &Score, sr: f32) -> Result<Pair, String> {
    let make = |src: &str| music::compile(src, sr).map_err(|e| format!("the score's song went wrong (a bug): {e}"));
    Ok(Pair { song: make(&song::source(score, true))?, click: make(&song::metronome(score))? })
}

pub fn read(path: &Path) -> Result<Score, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let score: Score = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    score.check().map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(score)
}

/// Saved beside itself first, so a crash half way can't lose what was there
fn write(path: &Path, score: &Score) -> Result<(), String> {
    let part = path.with_extension(format!("{KIND}.part"));
    let text = serde_json::to_string(score).map_err(|e| e.to_string())?;
    std::fs::write(&part, text)
        .and_then(|_| std::fs::rename(&part, path))
        .map_err(|e| format!("couldn't save {}: {e}", path.display()))
}

/// A path chosen in a dialog, with its extension if it was left off. (The dialog asks before one
/// that's there is written over, but not about the name it has once that's added.)
fn with_kind(path: PathBuf, kind: &str) -> Result<PathBuf, String> {
    if path.extension().is_some_and(|e| e == kind) {
        return Ok(path);
    }
    let mut name = path.into_os_string();
    name.push(format!(".{kind}"));
    let path = PathBuf::from(name);
    if path.exists() { Err(format!("{} is already there", path.display())) } else { Ok(path) }
}

impl App {
    pub fn new(path: PathBuf, score: Score, sr: f32) -> Result<Arc<App>, String> {
        let mut player = Player::new(pair(&score, sr)?);
        player.end = song::cycle(score.used());
        let (changed, changes) = std::sync::mpsc::channel();
        let app = Arc::new(App {
            window: OnceLock::new(),
            doc: Mutex::new(Doc { path, score, undo: Vec::new(), redo: Vec::new(), click: false, keys: String::new() }),
            player: Arc::new(Mutex::new(player)),
            sr,
            changed,
            trouble: Mutex::new(None),
            tried: AtomicU64::new(0),
        });
        let making = app.clone();
        std::thread::spawn(move || making.keep_up(changes));
        Ok(app)
    }

    /// Makes the song again after each change (only the latest, if they come faster than it can)
    fn keep_up(&self, changes: Receiver<()>) {
        while changes.recv().is_ok() {
            while changes.try_recv().is_ok() {}
            let score = self.doc.lock().unwrap().score.clone();
            match pair(&score, self.sr) {
                Ok(new) => {
                    let doc = self.doc.lock().unwrap();
                    let mut p = self.player.lock().unwrap();
                    let old = p.swap(new);
                    p.end = song::cycle(score.used());
                    Self::set_mix(&doc, &mut p);
                    drop(p);
                    drop(old);
                    *self.trouble.lock().unwrap() = None;
                }
                Err(e) => *self.trouble.lock().unwrap() = Some(e),
            }
        }
    }

    fn set_mix(doc: &Doc, p: &mut Player) {
        for s in &doc.score.staves {
            p.set_gain(&song::gain_input(s), song::gain(&doc.score, s));
        }
        p.set_click(doc.click);
    }

    fn save(&self, doc: &Doc) {
        if let Err(e) = write(&doc.path, &doc.score) {
            *self.trouble.lock().unwrap() = Some(e);
        }
    }

    /// Everything the page draws from
    fn see(&self, doc: &Doc, done: Done) -> Value {
        let (mei, items) = notate::mei(&doc.score);
        json!({
            "ok": true, "score": doc.score, "mei": mei, "items": items, "bar": doc.score.bar(),
            "used": doc.score.used(), "done": done, "undo": !doc.undo.is_empty(), "redo": !doc.redo.is_empty(),
            "click": doc.click, "file": doc.path.file_name().unwrap_or_default().to_string_lossy(), "window": self.window.get().is_some(),
            "named": !doc.path.file_stem().unwrap_or_default().to_string_lossy().starts_with("untitled"),
        })
    }

    pub fn view(&self) -> Value {
        self.see(&self.doc.lock().unwrap(), Done::default())
    }

    pub fn edit(&self, edit: Edit) -> Result<Value, String> {
        let mut doc = self.doc.lock().unwrap();
        let mut score = doc.score.clone();
        let done = score.edit(edit)?;
        if score != doc.score {
            let before = std::mem::replace(&mut doc.score, score);
            doc.undo.push(before);
            if doc.undo.len() > UNDOS {
                doc.undo.remove(0);
            }
            doc.redo.clear();
            self.save(&doc);
            let _ = self.changed.send(());
        }
        Ok(self.see(&doc, done))
    }

    pub fn undo(&self, back: bool) -> Value {
        let mut doc = self.doc.lock().unwrap();
        let Doc { score, undo, redo, .. } = &mut *doc;
        let mut moved = false;
        let (from, to) = if back { (undo, redo) } else { (redo, undo) };
        if let Some(mut s) = from.pop() {
            // The mix isn't undone
            for stave in &mut s.staves {
                if let Some(now) = score.staves.iter().find(|n| n.id == stave.id) {
                    (stave.volume, stave.mute, stave.solo) = (now.volume, now.mute, now.solo);
                }
            }
            to.push(std::mem::replace(score, s));
            moved = true;
        }
        if moved {
            self.save(&doc);
            let _ = self.changed.send(());
        }
        self.see(&doc, Done::default())
    }

    pub fn mix(&self, mix: Mix) -> Result<Value, String> {
        let mut doc = self.doc.lock().unwrap();
        let s = doc.score.staves.get_mut(mix.stave).ok_or("there's no such stave")?;
        if let Some(v) = mix.volume.filter(|v| v.is_finite()) {
            s.volume = v.clamp(0.0, 2.0);
        }
        s.mute = mix.mute.unwrap_or(s.mute);
        s.solo = mix.solo.unwrap_or(s.solo);
        Self::set_mix(&doc, &mut self.player.lock().unwrap());
        self.save(&doc);
        Ok(json!({ "ok": true, "staves": doc.score.staves.iter()
            .map(|s| json!({ "volume": s.volume, "mute": s.mute, "solo": s.solo })).collect::<Vec<_>>() }))
    }

    pub fn click(&self, on: bool) {
        let mut doc = self.doc.lock().unwrap();
        doc.click = on;
        self.player.lock().unwrap().set_click(on);
    }

    pub fn song(&self) -> String {
        song::source(&self.doc.lock().unwrap().score, false)
    }

    /// Another score in place of this one, which is saved already
    fn show(&self, doc: &mut Doc, path: PathBuf, score: Score) -> Value {
        doc.path = path;
        doc.score = score;
        doc.undo.clear();
        doc.redo.clear();
        {
            let mut p = self.player.lock().unwrap();
            p.looping = None;
            p.from = 0.0;
            p.stop();
        }
        *self.trouble.lock().unwrap() = None;
        let _ = self.changed.send(());
        self.named(doc);
        self.see(doc, Done::default())
    }

    /// The score's file is another one now: for the window's title, and to open next time
    fn named(&self, doc: &Doc) {
        if let Some(window) = self.window.get() {
            window.named(&doc.path);
        }
    }

    /// A new score beside this one
    pub fn new_score(&self) -> Result<Value, String> {
        let mut doc = self.doc.lock().unwrap();
        let dir = doc.path.parent().unwrap_or(Path::new("")).to_path_buf();
        let name = |n| if n == 1 { format!("untitled.{KIND}") } else { format!("untitled-{n}.{KIND}") };
        let path = (1..).map(|n| dir.join(name(n))).find(|p| !p.exists()).expect("a name that's free");
        let score = Score::new();
        write(&path, &score)?;
        Ok(self.show(&mut doc, path, score))
    }

    pub fn open(&self, path: PathBuf) -> Result<Value, String> {
        let score = read(&path)?;
        Ok(self.show(&mut self.doc.lock().unwrap(), path, score))
    }

    /// Saves the score as another file, which is the one worked on from then on
    pub fn save_as(&self, path: PathBuf) -> Result<Value, String> {
        let path = with_kind(path, KIND)?;
        let mut doc = self.doc.lock().unwrap();
        let mut score = doc.score.clone();
        // It takes its file's name, if it hasn't one of its own
        if score.title == UNTITLED
            && let Some(name) = path.file_stem()
        {
            score.title = name.to_string_lossy().into_owned();
        }
        write(&path, &score)?;
        doc.score = score;
        doc.path = path;
        self.named(&doc);
        Ok(self.see(&doc, Done::default()))
    }

    /// Writes the score as a song
    pub fn export(&self, path: PathBuf) -> Result<Value, String> {
        let path = with_kind(path, "song")?;
        let name = path.display().to_string();
        std::fs::write(&path, self.song()).map_err(|e| format!("couldn't save {name}: {e}"))?;
        Ok(json!({ "ok": true, "saved": name }))
    }

    /// Asks for a file in the window, and does with it what was asked. Nothing, if none's chosen.
    pub fn ask(&self, what: Ask) -> Result<Value, String> {
        let window = self.window.get().ok_or("that needs the app's own window, not the browser")?;
        let (dir, name) = {
            let doc = self.doc.lock().unwrap();
            let dir = doc.path.parent().unwrap_or(Path::new("")).to_path_buf();
            // (A title can have what a file's name can't)
            let name: String = doc
                .score
                .title
                .chars()
                .map(|c| if "/\\:*?\"<>|".contains(c) || c.is_control() { '-' } else { c })
                .collect();
            (dir, name)
        };
        // (Not holding the score: the page still asks where it is while the dialog's up)
        let Some(path) = window.pick(what, &dir, &name) else { return Ok(json!({ "ok": true, "cancelled": true })) };
        match what {
            Ask::Open => self.open(path),
            Ask::SaveAs => self.save_as(path),
            Ask::Export => self.export(path),
        }
    }

    pub fn state(&self) -> Value {
        let trouble = self.trouble.lock().unwrap().clone();
        let p = self.player.lock().unwrap();
        let ticks = |c: f64| c * 4.0 * crate::score::QUARTER as f64;
        json!({ "tick": ticks(p.cycle()), "playing": p.playing,
            "loop": p.looping.map(|(a, b)| [ticks(a).round(), ticks(b).round()]), "trouble": trouble })
    }

    /// Sounds a note or chord on a stave's instrument, for a moment
    pub fn hear(self: &Arc<Self>, stave: usize, pitches: &[Pitch]) -> Result<(), String> {
        let notes: Vec<f64>;
        {
            let mut doc = self.doc.lock().unwrap();
            let s = doc.score.staves.get(stave).ok_or("there's no such stave")?;
            notes = pitches.iter().map(|p| (p.midi() + s.clef.sounds() - 60) as f64).collect();
            if doc.keys != s.instrument {
                let name = s.instrument.clone();
                let keys = music::keyboard_as(&song::for_keys(), self.sr, Some(&name)).map_err(|e| e.to_string())?;
                let old = std::mem::replace(&mut self.player.lock().unwrap().keys, keys);
                drop(old);
                doc.keys = name;
            }
        }
        let this = self.tried.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(keys) = &mut self.player.lock().unwrap().keys {
            keys.release(0);
            notes.iter().for_each(|n| keys.hold(0, *n, 0.8));
        }
        let app = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(350));
            if app.tried.load(Ordering::SeqCst) == this
                && let Some(keys) = &mut app.player.lock().unwrap().keys
            {
                keys.release(0);
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saved as another file, opened again, exported: nothing lost, and nothing else written over
    #[test]
    fn files() {
        let dir = std::env::temp_dir().join(format!("lambdastaff-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = App::new(dir.join("untitled.lstaff"), Score::new(), 48000.0).unwrap();
        // G sharp tied over a barline, and a triplet
        for e in [
            r#"{"op":"put","stave":0,"tick":336,"length":48,"triplet":false,"pitches":[{"step":4,"alter":1,"oct":4}]}"#,
            r#"{"op":"put","stave":1,"tick":0,"length":48,"triplet":true,"pitches":[{"step":5,"alter":-1,"oct":2}]}"#,
        ] {
            app.edit(serde_json::from_str(e).unwrap()).unwrap();
        }
        let id = app.doc.lock().unwrap().score.staves[0].events[0].id;
        app.edit(Edit::Tie { stave: 0, event: id, length: 96, triplet: false }).unwrap();
        // The extension's put on, and the title taken from the name
        app.save_as(dir.join("My tune")).unwrap();
        let saved = app.doc.lock().unwrap().score.clone();
        assert_eq!((saved.title.as_str(), read(&dir.join("My tune.lstaff")).unwrap() == saved), ("My tune", true));
        // Edits go to the new file, and the old one's as it was
        app.edit(Edit::Bars { bars: 12 }).unwrap();
        assert_eq!(read(&dir.join("My tune.lstaff")).unwrap().bars, 12);
        assert_eq!(read(&dir.join("untitled.lstaff")).unwrap().bars, 8);
        // New doesn't write over the untitled one there
        app.new_score().unwrap();
        assert!(dir.join("untitled-2.lstaff").exists());
        assert!(app.doc.lock().unwrap().score.staves[0].events.is_empty());
        app.open(dir.join("My tune.lstaff")).unwrap();
        assert_eq!(app.doc.lock().unwrap().score.staves, saved.staves);
        // Something that isn't a score leaves the one that's open
        std::fs::write(dir.join("bad.lstaff"), "{}").unwrap();
        assert!(app.open(dir.join("bad.lstaff")).is_err());
        assert_eq!(app.doc.lock().unwrap().score.title, "My tune");
        app.export(dir.join("tune.song")).unwrap();
        music::compile(&std::fs::read_to_string(dir.join("tune.song")).unwrap(), 48000.0).unwrap();
        // An extension that wasn't typed isn't a way round being asked
        assert!(app.export(dir.join("tune")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
