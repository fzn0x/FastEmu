//! The games the user added: what `library.json` holds.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use fastemu_core::SuiteInfo;
use fastemu_core::suite::MAX_DISPLAY_CHARS;
use serde::{Deserialize, Serialize};

use crate::settings::GameSettings;

/// Identifies a library entry for as long as it stays in the library,
/// across restarts. Saves of a game live in a folder named after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EntryId(pub u64);

/// One added game.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LibraryEntry {
    pub id: EntryId,
    /// The `.jad` or `.jar` the user added.
    pub path: PathBuf,
    /// `MIDlet-Name`, or the file name when the suite does not say.
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub settings: GameSettings,
}

impl LibraryEntry {
    /// Refreshes what the suite says about itself, keeping the settings.
    /// The name, vendor and version are cut to [`MAX_DISPLAY_CHARS`]
    /// characters, as the suite reader already cuts them. The library file
    /// is rewritten with them at every save and the sidebar draws the name,
    /// so this is a second guard for a reader that would not. The suite's
    /// own properties, and the record stores' owner names, stay whole.
    pub fn update_info(&mut self, info: &SuiteInfo) {
        if !info.name.trim().is_empty() {
            self.name = cut(&info.name);
        }
        self.vendor = cut(&info.vendor);
        self.version = cut(&info.version);
    }

    /// Cuts the strings of an entry read from `library.json`, which a
    /// hand edit or an older version may have left long.
    fn cut_strings(&mut self) {
        for text in [&mut self.name, &mut self.vendor, &mut self.version] {
            if text.chars().nth(MAX_DISPLAY_CHARS).is_some() {
                *text = cut(text);
            }
        }
    }
}

/// `text` without surrounding white space, cut to [`MAX_DISPLAY_CHARS`]
/// characters.
fn cut(text: &str) -> String {
    let mut cut: String = text.trim().chars().take(MAX_DISPLAY_CHARS).collect();
    cut.truncate(cut.trim_end().len());
    cut
}

/// The ordered list of added games.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    entries: Vec<LibraryEntry>,
    /// The id the next added game gets. Ids are never handed out twice,
    /// so a new game never inherits the saves of a removed one.
    next_id: u64,
}

impl Library {
    pub fn entries(&self) -> &[LibraryEntry] {
        &self.entries
    }

    pub fn get(&self, id: EntryId) -> Option<&LibraryEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn get_mut(&mut self, id: EntryId) -> Option<&mut LibraryEntry> {
        self.entries.iter_mut().find(|e| e.id == id)
    }

    /// The entry for `path`, if the game is in the library already.
    pub fn find_path(&self, path: &Path) -> Option<EntryId> {
        self.entries
            .iter()
            .find(|e| same_file(&e.path, path))
            .map(|e| e.id)
    }

    /// Adds the suite at `path`, described by `info`. Adding a file that is
    /// already in the library returns the existing entry instead of a
    /// duplicate.
    ///
    /// The app adds with [`Library::add_beside`], which also knows the
    /// saves on disk.
    pub fn add(&mut self, path: PathBuf, info: &SuiteInfo) -> EntryId {
        self.add_beside(path, info, &HashSet::new())
    }

    /// Like [`Library::add`], for a library whose saves folders are the
    /// numbers in `saved` (see `AppPaths::saved_ids`): the new entry gets a
    /// number above all of them. The library file keeps the counter, and a
    /// lost or damaged file starts it again, which would hand a new game
    /// the folder of an old one, and with it that game's saves.
    pub fn add_beside(&mut self, path: PathBuf, info: &SuiteInfo, saved: &HashSet<u64>) -> EntryId {
        if let Some(id) = self.find_path(&path) {
            return id;
        }
        let id = self.fresh_id(saved);
        self.next_id = id.0.saturating_add(1);
        // A suite with no name of its own is shown by its file's name, cut
        // as a name from the suite is.
        let fallback = path
            .file_stem()
            .map(|s| cut(&s.to_string_lossy()))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Untitled".to_owned());
        let mut entry = LibraryEntry {
            id,
            path,
            name: fallback,
            vendor: String::new(),
            version: String::new(),
            settings: GameSettings::for_new_game(),
        };
        entry.update_info(info);
        entry.settings.declared_size = info.declared_screen();
        self.entries.push(entry);
        id
    }

