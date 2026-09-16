//! Dev harness around pulse-core: ingest, search, stats.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{anyhow, bail, Result};
use pulse_core::{HttpClient, IngestStats, RbStation};

const PAGE_SIZE: usize = 10_000;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        print_usage();
        return Ok(());
    };
    let opts = Opts::parse(&args[1..])?;
    match cmd.as_str() {
        "ingest" => ingest(&opts),
        "search" => run_search(&opts),
        "stats" => show_stats(&opts),
        "taxonomy" => load_taxonomy(&opts),
        "dedupe" => dedupe(&opts),
        "health" => health(&opts),
        "facets" => facets(&opts),
        "observed" => observed(&opts),
        "sync" => sync(&opts),
        "gems" => gems(&opts),
        "taste" => taste(&opts),
        "foryou" => for_you(&opts),
        "taxonomy-build" => build_taxonomy(&opts),
        "browse" => browse(&opts),
        "listen" => listen(&opts),
        "play" => play(&opts),
        "play-file" => play_file_cmd(&opts),
        "alike" => alike(&opts),
        "scan" => scan(&opts),
        "tracks" => tracks(&opts),
        "discover" => discover(&opts),
        "song" => song(&opts),
        "devices" => devices(),
        "library" => library_path(&args[1..]),
        "probe" => probe(&opts),
        "log" => log_plays(&opts),
        "resolve" => resolve_artists_cmd(&opts),
        "profile" => station_profile(&opts),
        "similar" => similar(&opts),
        "origins" => origins(&opts),
        "journey" => journey(&opts),
        other => {
            print_usage();
            bail!("unknown command: {other}");
        }
    }
}

fn print_usage() {
    println!(
        "pulse — dev harness\n\n\
         usage:\n  \
         pulse ingest [--pages N] [--db PATH]     full Radio Browser pull\n  \
         pulse sync [--db PATH]                   pull only what changed since last time\n  \
         pulse gems [genre] [--limit N]           excellent stations nobody is listening to\n  \
         pulse taste [--db PATH]                  what Pulse has worked out you like\n  \
         pulse foryou [--limit N] [sliders]       stations to try next, and why\n    \
           sliders: --underground|--popular  --familiar|--experimental  --local|--worldwide\n  \
         pulse search <query> [--limit N] [--db PATH]\n  \
         pulse browse <genre> [--limit N] [--db PATH]\n  \
         pulse similar <artist> [--limit N] [--db PATH]   stations that play music like them\n  \
         pulse origins <genre>                            where a genre came from\n  \
         pulse journey <genre> to <genre>                 a route between two genres\n  \
         pulse play <query> [--seconds N] [--db PATH]     play a station out loud\n  \
         pulse play-file <path> [--seek S] [--record PATH]  play a local audio file\n  \
         pulse alike <file or artist> [--limit N]        music like this song\n  \
         pulse scan <folder> [--db PATH]                 index local music\n  \
         pulse tracks [query] [--limit N] [--db PATH]    browse the local library\n  \
         pulse discover [--limit N] [--db PATH]          artists your library points at\n  \
         pulse library [PATH]                            show or set the shared library path\n  \
         pulse song <artist> - <title>                   everything known about one song\n  \
         pulse devices                                   output devices, default first\n  \
         pulse listen <query> [--seconds N] [--db PATH]   read a stream's now-playing\n  \
         pulse probe [--limit N] [--seconds N] [--db PATH] metadata yield across a sample\n  \
         pulse log [--limit N] [--seconds N] [--db PATH]  sweep stations, record what plays\n  \
         pulse resolve [--limit N] [--db PATH]            identify logged artists (1 req/s)\n  \
         pulse profile <station> [--db PATH]              claimed genres vs observed\n  \
         pulse taxonomy [--db PATH]               load the seed, map station tags\n  \
         pulse dedupe [--db PATH]                 fold records sharing a stream URL\n  \
         pulse health [--limit N] [--seconds N]   verify streams Pulse can actually play\n  \
         pulse facets [--db PATH]                 route tags into era/place/format/language\n  \
         pulse observed [--db PATH]               make what stations were HEARD playing findable\n  \
         pulse taxonomy-build [--out PATH]        refetch the seed from the web\n  \
         pulse stats [--db PATH]"
    );
}

struct Opts {
    db: PathBuf,
    out: PathBuf,
    limit: usize,
    pages: Option<usize>,
    seconds: u64,
    resolve: bool,
    refresh: bool,
    record: Option<PathBuf>,
    seek: Option<f64>,
    sliders: pulse_core::Sliders,
    words: Vec<String>,
}

impl Opts {
    fn parse(rest: &[String]) -> Result<Self> {
        let mut opts = Opts {
            // Empty means "nobody said" -- resolved below against the same
            // rule the app uses, rather than against the working directory.
            db: PathBuf::new(),
            out: PathBuf::from("crates/pulse-core/data/taxonomy.json"),
            limit: 15,
            pages: None,
            seconds: 30,
            resolve: false,
            refresh: false,
            record: None,
            seek: None,
            sliders: pulse_core::Sliders::default(),
            words: Vec::new(),
        };
        let mut it = rest.iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--db" => opts.db = it.next().ok_or_else(|| anyhow!("--db needs a path"))?.into(),
                "--out" => {
                    opts.out = it.next().ok_or_else(|| anyhow!("--out needs a path"))?.into()
                }
                "--limit" => {
                    opts.limit = it.next().ok_or_else(|| anyhow!("--limit needs a number"))?.parse()?
                }
                "--pages" => {
                    opts.pages =
                        Some(it.next().ok_or_else(|| anyhow!("--pages needs a number"))?.parse()?)
                }
                "--seconds" => {
                    opts.seconds =
                        it.next().ok_or_else(|| anyhow!("--seconds needs a number"))?.parse()?
                }
                // The sliders are named by their poles rather than by number:
                // `--underground` reads better than `--popularity -1`, and
                // the poles are the product's own language.
                "--underground" => opts.sliders.popularity = -1.0,
                "--popular" => opts.sliders.popularity = 1.0,
                "--familiar" => opts.sliders.adventure = -1.0,
                "--experimental" => opts.sliders.adventure = 1.0,
                "--local" => opts.sliders.reach = -1.0,
                "--worldwide" => opts.sliders.reach = 1.0,
                "--resolve" => opts.resolve = true,
                "--refresh" => opts.refresh = true,
                "--seek" => {
                    opts.seek = Some(
                        it.next()
                            .ok_or_else(|| anyhow!("--seek needs seconds"))?
                            .parse()
                            .map_err(|_| anyhow!("--seek needs a number of seconds"))?,
                    )
                }
                "--record" => {
                    opts.record =
                        Some(it.next().ok_or_else(|| anyhow!("--record needs a path"))?.into())
                }
                _ => opts.words.push(arg.clone()),
            }
        }
        // Resolve last: a --db anywhere in the arguments has been seen by now,
        // and everything without one lands on the same library the app opens.
        if opts.db.as_os_str().is_empty() {
            opts.db = pulse_core::resolve_db_path(None)?;
        }
        Ok(opts)
    }
}

