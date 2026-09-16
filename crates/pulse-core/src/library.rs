//! The local music library: an index over audio files the listener owns.
//!
//! One scanner, one table, many views. A track's playlist is its parent
//! folder — which is exactly how the SoundCloud downloader lays out its
//! archive (one folder per playlist), so that whole library arrives for free.

use std::path::Path;

use rusqlite::{params, Connection};

use crate::{Error, Result};

/// Extensions the decoder actually handles; everything else is skipped.
const AUDIO_EXTENSIONS: [&str; 7] = ["mp3", "m4a", "aac", "flac", "wav", "ogg", "oga"];

#[derive(Debug, Default, Clone, Copy)]
pub struct ScanStats {
    pub seen: usize,
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    /// Files whose tags could not be read; indexed by filename instead.
    pub unreadable: usize,
}

/// One row of the library, shaped for a track table.
#[derive(Debug, Clone)]
pub struct LocalTrack {
    pub id: i64,
    pub path: String,
    pub folder: String,
    pub artist: Option<String>,
    pub title: Option<String>,
    pub album: Option<String>,
    pub duration_secs: Option<f64>,
}

/// A playlist as the filesystem defines it: a folder and its track count.
#[derive(Debug, Clone)]
pub struct LocalFolder {
    pub name: String,
    pub tracks: i64,
    /// Set when the folder contains a `cover.jpg` (the downloader writes one
    /// per playlist).
    pub cover_path: Option<String>,
}

fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Returns whether every directory was fully read. An incomplete walk must
/// never feed the removal pass: "I could not read the folder this run" and
/// "the files are gone" are different facts, and confusing them deletes a
/// healthy index the moment a backup agent or cloud placeholder blocks one
/// read_dir.
fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut complete = true;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            complete &= walk(&path, out);
        } else if is_audio(&path) {
            out.push(path);
        }
    }
    complete
}