    /// An id above every one handed out so far and every one in `saved`.
    /// Only a hand-edited file or folder name can use up the ids; then the
    /// smallest id not in use serves.
    fn fresh_id(&self, saved: &HashSet<u64>) -> EntryId {
        let in_use = || {
            self.entries
                .iter()
                .map(|e| e.id.0)
                .chain(saved.iter().copied())
        };
        let highest = in_use().max().unwrap_or(0);
        if let Some(above) = highest.checked_add(1) {
            return EntryId(self.next_id.max(above));
        }
        let mut used: Vec<u64> = in_use().filter(|&id| id > 0).collect();
        used.sort_unstable();
        used.dedup();
        // Distinct ids from 1 up: the first position that differs is free.
        let free = (1..)
            .zip(&used)
            .find(|&(want, &have)| want != have)
            .map_or(used.len() as u64 + 1, |(want, _)| want);
        EntryId(free)
    }

    pub fn remove(&mut self, id: EntryId) -> Option<LibraryEntry> {
        let index = self.entries.iter().position(|e| e.id == id)?;
        Some(self.entries.remove(index))
    }

    /// Cuts the name, vendor and version of every entry to
    /// [`MAX_DISPLAY_CHARS`] characters. Run on a library just read, since
    /// the file may hold longer ones.
    pub fn cut_strings(&mut self) {
        for entry in &mut self.entries {
            entry.cut_strings();
        }
    }

    /// Drops entries with a repeated id or path, which only a hand-edited
    /// file can contain, keeping the first of each.
    pub fn dedup(&mut self) {
        let mut ids = HashSet::new();
        let mut kept: Vec<LibraryEntry> = Vec::with_capacity(self.entries.len());
        for entry in std::mem::take(&mut self.entries) {
            let repeated_path = kept.iter().any(|k| same_file(&k.path, &entry.path));
            if ids.insert(entry.id) && !repeated_path {
                kept.push(entry);
            }
        }
        self.entries = kept;
    }
}

/// Whether two paths name one file. Asking the file system is slow (tens
/// of microseconds a path on Windows) and the library compares every
/// pair of entries when it loads, so only paths ending in the same file
/// name, ignoring ASCII case, get that far. Links under another name
/// count as different files.
fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if let (Some(x), Some(y)) = (a.file_name(), b.file_name())
        && !x
            .to_string_lossy()
            .eq_ignore_ascii_case(&y.to_string_lossy())
    {
        return false;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Why a picked or dropped file was not added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejected {
    /// Neither a `.jar` nor a `.jad`.
    NotASuite(PathBuf),
}

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotASuite(path) => write!(
                f,
                "{} is not a .jar or .jad file",
                path.file_name().map_or_else(
                    || path.display().to_string(),
                    |n| n.to_string_lossy().into()
                )
            ),
        }
    }
}