fn ingest(opts: &Opts) -> Result<()> {
    let mut conn = pulse_core::open_db(&opts.db)?;
    let client = pulse_core::http_client()?;
    let started = Instant::now();
    let mut totals = IngestStats::default();
    let mut offset = 0;
    let mut page_no = 0;
    loop {
        let page = fetch_with_failover(&client, PAGE_SIZE, offset)?;
        let fetched = page.len();
        let s = pulse_core::upsert_stations(&mut conn, &page)?;
        totals.inserted += s.inserted;
        totals.updated += s.updated;
        totals.skipped += s.skipped;
        page_no += 1;
        println!(
            "page {page_no}: {fetched} fetched, {} new, {} updated, {} skipped",
            s.inserted, s.updated, s.skipped
        );
        offset += PAGE_SIZE;
        if fetched < PAGE_SIZE || opts.pages.is_some_and(|max| page_no >= max) {
            break;
        }
    }
    pulse_core::set_meta(&conn, "last_ingest_utc", &pulse_core::now_utc())?;
    // Tags changed, so the genre mapping derived from them is now stale.
    let seed = pulse_core::embedded_seed();
    pulse_core::load_seed(&mut conn, &seed)?;
    let mapped = pulse_core::map_station_tags(&mut conn)?;
    // New rows arrive un-deduplicated; fold them before anyone searches.
    let deduped = pulse_core::collapse_duplicates(&mut conn)?;
    pulse_core::checkpoint(&conn)?;
    let db = pulse_core::stats(&conn)?;
    println!(
        "done in {:.1}s: {} stations, {} tags, {} countries ({} new, {} updated, {} skipped)",
        started.elapsed().as_secs_f32(),
        db.stations,
        db.tags,
        db.countries,
        totals.inserted,
        totals.updated,
        totals.skipped
    );
    println!(
        "genres: {} in taxonomy, {} stations classified ({:.0}%)",
        db.genres,
        mapped.stations_with_genre,
        100.0 * mapped.stations_with_genre as f32 / db.stations.max(1) as f32
    );
    println!(
        "duplicates: {} records folded into {} streams",
        deduped.collapsed, deduped.groups
    );
    Ok(())
}

/// Pull only what changed since the last look.
///
/// Pages the directory newest-change-first and stops at the first record the
/// library already has, so a routine refresh costs a page or two instead of
/// the seven a full pull needs.
fn sync(opts: &Opts) -> Result<()> {
    let mut conn = pulse_core::open_db(&opts.db)?;
    let Some(watermark) = pulse_core::ingest::change_watermark(&conn)? else {
        bail!("nothing ingested yet — run `pulse ingest` first");
    };
    println!("changes since {watermark}\n");

    let client = pulse_core::http_client()?;
    let started = Instant::now();
    let mut totals = IngestStats::default();
    let mut offset = 0usize;
    let mut reached_known = false;
    // A guard, not an expectation: without it a watermark that never matches
    // would walk the entire directory one page at a time.
    const MAX_PAGES: usize = 40;
    const PAGE: usize = 500;

    for page in 0..MAX_PAGES {
        let stations = pulse_core::ingest::fetch_changed_page(
            &client,
            pulse_core::SERVERS[0],
            PAGE,
            offset,
        )?;
        if stations.is_empty() {
            break;
        }
        // Keep only what is genuinely newer; the page that straddles the
        // watermark is half old.
        let fresh: Vec<_> = stations
            .iter()
            .filter(|s| {
                s.lastchangetime_iso8601
                    .as_deref()
                    .is_some_and(|t| t > watermark.as_str())
            })
            .cloned()
            .collect();
        reached_known = fresh.len() < stations.len();

        let stats = pulse_core::upsert_stations(&mut conn, &fresh)?;
        totals.inserted += stats.inserted;
        totals.updated += stats.updated;
        totals.skipped += stats.skipped;
        println!(
            "page {}: {} changed, {} new, {} updated",
            page + 1,
            fresh.len(),
            stats.inserted,
            stats.updated
        );
        if reached_known {
            break;
        }
        offset += PAGE;
    }

    if !reached_known {
        println!("\nstopped at the page cap — run again to continue");
    }

    // Everything derived from stations has to follow, or the new rows are
    // invisible to search and absent from every facet.
    let seed = pulse_core::embedded_seed();
    pulse_core::load_seed(&mut conn, &seed)?;
    pulse_core::map_station_tags(&mut conn)?;
    pulse_core::collapse_duplicates(&mut conn)?;
    pulse_core::classify_tags(&mut conn)?;
    pulse_core::checkpoint(&conn)?;

    let db = pulse_core::stats(&conn)?;
    println!(
        "\n{} new, {} updated, {} skipped in {:.1}s",
        totals.inserted,
        totals.updated,
        totals.skipped,
        started.elapsed().as_secs_f32()
    );
    println!("library: {} reachable stations", db.stations);
    println!("note: the directory's deletions are not visible this way — a full `ingest` still catches those");
    Ok(())
}

fn gems(opts: &Opts) -> Result<()> {
    let conn = pulse_core::open_db(&opts.db)?;
    let genre = (!opts.words.is_empty()).then(|| opts.words.join(" "));
    let hits = pulse_core::hidden_gems(&conn, genre.as_deref(), opts.limit)?;
    if hits.is_empty() {
        println!("no gems found — try a broader genre, or run `pulse health` first");
        return Ok(());
    }
    println!(
        "high fidelity, classified, reachable, and almost nobody is listening{}\n",
        genre.map(|g| format!(" — {g}")).unwrap_or_default()
    );
    for (i, hit) in hits.iter().enumerate() {
        println!(
            "{:>2}. {}  [{}]  {} {}  ({} votes)",
            i + 1,
            hit.name,
            hit.country_code.as_deref().unwrap_or("--"),
            hit.codec.as_deref().unwrap_or("?"),
            hit.bitrate.map_or_else(|| "?".into(), |b| format!("{b}k")),
            hit.votes
        );
        let why = hit.matched_genre.as_deref().unwrap_or("not yet verified");
        println!("    {why} · {}", hit.tags.join(", "));
    }
    Ok(())
}

/// Make what stations were *heard* playing findable, not just reportable.
fn observed(opts: &Opts) -> Result<()> {
    let mut conn = pulse_core::open_db(&opts.db)?;
    let stats = pulse_core::map_observed_genres(&mut conn)?;
    pulse_core::checkpoint(&conn)?;
    println!(
        "{} stations profiled from what they were heard playing",
        stats.stations
    );
    println!(
        "{} genre links backed by evidence: {} the station never claimed, \
         {} where its own tags are corroborated",
        stats.links, stats.heard_only, stats.corroborated
    );
    Ok(())
}

fn facets(opts: &Opts) -> Result<()> {
    let mut conn = pulse_core::open_db(&opts.db)?;
    let stats = pulse_core::classify_tags(&mut conn)?;
    pulse_core::checkpoint(&conn)?;
    let total = stats.total().max(1);
    let line = |label: &str, n: i64| {
        println!("  {:>6} ({:>4.1}%)  {label}", n, 100.0 * n as f32 / total as f32);
    };
    println!("{} tags routed:\n", stats.total());
    line("genre — resolves to the taxonomy", stats.genre);
    line("era — a decade or a period word", stats.era);
    line("format — what kind of station, not what it plays", stats.format);
    line("place — country, state or region", stats.place);
    line("language", stats.language);
    line("noise — says nothing at all", stats.noise);
    line("unknown — no rule matched yet", stats.unknown);

    // Tag counts flatter. What matters is how many stations a facet reaches.
    let total: i64 = pulse_core::stats(&conn)?.stations;
    println!("\nstations each facet reaches (of {total}):");
    for (facet, stations) in pulse_core::facets::coverage(&conn)? {
        println!(
            "  {:>6} ({:>4.1}%)  {facet}",
            stations,
            100.0 * stations as f32 / total.max(1) as f32
        );
    }

    let decades = pulse_core::decades(&conn)?;
    if !decades.is_empty() {
        println!("\ndecades the library carries:");
        for (decade, stations) in &decades {
            println!("  {decade}s  {stations} stations");
        }
    }
    Ok(())
}

