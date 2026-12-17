# LambdaStaff

<a href="screenshots/playing.jpg"><img src="screenshots/playing-thumb.jpg" width="32%"></a>
<a href="screenshots/writing.jpg"><img src="screenshots/writing-thumb.jpg" width="32%"></a>
<a href="screenshots/code.jpg"><img src="screenshots/code-thumb.jpg" width="32%"></a>

A desktop app for composing music as sheet music and hearing it straight away, played by its own
synthesiser. You pick some instruments, each one gets its own stave, and you type the notes in
from the keyboard. Underneath, the whole score compiles to a little Haskell-like language that
describes both the notes and the instruments playing them, which is where the lambda comes from.

I'm a bassist, and I'm more of an improviser than a composer, but I've been getting into
composition lately and wanted a good tool to bridge the gap. I was using MuseScore, which is
great, but I really wanted to write for the synth engine I'd already made for my game
[Stellar Swing 2](https://store.steampowered.com/app/5599140), with the instruments I have there.
I did have a piano roll editor for it, but it was a bit clumsy for general use, and most of what I
was missing from it (layering parts, proper rhythms, being able to read what I'd written) is stuff
that sheet music already solved a few hundred years ago. So this is based on sheet music instead.

It's very new, but it's already usable, and I'm using it for my own music.

## What it does

**Writing notes** is all on the keyboard: pick a length, type a letter, and it goes in and plays.
There's everything from whole notes to 32nds, with dots, ties, triplets, chords and rests, and
rests fill themselves in around what you write. All the key signatures are there, and G♯ and A♭ are
different notes, so things are spelled how you meant them (J swaps between the two).

**Staves** are one per instrument, as many as you like, each with its own volume, mute and solo.
There are about fifty instruments so far: basses, synth leads, pads, keys, plucks, a kalimba, an
omnichord and so on. There's a bass guitar clef that sounds an octave down too, like it should.

**Playback** borrows a bit from DAWs like Ableton. Select some bars and loop them, and carry on
editing, muting and soloing while it plays. There's a metronome as well.

**The λ button** shows your score as code, updated as you write. You can export it as a `.song`,
which is the format the sound engine plays.

Scores are saved as `.lstaff` files, which keep everything exactly as you wrote it, and they save
themselves as you go.

## Getting it running

There aren't any downloads yet, so you'll need [Rust](https://rustup.rs) to build it:

```sh
git clone https://github.com/catchouli/LambdaStaff.git
cd LambdaStaff
cargo run --release
```

I've been using it on a Mac. It should work on Windows too, but I haven't tried it yet. On Linux it
opens in your browser for now, without the File menu.

## Controls

Press **N** to start writing, then:

| Key | |
|:-:|---|
| A to G | Add a note (hold Shift to add it to the last one, as a chord) |
| 2 to 7 | Note length, from a 32nd to a whole note |
| . | Dotted |
| U | Triplets |
| 0 | Rest |
| T | Tie |
| - = + | Flat, natural, sharp |
| ↑ ↓ | Move a note up or down a semitone |
| Space | Play and stop |
| L | Loop the selected bars |
| M, S | Mute or solo the stave you're on |

The **?** button lists the rest.

## The language

Songs and instruments are both written in the same small functional language. This is the whole
omnichord:

```haskell
let keys_omnichord f g =
  pulse 0.5 f
  |> lowpass 2600 0.1
  |> highpass 280 0
  |> amp (perc 0.001 1.2 g * adsr 0.001 0 1 0.07 (g * 100 |> clamp 0 1) * 0.12)
```

An instrument is just a function from a frequency `f` and a gate `g` (whether the note's being
held) to a sound. The engine that plays it is in [crates/music](crates/music), and it's plain Rust
with no dependencies, so you can use it in your own projects without the rest of the app.

Right now the language stays in the background, because I wanted to get the composing part right
first. Eventually I'd like it to be a big part of the app, so you can drop into the code and define
your own instruments and arps. I'd also like to have loops, written in normal notation. The plan's in
[docs/plan.md](docs/plan.md).

## Licence

MIT, see [LICENSE](LICENSE).

The notation is drawn by [Verovio](https://www.verovio.org), which does a beautiful job of it. I've
tried drawing notation by hand before and it's extremely hard. Verovio is under the LGPL 3, and it's
included unmodified, with its licence, in [web/vendor](web/vendor). The other libraries are under MIT,
Apache 2.0 and similarly permissive licences, with a few small ones under the MPL 2.0.
