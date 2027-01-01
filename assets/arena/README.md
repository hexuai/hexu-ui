# Arena assets

## Artwork

Pixel-grid **Agent Arena** sheets: lossless WebP, 1-bit alpha (integer scaling only; never resample). `fx.webp`: slash/spark/lightning/fire/dust (6 frames each). Per theme:
- `stage`: 640×224 scene
- `fighter-a`/`fighter-b`: 20 poses (5 cols), right-facing, shared anchor
- `beasts`: 12 poses (4 cols), right-facing (liquid beasts end with splash)
- `judge`/`throne`: close-up/back-stage judge (calm/sideways/down/up)
- `busts`/`faces`: fighter portraits; `letters`: 52 px lettering rows

Update `src/ui/arena/art.rs` (cell sizes/anchors/stage positions) with sheets. New themes need folder, `art.rs` entry, `Theme::ALL` entry.

## Arena audio

Headerless mono 24 kHz s16le PCM in `audio/*.pcm` (`blue-`/`red-`=fighters A/B). Lobby clicks/animation events cue `src/arena/fight/antics.rs`; selection/volume/pitch/timing in `src/arena/fight/audio.rs`. Multi-take lobby cues cycle independently; secrets keep unique sounds regardless of discovery order. New themes need fighter reactions/replies, jump, landing, dizziness, sky, blackout, pet, escaping beast, judge, token cues.
