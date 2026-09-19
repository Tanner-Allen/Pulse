# Pulse

Genre-smart music discovery over internet radio, built on 418,009 plays it
heard stations actually broadcast — 287,185 distinct artist/track pairs, none
of them from a tag. Radio Garden answers *where is this station*; Pulse answers
*find me Japanese jazz fusion* — from what stations play, not from the tags
they claim.

![Pulse: a search for "japanese jazz" returning stations with the reason each
one matched, the best match playing, and the now-playing panel listing what
that station has actually been heard playing](assets/demo.gif)

*Search to play, and the `Ctrl+K` palette. Captured 2026-09-15; the Radio
browse section is not in this recording.*

A Rust + Tauri 2 desktop app in three sections — Home, Radio, Music — sharing
one search, one player bar and one EQ. Search is genre-aware: asking for
`metal` finds atmospheric black metal stations that never use the word. Browse
by genre, country, decade or station format; the recommendation shelf, hidden
gems, artist affinity and genre routes all read the same index. Drop a local
song onto the window and Pulse finds music like it. Audio decodes and plays in
Rust.

The part that makes it Pulse: **it listens.** A sweep visits stations, reads
what they announce, resolves the artists against MusicBrainz and profiles each
station by the music it actually broadcasts.

The figures below are **not shipped with this repository** - they are one
running instance's database, read on 2026-09-16 (most recent play 2026-09-06),
and they are here as evidence that the method works at scale. A fresh clone
starts with an empty library and fills it by sweeping; the taxonomy seed in
`crates/pulse-core/data/taxonomy.json` is the only data that ships.

| | |
| --- | --- |
| Song plays observed on air | **418,009** (287,185 distinct artist/track) |
| Resolved to a MusicBrainz artist | 174,030 |
| Stations that have announced something | 27,994 |
| Genre links no station ever claimed | **30,659** |
| Genre links where listening corroborates the station's own tag | 6,325 |
| Stations carrying two or more identified plays | 18,052 |
| Stations health-verified playable | 40,588 of 51,149 canonical |

Counted to 2026-09-18 from one running library, every row from the same
cut-off. The heard-only figure is not a total that only grows: the genre index
is rebuilt from the plays on every run, so a re-parse can take a link away as
well as add one.

The first two rows are the whole thesis: directory tags are marketing, and what
a station actually plays is evidence. The 30,659 heard-only links are stations
findable only because Pulse listened.

Two limits, both measured rather than assumed:

- Observed plays can *add* a genre and *corroborate* one, but can never
  *refute* one — a station that never announces cannot contradict its own tag.
  12,597 of the 40,591 stations swept so far have never announced anything.
- The ranking still weights popularity above observed evidence.

`cargo test` runs **167 tests, 0 failures** — 163 in `pulse-core` and 4 in the
Tauri crate, 0.9 s of test time once the workspace is built. The names say
what they defend: `a_genre_query_finds_stations_that_never_say_the_word`,
`claiming_every_genre_is_weaker_evidence_than_claiming_one`,
`a_gem_is_good_and_overlooked_not_merely_obscure`,
`one_station_left_running_cannot_own_the_profile`.

The plan of record is [docs/ROADMAP.md](docs/ROADMAP.md) — read the scope
decision at the top and the REJECTED entries before proposing features. They
carry the measurement that killed each one.

## The app

```
npm install
npm run app          # PULSE_DB=<path> to point at an existing library
```

Genre tree with station counts, search, results that say why they matched, and
a persistent player. While something is playing, the now-playing panel shows
what that station has actually been *heard* playing, with the size of the
evidence stated ("from 4 identified plays of 5 heard") rather than implied.

Keyboard-first: `Ctrl+K` for the command palette, `/` to search, `↑↓` to move,
`Home`/`End` for the ends of a list, `Enter` to play, `Space` to stop, `Esc`
to close. The design is written down in
[docs/DESIGN.md](docs/DESIGN.md) — read it before changing the UI; the accent
colour means "this is playing" and nothing else.

Section changes are animated rather than instant — a 180 ms fade with a 4 px
rise, collapsing to a 90 ms opacity fade under reduced motion, because a
section swap with no transition reads as a glitch. The transport poll no
longer commits the tree it did not change: 253 of 256 React fibers are reused
on every other commit while playing, and every commit while paused — measured
in a headless-Chrome harness that counts IPC calls and React commits, and
recorded with the other three measured wastes under Phase 9 in
[docs/ROADMAP.md](docs/ROADMAP.md).

