# Pulse — design

Written before the UI, per the design-system rule that tokens, architecture and
state come before implementation.

## 1. Who, and what for

**User:** someone who already cares about music and wants to find things they
have not heard. Comfortable with genre names, bitrates and codecs. Not a
first-time listener being onboarded.

**Session shape:** long. An hour of exploring while something plays. That single
fact decides the palette, the density and the motion budget.

**Dominant action:** *find a station and play it, then follow the thread to the
next one.* Everything else is subordinate. Search and results get the centre of
the screen; playback is always visible but never in the way.

**Density:** creative-tool dense. A station row must carry name, place, quality,
genres and why-it-matched without a second click, because the whole product is
comparing stations to each other.

## 2. Tokens

The long-session palette, not the warm one. Pulse is an instrument you sit in
front of, closer to Ableton than to a conversation, and it is not
Claude-adjacent.

These are the shipped values, copied from `src/styles.css` — check it against
the stylesheet rather than trusting it; this block has drifted before.
**Changed 2026-08-16 to Spotify's own values** (§2b below has the decision).

```css
--field:  #0a0a0a;  /* the gap between panels, near-black like Spotify's canvas */
--panel:  #121212;  /* the panels themselves — Spotify's own base surface */
--raised: #242424;  /* hover, selected row — the only elevation step */
--ink:    #e8ecf0;  /* soft white; every grey is an opacity of this */
--accent: #1ed760;  /* Spotify green, LIVE ONLY — see below */
--signal: #c87a72;  /* error, dead stream, destructive */
```

Greys are `--ink` at 0.72 / 0.52 / 0.36. Full `--ink` lands ~13:1 on the new
`--panel`, above AAA and deliberately short of maximum: near-black under
near-white is the main cause of strain over an hour.

**Measured against `--panel`, and the reason one tier is not a text colour:**

| Token | Alpha | Ratio | Use |
|---|---|---|---|
| `--ink-2` | 0.72 | **8.50:1** | secondary text |
| `--ink-3` | 0.52 | **4.95:1** | tertiary text, the dimmest allowed |
| `--ink-4` | 0.36 | **2.99:1** | **never text** — borders, hairlines, decoration |

`--ink-4` fails the 4.5:1 body-text bar on every surface in the file, and 22
rules once used it for 10–12px text: station tags, the now-playing station
name, every empty state, all column headers.

⚑ **Raising the token is not the fix.** Solving for the passing alpha gives
0.50, and `--ink-3` is 0.52 — the two tiers would collapse and the scale would
be gone. The *usage* was wrong, not the token. **Solve for the passing value
before editing a palette; it tells you which of the two is at fault.**

**The accent means one thing: this is playing.** The currently playing station's
row, the player bar's progress, the speaker glyph. Nothing else is blue. A
genre chip, a bitrate, a country — none of them get the accent, because if
everything is highlighted then nothing is.

Radii 4 / 6 / 8. Spacing on the 4px grid: 4, 8, 12, 16, 24, 32, 48.

**Type:** Inter for everything, JetBrains Mono for stream URLs and identifiers.
Body 13px / 1.5. Tabular numerals on every changing value — bitrate, votes,
elapsed time, station counts. No serif; that belongs to the Claude register.

**Icons:** SVG only, drawn inline. No emoji anywhere in the UI.

## 2b. The Spotify shell (2026-08-04)

Tanner: *"make the UI exactly like spotify just with my style"* — which resolves
the usual ambiguity in his "make it like X" rule by naming both halves.
**Spotify supplies the layout; the design language above supplies everything
visual.** ~~Nothing of Spotify's colour, typography or iconography is used, and
its brand green is replaced by the accent, which still means only *live*.~~

### Reversed (2026-08-16): Spotify's colour, not just its layout

Tanner, on trying Phase 7's sections: *"make the color scheme more like
spotify."* Asked to confirm scope (neutrals only, or the accent hue too, since
the line above was a deliberate decision) — his answer was explicit: **both**.
This is not a silent re-litigation of the 2026-08-04 decision; it is him
overriding it directly, which is the one thing that is allowed to.

**Tokens are Spotify's own values now** — `--field #0a0a0a`, `--panel
#121212` (Spotify's real base surface), `--raised #242424`, **`--accent
#1ed760`** (their current green). "Accent means live" is unchanged as a
*rule* — only the hue changed. Re-verified, not assumed: accent-as-text
(the playing row's track name, a playing card's title) measures **9.76:1 on
`--panel`, 8.09:1 on `--raised`** — comfortably past 4.5:1, because a
saturated colour at full lightness clears a bar that a desaturated grey
(`--ink-4`, 3.0:1) could not. Every non-text accent use (icons, the focus
ring, the volume/EQ thumb, status dots) clears 3:1 on every surface too.

### Second pass (2026-08-04), after "make it match spotify more closely"