/// Picks the MIDlet suites among `paths`: `.jar` and `.jad` files, without
/// case. When a `.jad` and the `.jar` of the same name come together, only
/// the `.jad` is kept: it carries the descriptor and points at the JAR.
pub fn pick_suites(paths: &[PathBuf]) -> (Vec<PathBuf>, Vec<Rejected>) {
    let extension = |p: &Path| {
        p.extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
    };
    let jads: Vec<PathBuf> = paths
        .iter()
        .filter(|p| extension(p).as_deref() == Some("jad"))
        .map(|p| p.with_extension(""))
        .collect();
    let mut suites = Vec::new();
    let mut rejected = Vec::new();
    for path in paths {
        match extension(path).as_deref() {
            Some("jad") => suites.push(path.clone()),
            Some("jar") => {
                if !jads.contains(&path.with_extension("")) {
                    suites.push(path.clone());
                }
            }
            _ => rejected.push(Rejected::NotASuite(path.clone())),
        }
    }
    (suites, rejected)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(name: &str) -> SuiteInfo {
        SuiteInfo {
            name: name.into(),
            vendor: " Acme ".into(),
            version: "1.2".into(),
            ..SuiteInfo::default()
        }
    }

    #[test]
    fn an_added_game_keeps_the_size_its_suite_declares() {
        let mut lib = Library::default();
        let declaring = SuiteInfo {
            properties: vec![(
                "Nokia-MIDlet-Original-Display-Size".into(),
                "176,208".into(),
            )],
            ..info("A")
        };
        let a = lib.add("a.jar".into(), &declaring);
        let b = lib.add("b.jar".into(), &info("B"));
        assert_eq!(
            lib.get(a).expect("a").settings.declared_size,
            Some((176, 208))
        );
        assert_eq!(lib.get(b).expect("b").settings.declared_size, None);
        assert_eq!(lib.get(a).expect("a").settings.profile, None);
    }

    #[test]
    fn add_assigns_new_ids_and_reads_the_suite() {
        let mut lib = Library::default();
        let a = lib.add("a.jar".into(), &info("Alpha"));
        let b = lib.add("b.jar".into(), &info(""));
        assert_ne!(a, b);
        let alpha = lib.get(a).expect("added");
        assert_eq!(alpha.name, "Alpha");
        assert_eq!(alpha.vendor, "Acme");
        assert_eq!(
            lib.get(b).expect("added").name,
            "b",
            "falls back to the file name"
        );
    }

    fn saved(ids: &[u64]) -> HashSet<u64> {
        ids.iter().copied().collect()
    }

    #[test]
    fn a_reset_library_hands_out_numbers_above_the_saves_folders() {
        // library.json was lost: no entries, no counter, but the saves of
        // games 1 and 7 are still in the data folder.
        let mut lib = Library::default();
        let a = lib.add_beside("a.jar".into(), &info("A"), &saved(&[1, 7]));
        assert_eq!(a, EntryId(8));
        let b = lib.add_beside("b.jar".into(), &info("B"), &saved(&[1, 7]));
        assert_eq!(b, EntryId(9), "the counter goes on from the new game");
    }

    #[test]
    fn the_saves_folders_win_only_when_they_are_higher() {
        let mut lib = Library::default();
        lib.add("a.jar".into(), &info("A"));
        lib.add("b.jar".into(), &info("B"));
        lib.add("c.jar".into(), &info("C"));
        // Folders 1 and 2 are the library's own games.
        let d = lib.add_beside("d.jar".into(), &info("D"), &saved(&[1, 2]));
        assert_eq!(d, EntryId(4));
        // A folder above the counter, such as an older game's, moves it.
        let e = lib.add_beside("e.jar".into(), &info("E"), &saved(&[50]));
        assert_eq!(e, EntryId(51));
    }

    #[test]
    fn a_folder_that_uses_up_the_numbers_still_leaves_a_free_one() {
        let mut lib = Library::default();
        let id = lib.add_beside("a.jar".into(), &info("A"), &saved(&[1, 2, u64::MAX]));
        assert_eq!(id, EntryId(3));
        let id = lib.add_beside("b.jar".into(), &info("B"), &saved(&[1, 2, 3, u64::MAX]));
        assert_eq!(id, EntryId(4), "not the folder of the game just added");
    }

    #[test]
    fn long_suite_text_is_cut_when_the_library_keeps_it() {
        let long = " ".to_owned() + &"x".repeat(10_000);
        let mut lib = Library::default();
        let id = lib.add(
            "a.jar".into(),
            &SuiteInfo {
                name: long.clone(),
                vendor: long.clone(),
                version: long,
                ..SuiteInfo::default()
            },
        );
        let entry = lib.get(id).expect("added");
        for text in [&entry.name, &entry.vendor, &entry.version] {
            assert_eq!(text.chars().count(), MAX_DISPLAY_CHARS);
        }
        // Characters count, not bytes, so a name in another script is cut
        // between characters; a space the cut leaves at its end goes too.
        let wide = format!("{}{}", "\u{3042}".repeat(99), "\u{3044}\u{3046}");
        let spaced = format!("{} {}", "y".repeat(99), "z".repeat(50));
        let mut entry = entry.clone();
        entry.update_info(&info(&wide));
        assert_eq!(entry.name, format!("{}\u{3044}", "\u{3042}".repeat(99)));
        entry.update_info(&info(&spaced));
        assert_eq!(entry.name, "y".repeat(99));
    }

    #[test]
    fn a_long_file_name_is_cut_where_it_stands_for_the_name() {
        // A suite with no name of its own is shown by its file's name.
        let mut lib = Library::default();
        let id = lib.add(format!("{}.jar", "f".repeat(250)).into(), &info(""));
        let entry = lib.get(id).expect("added");
        assert_eq!(entry.name, "f".repeat(MAX_DISPLAY_CHARS));
    }

    #[test]
    fn long_text_in_a_library_file_is_cut_on_load() {
        let long = "x".repeat(5_000);
        let json = format!(
            r#"{{"entries":[{{"id":1,"path":"a.jar","name":"{long}","vendor":"{long}","version":"{long}"}},
            {{"id":2,"path":"b.jar","name":"Short"}}],"next_id":3}}"#
        );
        let mut lib: Library = serde_json::from_str(&json).expect("parses");
        lib.cut_strings();
        let first = &lib.entries()[0];
        for text in [&first.name, &first.vendor, &first.version] {
            assert_eq!(text.chars().count(), MAX_DISPLAY_CHARS);
        }
        assert_eq!(lib.entries()[1].name, "Short");
    }

    #[test]
    fn one_file_spelled_two_ways_is_one_entry() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir");
        for name in ["g.jar", "h.jar"] {
            std::fs::write(dir.path().join(name), b"PK").expect("writes");
        }
        let mut lib = Library::default();
        let g = lib.add(dir.path().join("g.jar"), &info("G"));
        assert_eq!(lib.find_path(&dir.path().join("sub/../g.jar")), Some(g));
        assert_eq!(lib.find_path(&dir.path().join("h.jar")), None);
    }

    #[test]
    fn adding_twice_keeps_one_entry() {
        let mut lib = Library::default();
        let a = lib.add("games/a.jar".into(), &info("A"));
        assert_eq!(lib.add("games/a.jar".into(), &info("A")), a);
        assert_eq!(lib.entries().len(), 1);
    }

    #[test]
    fn ids_are_never_reused() {
        let mut lib = Library::default();
        let a = lib.add("a.jar".into(), &info("A"));
        let b = lib.add("b.jar".into(), &info("B"));
        lib.remove(b).expect("present");
        let c = lib.add("c.jar".into(), &info("C"));
        assert!(c != a && c != b, "{c:?} reuses a removed id");
        assert!(lib.remove(b).is_none());
    }

    #[test]
    fn the_largest_id_in_a_file_does_not_overflow() {
        let mut lib: Library = serde_json::from_str(&format!(
            r#"{{"entries":[{{"id":{max},"path":"a.jar","name":"A"}}],"next_id":{max}}}"#,
            max = u64::MAX
        ))
        .expect("parses");
        let b = lib.add("b.jar".into(), &info("B"));
        let c = lib.add("c.jar".into(), &info("C"));
        let mut ids: Vec<u64> = lib.entries().iter().map(|e| e.id.0).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 3, "{b:?} and {c:?} must be new ids");
    }

    #[test]
    fn dedup_drops_repeated_ids_and_paths() {
        let entry = |id, path: &str| LibraryEntry {
            id: EntryId(id),
            path: path.into(),
            name: path.into(),
            vendor: String::new(),
            version: String::new(),
            settings: GameSettings::default(),
        };
        let mut lib = Library {
            entries: vec![
                entry(1, "a.jar"),
                entry(1, "b.jar"),
                entry(2, "a.jar"),
                entry(3, "c.jar"),
            ],
            next_id: 0,
        };
        lib.dedup();
        let ids: Vec<_> = lib.entries().iter().map(|e| e.id.0).collect();
        assert_eq!(ids, vec![1, 3]);
    }

    #[test]
    fn pick_suites_prefers_the_descriptor() {
        let paths: Vec<PathBuf> = [
            "x/Game.JAR",
            "x/Game.jad",
            "y/Other.jar",
            "notes.txt",
            "dir",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        let (suites, rejected) = pick_suites(&paths);
        assert_eq!(
            suites,
            vec![PathBuf::from("x/Game.jad"), PathBuf::from("y/Other.jar")]
        );
        assert_eq!(rejected.len(), 2);
        assert_eq!(
            rejected[0].to_string(),
            "notes.txt is not a .jar or .jad file"
        );
    }

    #[test]
    fn an_added_game_has_the_network_and_a_touch_screen() {
        let mut lib = Library::default();
        let id = lib.add("a.jar".into(), &info("A"));
        let settings = &lib.get(id).expect("added").settings;
        assert!(settings.network && settings.touch);
    }

    #[test]
    fn the_library_round_trips_through_json() {
        let mut lib = Library::default();
        let id = lib.add("a.jar".into(), &info("A"));
        lib.get_mut(id).expect("added").settings.network = true;
        let json = serde_json::to_string(&lib).expect("serializes");
        let back: Library = serde_json::from_str(&json).expect("parses");
        assert_eq!(back, lib);
    }
}