fn health(opts: &Opts) -> Result<()> {
    let mut conn = pulse_core::open_db(&opts.db)?;
    let targets = pulse_core::targets_for_health(&conn, opts.limit.max(1))?;
    if targets.is_empty() {
        bail!("nothing to check — run `pulse ingest` first");
    }
    let timeout = std::time::Duration::from_secs(opts.seconds.clamp(3, 60));
    println!(
        "checking {} streams, {}s each, never-checked first...",
        targets.len(),
        timeout.as_secs()
    );
    let started = Instant::now();
    // Check-and-record in batches: a sweep of thousands that holds every
    // result in memory until the end loses all of it if the run is cut
    // short, and long sweeps are exactly the ones that get cut short.
    let mut stats = pulse_core::HealthStats::default();
    for (i, batch) in targets.chunks(500).enumerate() {
        let results = pulse_core::health::check(batch, timeout, 12);
        let s = pulse_core::health::record(&mut conn, &results)?;
        stats.checked += s.checked;
        stats.ok += s.ok;
        stats.no_audio += s.no_audio;
        stats.playlist += s.playlist;
        stats.unreachable += s.unreachable;
        println!(
            "  batch {}: {} checked, {} ok  ({} of {} done)",
            i + 1,
            s.checked,
            s.ok,
            stats.checked,
            targets.len()
        );
    }
    pulse_core::checkpoint(&conn)?;

    let pct = |n: usize| 100.0 * n as f32 / stats.checked.max(1) as f32;
    println!(
        "\n{} checked in {:.0}s",
        stats.checked,
        started.elapsed().as_secs_f32()
    );
    println!("  {:>5} ({:>4.0}%)  serving audio", stats.ok, pct(stats.ok));
    println!(
        "  {:>5} ({:>4.0}%)  connected but no audio",
        stats.no_audio,
        pct(stats.no_audio)
    );
    println!(
        "  {:>5} ({:>4.0}%)  playlist or page, not a stream",
        stats.playlist,
        pct(stats.playlist)
    );
    println!(
        "  {:>5} ({:>4.0}%)  unreachable",
        stats.unreachable,
        pct(stats.unreachable)
    );

    let summary = pulse_core::health::summary(&conn)?;
    println!(
        "\nlibrary: {} verified working, {} failing repeatedly, {} never checked",
        summary.ok, summary.failing, summary.unchecked
    );
    Ok(())
}

fn dedupe(opts: &Opts) -> Result<()> {
    let mut conn = pulse_core::open_db(&opts.db)?;
    let before = pulse_core::stats(&conn)?.stations;
    let stats = pulse_core::collapse_duplicates(&mut conn)?;
    pulse_core::checkpoint(&conn)?;
    let after = pulse_core::stats(&conn)?.stations;
    println!(
        "{} records folded into {} streams; {} tag links inherited",
        stats.collapsed, stats.groups, stats.tags_merged
    );
    println!("reachable stations: {before} -> {after}");
    Ok(())
}

fn load_taxonomy(opts: &Opts) -> Result<()> {
    let mut conn = pulse_core::open_db(&opts.db)?;
    let t0 = Instant::now();
    let seed = pulse_core::embedded_seed();
    let t_parse = t0.elapsed();
    let t1 = Instant::now();
    let loaded = pulse_core::load_seed(&mut conn, &seed)?;
    let t_load = t1.elapsed();
    let t2 = Instant::now();
    let mapped = pulse_core::map_station_tags(&mut conn)?;
    let t_map = t2.elapsed();
    let t3 = Instant::now();
    pulse_core::checkpoint(&conn)?;
    println!(
        "timing: parse {:.1}s, load {:.1}s, map {:.1}s, checkpoint {:.1}s",
        t_parse.as_secs_f32(),
        t_load.as_secs_f32(),
        t_map.as_secs_f32(),
        t3.elapsed().as_secs_f32()
    );
    let total: i64 = pulse_core::stats(&conn)?.stations;
    println!("seed: {}", seed.source);
    println!(
        "loaded: {} genres, {} parent links, {} aliases",
        loaded.genres, loaded.edges, loaded.aliases
    );
    println!(
        "mapped: {} stations ({:.0}% of {total}), {} station-genre links",
        mapped.stations_with_genre,
        100.0 * mapped.stations_with_genre as f32 / total.max(1) as f32,
        mapped.links
    );
    println!(
        "tags:   {} matched a genre, {} did not (era, place, format and noise)",
        mapped.tags_matched, mapped.tags_unmatched
    );
    Ok(())
}

fn build_taxonomy(opts: &Opts) -> Result<()> {
    let client = pulse_core::http_client()?;
    println!("fetching MusicBrainz vocabulary and Wikidata genre graph...");
    let seed = pulse_core::build_seed(&client)?;
    let json = pulse_core::seed_to_json(&seed)?;
    std::fs::write(&opts.out, &json)?;
    println!(
        "wrote {} ({} genres, {} edges, {} aliases, {:.0} KB)",
        opts.out.display(),
        seed.genres.len(),
        seed.edges.len(),
        seed.aliases.len(),
        json.len() as f32 / 1024.0
    );
    println!("rebuild to embed it: cargo test");
    Ok(())
}

fn browse(opts: &Opts) -> Result<()> {
    if opts.words.is_empty() {
        bail!("usage: pulse browse <genre> [--limit N] [--db PATH]");
    }
    let conn = pulse_core::open_db(&opts.db)?;
    let query = opts.words.join(" ");
    let Some((id, name)) = pulse_core::resolve_genre(&conn, &query)? else {
        println!("\"{query}\" is not a genre in the taxonomy");
        return Ok(());
    };
    let total = pulse_core::station_count(&conn, id)?;
    let subgenres = pulse_core::descendants(&conn, id)?;
    println!("{name} — {total} stations, {} subgenres", subgenres.len());
    let children = pulse_core::children_with_counts(&conn, id)?;
    if children.is_empty() {
        println!("  (no subgenres)");
        return Ok(());
    }
    let mut children = children;
    children.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (child, count) in children.iter().take(opts.limit) {
        println!("  {count:>6}  {child}");
    }
    if children.len() > opts.limit {
        println!("  ... {} more", children.len() - opts.limit);
    }
    Ok(())
}

fn fetch_with_failover(client: &HttpClient, limit: usize, offset: usize) -> Result<Vec<RbStation>> {
    let mut last_err = None;
    for base in pulse_core::SERVERS {
        match pulse_core::fetch_page(client, base, limit, offset) {
            Ok(page) => return Ok(page),
            Err(e) => {
                eprintln!("  {base}: {e}");
                last_err = Some(e);
            }
        }
    }
    Err(last_err.expect("SERVERS is non-empty").into())
}

fn run_search(opts: &Opts) -> Result<()> {
    if opts.words.is_empty() {
        bail!("usage: pulse search <query> [--limit N] [--db PATH]");
    }
    let conn = pulse_core::open_db(&opts.db)?;
    let query = opts.words.join(" ");
    let hits = pulse_core::search(&conn, &query, opts.limit)?;
    if hits.is_empty() {
        println!("no matches for \"{query}\"");
        return Ok(());
    }
    for (i, hit) in hits.iter().enumerate() {
        let cc = hit.country_code.as_deref().unwrap_or("--");
        let codec = hit.codec.as_deref().unwrap_or("?");
        let kbps = hit.bitrate.map_or_else(|| "?".into(), |b| format!("{b}k"));
        println!(
            "{:>2}. {}  [{cc}]  {codec} {kbps}  ({} clicks, {} votes)",
            i + 1,
            hit.name,
            hit.clicks,
            hit.votes
        );
        // The app draws this distinction; the harness must not blur it. A
        // station Pulse only ever *heard* play a genre is making no claim
        // about itself, and saying "via genre" would put words in its mouth.
        match &hit.matched_genre {
            Some(genre) if hit.observed_only => println!("    heard playing: {genre}"),
            Some(genre) if hit.genre_exact => println!("    via genre: {genre}"),
            Some(genre) => println!("    via subgenre: {genre}"),
            None => println!("    via text match"),
        }
        if !hit.tags.is_empty() {
            println!("    {}", hit.tags.join(", "));
        }
    }
    Ok(())
}

