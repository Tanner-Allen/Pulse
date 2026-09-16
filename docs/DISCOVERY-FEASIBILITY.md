# Discovery feasibility — what the data supports

Measured against the real database on 2026-08-04: **61,661 stations, 11,769
distinct tags**. The discovery spec asks for roughly thirteen filter
dimensions, ten recommendation sliders and eighteen sort modes. This document
records which of those the data can actually support, so the UI never offers a
filter that returns nothing.

The rule: **a filter that covers 1% of stations is not a filter, it is a
disappointment.** Anything under ~20% coverage stays out of the UI until a
pipeline raises it.

---

## Measured coverage

| Dimension | Coverage | Source | Verdict |
|---|---:|---|---|
| Codec | 100% | schema column | ✅ ship |
| Country | 97.9% | schema column | ✅ ship |
| Homepage | 95.5% | schema column | ✅ ship |
| Bitrate | 78.9% | schema column | ✅ ship |
| Language | 64.8% | schema column | ✅ ship |
| Logo / favicon | 62.9% | schema column | ✅ ship |
| **Genre** | **41.0%** | taxonomy (built) | ✅ ship |
| State / region | 45.7% | schema column | ✅ ship |
| Geo lat/lon (city) | 21.0% | schema column | 🟡 map only, not a filter |
| **Format / station type** | **19.3%** | facet routing (2026-08-04) | ✅ ship |
| **Place** (beyond the country column) | 12.1% | facet routing | 🟡 secondary |
| **Decade / era** | **7.3%** | facet routing | 🟡 secondary, better after observed plays |
| Language (from tags) | 3.8% | facet routing | 🟡 the `languages` column is better |
| **Mood** | **1.5%** | tags only | ❌ not a filter today |
| **Content type** | **0.8%** | tags only | ❌ cut |

Absent from the directory entirely, at any coverage: **live listener counts,
community ratings, sample rate, lossless flags, and every per-song attribute**
(artist, album, year, BPM, key, vocal type, explicit).

`votes` and `clicks` exist but are all-time directory counters, not listeners
— and their ranges differ by three orders of magnitude (votes 0–818,815;
clicks 0–714), so they are not interchangeable popularity signals.

## What this means for the spec

### Ships now (Phase 3, on data that exists)
Genre and subgenre hierarchy, country, region, language, audio quality
(codec/bitrate), popularity. **Hidden Gems** works today — high bitrate, low
votes, specific genre. **Surprise Me**, **Genre Journey** and **Around the
World** all work today; they are walks over the taxonomy graph and the country
column, not new data.

### Revised by facet routing (2026-08-04)

Routing the non-genre tags moved two of these across the line, and the reason
is worth keeping: **tag counts flatter, station coverage decides.** The format
list is forty words and reaches 9,865 stations; the 9,853 unrouted tags reach
36.8% between them because most appear once. Counting tags would have said
format was 0.3% of the vocabulary and therefore worthless.

- **Format is now shippable at 19.3%** — enough to offer "hide talk and news",
  which is the filter this library most obviously needs.
- **Era reached 7.3%**, up from the 5.8% raw-tag estimate, because
  normalisation merges `80s`, `80's` and `1980s` into one decade.

### Becomes real after Phase 2 (observed plays)
- **Decade** — derivable from logged now-playing titles resolved to
  MusicBrainz release dates. Today's 5.8% is a tag artifact; this is the honest
  path to a real Time Machine.
- **Artist similarity** — "music like TOOL" needs to know which stations play
  Tool, which is exactly what the now-playing logger produces.
- **Mood** — *artist-level* mood is reachable via Last.fm's crowd tags
  (`chillout`, `melancholy`) once artists are resolved. Not per-song, and not
  a musicological estimate.
- **Station type** — commercial/community/college is mostly recoverable from
  the ~9% tag signal plus homepage domains (`.edu`, `.org`).

### Cut, with reasons
- **Content type** (female/male vocals, explicit, live vs studio) — 0.8%
  coverage and no provider supplies vocal gender. "Female vocals with
  orchestral metal" is not buildable and should not be promised.
- **Live listener counts, community ratings** — require a server and a user
  base Pulse does not have. Votes are the closest honest substitute and must
  be labelled as directory votes, not listeners.
- **Sample rate / lossless filters** — not in the directory; would require
  probing every stream and would still be wrong for most.
- **Mood sliders that imply audio analysis** (Relaxing↔Energetic,
  Studio↔Live) — keep only the ones backed by real signals.

### Sliders and sort modes are cheap — once the signals exist
The ten sliders and eighteen sort modes are not eighteen features. They are
weightings over the same handful of signals (genre distance, popularity,
bitrate, reliability, country, recency). Underground↔Popular is a sign flip on
the popularity term. **This is the good news in the spec:** build the signals,
and the controls follow almost for free — which is also why they must not be
built before the signals.

## Standing rule

Every discovery surface states what it is ranking on. A slider that silently
does nothing because its signal has 1.5% coverage is worse than no slider.
