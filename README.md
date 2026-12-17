# LambdaStaff

An app for writing music as notation, and hearing it played by instruments written in a small
functional language.

**An early version**, made on a Mac. It should run on Windows; on Linux it opens in the browser for now, without
the File menu. It's built with [Rust](https://rustup.rs):

```sh
cargo run --release                        # the score that was open last
cargo run --release -- scores/tune.lstaff  # another, made if it isn't there
```

Press **N** and type notes, A to G. **2** to **7** are the lengths, from a 32nd to a whole note, as in
MuseScore. **Space** plays. **?** lists the rest. Every change is saved as it's made, to the score's own `.lstaff` file; **File** saves
it under another name, or exports it as a `.song`, the code that the sound engine plays.

## How it's made

- `src/score.rs`: the score, and every edit that can be made to it
- `src/notate.rs`: how it's written down (ties, rests, beams, triplets, accidentals), as MEI
- `src/song.rs`: the score as a song in the sound engine's language
- `src/player.rs`, `src/app.rs`: playing it, undo, saving
- `src/server.rs`, `src/window.rs`: the window, a web view of the page in `web/`
- `crates/music`: the sound engine and its language, which needs nothing but Rust's standard library
- `instruments/extra.song`: instruments besides the engine's own

## Licence

MIT: see [LICENSE](LICENSE).

Notation is drawn by [Verovio](https://www.verovio.org), which is under the LGPL 3: it's in `web/vendor/`,
unmodified and with its licence, and can be replaced there with another version. The other libraries used
are under MIT, Apache 2.0 and similarly permissive licences, and a few small ones under the MPL 2.0.
