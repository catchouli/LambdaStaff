//! Songs written in a small functional language, played by their own synthesiser, so that whatever's
//! playing them (an editor, a game) can steer them as they play
//!
//! ```text
//! let bpm = 112
//! let main = play pluck (arp "up" "<Dm Am Bb Gm>" |> fast 2) |> reverb 0.6 0.3
//! ```
//!
//! `compile` turns a song's source into a `Song`; `Song::fill` makes its samples. The app
//! calls `fill` from its audio thread, and `set_input` from anywhere it
//! holds the song. It needs nothing but the standard library.

pub mod dsp;
pub mod engine;
pub mod eval;
pub mod harmony;
pub mod mini;
pub mod pattern;
pub mod syntax;
pub mod voicing;

pub use engine::{Song, Tap};
pub use harmony::{Harmony, Tune};
pub use syntax::{Error, Pos};

use std::rc::Rc;

use eval::{Interp, Value};

/// The prelude: instruments, drums and helpers written in the language itself
pub const PRELUDE: &str = include_str!("prelude.song");
pub const PRELUDE_SRC: u8 = 1;

/// Where an error in what `keyboard` adds to a song would be (it's reported at `keyboard`)
const KEYBOARD_SRC: u8 = 2;
/// Notes the keyboard can sound at once
pub const KEYBOARD_VOICES: usize = 16;

/// A song from its source, at a sample rate
pub fn compile(src: &str, sample_rate: f32) -> Result<Song, Error> {
    on_own_stack(|| build(syntax::parse(src, 0)?, sample_rate))
}

/// The stack songs are compiled on: room for the deepest the limits let a song go
/// (`eval::MAX_DEPTH`, `syntax::MAX_NESTING` ...), with plenty to spare. It's only reserved;
/// what isn't used is never touched.
const COMPILE_STACK: usize = 256 << 20;

/// Runs `f` on a thread of its own with a stack of `COMPILE_STACK`, so how deep a song can go
/// doesn't depend on who's compiling it (a game's main thread on Windows has 1 MB, a Rust
/// thread 2 MB). A panic in there (there shouldn't be one) is an error, not a crash.
fn on_own_stack<T: Send>(f: impl FnOnce() -> Result<T, Error> + Send) -> Result<T, Error> {
    // (No threads on the web: there, it's the stack it's given)
    if cfg!(target_family = "wasm") {
        return f();
    }
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().name("song compiler".into()).stack_size(COMPILE_STACK);
        match thread.spawn_scoped(scope, f) {
            Ok(handle) => handle
                .join()
                .unwrap_or_else(|_| Err(Error::new(Pos::default(), "compiling the song went wrong (a bug)"))),
            Err(e) => Err(Error::new(Pos::default(), format!("couldn't start a thread to compile the song on: {e}"))),
        }
    })
}

/// A song's `keyboard` instrument (`let keyboard = epiano`), to be played by hand: a song of
/// its own, everything as the song has it but its `main`, which is that instrument as a live
/// sound named "keyboard", written at c4 (MIDI 60), so a note is `hold`ed `note - 60`
/// semitones from it. None if the song hasn't a `keyboard`.
pub fn keyboard(src: &str, sample_rate: f32) -> Result<Option<Song>, Error> {
    keyboard_as(src, sample_rate, None)
}

/// As `keyboard`, but playing `instrument` (a name, the prelude's or the song's) in place of
/// the song's own `keyboard`, if it's given: to try an instrument out
pub fn keyboard_as(src: &str, sample_rate: f32, instrument: Option<&str>) -> Result<Option<Song>, Error> {
    on_own_stack(|| keyboard_in(src, sample_rate, instrument))
}