## Dev quickstart

```
cargo test
cargo run -p pulse-cli -- ingest            # full Radio Browser pull (~60s)
cargo run -p pulse-cli -- search black metal
cargo run -p pulse-cli -- browse electronic
cargo run -p pulse-cli -- similar "Miles Davis"
cargo run -p pulse-cli -- journey blues to metalcore
cargo run -p pulse-cli -- play bassdrive --seconds 20
cargo run -p pulse-cli -- listen bassdrive --seconds 20
cargo run -p pulse-cli -- stats
```

The listening pipeline, which is what the profiles are built from. Run it in
this order; each step is resumable and records as it goes, because the runs
long enough to matter are the ones that get interrupted.

```
cargo run -p pulse-cli -- health --limit 4000     # Pulse's own verdict on streams
cargo run -p pulse-cli -- log --limit 14000       # visit stations, record what they announce
cargo run -p pulse-cli -- resolve --limit 14000   # name -> MusicBrainz artist, 1 req/s
cargo run -p pulse-cli -- observed                # heard genres -> the search index
cargo run -p pulse-cli -- profile "Nightwish Radio"
```

`log` targets least-recently-swept first and holds stations that have never
announced back by two weeks, so sweeps spend their time where profiles can
actually deepen. The ordering was measured directly rather than waited on: of
the next 14,000 targets, 14,000 (100%) had announced before, against 4,801
(34%) under plain oldest-first. Realised yield then confirmed it — 13,264 of
14,000 announced (94.7%) on the first sweep, and ten consecutive sweeps under
the cooldown ran 93.4–96.4%, listed in the roadmap. One visit records at most
one song, so depth comes from sweeping again rather than listening longer.

`ingest` loads the taxonomy and maps station tags onto it as its last step, so
a fresh pull is immediately searchable by genre. Nothing resolves the library
from the working directory — that rule was removed because it let the app and
the CLI open different databases. `crates/pulse-core/src/location.rs` answers
for every binary, in this order: a `--db <path>` flag, the `PULSE_DB`
environment variable, the path recorded in `library.json`, and otherwise
`pulse.db` — the last two both inside the per-user application directory
(`%APPDATA%\dev.tanner.pulse` on Windows, `$XDG_DATA_HOME/dev.tanner.pulse` or
`~/.local/share/dev.tanner.pulse` elsewhere). Run
`cargo run -p pulse-cli -- library` to see which database is open and why.

## Local music

Drop an audio file onto the window: Pulse reads its tags, opens the artist's
view — their sound, artists with the same sound, real songs by those artists
heard on air, stations covering it — and offers to play the file. A file with
no artist tag is refused with the reason (fingerprint identification is the
roadmap's next step there), never guessed at.

The Music section scans a folder tree into the same database — folder as
playlist, incremental rescan by mtime; the reference library it was built
against holds 2,205 indexed tracks. Files play through the same Rust decode
path as radio (MP3, AAC/M4A, FLAC, WAV, OGG Vorbis), on the same player
thread, with a seek bar — the one transport control radio deliberately never
had, because a broadcast has no inside to be at a position in.

The player bar's EQ opens a 10-band graphic equalizer (31.5 Hz – 16 kHz,
±12 dB) applied in the Rust sample path for radio and files alike. Its
settings survive station changes: the EQ belongs to the room, not the track.
The trigger lights in the accent colour only while the EQ is actually
shaping sound — accent means live, everywhere in Pulse.

The same features at the CLI:

```
cargo run -p pulse-cli -- play-file song.mp3 --seek 90
cargo run -p pulse-cli -- play-file song.mp3 --record out.wav   # measurable proof
cargo run -p pulse-cli -- alike song.mp3
cargo run -p pulse-cli -- alike "Miles Davis"
```

## The genre taxonomy

`crates/pulse-core/data/taxonomy.json` is generated from Wikidata's
music-genre graph and the MusicBrainz genre vocabulary, then checked in —
loading it must never require the network, and MusicBrainz allows one request
per second.

```
cargo run -p pulse-cli -- taxonomy-build    # refetch and rewrite the seed
cargo run -p pulse-cli -- taxonomy          # load it, remap station tags
```

MusicBrainz publishes no genre hierarchy (`inc=genre-rels` returns nothing);
Wikidata's `subclass of` edges supply it. Curated aliases live in
`ALIASES` in `crates/pulse-core/src/taxonomy.rs` — `taxonomy-build` fails if
any target is missing from the vocabulary, and an alias may never shadow a
real genre name.