fn similar(opts: &Opts) -> Result<()> {
    if opts.words.is_empty() {
        bail!("usage: pulse similar <artist> [--limit N] [--db PATH]");
    }
    let mut conn = pulse_core::open_db(&opts.db)?;
    let name = opts.words.join(" ");
    if opts.refresh {
        if let Some(existing) = pulse_core::find_cached(&conn, &name)? {
            conn.execute("DELETE FROM artists WHERE id = ?1", [existing.id])?;
        }
    }
    let cached = pulse_core::find_cached(&conn, &name)?.is_some();
    let client = pulse_core::http_client()?;
    let Some(artist) = pulse_core::resolve_and_store(&mut conn, &client, &name)? else {
        println!("MusicBrainz has no confident match for \"{name}\"");
        return Ok(());
    };
    println!(
        "{}{}  (MusicBrainz score {}{})",
        artist.name,
        artist
            .country
            .as_deref()
            .map(|c| format!(" [{c}]"))
            .unwrap_or_default(),
        artist.match_score,
        if cached { ", cached" } else { "" }
    );

    let vector = pulse_core::genre_vector(&conn, artist.id)?;
    let shown: Vec<String> = vector
        .iter()
        .take(6)
        .map(|(g, w)| format!("{g} {w:.2}"))
        .collect();
    println!("genre vector: {}\n", shown.join(" · "));

    let hits = pulse_core::matching_stations(&conn, artist.id, opts.limit)?;
    if hits.is_empty() {
        println!("no station in the database claims any of those genres");
        return Ok(());
    }
    for (i, hit) in hits.iter().enumerate() {
        println!(
            "{:>2}. {}  [{}]  {}  ({} votes)",
            i + 1,
            hit.name,
            hit.country_code.as_deref().unwrap_or("--"),
            hit.bitrate.map_or_else(|| "?".into(), |b| format!("{b}k")),
            hit.votes
        );
        println!(
            "    affinity {:.3} — plays {}",
            hit.affinity,
            hit.shared_genres.join(", ")
        );
    }
    pulse_core::checkpoint(&conn)?;
    Ok(())
}

fn origins(opts: &Opts) -> Result<()> {
    if opts.words.is_empty() {
        bail!("usage: pulse origins <genre>");
    }
    let conn = pulse_core::open_db(&opts.db)?;
    let query = opts.words.join(" ");
    let Some((id, name)) = pulse_core::resolve_genre(&conn, &query)? else {
        println!("\"{query}\" is not a genre in the taxonomy");
        return Ok(());
    };
    let line = pulse_core::ancestors(&conn, id)?;
    if line.is_empty() {
        println!("{name} descends from nothing else in the graph — it is a root.");
        return Ok(());
    }
    println!("{name} descends from:\n");
    for (depth, ancestor) in line.iter().enumerate() {
        println!("{}└─ {ancestor}", "   ".repeat(depth));
    }
    Ok(())
}

fn journey(opts: &Opts) -> Result<()> {
    let split = opts.words.iter().position(|w| w.eq_ignore_ascii_case("to"));
    let Some(at) = split else {
        bail!("usage: pulse journey <genre> to <genre>");
    };
    let (from_words, to_words) = opts.words.split_at(at);
    let (from_q, to_q) = (from_words.join(" "), to_words[1..].join(" "));
    if from_q.is_empty() || to_q.is_empty() {
        bail!("usage: pulse journey <genre> to <genre>");
    }
    let conn = pulse_core::open_db(&opts.db)?;
    let Some((from_id, _)) = pulse_core::resolve_genre(&conn, &from_q)? else {
        bail!("\"{from_q}\" is not a genre in the taxonomy");
    };
    let Some((to_id, _)) = pulse_core::resolve_genre(&conn, &to_q)? else {
        bail!("\"{to_q}\" is not a genre in the taxonomy");
    };
    match pulse_core::shortest_path(&conn, from_id, to_id)? {
        None => println!("no route between \"{from_q}\" and \"{to_q}\" in the graph"),
        Some(path) => {
            for (i, step) in path.iter().enumerate() {
                let count = pulse_core::resolve_genre(&conn, step)?
                    .map(|(id, _)| pulse_core::station_count(&conn, id))
                    .transpose()?
                    .unwrap_or(0);
                if i > 0 {
                    println!("  ↓");
                }
                println!("{step}  ({count} stations)");
            }
        }
    }
    Ok(())
}

/// Music like this: a file (identified by its own tags) or an artist name.
///
/// Identification, never estimation -- the Music DNA rejection stands. The
/// file names its artist, MusicBrainz supplies the artist's sound, and the
/// answers come from the library: similar artists by vector overlap, real
/// songs those artists were heard playing on air, and stations covering the
/// sound.
fn alike(opts: &Opts) -> Result<()> {
    if opts.words.is_empty() {
        bail!("usage: pulse alike <file or artist> [--limit N] [--db PATH]");
    }
    let input = opts.words.join(" ");
    let path = PathBuf::from(&input);

    let (artist_name, from_title) = if path.is_file() {
        let (_, tags) = pulse_core::FileDecoder::open(&path)?;
        match tags.artist {
            Some(artist) => (artist, tags.title),
            None => bail!(
                "this file carries no artist tag, so it cannot be identified yet \
                 — fingerprint identification is on the roadmap (Phase 6c). \
                 Tag the file, or pass the artist's name directly."
            ),
        }
    } else {
        (input, None)
    };

    let mut conn = pulse_core::open_db(&opts.db)?;
    let client = pulse_core::http_client()?;
    let Some(artist) = pulse_core::resolve_and_store(&mut conn, &client, &artist_name)? else {
        println!("MusicBrainz has no confident match for \"{artist_name}\"");
        return Ok(());
    };
    match &from_title {
        Some(title) => println!("{} — {}\n", artist.name, title),
        None => println!("{}\n", artist.name),
    }

    let vector = pulse_core::genre_vector(&conn, artist.id)?;
    let shown: Vec<String> = vector
        .iter()
        .take(6)
        .map(|(g, w)| format!("{g} {w:.2}"))
        .collect();
    println!("their sound: {}\n", shown.join(" · "));

    let similar = pulse_core::similar_artists(&conn, artist.id, opts.limit)?;
    if similar.is_empty() {
        println!("no artist in the library shares this sound yet — sweeps grow the corpus");
    } else {
        println!("artists with the same sound:");
        for s in &similar {
            println!("  {:>3.0}%  {}", s.similarity * 100.0, s.name);
        }
        let ids: Vec<i64> = similar.iter().map(|s| s.artist_id).collect();
        let songs = pulse_core::songs_by_artists(&conn, &ids, opts.limit)?;
        if !songs.is_empty() {
            println!("\nsongs by them, heard on air:");
            for song in &songs {
                println!(
                    "  {} — {}  ({} station{})",
                    song.artist,
                    song.track,
                    song.stations,
                    if song.stations == 1 { "" } else { "s" }
                );
            }
        }
    }

    let hits = pulse_core::matching_stations(&conn, artist.id, opts.limit.min(8))?;
    if !hits.is_empty() {
        println!("\nstations that play this sound:");
        for hit in &hits {
            println!(
                "  {:>3.0}%  {}  [{}]",
                hit.affinity * 100.0,
                hit.name,
                hit.country_code.as_deref().unwrap_or("--")
            );
        }
    }
    Ok(())
}

