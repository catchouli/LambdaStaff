# Plan

Dates are when things were decided.

1. **A prototype** (2026-12-17): find out fast whether it's feasible, and whether putting notes in
   feels good. Kept small on purpose, so that what's there can be got right. Built the same day.
2. **Use it, and fix what gets in the way**, before anything's added.
3. **Requirements for each part** (`docs/requirements/`), from what the prototype teaches.
4. **The sound engine moves here.** Its code came over on 2026-12-17 (`crates/music`, as it was in the
   Stellar Swing 2 repo at c6b16de4; that repo's private, so its history and the game's songs stayed there).
   Still to do: the game using it from here, by a git tag, so that its songs only change when it's
   asked to. Until then there are two copies, and a change to one has to be made to the other.
5. **The language, more to the front**: instruments, arpeggios and more, written in the app.

## Choices

- **Verovio draws the notation.** Drawing it ourselves was tried in another project and is very hard to
  get right.
- **The score is its own file**, and the song code is made from it. Code or MIDI alone can't say whether
  a note is G sharp or A flat, or how a rhythm is tied.
- **MIT licensed** (2026-12-17), which every dependency's licence allows.
- **A score is saved as it's made**, with Save As to give it a name or make another version. A new one
  is `untitled.lstaff` till then.
- **A desktop app** (2026-12-17). The window is the system's web view, as Verovio's drawings are SVG;
  everything but the page is Rust. `--browser` opens it in a browser.
- **A note's time is a whole number of ticks**, 96 to a quarter note, so every rhythm is exact.

## Known limits

- The whole score's drawn again at each edit. On an M3 Max, Verovio takes about 45 ms for 2 staves of
  32 bars, 90 ms for 4, and 430 ms for 8 staves of 64. A big score will need only what's on screen drawn.
- One voice to a stave; one tempo, key and time signature to a score.
- Every note is as loud as the others.
- No Edit menu, so the Mac's own copy and paste don't work in the title and name boxes.
