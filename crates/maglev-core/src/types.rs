//! The JSON shapes the engine exchanges with Kotlin: snapshots, details (files, peers, trackers), metadata and add options.

use serde::{Deserialize, Serialize};

use crate::error::ErrorCode;
use crate::priority::{FilePriority, FilePriorityEntry};
use crate::scheduler::TorrentState;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ErrorInfo {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileEntry {
    pub index: u32,
    pub path: String,
    pub length: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Metadata {
    pub info_hash: String,
    pub name: String,
    pub total_bytes: u64,
    pub files: Vec<FileEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub id: String,
    pub name: String,
    pub state: TorrentState,
    pub paused_by: Option<String>,
    /// True once every included piece is present.
    pub finished: bool,
    pub progress_bytes: u64,
    pub total_bytes: u64,
    /// Downloaded bytes of every file, skipped ones too: what deleting the files frees.
    pub held_bytes: u64,
    pub uploaded_bytes: u64,
    pub down_bps: u64,
    pub up_bps: u64,
    pub peers_live: u32,
    /// Peer addresses found so far. `None` when nothing measured it (a pending add that is not a magnet
    /// lookup), so the app shows no count instead of a made-up 0.
    pub peers_seen: Option<u32>,
    /// Connected peers that have the whole torrent. `None` while there are no live stats.
    pub seeds_live: Option<u32>,
    /// Web seeds (BEP 19) configured for the torrent, from `url-list`, `ws=` or added later. 0 when none.
    pub web_seeds: u32,
    pub eta_secs: i64,
    pub ratio: f64,
    pub seeding_secs: i64,
    pub added_at: i64,
    pub output_folder: String,
    pub error: Option<ErrorInfo>,
    /// Per-torrent limits in bytes per second. 0 = none.
    pub down_limit_bps: u64,
    pub up_limit_bps: u64,
    /// 0 to 1 by bytes while the state is `MOVING`, otherwise null.
    pub move_progress: Option<f64>,
    /// Health tag, or null.
    pub health: Option<String>,
    /// The folder a "Pick a folder" answer left the old files in, while it still exists; otherwise null.
    pub old_folder: Option<String>,
    /// Sum of the lengths of the included, non-padding files. 0 until the metadata is known.
    pub included_bytes: u64,
    /// File name (last path part) of the largest included, non-padding file, so the list can
    /// show the file's kind. Null until the metadata is known.
    pub main_file: Option<String>,
    /// Seconds a magnet has been looking for its metadata, or null once it has it.
    pub resolving_secs: Option<i64>,
    /// Seconds a torrent with metadata has waited with no peer and no byte, or null.
    pub stalled_secs: Option<i64>,
    /// "Resume anyway": the rule pauses (Wi-Fi only, battery, charging, schedule,
    /// seeding on mobile data) do not apply to this torrent.
    pub allowed_anyway: bool,
    /// Seconds spent downloading, not counting pauses, queue, checking or seeding. 0 for items from before 0.26.
    pub active_secs: i64,
    /// Unix seconds when every wanted piece was first in. 0 until then, and 0 for items that were done before 0.26.
    pub finished_at: i64,
    /// Payload bytes this engine downloaded for the torrent, not counting bytes already on disk.
    pub session_bytes: u64,
    /// Of `session_bytes` plus `uploaded_bytes`: moved on an unmetered link.
    pub bytes_wifi: u64,
    /// The same on a metered link.
    pub bytes_mobile: u64,
    /// Type folder segment chosen for this torrent, or None when unsorted.
    pub sorted_into: Option<String>,
    /// True when Maglev fell back to the root download folder because the type folder wasn't writable.
    pub sort_fallback: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileDetail {
    pub index: u32,
    pub path: String,
    pub length: u64,
    pub progress_bytes: u64,
    /// Size on disk of a skipped file, 0 when it is not there (and always 0 for an included file). A
    /// skipped file can still hold preallocated or partial data, which Remove deletes.
    pub on_disk_bytes: u64,
    pub included: bool,
    /// `first`, `normal` or `skip`. `included` is true for the first two.
    pub priority: FilePriority,
    /// Contiguous downloaded bytes from the start of the file (from the piece bitfield).
    pub stream_ready_bytes: u64,
    /// True when the last piece of the file is present.
    pub tail_ready: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PeerDetail {
    pub addr: String,
    pub client: String,
    pub down_bps: u64,
    pub up_bps: u64,
    pub progress: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrackerDetail {
    pub url: String,
    pub status: String,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Detail {
    pub snapshot: Snapshot,
    pub files: Vec<FileDetail>,
    pub peers: Vec<PeerDetail>,
    pub trackers: Vec<TrackerDetail>,
    pub piece_count: u32,
    pub piece_length: u32,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct AddOptions {
    pub only_files: Option<Vec<u32>>,
    pub paused: bool,
    pub output_folder: Option<String>,
    /// Stored only; librqbit has no sequential switch (streaming reads steer piece order instead).
    pub sequential: bool,
    /// Per-file choices from the add sheet. When present, this replaces `only_files`.
    pub file_priorities: Option<Vec<FilePriorityEntry>>,
    /// Per-torrent speed limits in bytes per second. Missing or 0 = no limit.
    pub down_limit_bps: Option<u64>,
    pub up_limit_bps: Option<u64>,
    /// Override sort-by-type for this add. Absent follows config (`sort_by_type.enabled`).
    pub sort: Option<bool>,
    /// Optional category id or cleaned folder name when already previewed.
    pub category: Option<String>,
    /// Type folder names frozen when the add was made. Set by the engine, never read from JSON.
    #[serde(skip)]
    pub sort_folders: Option<crate::config::SortByTypeFolders>,
    /// `output_folder` is the torrent's own folder: no `<name>` subfolder is added. Never read from JSON;
    /// set by the engine for a held torrent whose folder the user chose.
    #[serde(skip)]
    pub folder_exact: bool,
}

/// Folder name used under a custom output folder, so two multi-file torrents never mix files.
/// librqbit does the same for the default folder; it does not when `output_folder` is given.
pub fn subfolder_for(name: &str, file_count: usize) -> Option<String> {
    let n = name.trim();
    if file_count < 2
        || n.is_empty()
        || n == "."
        || n == ".."
        || n.contains('/')
        || n.contains('\\')
        || n.contains('\0')
    {
        return None;
    }
    Some(n.to_string())
}

/// True when a file of the torrent already sits under `dir` and this app cannot open it for writing.
/// On Android 11+ a file left by an earlier install (or after "Clear data") belongs to another UID, so
/// the open fails with EACCES even though the folder is visible and writable for new files. Such a folder
/// needs the user's choice; Maglev never writes around it into another folder on its own.
pub fn foreign_file_in(dir: &std::path::Path, rel_files: &[String], can_write: &dyn Fn(&std::path::Path) -> bool) -> bool {
    rel_files.iter().any(|rel| {
        let p = dir.join(rel);
        p.symlink_metadata().is_ok() && !can_write(&p)
    })
}

/// The torrent's own folder for a folder the user picked. A torrent with several files gets
/// `picked/<name>`, the way an add does, unless `picked` itself already holds some of its files (the user
/// picked the folder the files were moved to): then the files are where they are. A single file goes
/// straight into `picked`. `exists` is the disk lookup, passed in so the rule can be tested.
pub fn choose_torrent_dir(
    picked: &std::path::Path,
    name: &str,
    file_count: usize,
    rel_files: &[String],
    exists: &dyn Fn(&std::path::Path) -> bool,
) -> std::path::PathBuf {
    match subfolder_for(name, file_count) {
        Some(sub) if !rel_files.iter().any(|rel| exists(&picked.join(rel))) => picked.join(sub),
        _ => picked.to_path_buf(),
    }
}

/// Real write probe: opens the file for writing without creating or truncating it.
pub fn can_open_for_write(p: &std::path::Path) -> bool {
    std::fs::OpenOptions::new().write(true).open(p).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_options_defaults() {
        let o: AddOptions = serde_json::from_str("{}").unwrap();
        assert!(o.only_files.is_none() && !o.paused && !o.sequential && o.output_folder.is_none());
        let o: AddOptions = serde_json::from_str(
            r#"{"only_files":[0,2],"paused":true,"output_folder":"/x","sequential":true}"#,
        )
        .unwrap();
        assert_eq!(o.only_files, Some(vec![0, 2]));
        assert!(o.paused && o.sequential);
        assert!(o.file_priorities.is_none());
        let o: AddOptions = serde_json::from_str(
            r#"{"only_files":[0],"file_priorities":[{"index":0,"priority":"first"},{"index":1,"priority":"skip"}]}"#,
        )
        .unwrap();
        let p = o.file_priorities.unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].priority, FilePriority::First);
        assert!(o.down_limit_bps.is_none() && o.up_limit_bps.is_none());
        let o: AddOptions =
            serde_json::from_str(r#"{"down_limit_bps":1000000,"up_limit_bps":0}"#).unwrap();
        assert_eq!(o.down_limit_bps, Some(1_000_000));
        assert_eq!(o.up_limit_bps, Some(0));
    }

    #[test]
    fn subfolder_rules() {
        assert_eq!(subfolder_for("Show S01", 3).as_deref(), Some("Show S01"));
        assert_eq!(subfolder_for("movie.mkv", 1), None);
        assert_eq!(subfolder_for("../evil", 2), None);
        assert_eq!(subfolder_for("a/b", 2), None);
        assert_eq!(subfolder_for("", 2), None);
    }
    #[test]
    fn foreign_files_are_found_and_never_numbered_around() {
        use std::path::{Path, PathBuf};
        let root = std::env::temp_dir().join(format!("maglev-foreign-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("Sintel");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/a.srt"), b"x").unwrap();
        let files = vec!["sub/a.srt".to_string(), "b.mp4".to_string()];
        // Everything writable: no problem, the partial download resumes in place.
        assert!(!foreign_file_in(&dir, &files, &|_| true));
        // An existing file that can't be opened for writing is an earlier install's.
        assert!(foreign_file_in(&dir, &files, &|p: &Path| !p.ends_with("sub/a.srt")));
        // A file that does not exist is never a problem.
        let none: Vec<String> = vec!["missing.bin".into()];
        assert!(!foreign_file_in(&dir, &none, &|_| false));
        // Real probe: an existing file we own is writable; a missing one is not.
        assert!(can_open_for_write(&dir.join("sub/a.srt")));
        assert!(!can_open_for_write(&PathBuf::from(dir.join("nope"))));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_picked_folder_becomes_the_torrent_folder() {
        use std::path::{Path, PathBuf};
        let picked = PathBuf::from("/x/Movies");
        let files = vec!["sub/a.srt".to_string(), "b.mp4".to_string()];
        // An empty folder gets the torrent's own subfolder, as an add does.
        assert_eq!(choose_torrent_dir(&picked, "Sintel", 2, &files, &|_| false), picked.join("Sintel"));
        // The folder the files were moved to is used as it is.
        let moved = |p: &Path| p == Path::new("/x/Movies/b.mp4");
        assert_eq!(choose_torrent_dir(&picked, "Sintel", 2, &files, &moved), picked);
        // A single file lands straight in the picked folder.
        assert_eq!(choose_torrent_dir(&picked, "movie.mkv", 1, &["movie.mkv".into()], &|_| false), picked);
        // A name that can't be a folder name never becomes one.
        assert_eq!(choose_torrent_dir(&picked, "../evil", 2, &files, &|_| false), picked);
    }
}