fn scan(opts: &Opts) -> Result<()> {
    if opts.words.is_empty() {
        bail!("usage: pulse scan <folder> [--db PATH]");
    }
    let mut conn = pulse_core::open_db(&opts.db)?;
    let root = PathBuf::from(opts.words.join(" "));
    let started = Instant::now();
    let stats = pulse_core::scan_root(&mut conn, &root)?;
    println!(
        "{} files seen in {:.1}s: {} added, {} updated, {} removed, {} unreadable (indexed by name)",
        stats.seen,
        started.elapsed().as_secs_f64(),
        stats.added,
        stats.updated,
        stats.removed,
        stats.unreadable
    );
    Ok(())
}

fn tracks(opts: &Opts) -> Result<()> {
    let conn = pulse_core::open_db(&opts.db)?;
    let query = if opts.words.is_empty() {
        None
    } else {
        Some(opts.words.join(" "))
    };
    let rows = pulse_core::local_tracks(&conn, None, None, query.as_deref(), opts.limit)?;
    for t in &rows {
        println!(
            "{}  {} — {}   [{}]",
            t.id,
            t.artist.as_deref().unwrap_or("?"),
            t.title.as_deref().unwrap_or("?"),
            t.folder
        );
    }
    println!("{} tracks", rows.len());
    Ok(())
}

/// Show which library every binary opens, or point them all at another one.
///
/// This exists because the answer used to differ between the app and the CLI
/// and nothing would tell you: the app opened an empty schema and reported
/// the library empty, which was true of the file it had and false of the
/// library. A question this basic deserves a command that answers it.
fn library_path(rest: &[String]) -> Result<()> {
    let arg = rest.iter().find(|a| !a.starts_with("--"));
    match arg {
        Some(path) => {
            let stored = pulse_core::set_db_path(std::path::Path::new(path))?;
            println!("library set to {}", stored.display());
            println!("recorded in {}", pulse_core::config_path()?.display());
            if !stored.exists() {
                println!("\nnote: nothing there yet -- it will be created on first use");
            }
        }
        None => {
            let path = pulse_core::resolve_db_path(None)?;
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            println!("{}", path.display());
            if size > 0 {
                println!("{:.1} MB", size as f64 / (1024.0 * 1024.0));
            } else {
                println!("(does not exist yet)");
            }
            let source = if std::env::var_os("PULSE_DB").is_some() {
                "PULSE_DB"
            } else if pulse_core::location::configured_db_path()?.is_some() {
                "configured"
            } else {
                "default"
            };
            println!("source: {source}");
        }
    }
    Ok(())
}

/// Everything known about one song, and where each part came from.
///
/// Takes the same `Artist - Title` shape a stream announces, so a title
/// copied straight out of a sweep can be looked up without reformatting.
/// Output devices, default first — the same list the app's picker shows.
fn devices() -> Result<()> {
    let names = pulse_core::output_devices();
    if names.is_empty() {
        println!("no output devices found");
        return Ok(());
    }
    for (i, name) in names.iter().enumerate() {
        let mark = if i == 0 { " (default)" } else { "" };
        println!("  {name}{mark}");
    }
    Ok(())
}

fn song(opts: &Opts) -> Result<()> {
    let joined = opts.words.join(" ");
    let (Some(artist), Some(title)) = pulse_core::split_artist_title(&joined) else {
        bail!("usage: pulse song <artist> - <title>");
    };
    let conn = pulse_core::open_db(&opts.db)?;
    let client = pulse_core::http_client()?;

    let known = pulse_core::cached_facts(&conn, &artist, &title)?.is_some();
    let Some(facts) = pulse_core::resolve_song(&conn, &client, &artist, &title)? else {
        println!("nothing known about {artist} — {title}");
        return Ok(());
    };

    println!("{}  —  {}", facts.artist, facts.title);
    if !known {
        println!("(asked MusicBrainz just now; cached from here on)");
    }
    println!();
    match (&facts.earliest_release, &facts.earliest_date) {
        (Some(rel), Some(date)) => {
            let kind = facts.release_type.as_deref().unwrap_or("release");
            println!("  earliest release: {rel} · {date} · {kind}");
        }
        _ => println!("  earliest release: not in MusicBrainz"),
    }
    match facts.length_secs {
        Some(secs) => {
            let secs = secs.round() as u64;
            println!("  length: {}:{:02}", secs / 60, secs % 60);
        }
        None => println!("  length: not recorded"),
    }
    if facts.release_count > 0 {
        let plural = if facts.release_count == 1 { "release" } else { "releases" };
        println!("  appears on {} {plural}", facts.release_count);
    }
    match facts.heard_on_stations {
        0 => println!("  heard on air: never (by Pulse)"),
        n => {
            println!("  heard on air: {n} stations");
            if let (Some(first), Some(last)) = (&facts.first_heard, &facts.last_heard) {
                println!("     first {first}, last {last}");
            }
        }
    }
    match &facts.mbid {
        Some(id) => println!("\n  musicbrainz recording {id}"),
        None => println!("\n  no MusicBrainz recording matched — the hearing is Pulse's own"),
    }
    Ok(())
}

fn discover(opts: &Opts) -> Result<()> {
    let conn = pulse_core::open_db(&opts.db)?;
    let (found, basis) = pulse_core::discover_artists(&conn, opts.limit)?;
    println!(
        "library holds {} artists, {} recognised by MusicBrainz\n",
        basis.local_artists, basis.recognised
    );
    if found.is_empty() {
        println!("nothing to suggest yet — scan your music, then resolve some sweeps");
        return Ok(());
    }
    println!("artists your library points at, none of whom you hold:");
    let ids: Vec<i64> = found.iter().map(|f| f.artist_id).collect();
    for f in &found {
        println!("  {:>5.1}  {}  ({})", f.score, f.name, f.because.join(", "));
    }
    let songs = pulse_core::songs_by_artists(&conn, &ids, opts.limit)?;
    if !songs.is_empty() {
        println!("\nreal songs by them, heard on air:");
        for song in &songs {
            println!(
                "  {} — {}  ({} station{})",
                song.artist,
                song.track,
                song.stations,
                if song.stations == 1 { "" } else { "s" }
            );
        }
    }
    Ok(())
}