Nothing in discovery is a model or a guess: the genre graph, the weighted
affinity vector, the taste weighting and the ranking are ordinary algorithms
with tests over them.

## Similarity and journeys

`similar` answers "music like TOOL": MusicBrainz artist tags become a weighted
point in the genre graph, matched against what stations claim **and against
what they have been heard playing** — so a station that never tagged itself
can still be the best match. Matches explain themselves, and ranking by
affinity instead of popularity surfaces obscure stations a vote count never
would. It is in the app too, one click from whatever is playing.

All six discovery algorithms were audited refute-first against the real
database (affinity replicated to 4 decimals, taste to 3, the gems rotation
exactly). Three defects survived refutation and were fixed — the worst was a
candidate pool cut by raw dot product while ranking by cosine, so the true
best candidates never entered the pool at any limit. The audit and its
measurements are in [docs/ROADMAP.md](docs/ROADMAP.md).

`journey` walks the genre graph — `blues → blues rock → rock → metal → extreme
metal → metalcore`. It is deliberately not a shortest path; see
[docs/MUSIC-GENOME.md](docs/MUSIC-GENOME.md) for the two kinds of nonsense that
rule out.

## Playback

`play` decodes and plays a station through the default output device. **MP3 and
AAC/AAC+ both work**, and across the 40,588 health-verified stations that is
99.0% of them (MP3 72.0%, AAC+ 15.7%, AAC 11.3%); OGG at 1.0% is the rest.

Decoding is symphonia driven directly, not through a file-oriented decoder: the
reader is chosen from the station's declared content type rather than probed,
because probing a stream with no end reads forever when the guess is wrong, and
the source honestly reports itself as non-seekable and of unknown length.
HE-AAC decodes its AAC-LC core only — symphonia implements no SBR — so "AAC+"
plays correctly but not at full bandwidth.

Playback is verified by measurement rather than by absence of errors:

```
cargo run --release -p pulse-cli -- play bassdrive --seconds 10 --record out.wav
```

decodes to a WAV whose samples can be checked. Reference runs: MP3 at 10.00 s,
44.1 kHz stereo, RMS −11 dBFS, 99.8% non-silent; AAC at 10.00 s, 22.05 kHz
stereo, RMS −12 dBFS, 100% non-silent.

When a codec misbehaves, `crates/pulse-core/examples/decode_file.rs` replays
the same decode over a saved dump — that is what isolated the AAC failure,
which was invisible live (just a timeout) but reported a clear reader error
over a file.

## Now-playing metadata

`listen` connects with `Icy-MetaData: 1` and demultiplexes the metadata that
Icecast/SHOUTcast interleaves into the audio. This has to happen in Rust: the
webview `<audio>` element cannot see ICY metadata, and that metadata is the
app's most important signal.

`probe` measures how much of the directory is readable this way on an
untargeted first visit — **52–53% of stations announce a song cold**, and that
number does not improve with longer listening, so the logger sweeps in short
visits rather than holding connections open. Targeted sweeps do far better
(the least-recently-swept ordering above), and cumulatively 27,994 of the
40,591 stations swept have announced at least once.

```
cargo run --release -p pulse-cli -- probe --limit 120 --seconds 12
```

## Layout and architecture

The core is a library with no UI in it; the CLI and the desktop app are both
thin callers, which is why every algorithm in the app is testable without a
window.

- `crates/pulse-core` — library: database, ingest, normalization, taxonomy,
  search, ICY, decoding, playback
- `crates/pulse-core/data/taxonomy.json` — the checked-in genre seed
  (5,856 genres, 7,933 parent edges)
- `crates/pulse-cli` — dev harness around the core
- `src-tauri` + `src` — the desktop app

The library itself is not in the tree: it lives in the per-user application
directory, or wherever `--db` / `PULSE_DB` / `library.json` points.

## Timing note

Do not benchmark by wall-clocking the CLI: process launch on Windows costs
~250–400 ms in release and ~1.1 s in debug, which swamps the work. A `pulse`
run that opens no database takes about as long as one that runs a search.

## Data sources and licence

Station directory from Radio Browser; artist and genre data from MusicBrainz,
one request per second as their terms require; genre hierarchy from Wikidata.
Every outbound request carries a contact-bearing User-Agent.

Pulse itself declares no licence, which means the default: all rights
reserved. The code is here to be read. Ask before using it.

Built by Tanner — desktop apps, automations and internal tools, fixed price.
94666951+Xer0z-gh@users.noreply.github.com. "Pulse" is a working title.
