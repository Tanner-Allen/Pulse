# Music Genome — what is real, what is reachable, what is not

The Music Genome section asks Pulse to understand music by its characteristics
rather than its labels: 21 per-song attributes, audio characteristics,
instrumentation, vocal style, production style, influence graphs, and a
similarity engine over all of it.

An earlier assessment rejected this wholesale ("Pandora needed paid
musicologists for two decades"). **That verdict was too broad and is revised
here.** A large part of the Genome is achievable, and one piece of it already
ships — but not by Pulse estimating attributes. By joining to open datasets
keyed on MusicBrainz identifiers, and by exploiting the genre graph already
built. Every claim below was verified against the live services on 2026-08-04.

---

## Tier 1 — already works

### Genre Evolution Graph ✅ shipped
The spec asks for a graph showing how genres evolved, and for journeys where
"every transition should make musical sense". This exists: 5,856 genres and
7,933 edges, with `pulse origins` and `pulse journey`.

```
blues → blues rock → rock → metal → extreme metal → metalcore
rock  → experimental rock → experimental → drone → drone ambient → dark ambient
jazz  → latin jazz → latin → latin house → house → future funk → vaporwave
```

That first route is the spec's own example lineage, derived rather than
authored. Getting there required rejecting shortest-path twice:

1. Fewest hops routes everything through Wikidata's umbrella nodes —
   *blues → popular → hardcore → metalcore*. Shorter than the truth, and
   meaningless.
2. Penalising hub size alone then routed through empty dead-ends —
   *blues → italian blues → music of italy → italian hardcore punk*, genres no
   station broadcasts.

The working rule combines three things: a waypoint should be a genre stations
actually broadcast, entering a well-connected node costs `ln(1 + connections)`,
and Wikidata's filing categories (`popular`, `music of japan`, `traditional
folk`) are barred from the middle of a journey.

⚑ **"Should", not "must" — and the distinction is deliberate.** The first of
those is a **weight, not a constraint**: an unbroadcast waypoint costs
`UNCLAIMED_PENALTY = 5_000`, which outweighs any plausible degree term, but it
is still payable. It has to be. `deep house → bluegrass` has no route through
broadcast genres alone, and the honest answer there is a real path with one
empty link in it, not "no route exists". Measured 2026-08-15: that journey
passes through `electro urban`, which has **zero** stations in the entire
library, because every alternative is worse.

The consequence reaches the UI, and is handled there rather than hidden: a
step with no stations renders as inert text rather than a link, since it is a
genuine part of the path but not somewhere a listener can go. Deleting it
would draw a path the graph does not contain. Note the exclusion list is
name-based and tiny **on purpose** — the highest-degree nodes are *rock* (216),
*pop* (152) and *jazz* (110), all real genres a journey should pass through, so
a degree threshold would have broken more than it fixed.

### Station Genome
Already the Phase 2 plan: profile a station by observed plays rather than its
self-reported tags. Dominant genres, eras, languages, country and audio quality
are all derivable.

### Personalised taste profile, and explanations
Real over the dimensions that exist — genres, subgenres, countries, languages,
audio quality, and eras once resolved. Explanations fall out of the scoring
weights for free.

## Tier 2 — real but partial, and worth building

### Artist genre vectors — the actual similarity substrate ✅ shipped
MusicBrainz returns weighted community tags per artist. For Tool:

```
progressive metal 40 · alternative metal 19 · progressive rock 19 ·
rock 6 · metal 5 · alternative rock 4 · art rock 1 · post-metal 1
```

That is a weighted vector over genres Pulse **already has in its taxonomy**, so
similarity is measured in a space we own. `pulse similar` implements it: the
vector spreads to ancestor genres with 0.45 decay per step, matches against
what stations claim, and is damped by `sqrt(genres claimed)` so a tag-spammer
cannot overlap its way to the top.

```
Tool        → progressive metal 1.00 · alternative metal 0.47 · progressive rock 0.47
              → ProgRadio The Dragon's Tower (320k, 21 votes) · ProgAlley
Miles Davis → jazz 1.00 · jazz fusion 0.46 · modal jazz 0.38 · cool jazz 0.35
              → The Jazz Groove · Radio Caprice Jazz Fusion
```

Two things fall out for free. Every match explains itself, because the shared
genres *are* the reason. And ranking by affinity rather than popularity is
Hidden Gems: a 21-vote station outranked a 31,923-vote one.

⚑ **The tag array is not ordered by importance.** Weighting by array position
rather than vote count made Tool a *rock* band and returned generic rock
stations — the failure was invisible except by comparing the output against a
vector verified by hand. A fixture test now pins it.

### Artist enrichment ✅ verified
ListenBrainz's metadata API returns area, formation year and outbound links
(homepage, streaming, lyrics) — HTTP 200 confirmed. Good for artist pages.

### Audio characteristics via AcousticBrainz 🟡 partial, frozen
BPM, key, and Essentia-derived mood/danceability classifiers, free, keyed by
recording MBID. **Measured coverage: 4 of 8 well-known recordings.** Hits
returned real data (*Roygbiv* 86 BPM D♯ major; *Freezing Moon* 102 BPM E
minor; *Chan Chan* 153 BPM E minor). Misses included *Bohemian Rhapsody* and
*Smells Like Teen Spirit*, and one hit had a null key.

Treat as an opportunistic join, never a dependency: the project stopped
accepting submissions in 2022, so anything newer has zero coverage, and
coverage is unpredictable even for famous tracks.

## Tier 3 — not available

### Artist influence graph ❌
The spec's chain — *Dream Theater → Tool → Karnivool → TesseracT → Sleep
Token* — has no open data source. **MusicBrainz does not model influence.**
Tool's artist relationships are `member of band` (5) and `tribute` (7), and
nothing else. Editorial influence data exists behind licensed catalogues.
Buildable only by hand-curation, which does not scale to a world of radio.

### Per-song Music DNA computed by Pulse ❌
The 21 attributes (aggressiveness, emotional weight, harmonic complexity,
commercial appeal…) are subjective constructs requiring either trained
annotators or a licensed model. AcousticBrainz substitutes for perhaps eight of
them where covered; the rest stay out. Instrumentation and vocal-style
recognition have no free dataset at radio scale.

### Live audio analysis 💭
The spec's own suggestion — transient analysis of a broadcast without storing
copyrighted audio — is the legitimate long-term path to BPM, key and energy,
via Essentia or an equivalent. It is a Phase 5 research item, not a
near-term feature, and Pulse's Rust audio path is the right place for it.

---

## The binding constraint is identification, not attributes

Even with perfect attribute data, the Genome only reaches songs Pulse can
identify. The measured funnel (`METADATA-FUNNEL.md`) is **~1 station in 4
yielding a resolvable artist per visit**. Attribute coverage multiplies against
that, it does not rescue it.

So the build order is forced, and it is the opposite of the spec's emphasis:
**identify more music first, describe it second.** Every point of funnel
improvement is worth more than any attribute source, because attributes on
unidentified songs are worth nothing.