- **The hero wash is pulled from the page's own cover art**, which is the trait
  that most makes a Spotify page recognisable. Extraction averages hue as a
  vector (so reds either side of 0° do not cancel), weights by saturation, and
  then **clamps saturation to 30% and lightness to 19%** — a full-strength
  album colour would fight the accent, which is the only colour here allowed
  to mean anything. Every tile of a cover reports its colour, because the
  first station often has no logo and taking only its colour left most pages
  unwashed.
- **Back / forward history**, and a top bar that is transparent over the wash
  and only gains a surface once the page scrolls under it — with the page
  title and a small play button fading in as the hero leaves.
- **Library panel rebuilt**: `Genres` / `Countries` filter chips, coloured
  tiles, two-line rows (`Genre · 6,374 stations`).
- **"Browse all" genre wall.** Genres have no artwork and Spotify's own answer
  for them is a flat colour card, so this is the single surface where colour
  carries identity — kept darker and less saturated than Spotify's.
- Header titles scale down with length rather than wrapping (76 → 32px).
- The now-playing rail became stacked cards, and gained recently-played.

Structure taken from Spotify:

- Floating rounded panels over a dark field, with a gap between them, rather
  than one continuous surface.
- Left column split in two: a small nav panel, then a taller library panel
  that scrolls independently.
- Centre panel with a sticky top bar, a hero header (large art, kind label,
  oversized title, metadata line), a large circular play button beneath it,
  then a dense table.
- Table row whose index number becomes a play control on hover.
- Horizontal shelves of cards for the opening screen.
- Right "now playing" panel, toggleable.
- Full-width bottom bar in three zones: art + track, centred transport, volume.

### Local files un-force one departure (2026-08-16)

The "no seek bar" rule was a statement about live radio, not about audio. A
local file has a duration and an inside, so file mode shows the seek bar the
radio deliberately never had, in the same slot where radio shows LIVE +
elapsed. The two never appear together; the mode is the medium.

The EQ sliders are the one place slider orientation carries meaning: ten
vertical thumbs together draw the frequency response. Beware the global
`input[type="range"]` styling — its element+attribute selector (0-1-1)
outranks a lone class (0-1-0), which silently flattened the vertical sliders
until the rule became `input[type="range"].eq-slider`.

### Where radio forces a departure

These are not stylistic liberties. Copying Spotify here would mean lying about
what a live stream is:

| Spotify | Pulse | Why |
|---|---|---|
| Seek bar with duration | `LIVE` + elapsed, non-interactive | A stream has no length and no seek. A draggable timeline would be fiction. |
| Shuffle | **Surprise** — a random high-quality station | There is no queue to shuffle. |
| Next track | **Next discovery** | Same reason; "next" means the next thing worth hearing. |
| Repeat | *omitted entirely* | Nothing to repeat. A dead control is worse than a missing one. |
| Duration column | **Quality** (bitrate · codec) | Radio's scannable numeric column is fidelity, not length. |
| Album column | **Why it matched** | The ranked list has to justify itself; that is the product. |

Station logos come from the directory's `favicon` field, fetched **in Rust**
and cached to disk — the page's content policy permits no remote images, so
rendering a list can never make the webview call out to a station's host.
About a third of stations have no usable logo, so the monogram fallback is a
normal case and is designed, not an accident. A genre's cover is a 2×2 of its
first four stations rather than whichever one ranked first: a genre is not one
station, and the largest element on the page should not be arbitrary.

⚑ **Artwork exposed a Tauri trap worth remembering.** A command declared as a
plain `fn` runs on the **main thread**, so eighty rows became eighty blocking
HTTP fetches queued on the thread that draws the window — no artwork ever
appeared and the interface stopped responding. The command is `async` with the
fetch on a blocking worker, and rows only request art once they are near the
viewport.

## 3. Information architecture

```
┌────────────┬──────────────────────────────────────────┐
│  BROWSE    │  SEARCH                                  │
│            │  ────────────────────────────────────────│
│  genres    │  results — one row per station           │
│  (counts)  │    name · country · codec/bitrate        │
│            │    genres · why it matched               │
│            │                                          │
├────────────┴──────────────────────────────────────────┤
│  PLAYER — always present, never covers content        │
└───────────────────────────────────────────────────────┘
```

Three regions, because the product is three questions: *what exists* (browse),
*what matches* (search), *what is playing* (player). A station detail panel
would be a fourth question the user has not asked yet — deferred.

**Left, browse:** top-level genres with station counts, expanding into the
taxonomy. Counts are the point: they tell you where the music actually is
before you click.

**Centre, results:** the working surface. Left-aligned labels, right-aligned
numbers, predictable columns. Every hit says *why* it matched — "via genre:
progressive metal" or "via text match" — because a ranked list that will not
explain itself cannot be trusted or corrected.

**Bottom, player:** now playing, transport, volume, stream health. Persistent so
playback survives navigation, which is the whole reason playback lives in Rust.

## 4. Components

Each defines default / hover / active / focus / disabled / loading / empty /
error.

