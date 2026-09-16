# The metadata funnel — measured

"Now Playing Intelligence" (album, release year, label, artwork, biography,
similar artists) all hangs off one chain: the station has to announce a title,
the title has to yield an artist, and the artist has to resolve to a real
entity. Each link loses a large fraction. This document records what the chain
actually delivers, measured against live stations rather than assumed.

Measured 2026-08-04, random sample of the 61,661 ingested stations, 12-second
window each (`pulse probe --resolve`).

## The funnel

| Stage | Rate | Survivors of 100 stations |
|---|---:|---:|
| Station announces any song | 52–63% | ~58 |
| Title splits into artist + track | 75–81% | ~45 |
| Artist resolves in MusicBrainz (score ≥ 90) | ~52% | **~23** |

The announce rate rose from 59% to **63%** once `.pls` and `.m3u` playlists
were followed rather than rejected (2026-08-04), and connect failures fell from
13% to 8%.

**Roughly one station in four yields a MusicBrainz-resolvable artist on a
first visit.** Everything the spec lists under Now Playing Intelligence is
downstream of that number, and the honest UI consequence is that *uncertainty
is the normal case, not the exception* — the spec's own instruction to "clearly
indicate uncertainty rather than displaying misleading information" is the
load-bearing requirement here, not a nicety.

The rate improves over repeated visits (a station announces a new song every
few minutes) — this is a first-contact number, and the observed-play logger
accumulates. It does not improve by listening longer in one sitting: yield was
53% at a 12-second window and 52% at 50 seconds.

## Why the losses happen

The failures are systematic, not random, which is what makes them worth
fixing. Every example below was announced by a real station during the run:

| Failure | Example | Status |
|---|---|---|
| Automation track number fused to the artist | `36.DAI - Znowu Piszesz…`, `14. 2 Crónicas` | ✅ stripped |
| Station announcing itself as the artist | `RADIO BOB - Alternative Rock`, `Big FM` | ✅ detected |
| Unfilled template | `artist - < Radio palakkad >` | ✅ rejected |
| Genre name matched as an artist | `Deep House` → "Deep House" at score **100** | ⏳ cross-check against the taxonomy |
| Classical convention | `Consolation #3 in Db S 172/…` | ⏳ needs a separate parse |
| Artist stamped twice | `Bon Jovi - Bon Jovi - Blood On Blood` | ✅ de-duplicated |
| Multi-artist lists | `DJ HEARTSTRING, DMA\`S, Said…` | ⏳ split on `,` / `&` / `feat.` |
| Reversed convention | `Ragasiya Kanavugal - Hariharan & Madhushree` | ⏳ title-first, undetectable per-title |
| No separator at all | show names, idents, free text (19% of titles) | inherent |

⚑ **A MusicBrainz score of 100 does not mean correct.** The genre string
"Deep House" matched an obscure artist of that name at full confidence. The
fix is cheap and already available: Pulse holds a 5,856-genre vocabulary, so
**an "artist" that is exactly a genre name is rejected before it is ever
looked up.** Provider confidence must always be reconciled against what we
already know, which is precisely the confidence-merge model the spec asks for
— just applied in the other direction.

⚑ **MusicBrainz returns 503 under a 1.1 s request spacing.** Two of 25 lookups
failed for rate reasons, not because the artist was unknown. Any pipeline
treating a 503 as "not found" would silently corrupt its own confidence
scores. Retry with backoff, and never record a transport failure as a
negative result.

## Consequences for the design

- **Per-song fields cannot be promised.** Album, label, composer, featured
  artists and explicit flags require resolving a *recording*, which is
  strictly harder than resolving an artist and starts from the ~23% figure.
  Artist-level facts (biography, similar artists, country, tags) are the
  realistic tier.
- **Duration and a progress indicator are not available for live radio.** The
  stream never says when a track started or how long it is. An elapsed timer
  from the moment the title changed is honest; a progress bar implying a known
  end is not, unless a resolved recording supplies the length — and then it
  should be visibly an estimate.
- **Artwork** follows the artist, not the song, for the majority of stations.
- The pipeline belongs in the background at one request per second, never on
  a click path.
