# LambdaStaff

An app for writing music as notation, and hearing it played by instruments written in a small
functional language.

**A first prototype.** It can't be built by anyone else yet: it uses the sound engine of another
project, from a folder beside this one, until that moves here ([docs/plan.md](docs/plan.md)).

```sh
cargo run --release                        # opens scores/untitled.lstaff in a window
cargo run --release -- scores/tune.lstaff  # another score, made if it isn't there
```

Press **N** and type notes, A to G. **2** to **7** are the lengths, from a 32nd to a whole note, as in
MuseScore. **Space** plays. **?** lists the rest. Every change is saved as it's made.

## How it's made

- `src/score.rs`: the score, and every edit that can be made to it
- `src/notate.rs`: how it's written down (ties, rests, beams, triplets, accidentals), as MEI
- `src/song.rs`: the score as a song in the sound engine's language
- `src/player.rs`, `src/app.rs`: playing it, undo, saving
- `src/server.rs`, `src/window.rs`: the window, a web view of the page in `web/`
- `instruments/extra.song`: instruments besides the engine's own

Notation is drawn by [Verovio](https://www.verovio.org) (LGPL 3, unmodified, in `web/vendor/` with its
licence).