| Component | Purpose | Notable states |
|---|---|---|
| `SearchField` | the primary input | focused, searching, no-results |
| `StationRow` | one result | playing (accent), hover, connecting, failed |
| `GenreTree` | browse by taxonomy | expanded, selected, empty branch |
| `PlayerBar` | transport + now playing | idle, connecting, playing, stalled, error |
| `MetaChip` | codec, bitrate, country | plain only — never accented |
| `EmptyState` | no results, nothing playing | with the next action named |
| `CommandPalette` | `Ctrl+K`; actions and jumps | filtering, no-match, keyboard selection |
| `EvidenceBars` | a genre share, as proportion | wide (hero) and stacked (300px panel) |
| `RouteTrail` | taxonomy path from taste to genre | connector steps are inert, not links |
| `EqPanel` | 10-band EQ off the player bar | trigger accent-lit only while shaping sound; focus returns on close |
| `DropOverlay` | a file is over the window | says what dropping will do |
| seek row | file transport | replaces the LIVE row only in file mode |

The bars have two forms on purpose. The three-column hero layout squeezed its
track to 16px in the now-playing panel, where a 46% fill and a 9% fill are 7px
and 1px and the bar measures nothing; the stacked form puts name and share on
one line with the bar full width beneath.

**Loading is not a spinner over everything.** Search is local and returns in
milliseconds; a spinner would flash and be noise. Connecting to a *stream* is
slow and uncertain, so that gets explicit feedback in the player bar.

## 5. Interaction model

Keyboard-first, because the dominant action repeats.

| Key | Action |
|---|---|
| `Ctrl+K` | command palette — actions, and a jump to any genre or country |
| `/` | focus search |
| `↑` `↓` | move the selection through results |
| `Home` `End` | first / last result |
| `Enter` | play the selected station |
| `Space` | play/pause (only when nothing else has focus) |
| `Esc` | clear the search text, then release focus; closes any overlay |

Visible focus everywhere, never `outline: none`. Focus follows the user's last
intent rather than jumping to the top on every keystroke.

Two rules learned by getting them wrong, and both now enforced in code:

- **A focused control owns its own keys.** Row selection listened on `window`
  and swallowed `↑`/`↓` everywhere, which left the volume slider and all three
  Tune sliders reachable by Tab and then completely unusable — a range input
  is arrow-operable by spec. Anything focused that is an input, select,
  textarea or contenteditable now keeps its keys; only `Esc` still passes
  through.
- **Every overlay hands focus back when it closes.** `focus()` on `<body>`
  silently does nothing, so an overlay that "restores" focus to whatever was
  active before can strand the user at the top of the page. Restore to the
  trigger, and fall back to the main region when there was no trigger. Two
  overlays shipped with this fault before it was caught by testing focus
  immediately after `Esc`.

## 6. State map

```
idle ──play──> connecting ──stream ok──> playing ──pause──> paused
                    │                        │
                 failure                  stall
                    ↓                        ↓
                  error <───────────────── stalled
```

Every one of these is visible in the player bar. **Connecting and stalled are
distinct on purpose**: a stream that has not started and a stream that has
stopped feel identical if both just say "loading", and the measured reality is
that ~10% of stations never connect at all.

Errors name the station and stay until dismissed or superseded. A stream that
fails is not a modal — the user should be able to pick another row immediately.

## 7. Motion

Nothing over 240ms. Route and panel fades 180ms with a 4px rise on
`cubic-bezier(0.22, 1, 0.36, 1)`. Row hover is a 90ms background change, no
transform. The playing indicator does not pulse or bounce — it is a state, not
an event.

Everything collapses to a 90ms opacity fade under `prefers-reduced-motion`.

## 8. What this UI deliberately does not have yet

*(Rewritten 2026-08-15. This section used to say journeys and artist
similarity were CLI-only, which stopped being true in Phase 4.)*

Both shipped, along with the thing they were waiting on: the now-playing panel
shows what the station has actually been **heard** playing, with the size of
the evidence stated — "from 4 identified plays of 5 heard" — rather than
implied. A portrait built from two songs must not read like one built from two
hundred.

Still absent, each for a reason:

- **Collections.** Deferred on a measurement, not a preference: the real
  database holds 1 favourite and 0 listens, so a folder system is ceremony.
  The need behind it is served by a searchable saved facet and a palette that
  jumps anywhere. See the roadmap entry for the alternative worth considering
  first — grouping saved stations by what they are *heard* playing, which
  needs no schema and no maintenance.
- **A claims-vs-heard comparison surface.** The CLI's `profile` shows both
  sides; the app shows only the heard side. Putting the contradiction on
  screen is interesting, but it would be the fifth place the same data
  appears, and it is not yet clear what a listener would *do* with it.
- **Anything that presents observed evidence as decisive.** It is not: the
  ranking still weights popularity above it. Until that changes, the UI must
  not imply otherwise.