fn play_file_cmd(opts: &Opts) -> Result<()> {
    if opts.words.is_empty() {
        bail!("usage: pulse play-file <path> [--seconds N] [--seek S] [--record PATH]");
    }
    let path = PathBuf::from(opts.words.join(" "));

    // Verification path, mirroring `play --record`: decode to a WAV whose
    // samples can be measured instead of trusting our ears.
    if let Some(out) = &opts.record {
        let tags = pulse_core::record_file(
            &path,
            out,
            opts.seek,
            std::time::Duration::from_secs(opts.seconds),
        )?;
        describe_file(&tags);
        let bytes = std::fs::metadata(out)?.len();
        println!("wrote {:.1} MB to {}", bytes as f64 / (1024.0 * 1024.0), out.display());
        return Ok(());
    }

    let playback = pulse_core::play_file(&path, None)?;
    describe_file(&playback.tags);
    if let Some(seconds) = opts.seek {
        playback.seek(seconds);
    }
    playback.set_volume(0.6);
    println!("playing for up to {}s — Ctrl-C to stop\n", opts.seconds);

    let deadline = Instant::now() + std::time::Duration::from_secs(opts.seconds);
    while Instant::now() < deadline && !playback.finished() {
        print!("\r  {:>7.1}s", playback.position_secs());
        use std::io::Write as _;
        let _ = std::io::stdout().flush();
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    println!();
    playback.stop();
    Ok(())
}

fn describe_file(tags: &pulse_core::FileTags) {
    match (&tags.artist, &tags.title) {
        (Some(a), Some(t)) => println!("{a} — {t}"),
        (None, Some(t)) => println!("{t}"),
        _ => println!("(no tags)"),
    }
    if let Some(album) = &tags.album {
        println!("album: {album}");
    }
    if let Some(d) = tags.duration_secs {
        println!("duration: {}:{:04.1}", (d / 60.0) as u64, d % 60.0);
    }
}

fn play(opts: &Opts) -> Result<()> {
    let (station_id, name, url) = resolve_station(opts)?;
    println!("{name}\n{url}\n");

    let client = pulse_core::stream_client(Some(std::time::Duration::from_secs(
        opts.seconds + 30,
    )))?;
    let stream = pulse_core::IcyStream::connect(&client, &url)?;
    let codec = pulse_core::Codec::from_content_type(stream.info.content_type.as_deref());
    println!(
        "codec: {} ({}), {} kbps",
        stream.info.content_type.as_deref().unwrap_or("?"),
        codec.map_or_else(|| "unsupported".into(), |c| format!("{c:?}")),
        stream
            .info
            .bitrate
            .map_or_else(|| "?".into(), |b| b.to_string())
    );

    // Verification path: decode to a file whose samples can be measured,
    // because "it did not error" is not evidence that audio came out.
    if let Some(path) = &opts.record {
        println!("recording {}s of decoded audio to {}", opts.seconds, path.display());
        pulse_core::record(stream, path, std::time::Duration::from_secs(opts.seconds))?;
        let bytes = std::fs::metadata(path)?.len();
        println!("wrote {:.1} MB", bytes as f64 / (1024.0 * 1024.0));
        return Ok(());
    }

    let playback = pulse_core::play(stream, None)?;
    playback.set_volume(0.6);
    println!("playing for {}s — Ctrl-C to stop\n", opts.seconds);

    let deadline = Instant::now() + std::time::Duration::from_secs(opts.seconds);
    let mut seen = 0usize;
    while Instant::now() < deadline {
        for np in playback.drain_events() {
            seen += 1;
            match (&np.artist, &np.track) {
                (Some(a), Some(t)) => println!("  ♪ {a}  —  {t}"),
                _ => println!("  ♪ {}", np.title),
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    playback.stop();

    // Playing through the harness is real listening and counts toward the
    // taste profile, exactly as it does in the app.
    let conn = pulse_core::open_db(&opts.db)?;
    pulse_core::record_listen(&conn, station_id, opts.seconds as i64)?;
    println!(
        "\nstopped after {} now-playing events · logged {}s to your listening history",
        seen, opts.seconds
    );
    Ok(())
}

fn taste(opts: &Opts) -> Result<()> {
    let conn = pulse_core::open_db(&opts.db)?;
    let taste = pulse_core::taste_profile(&conn)?;
    if taste.is_empty() {
        println!(
            "no taste profile yet — {} listens recorded, none past the 30s mark.\n\
             Play something for a while: `pulse play <station> --seconds 120`",
            taste.listens_counted
        );
        return Ok(());
    }
    let plural = |n: usize, word: &str| {
        format!("{n} {word}{}", if n == 1 { "" } else { "s" })
    };
    println!(
        "built from {} across {}{}\n",
        plural(taste.stations_counted, "station"),
        plural(taste.listens_counted, "listen"),
        taste
            .home_country
            .as_deref()
            .map(|c| format!(" · mostly [{c}]"))
            .unwrap_or_default()
    );
    for (genre, weight) in &taste.top {
        let bar = "#".repeat((weight * 30.0).round() as usize);
        println!("  {weight:>5.2}  {bar:<30}  {genre}");
    }
    Ok(())
}

fn for_you(opts: &Opts) -> Result<()> {
    let conn = pulse_core::open_db(&opts.db)?;
    let taste = pulse_core::taste_profile(&conn)?;
    if taste.is_empty() {
        println!("nothing to recommend from yet — run `pulse taste` to see why");
        return Ok(());
    }
    let recs = pulse_core::recommend(&conn, &taste, opts.sliders, opts.limit)?;
    let describe = |v: f64, low: &str, high: &str| {
        if v < -0.05 {
            low.to_string()
        } else if v > 0.05 {
            high.to_string()
        } else {
            "neutral".to_string()
        }
    };
    println!(
        "popularity: {} · adventure: {} · reach: {}\n",
        describe(opts.sliders.popularity, "underground", "popular"),
        describe(opts.sliders.adventure, "familiar", "experimental"),
        describe(opts.sliders.reach, "local", "worldwide"),
    );
    if recs.is_empty() {
        println!("no stations match the profile that you have not already played");
        return Ok(());
    }
    for (i, rec) in recs.iter().enumerate() {
        println!(
            "{:>2}. {}  [{}]  {}  ({} votes)",
            i + 1,
            rec.name,
            rec.country_code.as_deref().unwrap_or("--"),
            rec.bitrate.map_or_else(|| "?".into(), |b| format!("{b}k")),
            rec.votes
        );
        println!("    because you play {}", rec.because.join(", "));
        if !rec.new_to_you.is_empty() {
            println!("    new to you: {}", rec.new_to_you.join(", "));
        }
    }
    Ok(())
}

/// Pick the best-matching station for a query: id, label and stream URL.
fn resolve_station(opts: &Opts) -> Result<(i64, String, String)> {
    if opts.words.is_empty() {
        bail!("usage: pulse <play|listen> <query> [--seconds N] [--db PATH]");
    }
    let conn = pulse_core::open_db(&opts.db)?;
    let query = opts.words.join(" ");
    let hits = pulse_core::search(&conn, &query, 1)?;
    let Some(hit) = hits.first() else {
        bail!("no station matches \"{query}\"");
    };
    let url: String = conn.query_row(
        "SELECT stream_url FROM stations WHERE id = ?1",
        [hit.id],
        |r| r.get(0),
    )?;
    let label = format!(
        "{} [{}]",
        hit.name,
        hit.country_code.as_deref().unwrap_or("--")
    );
    Ok((hit.id, label, url))
}

fn listen(opts: &Opts) -> Result<()> {
    if opts.words.is_empty() {
        bail!("usage: pulse listen <query> [--seconds N] [--db PATH]");
    }
    let conn = pulse_core::open_db(&opts.db)?;
    let query = opts.words.join(" ");
    let hits = pulse_core::search(&conn, &query, 1)?;
    let Some(hit) = hits.first() else {
        bail!("no station matches \"{query}\"");
    };
    let url: String = conn.query_row(
        "SELECT stream_url FROM stations WHERE id = ?1",
        [hit.id],
        |r| r.get(0),
    )?;
    println!("{} [{}]", hit.name, hit.country_code.as_deref().unwrap_or("--"));
    println!("{url}\n");

    // Safety net only: the loop below stops at its own deadline first.
    let client = pulse_core::stream_client(Some(std::time::Duration::from_secs(
        opts.seconds + 30,
    )))?;
    let mut stream = pulse_core::IcyStream::connect(&client, &url)?;
    let info = stream.info.clone();
    if let Some(name) = &info.name {
        println!("icy-name:  {name}");
    }
    if let Some(genre) = &info.genre {
        println!("icy-genre: {genre}");
    }
    println!(
        "codec: {}, {} kbps, metaint {}",
        info.content_type.as_deref().unwrap_or("?"),
        info.bitrate.map_or_else(|| "?".into(), |b| b.to_string()),
        info.metaint
    );
    // Diagnostic: write the demuxed audio exactly as the decoder receives it,
    // so a decode failure can be blamed on the right layer.
    if let Some(path) = &opts.record {
        let mut out = std::fs::File::create(path)?;
        let deadline = Instant::now() + std::time::Duration::from_secs(opts.seconds);
        let mut buf = vec![0u8; 16 * 1024];
        let mut total = 0usize;
        while Instant::now() < deadline {
            match stream.read_chunk_bytes(&mut buf)? {
                None => break,
                Some((audio, _)) => {
                    use std::io::Write;
                    out.write_all(&audio)?;
                    total += audio.len();
                }
            }
        }
        println!("wrote {total} bytes of demuxed audio to {}", path.display());
        return Ok(());
    }

    if !stream.has_metadata() {
        println!("\nthis station sends no ICY metadata — audio only");
        return Ok(());
    }
    println!("\nlistening {}s...\n", opts.seconds);

    let deadline = Instant::now() + std::time::Duration::from_secs(opts.seconds);
    let mut buf = vec![0u8; 16 * 1024];
    let mut audio_bytes = 0usize;
    let mut songs = 0usize;
    while Instant::now() < deadline {
        match stream.read_chunk(&mut buf)? {
            None => {
                println!("stream ended");
                break;
            }
            Some((audio, events)) => {
                audio_bytes += audio;
                for np in events {
                    songs += 1;
                    match (&np.artist, &np.track) {
                        (Some(a), Some(t)) => println!("  {a}  —  {t}"),
                        _ => println!("  {}  (unsplit)", np.title),
                    }
                }
            }
        }
    }
    println!(
        "\n{} now-playing events, {:.1} MB of audio read",
        songs,
        audio_bytes as f32 / (1024.0 * 1024.0)
    );
    Ok(())
}

/// What one station gave us. The distribution of these across a random sample
/// is the number Phase 2 lives or dies on: observed-play profiling only works
/// on stations that actually announce what they are playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Song,
    JunkOrNoTitle,
    NoMetadataOffered,
    Playlist,
    ConnectFailed,
}

/// One station's probe result, with whatever title it announced.
struct ProbeResult {
    name: String,
    outcome: Outcome,
    title: Option<String>,
    artist: Option<String>,
}

fn probe(opts: &Opts) -> Result<()> {
    let conn = pulse_core::open_db(&opts.db)?;
    // The population Phase 2 would actually log: streams the directory itself
    // last saw working. Random, not popularity-ordered, so the number is not
    // flattered by only asking the big stations.
    let stations: Vec<(String, String)> = conn
        .prepare(
            "SELECT name, stream_url FROM stations WHERE last_check_ok = 1 \
             ORDER BY RANDOM() LIMIT ?1",
        )?
        .query_map([opts.limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    println!(
        "probing {} random working stations, {}s each...\n",
        stations.len(),
        opts.seconds
    );

    let budget = std::time::Duration::from_secs(opts.seconds + 6);
    let listen_for = std::time::Duration::from_secs(opts.seconds);
    let results = std::sync::Mutex::new(Vec::<ProbeResult>::new());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = 8.min(stations.len().max(1));

    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let Ok(client) = pulse_core::stream_client(Some(budget)) else {
                    return;
                };
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((name, url)) = stations.get(i) else {
                        return;
                    };
                    let mut result = probe_one(&client, url, listen_for);
                    result.name = name.clone();
                    results.lock().expect("probe results").push(result);
                }
            });
        }
    });

    let results = results.into_inner().expect("probe results");
    let total = results.len().max(1);
    let count = |o: Outcome| results.iter().filter(|r| r.outcome == o).count();
    let pct = |n: usize, of: usize| 100.0 * n as f32 / of.max(1) as f32;

    let song = count(Outcome::Song);
    println!("of {total} stations:");
    println!("  {:>4} ({:>4.0}%)  announced a song", song, pct(song, total));
    for (label, o) in [
        ("connected but no usable title", Outcome::JunkOrNoTitle),
        ("no ICY metadata offered", Outcome::NoMetadataOffered),
        ("playlist or web page, not a stream", Outcome::Playlist),
        ("could not connect", Outcome::ConnectFailed),
    ] {
        let n = count(o);
        println!("  {:>4} ({:>4.0}%)  {label}", n, pct(n, total));
    }

    // The funnel Part 3's "Now Playing Intelligence" actually depends on:
    // a title is worth nothing unless an artist can be pulled out of it.
    let titled: Vec<&ProbeResult> = results.iter().filter(|r| r.title.is_some()).collect();
    let with_artist = titled.iter().filter(|r| r.artist.is_some()).count();
    println!("\nof {} announced titles:", titled.len());
    println!(
        "  {:>4} ({:>4.0}%)  split into artist + track",
        with_artist,
        pct(with_artist, titled.len())
    );
    println!(
        "  {:>4} ({:>4.0}%)  had no ' - ' separator (show names, idents, free text)",
        titled.len() - with_artist,
        pct(titled.len() - with_artist, titled.len())
    );
    println!("\nsample of announced titles:");
    for r in titled.iter().take(10) {
        println!("  {:<34}  {}", trunc(&r.name, 34), trunc(r.title.as_deref().unwrap_or(""), 60));
    }

    if opts.resolve {
        resolve_artists(&titled)?;
    }
    Ok(())
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n.saturating_sub(1)).collect::<String>() + "…"
    }
}

