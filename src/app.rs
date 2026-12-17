//! The score being worked on: edits with undo, saving, and keeping what's heard up with it

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::player::{Pair, Player};
use crate::score::{Done, Edit, Pitch, Score};
use crate::{notate, song};

/// How many edits back it goes
const UNDOS: usize = 500;

struct Doc {
    score: Score,
    undo: Vec<Score>,
    redo: Vec<Score>,
    click: bool,
    /// The instrument on the keys, to hear notes as they're entered
    keys: String,
}

pub struct App {
    path: PathBuf,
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

impl App {
    pub fn new(path: PathBuf, score: Score, sr: f32) -> Result<Arc<App>, String> {
        let mut player = Player::new(pair(&score, sr)?);
        player.end = song::cycle(score.used());
        let (changed, changes) = std::sync::mpsc::channel();
        let app = Arc::new(App {
            path,
            doc: Mutex::new(Doc { score, undo: Vec::new(), redo: Vec::new(), click: false, keys: String::new() }),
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

    /// Saved beside itself first, so a crash half way can't lose what was there
    fn save(&self, score: &Score) {
        let write = || {
            let part = self.path.with_extension("lstaff.part");
            std::fs::write(&part, serde_json::to_string(score).map_err(std::io::Error::other)?)?;
            std::fs::rename(&part, &self.path)
        };
        if let Err(e) = write() {
            *self.trouble.lock().unwrap() = Some(format!("couldn't save: {e}"));
        }
    }

    /// Everything the page draws from
    fn see(&self, doc: &Doc, done: Done) -> Value {
        let (mei, items) = notate::mei(&doc.score);
        json!({
            "ok": true, "score": doc.score, "mei": mei, "items": items, "bar": doc.score.bar(),
            "used": doc.score.used(), "done": done, "undo": !doc.undo.is_empty(), "redo": !doc.redo.is_empty(),
            "click": doc.click, "file": self.path.display().to_string(),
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
            self.save(&doc.score);
            let _ = self.changed.send(());
        }
        Ok(self.see(&doc, done))
    }

    pub fn undo(&self, back: bool) -> Value {
        let mut doc = self.doc.lock().unwrap();
        let Doc { score, undo, redo, .. } = &mut *doc;
        let (from, to) = if back { (undo, redo) } else { (redo, undo) };
        if let Some(mut s) = from.pop() {
            // The mix isn't undone
            for stave in &mut s.staves {
                if let Some(now) = score.staves.iter().find(|n| n.id == stave.id) {
                    (stave.volume, stave.mute, stave.solo) = (now.volume, now.mute, now.solo);
                }
            }
            to.push(std::mem::replace(score, s));
            self.save(score);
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
        self.save(&doc.score);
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

    /// Writes the song beside the score, over one written before but not over anyone else's
    pub fn save_song(&self) -> Result<String, String> {
        let path = self.path.with_extension("song");
        let name = path.display().to_string();
        match std::fs::read_to_string(&path) {
            Ok(text) if !text.lines().next().is_some_and(|l| l.ends_with(song::MADE_BY)) => {
                return Err(format!("{name} is already there, and wasn't made here: it's been left alone"));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{name}: {e}")),
            _ => {}
        }
        std::fs::write(&path, self.song()).map_err(|e| format!("couldn't save {name}: {e}"))?;
        Ok(name)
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