/// Index every audio file under `root`, incrementally.
///
/// Unchanged mtime = skipped without opening the file; new or changed files
/// get their tags read through the same probe playback uses; rows whose
/// files vanished are removed. Safe to run as often as wanted.
pub fn scan_root(conn: &mut Connection, root: &Path) -> Result<ScanStats> {
    let root = root
        .canonicalize()
        .map_err(|e| Error::Data(format!("cannot scan {}: {e}", root.display())))?;
    let root_key = root.display().to_string();

    let mut files = Vec::new();
    let walk_complete = walk(&root, &mut files);

    let mut stats = ScanStats {
        seen: files.len(),
        ..Default::default()
    };
    let now = crate::now_utc();

    // Known state first, in one read. The probe pass that follows holds no
    // database lock at all: this scanner shares the file with a resolver and
    // a sweep, and probing thousands of files inside a write transaction
    // would starve both for the duration.
    let known: std::collections::HashMap<String, i64> = {
        let mut stmt = conn.prepare("SELECT path, file_mtime FROM local_tracks WHERE root = ?1")?;
        let rows = stmt.query_map([&root_key], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<std::result::Result<_, _>>()?
    };

    struct Pending {
        path: String,
        folder: String,
        tags: crate::decode::FileTags,
        title: Option<String>,
        mtime: i64,
        is_new: bool,
    }

    let mut pending: Vec<Pending> = Vec::new();
    let mut seen_paths: std::collections::HashSet<String> = std::collections::HashSet::new();
    for file in &files {
        let path_key = file.display().to_string();
        seen_paths.insert(path_key.clone());
        let mtime = std::fs::metadata(file)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let existing = known.get(&path_key).copied();
        if existing == Some(mtime) {
            continue;
        }
        let folder = file
            .parent()
            .and_then(|p| p.strip_prefix(&root).ok())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        // Tags via the decoder's own probe. A NEW file that will not open is
        // still indexed — by name — because a library that silently drops
        // files reads as data loss to the person who owns them. A KNOWN file
        // that will not open right now is a different case entirely: the open
        // fails on any sharing violation (the downloader re-tagging, an
        // antivirus pass), and overwriting good tags with the file stem —
        // at the file's new mtime, so no retry ever came — is the data loss.
        // Skip it; the unchanged old row stands and the next scan retries.
        let tags = match crate::decode::FileDecoder::open(file) {
            Ok((_, tags)) => tags,
            Err(_) if existing.is_none() => {
                stats.unreadable += 1;
                crate::decode::FileTags::default()
            }
            Err(_) => {
                stats.unreadable += 1;
                continue;
            }
        };
        let title = tags
            .title
            .clone()
            .or_else(|| file.file_stem().map(|s| s.to_string_lossy().into_owned()));
        pending.push(Pending {
            path: path_key,
            folder,
            tags,
            title,
            mtime,
            is_new: existing.is_none(),
        });
    }

    // One short write: thousands of upserts are sub-second, so the lock is
    // held for moments rather than for the whole probe.
    let tx = conn.transaction()?;
    for p in &pending {
        tx.prepare_cached(
            "INSERT INTO local_tracks                (path, root, folder, artist, title, album, duration_secs, file_mtime, scanned_utc)              VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)              ON CONFLICT(path) DO UPDATE SET                root = excluded.root, folder = excluded.folder,                artist = excluded.artist, title = excluded.title,                album = excluded.album, duration_secs = excluded.duration_secs,                file_mtime = excluded.file_mtime, scanned_utc = excluded.scanned_utc",
        )?
        .execute(params![
            p.path,
            root_key,
            p.folder,
            p.tags.artist,
            p.title,
            p.tags.album,
            p.tags.duration_secs,
            p.mtime,
            now
        ])?;
        if p.is_new {
            stats.added += 1;
        } else {
            stats.updated += 1;
        }
    }
    if walk_complete {
        for path in known.keys() {
            if !seen_paths.contains(path) {
                tx.execute("DELETE FROM local_tracks WHERE path = ?1", [path])?;
                stats.removed += 1;
            }
        }
    }
    tx.commit()?;
    Ok(stats)
}

/// Tracks, filtered by root, folder, and/or a text query over the tags.
pub fn local_tracks(
    conn: &Connection,
    root: Option<&str>,
    folder: Option<&str>,
    query: Option<&str>,
    limit: usize,
) -> Result<Vec<LocalTrack>> {
    let like = query.map(|q| format!("%{}%", q.trim().to_lowercase()));
    let mut stmt = conn.prepare_cached(
        "SELECT id, path, folder, artist, title, album, duration_secs \
         FROM local_tracks \
         WHERE (?1 IS NULL OR root = ?1) \
           AND (?2 IS NULL OR folder = ?2) \
           AND (?3 IS NULL OR ULOWER(COALESCE(artist,'') || ' ' || COALESCE(title,'') \
                || ' ' || COALESCE(album,'') || ' ' || folder) LIKE ?3) \
         ORDER BY folder, COALESCE(artist, ''), COALESCE(title, '') \
         LIMIT ?4",
    )?;
    let rows = stmt
        .query_map(params![root, folder, like, limit as i64], |r| {
            Ok(LocalTrack {
                id: r.get(0)?,
                path: r.get(1)?,
                folder: r.get(2)?,
                artist: r.get(3)?,
                title: r.get(4)?,
                album: r.get(5)?,
                duration_secs: r.get(6)?,
            })
        })?
        .collect::<std::result::Result<_, _>>()?;
    Ok(rows)
}

/// The folders under a root, biggest first — the playlist shelf.
pub fn local_folders(conn: &Connection, root: &str) -> Result<Vec<LocalFolder>> {
    let mut stmt = conn.prepare_cached(
        "SELECT folder, COUNT(*) FROM local_tracks WHERE root = ?1 \
         GROUP BY folder ORDER BY COUNT(*) DESC, folder",
    )?;
    let rows: Vec<(String, i64)> = stmt
        .query_map([root], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    Ok(rows
        .into_iter()
        .map(|(name, tracks)| {
            let cover = Path::new(root).join(&name).join("cover.jpg");
            LocalFolder {
                tracks,
                cover_path: cover.is_file().then(|| cover.display().to_string()),
                name,
            }
        })
        .collect())
}

/// Artists as the library holds them, biggest first — the Artists shelf.
pub fn local_artists(conn: &Connection, limit: usize) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT artist, COUNT(*) AS held FROM local_tracks \
         WHERE artist IS NOT NULL AND LENGTH(TRIM(artist)) > 0 \
         GROUP BY ULOWER(TRIM(artist)) ORDER BY held DESC, artist LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    Ok(rows)
}

/// The newest indexed tracks — insertion order stands in for "added when",
/// which is right for a library that grows by scan.
pub fn recent_tracks(conn: &Connection, limit: usize) -> Result<Vec<LocalTrack>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, path, folder, artist, title, album, duration_secs \
         FROM local_tracks ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([limit as i64], |r| {
            Ok(LocalTrack {
                id: r.get(0)?,
                path: r.get(1)?,
                folder: r.get(2)?,
                artist: r.get(3)?,
                title: r.get(4)?,
                album: r.get(5)?,
                duration_secs: r.get(6)?,
            })
        })?
        .collect::<std::result::Result<_, _>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_memory;

    fn wav_bytes(seconds: f64) -> Vec<u8> {
        const RATE: u32 = 8_000; // small files; the content is irrelevant here
        let n = (RATE as f64 * seconds) as usize;
        let mut pcm = Vec::with_capacity(n * 2);
        for i in 0..n {
            let v = ((i as f64 / RATE as f64) * 220.0 * std::f64::consts::TAU).sin();
            pcm.extend_from_slice(&((v * 0.3 * i16::MAX as f64) as i16).to_le_bytes());
        }
        let mut wav = Vec::with_capacity(44 + pcm.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&RATE.to_le_bytes());
        wav.extend_from_slice(&(RATE * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(&pcm);
        wav
    }

    fn temp_library() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pulse-lib-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Playlist A")).unwrap();
        std::fs::create_dir_all(dir.join("Playlist B")).unwrap();
        std::fs::write(dir.join("Playlist A").join("one.wav"), wav_bytes(0.2)).unwrap();
        std::fs::write(dir.join("Playlist A").join("two.wav"), wav_bytes(0.2)).unwrap();
        std::fs::write(dir.join("Playlist B").join("three.wav"), wav_bytes(0.2)).unwrap();
        std::fs::write(dir.join("Playlist B").join("notes.txt"), b"not audio").unwrap();
        dir
    }

    #[test]
    fn a_scan_indexes_exactly_the_audio_and_a_rescan_is_a_no_op() {
        let mut conn = open_memory().unwrap();
        let dir = temp_library();

        let first = scan_root(&mut conn, &dir).unwrap();
        assert_eq!((first.seen, first.added), (3, 3), "{first:?}");

        let second = scan_root(&mut conn, &dir).unwrap();
        assert_eq!(
            (second.added, second.updated, second.removed),
            (0, 0, 0),
            "unchanged files must be skipped: {second:?}"
        );

        // Untagged WAVs are indexed by filename — a library that drops files
        // reads as data loss.
        let root_key = dir.canonicalize().unwrap().display().to_string();
        let tracks = local_tracks(&conn, Some(&root_key), None, None, 10).unwrap();
        assert_eq!(tracks.len(), 3);
        assert!(tracks.iter().any(|t| t.title.as_deref() == Some("one")));

        let folders = local_folders(&conn, &root_key).unwrap();
        assert_eq!(folders.len(), 2);
        assert_eq!(folders[0].tracks, 2, "biggest folder first: {folders:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deleted_file_leaves_the_library_on_the_next_scan() {
        let mut conn = open_memory().unwrap();
        let dir = temp_library();
        scan_root(&mut conn, &dir).unwrap();

        std::fs::remove_file(dir.join("Playlist A").join("two.wav")).unwrap();
        let after = scan_root(&mut conn, &dir).unwrap();
        assert_eq!(after.removed, 1, "{after:?}");

        let root_key = dir.canonicalize().unwrap().display().to_string();
        let a = local_tracks(&conn, Some(&root_key), Some("Playlist A"), None, 10).unwrap();
        assert_eq!(a.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_text_filter_searches_folder_names_too() {
        let mut conn = open_memory().unwrap();
        let dir = temp_library();
        scan_root(&mut conn, &dir).unwrap();
        let root_key = dir.canonicalize().unwrap().display().to_string();
        let hits = local_tracks(&conn, Some(&root_key), None, Some("playlist b"), 10).unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The root written by a scan is `canonicalize()`'d, and every reader
    /// filters on it by exact string match — so a caller holding the plain
    /// path the user typed finds nothing at all.
    ///
    /// This shipped: the app stored `D:\...\downloads` in `meta` and queried
    /// with it, while the scan had written the `\\?\`-prefixed extended form
    /// Windows canonicalization produces. Both tabs came up empty with 2,205
    /// rows sitting in the table, and nothing errored. Pinning the invariant
    /// here because the failure is silent, and silence is what let it out.
    #[test]
    fn the_stored_root_is_the_canonical_path_and_only_that_key_matches() {
        let mut conn = open_memory().unwrap();
        let dir = temp_library();
        scan_root(&mut conn, &dir).unwrap();

        let stored: String = conn
            .query_row("SELECT DISTINCT root FROM local_tracks", [], |r| r.get(0))
            .unwrap();
        let canonical = dir.canonicalize().unwrap().display().to_string();
        assert_eq!(stored, canonical, "the scan must store the canonical form");

        assert_eq!(
            local_tracks(&conn, Some(&canonical), None, None, 10)
                .unwrap()
                .len(),
            3,
            "the canonical key must find the rows"
        );
        assert_eq!(
            local_folders(&conn, &canonical).unwrap().len(),
            2,
            "folders are keyed the same way"
        );

        // The bug, stated as a test: on Windows the plain path differs from
        // the canonical one, and querying with it silently returns nothing.
        let plain = dir.display().to_string();
        if plain != canonical {
            assert!(
                local_tracks(&conn, Some(&plain), None, None, 10)
                    .unwrap()
                    .is_empty(),
                "a non-canonical key finding rows would mean this test no longer \
                 guards anything — callers must canonicalize"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Finding: the upsert never refreshed `root`/`folder`, so whichever root
    /// scanned a file first owned it forever — the second root indexed as
    /// empty while its scan report claimed additions, forever.
    #[test]
    fn a_rescan_under_a_different_root_takes_ownership_of_the_rows() {
        let mut conn = open_memory().unwrap();
        let dir = temp_library();
        let sub = dir.join("Playlist A");

        scan_root(&mut conn, &sub).unwrap();
        let sub_key = sub.canonicalize().unwrap().display().to_string();
        assert_eq!(local_tracks(&conn, Some(&sub_key), None, None, 10).unwrap().len(), 2);

        // The parent scans the same files: last writer wins, and the parent's
        // view must actually contain them.
        scan_root(&mut conn, &dir).unwrap();
        let dir_key = dir.canonicalize().unwrap().display().to_string();
        let under_parent = local_tracks(&conn, Some(&dir_key), None, None, 10).unwrap();
        assert_eq!(under_parent.len(), 3, "{under_parent:?}");
        assert!(
            local_tracks(&conn, Some(&sub_key), None, None, 10).unwrap().is_empty(),
            "the old root no longer owns the moved rows"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Finding: a transient open failure (sharing violation while the
    /// downloader re-tags, an antivirus hold) wiped an existing row's tags
    /// with the file stem at the new mtime — permanently, since the mtime
    /// match then skipped every retry.
    #[test]
    fn a_locked_known_file_keeps_its_row_and_retries_next_scan() {
        use std::os::windows::fs::OpenOptionsExt;
        let mut conn = open_memory().unwrap();
        let dir = temp_library();
        scan_root(&mut conn, &dir).unwrap();
        let root_key = dir.canonicalize().unwrap().display().to_string();

        let target = dir.join("Playlist A").join("one.wav");
        // Touch the mtime so the scan wants to re-probe it...
        let newer = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        let f = std::fs::OpenOptions::new().write(true).open(&target).unwrap();
        f.set_modified(newer).unwrap();
        drop(f);
        // ...then hold it with no sharing, the way another writer would.
        let _lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&target)
            .unwrap();

        let stats = scan_root(&mut conn, &dir).unwrap();
        assert_eq!(stats.unreadable, 1, "{stats:?}");
        assert_eq!(stats.updated, 0, "the locked file must not be rewritten");

        let rows = local_tracks(&conn, Some(&root_key), Some("Playlist A"), None, 10).unwrap();
        assert_eq!(rows.len(), 2, "the row survives: {rows:?}");
        drop(_lock);

        // With the lock gone the next scan picks it up again (mtime differs).
        let retry = scan_root(&mut conn, &dir).unwrap();
        assert_eq!(retry.updated, 1, "{retry:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Finding: SQLite folds ASCII only, so any uppercase non-ASCII text was
    /// unfindable in every casing. ULOWER folds both sides alike.
    #[test]
    fn search_matches_uppercase_non_ascii_titles() {
        let mut conn = open_memory().unwrap();
        let dir = temp_library();
        std::fs::write(dir.join("Playlist B").join("Cero p-ØšB (Go5).wav"), wav_bytes(0.2))
            .unwrap();
        scan_root(&mut conn, &dir).unwrap();
        let root_key = dir.canonicalize().unwrap().display().to_string();
        for query in ["øšb", "ØšB", "cero p-øšb"] {
            let hits = local_tracks(&conn, Some(&root_key), None, Some(query), 10).unwrap();
            assert_eq!(hits.len(), 1, "query {query:?} found {hits:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