/// Ask MusicBrainz whether the artists we parsed are real. One request per
/// second, so this is deliberately a small sample.
fn resolve_artists(titled: &[&ProbeResult]) -> Result<()> {
    let mut artists: Vec<String> = titled.iter().filter_map(|r| r.artist.clone()).collect();
    artists.sort();
    artists.dedup();
    let sample: Vec<String> = artists.into_iter().take(25).collect();
    if sample.is_empty() {
        return Ok(());
    }
    println!(
        "\nresolving {} distinct artists against MusicBrainz (1 req/s)...",
        sample.len()
    );
    let client = pulse_core::http_client()?;
    let (mut strong, mut weak, mut missing) = (0, 0, 0);
    for (i, artist) in sample.iter().enumerate() {
        if i > 0 {
            std::thread::sleep(pulse_core::musicbrainz::RATE_LIMIT);
        }
        match pulse_core::search_artist(&client, artist) {
            Ok(Some(m)) if m.score >= 90 => {
                strong += 1;
                println!("  ✓ {:<28} → {} ({})", trunc(artist, 28), trunc(&m.name, 28), m.score);
            }
            Ok(Some(m)) => {
                weak += 1;
                println!("  ? {:<28} → {} ({})", trunc(artist, 28), trunc(&m.name, 28), m.score);
            }
            Ok(None) => {
                missing += 1;
                println!("  ✗ {:<28} → no match", trunc(artist, 28));
            }
            Err(e) => {
                missing += 1;
                println!("  ! {:<28} → {e}", trunc(artist, 28));
            }
        }
    }
    let n = sample.len().max(1);
    println!(
        "\n  {strong} strong (score ≥90, {:.0}%), {weak} weak, {missing} unresolved",
        100.0 * strong as f32 / n as f32
    );
    Ok(())
}

