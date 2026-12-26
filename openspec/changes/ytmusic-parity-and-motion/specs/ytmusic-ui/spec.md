# Delta Spec: YouTube Music UI Parity & Perceptual Color

## Requirement: Unauthenticated Home Guidance
When `auth_state` is `unauthenticated`, the Home view SHALL display a non-blocking banner explaining that YouTube Music shelves are geo-default and showing how to configure `ODE_YT_COOKIES` (mode `0600`).

## Requirement: Dense `Song mixes` Grid & Carousel Controls
The Home view SHALL render a 3-column × 4-row dense track grid for `Song mixes` (or equivalent multi-track mix shelf) with left-side cover thumbnails, title/subtitle metadata, and a `Play all` control, alongside `< >` pagination controls on horizontal carousels.

## Requirement: Right Rail Tabs, `Save`, and Queue Filter Chips
The Now Playing right rail SHALL offer `UP NEXT`, `LYRICS`, and `RELATED` tabs, display `"Playing from <source>"` with a `Save` action to save the active queue as a playlist, and provide local filter chips (`All`, `Familiar`, `Popular`, `Discover`, `Deep cuts`, `Downbeat`).

## Requirement: Explore Quick Cards & Color-Striped Moods Grid
The Explore view SHALL render 4 top navigation cards (`New releases`, `Charts`, `Moods & genres`, `Podcasts`), a `New albums & singles` carousel, and a multi-column `Moods & genres` grid with left-edge color stripes.

## Requirement: Perceptual OKLCH Color Calibration
Track accent extraction SHALL normalize lightness and chroma in OKLCH so pure white, pure black, or overly saturated covers never reduce UI text legibility or produce harsh neon backgrounds.

## Requirement: Gapless Stream Reads Without 32 s `403` Stutters
`opus_native` HTTP streaming SHALL handle CDN `403` responses on subsequent byte ranges without dropping playback or requiring a multi-second mid-song restart.
