# zgx-text, Crew's copy

zgx's `crates/zgx-text` at the commit `apps/zgx/Cargo.toml` pins
(`7a8d5a4298c6`), patched in through that manifest's
`[patch."https://github.com/zeronsh/zgx"]`. Its `Cargo.toml` writes out the
fields it took from zgx's workspace and takes `zgx` and `zgx-cosmic-text`
from the same commit by git, as the rest of zgx comes.

One change, in `src/text.rs` `glyph_image`: on macOS every outline glyph is
drawn by Core Text (`core_text_glyphs::core_text_glyph`), as macOS draws its
own text and Crew's GPUI desktop drew it. Upstream draws them with swash,
hinted at 1x by swash's own autohinter, and turns to Core Text only for the
faces swash can't read. On a 1x display (the owner's main one) that text
read softer than Crew's, its letters running together; upstream's own
measure (zgx `05c9762e`) put swash furthest from Core Text at 1x. A colour
glyph (emoji) and any glyph Core Text can't draw stay swash's.

When the pin moves: copy the new `crates/zgx-text` over this folder, write
its workspace fields out again, keep the change above, and set the two git
revs to the new pin.
