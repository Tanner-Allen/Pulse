# Pulse

Genre-smart music discovery over internet radio. Radio Garden answers *where
is this station*; Pulse answers *find me Japanese jazz fusion* — by building
its own enriched station database instead of trusting any directory's tags.

**Status: Phases 1–4 closed; Phase 6 (the local music platform) shipped.**
Pulse now plays local files too — drop a song onto the window and it finds
music like it. The desktop app ships genre-aware search
(asking for `metal` finds atmospheric black metal stations that never use the
word), browse by genre, country, decade and station format, a recommendation
shelf, hidden gems, artist affinity, genre routes, and a command palette.
Audio decodes and plays in Rust.

The part that makes it Pulse: **it listens.** A sweep visits stations, reads
what they announce, resolves the artists against MusicBrainz and profiles each
station by the music it actually broadcasts. As of 2026-08-14 that is
**133,488 observed plays across 15,742 profiled stations**, producing **38,335
genre links no station ever claimed** — stations findable only because Pulse
listened — against **5,357** where listening corroborates the station's own
tags.

Two limits stated up front, because both are measured rather than assumed:
observed plays can *add* a genre and *corroborate* one but can never *refute*
one (a station that never announces cannot contradict its own tag), and the
ranking still weights popularity above observed evidence.

The plan of record is [docs/ROADMAP.md](docs/ROADMAP.md) — read the scope
decision at the top and the ❌ REJECTED entries before proposing features.

"Pulse" is a working title pending a naming pass.

## Layout

- `crates/pulse-core` — library: database, ingest, normalization, taxonomy,
  search, ICY, decoding, playback
- `crates/pulse-core/data/taxonomy.json` — the checked-in genre seed
- `crates/pulse-cli` — dev harness around the core
- `src-tauri` + `src` — the desktop app
- `data/` — local database (gitignored)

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
actually deepen — that ordering took the announce rate from 34% to 95%. One
visit records at most one song, so depth comes from sweeping again rather than
listening longer.

`ingest` loads the taxonomy and maps station tags onto it as its last step, so
a fresh pull is immediately searchable by genre. The database defaults to
`data/pulse.db` relative to the working directory; pass `--db <path>` to
override.

## Local music (Phase 6)

Drop an audio file onto the window: Pulse reads its tags, opens the artist's
view — their sound, artists with the same sound, real songs by those artists
heard on air, stations covering it — and offers to play the file. A file with
no artist tag is refused with the reason (fingerprint identification is the
roadmap's next step there), never guessed at.

Files play through the same Rust decode path as radio (MP3, AAC/M4A, FLAC,
WAV, OGG Vorbis), on the same player thread, with a seek bar — the one
transport control radio deliberately never had, because a broadcast has no
inside to be at a position in.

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

`taxonomy.json` is generated from Wikidata's music-genre graph and the
MusicBrainz genre vocabulary, then checked in — loading it must never require
the network, and MusicBrainz allows one request per second.

```
cargo run -p pulse-cli -- taxonomy-build    # refetch and rewrite the seed
cargo run -p pulse-cli -- taxonomy          # load it, remap station tags
```

MusicBrainz publishes no genre hierarchy (`inc=genre-rels` returns nothing);
Wikidata's `subclass of` edges supply it. Curated aliases live in
`ALIASES` in `taxonomy.rs` — `taxonomy-build` fails if any target is missing
from the vocabulary, and an alias may never shadow a real genre name.

## Similarity and journeys

`similar` answers "music like TOOL": MusicBrainz artist tags become a weighted
point in the genre graph, matched against what stations claim **and against
what they have been heard playing** — so a station that never tagged itself
can still be the best match. Matches explain themselves, and ranking by
affinity instead of popularity surfaces obscure stations a vote count never
would. It is in the app too, one click from whatever is playing.

`journey` walks the genre graph — `blues → blues rock → rock → metal → extreme
metal → metalcore`. It is deliberately not a shortest path; see
[docs/MUSIC-GENOME.md](docs/MUSIC-GENOME.md) for the two kinds of nonsense that
rule out.

## Playback

`play` decodes and plays a station through the default output device. **MP3 and
AAC/AAC+ both work**, which together cover ~95% of stations.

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

When a codec misbehaves, `examples/decode_file.rs` replays the same decode over
a saved dump — that is what isolated the AAC failure, which was invisible live
(just a timeout) but reported a clear reader error over a file.

## Now-playing metadata

`listen` connects with `Icy-MetaData: 1` and demultiplexes the metadata that
Icecast/SHOUTcast interleaves into the audio. This has to happen in Rust: the
webview `<audio>` element cannot see ICY metadata, and that metadata is the
app's most important signal.

`probe` measures how much of the directory is actually readable this way —
**52–53% of stations announce a song**, and that number does not improve with
longer listening, so a future logger should sweep in short visits rather than
hold connections open.

```
cargo run --release -p pulse-cli -- probe --limit 120 --seconds 12
```

## Timing note

Do not benchmark by wall-clocking the CLI: process launch on Windows costs
~250–400 ms in release and ~1.1 s in debug, which swamps the work. A `pulse`
run that opens no database takes about as long as one that runs a search.
