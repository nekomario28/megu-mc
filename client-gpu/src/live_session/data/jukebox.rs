// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla fact tables loaded from the pinned extractor output.

use super::*;

/// Where the pinned 1.21.1 `minecraft:jukebox_song` entries live, relative to
/// a pack root — the vanilla datapack the repository ships
/// (`datapacks/vanilla/data/minecraft/jukebox_song/*.json`).
pub(in crate::live_session) const JUKEBOX_SONG_PACK_DIR: &str =
    "datapacks/vanilla/data/minecraft/jukebox_song";

/// One `minecraft:jukebox_song` registry entry: what `LevelRenderer`'s
/// `SOUND_PLAY_JUKEBOX_SONG` case reads off the entry `data` names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::live_session) struct JukeboxSongRow {
    /// The entry's `sound_event` — the record's `music_disc.*` event.
    pub(in crate::live_session) sound_event: String,
}

/// The `minecraft:jukebox_song` registry in id order.
///
/// Vanilla's datapack registries enumerate their entries in path order, which
/// is the id every captured or synthesized `minecraft:jukebox_song` sync
/// assigns (`src/menus_and_items.rs` builds the server half the same way), so
/// sorting the pack's file stems reproduces the ids without a table. A session
/// that cannot find the pack answers `None` and the record event plays nothing
/// — reported once, never guessed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::live_session) struct JukeboxSongRegistry {
    pub(in crate::live_session) songs: Vec<JukeboxSongRow>,
}

impl JukeboxSongRegistry {
    /// Read one `jukebox_song` directory into id order.
    pub(in crate::live_session) fn load(dir: &Path) -> Result<Self, String> {
        let entries =
            std::fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        let mut files: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            files.push((stem.to_owned(), path));
        }
        if files.is_empty() {
            return Err(format!("{}: no jukebox_song entries", dir.display()));
        }
        // Path order is the registry's id order.
        files.sort_by(|left, right| left.0.cmp(&right.0));
        let mut songs = Vec::with_capacity(files.len());
        for (stem, path) in files {
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let document = megu_core::json::parse_json(&text)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let sound_event = document
                .get_str("sound_event")
                .ok_or_else(|| format!("{}: entry {stem} carries no sound_event", path.display()))?
                .to_owned();
            songs.push(JukeboxSongRow { sound_event });
        }
        Ok(Self { songs })
    }

    /// The `sound_event` the registry id `id` names. `data` is the wire's
    /// jukebox-song registry id, so `0` is a real entry (`11`) and only an
    /// out-of-range id misses.
    pub(in crate::live_session) fn sound_event(&self, id: i32) -> Option<&str> {
        let id = usize::try_from(id).ok()?;
        self.songs.get(id).map(|row| row.sound_event.as_str())
    }
}

pub(in crate::live_session) static JUKEBOX_SONG_REGISTRY: OnceLock<Option<JukeboxSongRegistry>> =
    OnceLock::new();

/// The process-wide `minecraft:jukebox_song` registry, loaded from the pinned
/// datapack on first use.
///
/// Candidate roots mirror the artifact probes in
/// [`crate::block_sound_facts`]: the working directory, its parent, and the
/// executable's ancestors — the three ways this binary is started from a repo
/// checkout, a packaged runtime or a test harness.
pub(in crate::live_session) fn jukebox_song_registry() -> Option<&'static JukeboxSongRegistry> {
    JUKEBOX_SONG_REGISTRY
        .get_or_init(|| {
            let mut candidates = vec![
                PathBuf::from(JUKEBOX_SONG_PACK_DIR),
                PathBuf::from(format!("../{JUKEBOX_SONG_PACK_DIR}")),
            ];
            if let Ok(exe) = std::env::current_exe() {
                for ancestor in exe.ancestors().skip(1).take(4) {
                    candidates.push(ancestor.join(JUKEBOX_SONG_PACK_DIR));
                }
            }
            let mut searched: Vec<String> = Vec::new();
            for candidate in candidates {
                searched.push(candidate.display().to_string());
                if !candidate.is_dir() {
                    continue;
                }
                match JukeboxSongRegistry::load(&candidate) {
                    Ok(registry) => return Some(registry),
                    Err(error) => {
                        eprintln!("[megu-audio] jukebox_song registry rejected: {error}");
                    }
                }
            }
            eprintln!(
                "[megu-audio] jukebox_song registry unavailable (searched {}) — level_event 1010 plays no record",
                searched.join(", ")
            );
            None
        })
        .as_ref()
}