fn probe_one(
    client: &pulse_core::HttpClient,
    url: &str,
    listen_for: std::time::Duration,
) -> ProbeResult {
    let plain = |outcome| ProbeResult {
        name: String::new(),
        outcome,
        title: None,
        artist: None,
    };
    let mut stream = match pulse_core::IcyStream::connect(client, url) {
        Ok(s) => s,
        // Playlists are followed now; what is left here is HLS, an empty
        // playlist, or a web page where a stream should be.
        Err(pulse_core::Error::Data(msg))
            if msg.contains("HLS") || msg.contains("playlist") || msg.contains("web page") =>
        {
            return plain(Outcome::Playlist)
        }
        Err(_) => return plain(Outcome::ConnectFailed),
    };
    if !stream.has_metadata() {
        return plain(Outcome::NoMetadataOffered);
    }
    let deadline = Instant::now() + listen_for;
    let mut buf = vec![0u8; 16 * 1024];
    while Instant::now() < deadline {
        match stream.read_chunk(&mut buf) {
            Ok(Some((_, events))) => {
                if let Some(np) = events.into_iter().next() {
                    return ProbeResult {
                        name: String::new(),
                        outcome: Outcome::Song,
                        title: Some(np.title),
                        artist: np.artist,
                    };
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    plain(Outcome::JunkOrNoTitle)
}

fn log_plays(opts: &Opts) -> Result<()> {
    let mut conn = pulse_core::open_db(&opts.db)?;
    let targets = pulse_core::targets_for_sweep(&conn, opts.limit.max(1))?;
    if targets.is_empty() {
        bail!("no stations to sweep — run `pulse ingest` first");
    }
    let dwell = std::time::Duration::from_secs(opts.seconds.clamp(5, 120));
    println!(
        "sweeping {} stations, {}s each, least recently heard first...",
        targets.len(),
        dwell.as_secs()
    );
    let started = Instant::now();
    // Sweep and record in batches, for the same reason health does: a run
    // over thousands of stations takes hours, and one that holds every
    // observation until the end loses all of it if it is interrupted.
    let mut stats = pulse_core::SweepStats::default();
    let mut stored = 0usize;
    let mut observations = Vec::new();
    for (i, batch) in targets.chunks(400).enumerate() {
        let (obs, s) = pulse_core::sweep(batch, dwell, 8);
        stored += pulse_core::plays::record(&mut conn, &obs)?;
        // Every station in the batch, not just the ones that spoke — silence
        // is a result and has to be remembered or the next sweep redials it.
        let visited: Vec<i64> = batch.iter().map(|(id, _, _)| *id).collect();
        pulse_core::record_visits(&mut conn, &visited)?;
        stats.visited += s.visited;
        stats.heard += s.heard;
        stats.silent += s.silent;
        stats.unreachable += s.unreachable;
        println!(
            "  batch {}: {} heard of {} ({} of {} swept, {stored} plays)",
            i + 1,
            s.heard,
            s.visited,
            stats.visited,
            targets.len()
        );
        if observations.len() < 10 {
            observations.extend(obs);
        }
    }
    pulse_core::checkpoint(&conn)?;

    let total: i64 = conn.query_row("SELECT COUNT(*) FROM plays", [], |r| r.get(0))?;
    println!(
        "\n{} visited in {:.0}s: {} announced, {} silent, {} unreachable",
        stats.visited,
        started.elapsed().as_secs_f32(),
        stats.heard,
        stats.silent,
        stats.unreachable
    );
    println!("{stored} new plays recorded ({total} in the log)");
    for obs in observations.iter().take(10) {
        match (&obs.artist_name, &obs.track_name) {
            (Some(a), Some(t)) => println!("  {a}  —  {t}"),
            _ => println!("  {}", obs.raw_title),
        }
    }
    Ok(())
}

fn resolve_artists_cmd(opts: &Opts) -> Result<()> {
    let mut conn = pulse_core::open_db(&opts.db)?;
    let client = pulse_core::http_client()?;
    let limit = opts.limit.max(1);
    println!("identifying up to {limit} artists against MusicBrainz (1 req/s)...\n");
    let stats = pulse_core::resolve_pending(&mut conn, &client, limit, |name, ok| {
        println!("  {} {name}", if ok { "✓" } else { "·" });
    })?;
    pulse_core::checkpoint(&conn)?;
    let unresolved: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT artist_name) FROM plays WHERE artist_id IS NULL AND artist_name IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    println!(
        "\n{} attempted, {} identified, {} not in MusicBrainz (remembered, \
         so the next run skips them)",
        stats.attempted, stats.identified, stats.unknown
    );
    if stats.refused > 0 {
        println!(
            "{} refused as genre names rather than artists (remembered, so \
             they stop costing a slot every run)",
            stats.refused
        );
    }
    if stats.unreachable > 0 {
        println!(
            "{} could not be asked — not recorded as misses, retried next run",
            stats.unreachable
        );
        if let Some(why) = &stats.first_error {
            println!("  first failure: {why}");
        }
    }
    println!("{unresolved} plays still without an artist");
    Ok(())
}

fn station_profile(opts: &Opts) -> Result<()> {
    if opts.words.is_empty() {
        bail!("usage: pulse profile <station> [--db PATH]");
    }
    let conn = pulse_core::open_db(&opts.db)?;
    let query = opts.words.join(" ");

    // Name first, and only then the ranked search. `profile` names a station,
    // but the search is genre-aware, so "1.fm classic rock" scored the genre
    // *classic rock* above the station called that and profiled an unrelated
    // community station in Townsville instead.
    let by_name: Option<(i64, String, Option<String>)> = conn
        .query_row(
            "SELECT id, name, country_code FROM stations \
             WHERE canonical_id IS NULL AND LOWER(name) = LOWER(?1) \
             ORDER BY votes DESC LIMIT 1",
            [&query],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        // `.ok()` not `?`: "no such station" is the normal case here and must
        // fall through to the ranked search, not abort the command.
        .ok()
        .or(conn
            .query_row(
                "SELECT id, name, country_code FROM stations \
                 WHERE canonical_id IS NULL AND LOWER(name) LIKE '%' || LOWER(?1) || '%' \
                 ORDER BY votes DESC LIMIT 1",
                [&query],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok());

    let (station_id, name, country) = match by_name {
        Some(found) => found,
        None => {
            let hits = pulse_core::search(&conn, &query, 1)?;
            let Some(hit) = hits.first() else {
                bail!("no station matches \"{query}\"");
            };
            (hit.id, hit.name.clone(), hit.country_code.clone())
        }
    };
    let profile = pulse_core::profile(&conn, station_id)?;

    println!("{} [{}]", name, country.as_deref().unwrap_or("--"));
    let plural = |n: i64, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    println!(
        "{} logged, {} identified",
        plural(profile.plays, "play"),
        profile.identified
    );
    // A percentage from a single song is one artist's genre vector wearing a
    // distribution's clothes. Say so, rather than letting the bars imply a
    // history that does not exist yet.
    if profile.identified <= 1 {
        println!("one song heard so far — this is a first impression, not a profile");
    }
    println!();

    println!("claims to play:");
    println!(
        "  {}",
        if profile.claimed.is_empty() {
            "nothing — no genre tags".to_string()
        } else {
            profile.claimed.join(", ")
        }
    );

    println!("\nheard playing:");
    if profile.observed.is_empty() {
        println!("  nothing identified yet — run `pulse log` then `pulse resolve`");
    } else {
        for genre in &profile.observed {
            let bar = "█".repeat(((genre.share * 24.0).round() as usize).max(1));
            println!("  {:>5.1}%  {bar}  {}", genre.share * 100.0, genre.name);
        }
    }

    if !profile.top_artists.is_empty() {
        println!("\nartists heard:");
        for (name, plays) in &profile.top_artists {
            println!("  {plays:>3}  {name}");
        }
    }
    Ok(())
}

fn show_stats(opts: &Opts) -> Result<()> {
    let conn = pulse_core::open_db(&opts.db)?;
    let db = pulse_core::stats(&conn)?;
    let last = pulse_core::get_meta(&conn, "last_ingest_utc")?;
    println!("stations:  {}", db.stations);
    println!("tags:      {}", db.tags);
    println!("countries: {}", db.countries);
    println!("genres:    {}", db.genres);
    println!(
        "classified: {} stations ({:.0}%) from their own tags",
        db.stations_with_genre,
        100.0 * db.stations_with_genre as f32 / db.stations.max(1) as f32
    );
    println!(
        "heard:      {} stations ({:.0}%) carry a genre Pulse observed",
        db.stations_heard,
        100.0 * db.stations_heard as f32 / db.stations.max(1) as f32
    );
    println!("last ingest: {}", last.as_deref().unwrap_or("never"));
    Ok(())
}
