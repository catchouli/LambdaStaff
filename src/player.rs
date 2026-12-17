//! What's heard: the score's song with a transport (play, jump, loop), the metronome, and notes
//! played by hand as they're entered. The audio thread fills from it.

use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use music::Song;

/// Samples to crossfade over when the score's changed
const FADE: usize = 2400;
/// Seconds to fade over when stopping, starting or jumping, so none of them clicks
const DUCK: f32 = 0.006;

/// A song and its metronome, kept in step
pub struct Pair {
    pub song: Song,
    pub click: Song,
}

impl Pair {
    fn seek(&mut self, cycle: f64) {
        let at = self.song.sample_at(cycle);
        self.song.seek(at);
        self.click.seek(at);
    }
}

/// Where things are in it is in the engine's cycles (song.rs's `cycle`)
pub struct Player {
    pair: Pair,
    old: Option<(Pair, usize)>,
    /// Where songs done with go to be dropped, off the audio thread
    done_with: SyncSender<Pair>,
    scratch: Vec<f32>,
    pub playing: bool,
    /// Where to jump to, once faded out
    seek_to: Option<f64>,
    pub looping: Option<(f64, f64)>,
    /// Where it stops by itself, and where it goes back to when it's stopped
    pub end: f64,
    pub from: f64,
    gain: f32,
    /// An instrument played by hand, heard whether the song's playing or not
    pub keys: Option<Song>,
}

impl Player {
    pub fn new(pair: Pair) -> Player {
        let (done_with, dropping) = std::sync::mpsc::sync_channel::<Pair>(8);
        std::thread::spawn(move || dropping.into_iter().for_each(drop));
        Player {
            pair,
            old: None,
            done_with,
            scratch: Vec::new(),
            playing: false,
            seek_to: None,
            looping: None,
            end: f64::MAX,
            from: 0.0,
            gain: 0.0,
            keys: None,
        }
    }

    /// Where it is, or is about to jump to
    pub fn cycle(&self) -> f64 {
        self.seek_to.unwrap_or(self.pair.song.cycle())
    }

    pub fn play(&mut self, from: f64) {
        self.from = from;
        self.seek_to = Some(from);
        self.playing = true;
    }

    pub fn stop(&mut self) {
        self.playing = false;
        self.seek_to = Some(self.from);
    }

    pub fn set_gain(&mut self, input: &str, gain: f64) {
        self.pair.song.set_input(input, gain as f32);
    }

    pub fn set_click(&mut self, on: bool) {
        self.pair.click.set_input("on", if on { 1.0 } else { 0.0 });
    }

    /// Plays `new` from where the one now is, crossfading. Gives back one to drop, which mustn't be
    /// with the player held.
    pub fn swap(&mut self, mut new: Pair) -> Option<Pair> {
        new.seek(self.pair.song.cycle());
        let old = std::mem::replace(&mut self.pair, new);
        self.old.replace((old, FADE)).map(|(p, _)| p)
    }

    pub fn fill(&mut self, out: &mut [f32]) {
        self.fill_song(out);
        if let Some(keys) = &mut self.keys {
            self.scratch.resize(out.len(), 0.0);
            keys.fill(&mut self.scratch);
            for (o, k) in out.iter_mut().zip(&self.scratch) {
                *o = (*o + k).clamp(-1.0, 1.0);
            }
        }
    }

    fn fill_song(&mut self, out: &mut [f32]) {
        let step = 1.0 / (DUCK * self.pair.song.sample_rate());
        let mut done = 0;
        while done < out.len() {
            let rest = &mut out[done..];
            // Faded out: the jump's made, and stopped, it stays silent and still
            if self.gain == 0.0 {
                if let Some(to) = self.seek_to.take() {
                    self.pair.seek(to);
                    self.retire_old();
                }
                if !self.playing {
                    rest.fill(0.0);
                    return;
                }
            }
            let mut frames = rest.len() / 2;
            let at = self.pair.song.position();
            if let Some((from, to)) = self.looping.filter(|(a, b)| b > a) {
                let to = self.pair.song.sample_at(to);
                if at >= to {
                    self.pair.seek(from);
                    continue;
                }
                frames = frames.min((to - at) as usize);
            } else if self.playing && self.pair.song.cycle() >= self.end {
                self.stop();
            }
            let target = if self.playing && self.seek_to.is_none() { 1.0 } else { 0.0 };
            if target == 0.0 {
                // Only as far as silence, to jump or stop there
                frames = frames.min((self.gain / step).ceil().max(1.0) as usize);
            }
            let part = &mut rest[..frames * 2];
            self.mix(part);
            if self.gain != 1.0 || target != 1.0 {
                for frame in part.as_chunks_mut::<2>().0 {
                    self.gain =
                        if target > self.gain { (self.gain + step).min(1.0) } else { (self.gain - step).max(0.0) };
                    frame[0] *= self.gain;
                    frame[1] *= self.gain;
                }
            }
            done += frames * 2;
        }
    }