fn keyboard_in(src: &str, sample_rate: f32, instrument: Option<&str>) -> Result<Option<Song>, Error> {
    let mut song = syntax::parse(src, 0)?;
    let played = instrument.unwrap_or("keyboard");
    let pos = match song.iter().find(|b| b.name == played) {
        Some(b) => b.pos,
        None if instrument.is_some() => Pos::default(),
        None => return Ok(None),
    };
    song.retain(|b| b.name != "main");
    let main = format!("let main = live \"keyboard\" {KEYBOARD_VOICES} ({played}) \"c4\"");
    song.extend(syntax::parse(&main, KEYBOARD_SRC)?);
    build(song, sample_rate).map(Some).map_err(|mut e| {
        if e.pos.src == KEYBOARD_SRC {
            e.pos = pos;
            e.msg = format!("`{played}` should be an instrument (a function of frequency and gate): {}", e.msg);
        }
        e
    })
}

/// Mini-notation, in brief (the bullets of its module's docs)
pub fn mini_notation_doc() -> String {
    let src = include_str!("mini.rs");
    let lines = src.lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").trim());
    lines.skip(2).collect::<Vec<_>>().join("\n")
}

fn build(song: Vec<syntax::Binding>, sample_rate: f32) -> Result<Song, Error> {
    let prelude = syntax::parse(PRELUDE, PRELUDE_SRC)?;
    let names: Vec<(String, Pos)> = song.iter().map(|b| (b.name.clone(), b.pos)).collect();
    let mut it = Interp::new(prelude, song, sample_rate)?;
    if !names.iter().any(|(n, _)| n == "main") {
        return Err(Error::new(Pos::default(), "a song needs a `let main = ...`: what it plays"));
    }
    let main_pos = names.iter().find(|(n, _)| n == "main").unwrap().1;
    let bpm = match it.global("bpm", main_pos)? {
        Value::Num(n) if n > 0.0 && n < 1000.0 => n,
        _ => return Err(Error::new(main_pos, "`bpm` should be a number of beats a minute")),
    };
    let main = match it.global("main", main_pos)? {
        Value::Sig(s) => s,
        Value::Num(n) if (n as f32).is_finite() => {
            Rc::new(eval::SigDesc { spec: dsp::Spec::Const(n as f32), inputs: Vec::new(), pos: main_pos, depth: 1 })
        }
        _ => return Err(Error::new(main_pos, "`main` should be a signal (the song's sound)")),
    };
    let length = match names.iter().any(|(n, _)| n == "length") {
        false => None,
        true => match it.global("length", main_pos)? {
            Value::Num(n) if n > 0.0 => Some(n),
            _ => return Err(Error::new(main_pos, "`length` should be a number of bars")),
        },
    };
    // A pattern too busy to play as it's written (it would play with notes missing) is
    // refused, if it shows in its first bars
    for track in it.tracks.iter().filter(|t| t.live.is_none()) {
        for bar in 0..(length.unwrap_or(16.0).ceil() as usize).min(64) {
            let span = pattern::Span::new(bar as f64, bar as f64 + 1.0);
            if track.pattern.query_within(span, pattern::MAX_WORK).1 {
                let most = pattern::MAX_WORK;
                return Err(Error::new(
                    main_pos,
                    format!("a pattern's too busy: bar {} takes it more than {most} steps", bar + 1),
                ));
            }
        }
    }
    // The song's own top-level signals, for meters and scopes
    let taps = names
        .iter()
        .filter_map(|(n, pos)| match it.cached(n) {
            Some(Value::Sig(s)) => Some((n.clone(), *pos, s.clone())),
            _ => None,
        })
        .collect();
    let mut song = Song::new(
        &main,
        taps,
        std::mem::take(&mut it.tracks),
        it.controls,
        std::mem::take(&mut it.inputs),
        bpm,
        sample_rate,
    );
    song.length = length;
    // The chords sounds can follow: `let harmony = chords`
    if names.iter().any(|(n, _)| n == "harmony") {
        let value = it.global("harmony", main_pos)?;
        let pattern = eval::pat(&value, main_pos)?;
        song.set_harmony(Harmony::from_pattern(&pattern, length.unwrap_or(32.0)));
    }
    Ok(song)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pulse's width can move, and a saw starts somewhere new each note
    #[test]
    fn pulse_width_moves_and_notes_differ() {
        let fixed = render("let main = pulse 0.5 110", 1.0);
        let moving = render("let main = pulse (0.1 + 0.8 * lfo 2) 110", 1.0);
        assert!(fixed.iter().zip(&moving).any(|(a, b)| (a - b).abs() > 0.1));
        let notes =
            render("let bpm = 120\nlet tone f g = saw f * adsr 0 0 1 0 g\nlet main = poly 1 tone \"c4 c4\"", 2.0);
        let (first, second) = (&notes[200..2000], &notes[96200..98000]);
        assert!(first.iter().zip(second).any(|(a, b)| (a - b).abs() > 0.05), "the same every note");
    }

    /// A top-level LFO belongs to no voice, even if an instrument's the first to use it: it
    /// doesn't restart with that voice's notes
    #[test]
    fn a_top_level_lfo_keeps_going_through_notes() {
        let out = render("let swell = lfo 0.25\nlet tone f g = sine f * swell\nlet main = poly 1 tone \"c4*8\"", 3.0);
        let peak = out.iter().fold(0.0f32, |a, x| a.max(x.abs()));
        assert!(peak > 0.5, "peak {peak}");
    }

    /// A song's `keyboard` plays apart from its `main`, and each held note is let go of alone
    #[test]
    fn keyboard_notes_are_held_and_let_go_of_one_by_one() {
        let src = "let tone f g = sine f * adsr 0 0 1 0.01 g\nlet keyboard = tone\nlet main = 0";
        let mut keys = keyboard(src, 48000.0).unwrap().expect("a keyboard");
        let mut out = vec![0.0; 4800 * 2];
        keys.fill(&mut out);
        assert!(rms(&out) < 1e-6, "sounds before a key's down");
        keys.hold(0, -12.0, 1.0);
        keys.hold(0, -5.0, 1.0);
        keys.fill(&mut out);
        let both = rms(&out[2400..]);
        keys.release_note(0, -12.0);
        keys.fill(&mut out);
        keys.fill(&mut out);
        let one = rms(&out);
        assert!(one > 0.3 && one < both, "both {both}, one {one}");
        keys.release_note(0, -5.0);
        keys.fill(&mut out);
        keys.fill(&mut out);
        assert!(rms(&out) < 1e-4, "still sounding: {}", rms(&out));
    }

    #[test]
    fn no_keyboard_or_a_wrong_one() {
        assert!(keyboard("let main = 0", 48000.0).unwrap().is_none());
        let e = keyboard("let main = 0\nlet keyboard = 3", 48000.0).err().expect("an error");
        assert_eq!((e.pos.src, e.pos.line), (0, 2), "{e}");
    }

    fn render(src: &str, seconds: f32) -> Vec<f32> {
        let mut song = compile(src, 48000.0).unwrap_or_else(|e| panic!("{e}"));
        let mut out = vec![0.0; (seconds * 48000.0) as usize * 2];
        song.fill(&mut out);
        out
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// `shape`: an envelope on top of an instrument: a slower attack, and a release longer than
    /// the instrument's own (its gate kept up by `linger`), velocity counted once; its voices
    /// still sleep once it's over, and a note on a voice still lingering starts afresh
    #[test]
    fn shape_puts_an_envelope_on_top() {
        // 120 bpm: a note from 0 for a beat (0.5 s), a sine with a 10 ms release of its own
        let tone = "let bpm = 120\nlet tone f g = sine f * adsr 0 0 1 0.01 g\n";
        let song = |inst: &str, vel: f32| format!("{tone}let main = play ({inst}) (roll 4 [[0, 1, a4, {vel}]])");
        // RMS over 10 ms from t seconds
        let at = |x: &[f32], t: f32| {
            let i = (t * 48000.0) as usize * 2;
            rms(&x[i..i + 960])
        };
        let full = 1.0 / 2f32.sqrt();
        // `linger` itself: the gate (its velocity) kept up 0.25 s past the note's end, then down
        let gate =
            render("let bpm = 120\nlet g f g = linger 0.25 g\nlet main = play g (roll 4 [[0, 1, a4, 0.6]])", 1.0);
        assert!([0.1, 0.55, 0.7].iter().all(|t| (at(&gate, *t) - 0.6).abs() < 1e-4), "{}", at(&gate, 0.7));
        assert!(at(&gate, 0.76) < 1e-6);
        let plain = render(&song("tone", 1.0), 2.0);
        let shaped = render(&song("shape 0.2 0 1 1 tone", 1.0), 2.0);
        // The attack: plain, full at once; shaped, rising over 0.2 s (about half way at 0.1 s)
        assert!((at(&plain, 0.05) - full).abs() < 0.01);
        assert!((at(&shaped, 0.1) / full - 0.525).abs() < 0.05, "{}", at(&shaped, 0.1));
        assert!((at(&shaped, 0.3) - full).abs() < 0.01);
        // The release: plain, gone 0.1 s after the note's end; shaped, falling to 1 % over a
        // second (a third left after 0.25 s, a tenth after 0.5 s), and silent once it has
        assert!(at(&plain, 0.6) < 1e-4);
        assert!((at(&shaped, 0.75) / full - 0.317).abs() < 0.03, "{}", at(&shaped, 0.75));
        assert!((at(&shaped, 1.0) / full - 0.1).abs() < 0.015, "{}", at(&shaped, 1.0));
        assert!(at(&shaped, 1.6) < 1e-4);
        // Velocity once, not twice (the instrument's own)
        let soft = render(&song("shape 0.2 0 1 1 tone", 0.5), 1.0);
        assert!((at(&soft, 0.3) / full - 0.5).abs() < 0.01, "{}", at(&soft, 0.3));
        // Its voice sleeps once it's over
        let mut s = compile(&song("shape 0.2 0 1 1 tone", 1.0), 48000.0).unwrap();
        let mut out = vec![0.0; 48000 * 2];
        s.fill(&mut out);
        assert_eq!(s.voices_awake().0, 1);
        s.fill(&mut out);
        assert_eq!(s.voices_awake().0, 0);
        // One voice, a percussive tone, two notes in a row: the second strikes again, though
        // the first's gate still lingers
        let src = "let bpm = 120\nlet hit f g = sine f * perc 0 0.05 g\nlet main = poly 1 (shape 0 0 1 1 hit) (roll 4 [[0, 1, a4, 1], [1, 1, a4, 1]])";
        let two = render(src, 1.0);
        assert!(at(&two, 0.45) < 0.01 && at(&two, 0.5) > 0.3, "{} {}", at(&two, 0.45), at(&two, 0.5));
    }

    /// `roll` plays its notes where it says, in beats, with notes by name, string or number
    #[test]
    fn a_roll_plays_at_exact_beats() {
        // 120 bpm: a beat is half a second. A note on beat 2 (from 1) for a beat, of a 1-bar roll
        let src = "let tone f g = sine f * adsr 0 0 1 0.01 g\nlet main = play tone (roll 1 [[1, 1, a4, 1]])";
        let out = render(src, 4.0);
        let at = |s: f32| rms(&out[(s * 96000.0) as usize..((s + 0.4) * 96000.0) as usize]);
        assert!(at(0.05) < 1e-3, "before: {}", at(0.05));
        assert!(at(0.55) > 0.5, "during: {}", at(0.55));
        assert!(at(1.1) < 1e-3, "after: {}", at(1.1));
        assert!(at(2.55) > 0.5, "next pass: {}", at(2.55));
        for ok in ["[[0, 1, \"f#5\", 0.5], [2, 1, 60]]", "[[0, 4, \"Dm\", 1], [0.5, 0.25, eb3, 0.2]]", "[]"] {
            compile(&format!("let main = play (\\f g -> sine f * g) (roll 2 {ok})"), 48000.0)
                .unwrap_or_else(|e| panic!("{ok}: {e}"));
        }
        for bad in ["[[0, 1]]", "[[-1, 1, a4, 1]]", "[[0, 0, a4, 1]]", "[[0, 1, a4, 2]]", "[[0, 1, \"q\", 1]]", "[1]"] {
            assert!(
                compile(&format!("let main = play (\\f g -> sine f * g) (roll 2 {bad})"), 48000.0).is_err(),
                "{bad}"
            );
        }
        // A note's name is a number only when nothing's called that
        assert!(compile("let a4 = 3\nlet main = hz a4 + 0", 48000.0).is_ok());
        let e = compile("let main = sine h4", 48000.0).err().expect("no h4");
        assert!(e.msg.contains("nothing is called"), "{e}");
    }

    #[test]
    fn a_sine_plays() {
        let out = render("let main = sine 440 |> amp 0.5", 0.1);
        assert!((rms(&out) - 0.5 / 2f32.sqrt()).abs() < 0.01);
    }

    #[test]
    fn notes_start_and_stop() {
        // One note in the first half of each bar (bar is 2 s at 120 bpm)
        let out = render("let main = play (\\f g -> sine f * adsr 0 0 1 0.01 g) \"a4 ~\"", 2.0);
        let first = &out[(0.2 * 96000.0) as usize..(0.8 * 96000.0) as usize];
        let second = &out[(1.2 * 96000.0) as usize..(1.8 * 96000.0) as usize];
        assert!(rms(first) > 0.5, "{}", rms(first));
        assert!(rms(second) < 0.001, "{}", rms(second));
    }

    /// Sleeping voices once they're silent doesn't change how loud anything is
    #[test]
    fn sleeping_voices_sound_the_same() {
        for src in [
            "let main = play pluck (arp \"updown\" \"<Dm'4 Am'4>\" |> fast 4)",
            "let main = play pad \"<Dm Am>\"",
            "let main = poly 4 hat \"[~ x]*4\"",
        ] {
            let mut a = compile(src, 48000.0).unwrap();
            let mut b = compile(src, 48000.0).unwrap();
            b.sleep_voices = false;
            let mut x = vec![0.0; 48000 * 2 * 6];
            let mut y = x.clone();
            a.fill(&mut x);
            b.fill(&mut y);
            // Sample for sample they can differ (a filter's memory, the noise), but not in loudness
            for (i, (p, q)) in x.chunks(960).zip(y.chunks(960)).enumerate() {
                let (rp, rq) = (rms(p), rms(q));
                assert!(
                    (rp - rq).abs() < 0.1 * rp.max(rq) + 1e-3,
                    "{src}: {rp} against {rq} at {} s",
                    i as f32 / 100.0
                );
            }
        }
    }

    /// RMS of the last half second of `seconds` of a song
    fn settled(src: &str, seconds: f32) -> f32 {
        let out = render(src, seconds);
        rms(&out[out.len() - 48000..])
    }

    fn db(x: f32) -> f32 {
        20.0 * x.log10()
    }

    #[test]
    fn filters_and_eq() {
        let sine = 1.0 / 2f32.sqrt();
        // A ladder at 500 Hz: 100 Hz through (quietly: loud, it saturates), 5 kHz down by far
        // more than 40 dB
        assert!((db(settled("let main = sine 100 * 0.1 |> ladder 500 0", 1.0) / (0.1 * sine))).abs() < 1.0);
        assert!(db(settled("let main = sine 5000 |> ladder 500 0", 1.0) / sine) < -40.0);
        // A peak of 6 dB at 1 kHz: 6 dB up there, nothing much an octave and a half away (quiet
        // sines, so the boosts don't clip)
        let q = 0.25 * sine;
        assert!((db(settled("let main = sine 1000 * 0.25 |> peak 1000 6 1", 1.0) / q) - 6.0).abs() < 0.3);
        assert!(db(settled("let main = sine 100 * 0.25 |> peak 1000 6 1", 1.0) / q).abs() < 0.5);
        assert!((db(settled("let main = sine 60 * 0.25 |> lowshelf 200 (-12)", 1.0) / q) + 12.0).abs() < 1.0);
        assert!((db(settled("let main = sine 8000 * 0.25 |> highshelf 2000 4", 1.0) / q) - 4.0).abs() < 0.5);
    }

    #[test]
    fn dynamics() {
        // Full scale, 20 dB over a 4:1 threshold: 15 dB down (from a peak of 1)
        let peak = settled("let main = sine 200 |> compress (-20) 4", 1.0) * 2f32.sqrt();
        assert!((db(peak) + 15.0).abs() < 1.0, "{}", db(peak));
        // Following a sine's level
        let level = settled("let main = sine 200 * 0.5 |> follow 0.01 0.2", 1.0);
        assert!((level - 0.5).abs() < 0.05, "{level}");
    }

    #[test]
    fn glide_and_fm() {
        // Most of the way in the glide's time (after the input's own 20 ms smoothing)
        let mut song = compile("let main = input \"x\" 0 |> glide 0.1", 48000.0).unwrap();
        let mut out = vec![0.0; 9600];
        song.fill(&mut out);
        song.set_input("x", 1.0);
        let mut out = vec![0.0; 2 * 4800 + 2 * 2400];
        song.fill(&mut out);
        let at = out[out.len() - 2];
        assert!((0.95..=0.999).contains(&at), "{at}");
        // Phase modulation by nothing is a sine; by something, still in bounds
        let plain = settled("let main = pm 0 440", 1.0);
        assert!((plain - 1.0 / 2f32.sqrt()).abs() < 0.01);
        let out = render("let main = pm (sine 880 * 3) 440", 0.5);
        assert!(out.iter().all(|s| s.abs() <= 1.0 && s.is_finite()));
    }

    /// An input changed mid-bar takes effect at the next bar (2 s at 120 bpm), not before
    #[test]
    fn quantized_inputs_wait_for_the_bar() {
        let mut song = compile("let main = sine 440 * (input \"on\" 0 |> quantize 1)", 48000.0).unwrap();
        let mut out = vec![0.0; 48000 * 2 / 2];
        song.fill(&mut out); // to 0.5 s
        song.set_input("on", 1.0);
        let mut before = vec![0.0; 48000 * 2 * 3 / 2 - 2000];
        song.fill(&mut before); // to just short of 2 s
        assert!(rms(&before) < 1e-4);
        let mut after = vec![0.0; 48000];
        song.fill(&mut after);
        assert!(rms(&after[4000..]) > 0.6);
        // And the song's clock, in bars
        let out = render("let main = cycle * 0.1", 4.0);
        assert!((out[out.len() - 2] - 0.2).abs() < 0.001);
    }

    /// Jumping into the middle of a held note (as a reload does) starts it there
    #[test]
    fn a_seek_lands_in_held_notes() {
        let mut song = compile("let main = play (\\f g -> sine f * adsr 0 0 1 0.01 g) \"a4\"", 48000.0).unwrap();
        song.seek(48000); // halfway through the bar's note
        let mut out = vec![0.0; 9600];
        song.fill(&mut out);
        assert!(rms(&out[2000..]) > 0.6, "{}", rms(&out[2000..]));
    }

    #[test]
    fn a_seek_lets_go_of_notes_sounding() {
        let mut song = compile("let main = play (\\f g -> sine f * adsr 0 0 1 0.01 g) \"a4 ~\"", 48000.0).unwrap();
        let mut out = vec![0.0; 24000];
        song.fill(&mut out); // a quarter of a second into the note
        assert!(rms(&out[4000..]) > 0.6);
        song.seek(song.sample_at(0.6)); // into the rest
        song.fill(&mut out);
        assert!(rms(&out[4000..]) < 1e-3, "{}", rms(&out[4000..]));
        song.seek(song.sample_at(1.0)); // the next bar's note
        song.fill(&mut out);
        assert!(rms(&out[4000..]) > 0.6);
    }

    /// Played faster, its bars go by faster (and its notes with them); a rate set midway carries on
    /// from where the song is, with no jump
    #[test]
    fn a_rate_plays_it_faster_or_slower() {
        // (120 bpm: a bar every 2 s; at 48 kHz, a bar is 96000 samples as written)
        let mut song = compile("let main = play (\\f g -> sine f * adsr 0 0 1 0.01 g) \"a4 ~\"", 48000.0).unwrap();
        song.set_rate(2.0);
        let mut out = vec![0.0; 48000]; // (stereo: half a second)
        song.fill(&mut out); // half a second at twice the speed: half a bar
        assert!((song.cycle() - 0.5).abs() < 0.01, "{}", song.cycle());
        song.fill(&mut out); // into the rest (bars' second halves)
        assert!(rms(&out[24000..]) < 1e-3, "the note's let go of in time with the rate: {}", rms(&out[24000..]));
        song.set_rate(0.5);
        let before = song.cycle();
        song.fill(&mut out); // half a second at half speed: an eighth of a bar
        assert!((song.cycle() - before - 0.125).abs() < 0.01, "{} {}", before, song.cycle());
        assert_eq!(song.rate(), 0.5);
        // By bar, whatever the rate
        song.seek_cycle(3.0);
        assert!((song.cycle() - 3.0).abs() < 0.01, "{}", song.cycle());
        song.fill(&mut out);
        assert!(rms(&out[4000..]) > 0.6, "landed in the fourth bar's note");
        assert_eq!(song.rate(), 0.5, "a seek keeps the rate");
    }

    #[test]
    fn a_song_can_say_its_length() {
        assert_eq!(compile("let main = 0", 48000.0).unwrap().length, None);
        assert_eq!(compile("let length = 32\nlet main = 0", 48000.0).unwrap().length, Some(32.0));
    }

    #[test]
    fn inputs_steer() {
        let mut song = compile("let main = sine 440 * input \"level\" 0", 48000.0).unwrap();
        let mut out = vec![0.0; 9600];
        song.fill(&mut out);
        assert!(rms(&out) < 1e-4);
        assert!(song.set_input("level", 1.0));
        song.fill(&mut out);
        song.fill(&mut out);
        assert!(rms(&out) > 0.6);
    }

    #[test]
    fn errors_say_where() {
        let e = compile("let main = saw 220 |> lowpas 800 0.2", 48000.0).err().unwrap();
        assert_eq!((e.pos.line, e.pos.col), (1, 23));
        assert!(e.msg.contains("lowpas"));
        let e = compile("let main = saw \"c4\"", 48000.0).err().unwrap();
        assert!(e.msg.contains("signal"), "{}", e.msg);
    }

    /// Every patch in the library plays, at a sensible level
    #[test]
    fn the_patches_all_play() {
        let names: Vec<&str> = PRELUDE
            .lines()
            .filter_map(|l| l.strip_prefix("let ")?.strip_suffix(" f g =")?.split(' ').next())
            .filter(|n| ["pad_", "lead_", "ebass_", "pluckbass_", "synbass_"].iter().any(|p| n.starts_with(p)))
            .collect();
        assert!(names.len() >= 30, "{names:?}");
        for name in names {
            let out = render(&format!("let main = poly 2 {name} \"a2 e3\""), 2.0);
            let r = rms(&out);
            assert!(r > 0.001 && r < 0.5, "{name}: rms {r}");
            assert!(out.iter().all(|s| s.is_finite() && s.abs() < 1.5), "{name}");
        }
    }

    #[test]
    fn the_prelude_instruments_all_play() {
        for inst in [
            "pluck", "pad", "bass", "lead", "bell", "kick", "snare", "hat", "openhat", "clap", "fmbell", "epiano",
            "moog", "slide",
        ] {
            let out = render(&format!("let main = play {inst} \"c4 e4 g4 c5\""), 2.0);
            let r = rms(&out);
            assert!(r > 0.005 && r < 0.9, "{inst}: rms {r}");
            assert!(out.iter().all(|s| s.is_finite()), "{inst}");
        }
    }
}
