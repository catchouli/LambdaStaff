//! The score as a song in the sound engine's language: each stave's notes a `roll`, played by its
//! instrument

use std::fmt::Write;

use crate::score::{QUARTER, Score, Stave};

/// Instruments of this app's own, added to the engine's
const EXTRA: &str = include_str!("../instruments/extra.song");

/// How the first line of a song made here ends
pub const MADE_BY: &str = "written by LambdaStaff from the score";

/// Beats in one of the engine's bars, whatever the score's time signature: its time goes by these
const CYCLE: u32 = 4 * QUARTER;

/// Where a tick is in the engine's time
pub fn cycle(tick: u32) -> f64 {
    tick as f64 / CYCLE as f64
}

/// How loud a stave is heard: 0 if it's muted, or another's soloed and it's not
pub fn gain(score: &Score, stave: &Stave) -> f64 {
    let soloed = score.staves.iter().any(|s| s.solo);
    if stave.mute || (soloed && !stave.solo) { 0.0 } else { stave.volume }
}

/// The input that a stave's volume is, while it plays
pub fn gain_input(stave: &Stave) -> String {
    format!("gain:{}", stave.id)
}

/// Every instrument there is, the engine's and this app's: anything of a frequency and a gate
pub fn instruments() -> Vec<String> {
    let name = |l: &str| Some(l.strip_prefix("let ")?.split_once(" f g =")?.0.to_string());
    EXTRA.lines().chain(music::PRELUDE.lines()).filter_map(name).filter(|n| !n.contains(' ')).collect()
}

/// The engine's source with only an instrument's definitions, to try notes on
pub fn for_keys() -> String {
    format!("{EXTRA}\nlet main = 0\n")
}

fn number(x: f64) -> String {
    let s = format!("{x:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn note_name(midi: i32) -> String {
    // (Flats, as the language has no # in a bare name)
    let names = ["c", "db", "d", "eb", "e", "f", "gb", "g", "ab", "a", "bb", "b"];
    match midi.div_euclid(12) - 1 {
        oct @ 0..=9 => format!("{}{oct}", names[midi.rem_euclid(12) as usize]),
        _ => format!("({midi})"),
    }
}

/// A stave's name as one in the language: its letters, and its id so that no two are the same
fn binding(s: &Stave) -> String {
    let letters: String = s
        .name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .skip_while(|c| !c.is_ascii_alphabetic())
        .collect();
    let letters = if letters.is_empty() { "stave" } else { letters.trim_end_matches('_') };
    format!("{letters}_{}", s.id)
}

/// The song. `live`: to be played here, its volumes inputs that can be turned as it plays, with a
/// metronome; or else as it would be read or used elsewhere.
pub fn source(score: &Score, live: bool) -> String {
    let mut x = String::new();
    if !live {
        let _ = writeln!(x, "-- {}: {MADE_BY}\n", score.title.replace(['\n', '\r'], " "));
    }
    let _ = writeln!(x, "let bpm = {}", number(score.bpm));
    let used = score.used();
    if !live {
        let _ = writeln!(x, "let length = {}", number(cycle(used)));
    }
    // Played here, two bars of quiet after the end, for what's ringing
    let bars = if live { cycle(score.length()) + 2.0 } else { cycle(used) };
    let bars = format!("{bars}");
    let _ = writeln!(x, "\n{EXTRA}");
    let mut names = Vec::new();
    for s in &score.staves {
        let name = binding(s);
        // A voice for each note of the biggest chord, and as many again ringing on; plucked strings
        // take a lot of memory each, so no more of those than that
        let most = s.events.iter().map(|e| e.pitches.len()).max().unwrap_or(1);
        let string = s.instrument.starts_with("ebass");
        let voices = if string { (most + 1).min(8) } else { (2 * most).clamp(6, 24) };
        let _ = write!(x, "let {name} = poly {voices} {} (roll {bars} [", s.instrument);
        let mut first = true;
        for e in &s.events {
            for p in &e.pitches {
                let _ = write!(
                    x,
                    "{}[{}, {}, {}, 0.8]",
                    if first { "\n  " } else { ",\n  " },
                    number(e.start as f64 / QUARTER as f64),
                    number(e.length() as f64 / QUARTER as f64),
                    note_name(p.midi() + s.clef.sounds())
                );
                first = false;
            }
        }
        let gain = number(gain(score, s));
        let _ = match live {
            true => writeln!(x, " ]) |> amp (input \"{}\" {gain} |> glide 0.02)\n", gain_input(s)),
            false => writeln!(x, " ]) |> amp {gain}\n"),
        };
        names.push(name);
    }
    let mix = names.join(", ");
    let _ = writeln!(x, "let main = mix [{mix}] |> reverb 0.4 0.12 |> limit (db (-1))");
    x
}

/// A metronome of its own, to be played beside the song
pub fn metronome(score: &Score) -> String {
    let beat = 4 * QUARTER / score.beat_type;
    let clicks: Vec<String> = (0..score.beats)
        .map(|b| {
            let at = number((b * beat) as f64 / QUARTER as f64);
            let (note, vel) = if b == 0 { ("c7", 0.5) } else { ("g6", 0.3) };
            format!("[{at}, 0.1, {note}, {vel}]")
        })
        .collect();
    format!(
        "let bpm = {}\nlet main = play (\\f g -> sine f |> amp (perc 0.001 0.04 g)) (roll {} [{}]) |> amp (input \"on\" 0 |> glide 0.01)\n",
        number(score.bpm),
        cycle(score.bar()),
        clicks.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::score::tests::put;
    use crate::score::{Edit, Score};

    #[test]
    fn every_instrument_plays() {
        let all = instruments();
        for want in ["keys_kalimba", "keys_omnichord", "ebass_finger", "lead_soft", "epiano"] {
            assert!(all.iter().any(|i| i == want), "{want}");
        }
        for name in &all {
            let keys = music::keyboard_as(&for_keys(), 48000.0, Some(name));
            assert!(matches!(keys, Ok(Some(_))), "{name}: {:?}", keys.err());
        }
    }

    #[test]
    fn the_song_plays_what_is_written() {
        let mut s = Score::new();
        // A second in (100 bpm: a quarter is 0.6 s), in both staves
        put(&mut s, 0, 96, 96, false, "a4").unwrap();
        put(&mut s, 1, 96, 96, false, "a2").unwrap();
        for live in [true, false] {
            let mut song = music::compile(&source(&s, live), 48000.0).unwrap_or_else(|e| panic!("{e}"));
            let mut before = vec![0.0; 2 * 28000];
            let mut during = vec![0.0; 2 * 28000];
            song.fill(&mut before);
            song.fill(&mut during);
            let peak = |x: &[f32]| x.iter().fold(0.0f32, |a, b| a.max(b.abs()));
            assert!(peak(&before) < 1e-4 && peak(&during) > 0.02, "{} {}", peak(&before), peak(&during));
        }
        // Bass guitar music sounds an octave lower than it's written
        assert!(source(&s, false).contains("[1, 1, a1, 0.8]"));
        music::compile(&metronome(&s), 48000.0).unwrap();
    }

    #[test]
    fn soloing_and_odd_names() {
        let mut s = Score::new();
        s.staves[1].solo = true;
        assert_eq!((gain(&s, &s.staves[0]), gain(&s, &s.staves[1])), (0.0, 0.8));
        for name in ["", "7 strings", "λ", "let", "Lead"] {
            s.edit(Edit::SetStave { stave: 0, name: Some(name.into()), instrument: None, clef: None }).unwrap();
            music::compile(&source(&s, true), 48000.0).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
}