    fn mix(&mut self, out: &mut [f32]) {
        let fill = |pair: &mut Pair, scratch: &mut [f32], out: &mut [f32], from: f32, to: f32| {
            let frames = (out.len() / 2).max(1) as f32;
            for song in [&mut pair.song, &mut pair.click] {
                song.fill(scratch);
                for (i, (o, s)) in out.iter_mut().zip(scratch.iter()).enumerate() {
                    *o += s * (from + (to - from) * (i / 2) as f32 / frames);
                }
            }
        };
        self.scratch.resize(out.len(), 0.0);
        out.fill(0.0);
        let before = self.old.as_ref().map_or(0.0, |(_, left)| *left as f32 / FADE as f32);
        let after = (before - out.len() as f32 / 2.0 / FADE as f32).max(0.0);
        fill(&mut self.pair, &mut self.scratch, out, 1.0 - before, 1.0 - after);
        if let Some((old, left)) = &mut self.old {
            fill(old, &mut self.scratch, out, before, after);
            *left = left.saturating_sub(out.len() / 2);
            if *left == 0 {
                self.retire_old();
            }
        }
    }

    fn retire_old(&mut self) {
        if let Some((old, _)) = self.old.take() {
            let _ = self.done_with.try_send(old);
        }
    }
}

/// The sound output's sample rate, and what starts it playing a player; or, `silent`, a clock that
/// keeps time without one
pub enum Output {
    Device(cpal::Device, cpal::StreamConfig),
    Silent,
}

impl Output {
    pub fn open(silent: bool) -> Result<Output, String> {
        if silent {
            return Ok(Output::Silent);
        }
        let device = cpal::default_host().default_output_device().ok_or("there's no sound output")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        if config.sample_format() != cpal::SampleFormat::F32 {
            return Err(format!(
                "the sound output wants {:?} samples; only f32 is done so far",
                config.sample_format()
            ));
        }
        Ok(Output::Device(device, config.into()))
    }

    pub fn sample_rate(&self) -> f32 {
        match self {
            Output::Device(_, config) => config.sample_rate as f32,
            Output::Silent => 48000.0,
        }
    }

    /// The stream stops when it's dropped
    pub fn start(self, player: Arc<Mutex<Player>>) -> Result<Option<cpal::Stream>, String> {
        let sr = self.sample_rate();
        let mut frames = Vec::new();
        match self {
            Output::Silent => {
                std::thread::spawn(move || {
                    let start = std::time::Instant::now();
                    let mut done = 0usize;
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        let owed = (start.elapsed().as_secs_f64() * sr as f64) as usize - done;
                        frames.resize(owed * 2, 0.0);
                        if let Ok(mut p) = player.lock() {
                            p.fill(&mut frames);
                        }
                        done += owed;
                    }
                });
                Ok(None)
            }
            Output::Device(device, config) => {
                let channels = config.channels as usize;
                let stream = device
                    .build_output_stream(
                        config,
                        move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                            frames.resize(data.len() / channels * 2, 0.0);
                            match player.lock() {
                                Ok(mut p) => p.fill(&mut frames),
                                Err(_) => frames.fill(0.0),
                            }
                            for (i, frame) in data.chunks_exact_mut(channels).enumerate() {
                                for (c, s) in frame.iter_mut().enumerate() {
                                    *s = frames[2 * i + c.min(1)];
                                }
                            }
                        },
                        |e| eprintln!("sound output: {e}"),
                        None,
                    )
                    .map_err(|e| e.to_string())?;
                stream.play().map_err(|e| e.to_string())?;
                Ok(Some(stream))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(src: &str) -> Pair {
        let song = |s: &str| music::compile(s, 48000.0).unwrap();
        Pair { song: song(src), click: song("let main = 0") }
    }

    /// 120 bpm: a cycle is 2 s
    fn run(p: &mut Player, seconds: f32) -> Vec<f32> {
        let mut out = vec![0.0; (seconds * 48000.0) as usize * 2];
        out.chunks_mut(1024).for_each(|c| p.fill(c));
        out
    }

    #[test]
    fn it_stops_at_the_end_and_goes_back() {
        let mut p = Player::new(pair("let main = sine 440"));
        assert!(run(&mut p, 0.1).iter().all(|s| *s == 0.0), "quiet until it plays");
        p.end = 1.0;
        p.play(0.5);
        run(&mut p, 0.5);
        assert!(p.playing && (p.cycle() - 0.75).abs() < 0.01, "{}", p.cycle());
        run(&mut p, 1.0);
        assert!(!p.playing && (p.cycle() - 0.5).abs() < 0.001, "{}", p.cycle());
    }

    #[test]
    fn it_loops_and_carries_on_through_a_change() {
        let mut p = Player::new(pair("let main = sine 440"));
        p.looping = Some((0.5, 1.0));
        p.play(0.5);
        run(&mut p, 1.5);
        assert!(p.playing && (p.cycle() - 0.75).abs() < 0.01, "{}", p.cycle());
        // Another tempo: from the same place in the score
        p.swap(pair("let bpm = 60\nlet main = sine 440"));
        assert!((p.cycle() - 0.75).abs() < 0.01, "{}", p.cycle());
        let out = run(&mut p, 0.2);
        assert!(out.iter().any(|s| s.abs() > 0.5));
    }
}
