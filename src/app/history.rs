use crate::config::Config;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

const LIMIT: usize = 200;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Origin {
    Nas,
    Online,
    Local,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Entry {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub origin: Origin,
    pub played_at: u64,
}

#[derive(Default)]
pub(crate) struct History {
    pub entries: Vec<Entry>,
    pub offset: Option<usize>,
    pub visible_rows: usize,
    path: Option<PathBuf>,
}

impl History {
    pub fn load(config: &Config) -> Self {
        let path = config
            .path_override
            .clone()
            .or_else(|| Config::path().ok())
            .map(|path| path.with_file_name("playback-history.json"));
        let mut entries: Vec<Entry> = path
            .as_ref()
            .and_then(|path| fs::File::open(path).ok())
            .and_then(|file| serde_json::from_reader(file).ok())
            .unwrap_or_default();
        entries.truncate(LIMIT);
        Self {
            entries,
            path,
            ..Self::default()
        }
    }

    pub fn record(&mut self, title: String, artist: String, album: String, origin: Origin) {
        if self.entries.first().is_some_and(|entry| {
            entry.title == title
                && entry.artist == artist
                && entry.album == album
                && entry.origin == origin
        }) {
            return;
        }
        self.entries.insert(
            0,
            Entry {
                title,
                artist,
                album,
                origin,
                played_at: now(),
            },
        );
        self.entries.truncate(LIMIT);
        if let Some(offset) = self.offset.as_mut()
            && *offset > 0
        {
            *offset += 1;
        }
        if let Some(path) = &self.path
            && let Some(dir) = path.parent()
            && fs::create_dir_all(dir).is_ok()
            && let Ok(mut file) = tempfile::NamedTempFile::new_in(dir)
            && serde_json::to_writer(file.as_file_mut(), &self.entries).is_ok()
        {
            let _ = file.persist(path);
        }
    }

    pub fn scroll(&mut self, delta: isize) {
        if let Some(offset) = &mut self.offset {
            *offset = offset
                .saturating_add_signed(delta)
                .min(self.entries.len().saturating_sub(self.visible_rows.max(1)));
        }
    }
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
