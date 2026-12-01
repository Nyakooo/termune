use super::{App, Collection, OnlineInput, Track, job, poll, storage};

#[derive(Clone, Copy)]
pub enum CollectionView {
    List,
    Pick,
    Tracks(usize),
}

impl App {
    pub(crate) fn online_result_tracks(&self) -> &[Track] {
        match self.online.collections {
            Some(CollectionView::Tracks(index)) => self
                .config
                .online_collections
                .get(index)
                .map(|collection| collection.tracks.as_slice())
                .unwrap_or_default(),
            None => self
                .online
                .discovery
                .as_ref()
                .map_or(&self.online.tracks, |d| &d.tracks),
            _ => &[],
        }
    }

    pub(in crate::app) fn show_online_collections(&mut self) {
        self.close_discovery();
        self.online.sources_open = false;
        self.online.collections = Some(CollectionView::List);
        self.online.pending_favorite = None;
        self.online.favorite_from = None;
        self.online.collection_selected = 0;
    }

    pub(in crate::app) fn back_online_collection(&mut self) {
        self.online.pending_favorite = None;
        let return_to = self.online.favorite_from.take();
        match self.online.collections {
            Some(CollectionView::Tracks(_)) => {
                self.online.collections = Some(CollectionView::List);
                self.online.selected = 0;
            }
            Some(CollectionView::Pick) => {
                self.online.collections = return_to.map(CollectionView::Tracks);
            }
            _ => {
                self.online.collections = None;
            }
        }
    }

    pub(in crate::app) fn pick_online_collection(&mut self) {
        if self.online.sources_open {
            return;
        }
        let Some(mut track) = self
            .online_result_tracks()
            .get(self.online.selected)
            .cloned()
        else {
            return;
        };
        if track.source_metadata.is_none() {
            track.source_metadata = self
                .config
                .online_source
                .and_then(|index| self.config.online_sources.get(index))
                .map(Into::into);
        }
        self.online.favorite_from = match self.online.collections {
            Some(CollectionView::Tracks(index)) => Some(index),
            _ => None,
        };
        self.online.pending_favorite = Some(track);
        self.online.collections = Some(CollectionView::Pick);
        self.online.collection_selected = 0;
    }

    pub(in crate::app) fn create_online_collection(&mut self, name: String) {
        let name: String = name.chars().take(80).collect();
        if self
            .config
            .online_collections
            .iter()
            .any(|collection| collection.name == name)
        {
            self.online
                .report(self.text("歌单已存在", "Playlist already exists"), true);
            return;
        }
        let index = self.config.online_collections.len();
        self.config.online_collections.push(Collection {
            name,
            tracks: Vec::new(),
        });
        if self.online.pending_favorite.is_some() {
            self.choose_online_collection(index);
        } else {
            self.save();
            self.online.collections = Some(CollectionView::List);
            self.online.collection_selected = index;
        }
    }

    pub(in crate::app) fn choose_online_collection(&mut self, index: usize) {
        let Some(collection) = self.config.online_collections.get_mut(index) else {
            return;
        };
        self.online.collection_selected = index;
        if let Some(track) = self.online.pending_favorite.take() {
            self.online.collections = self.online.favorite_from.take().map(CollectionView::Tracks);
            if collection.tracks.iter().any(|item| item.same_song(&track)) {
                self.online.report(
                    self.text("歌曲已在歌单中", "Track is already in the playlist"),
                    false,
                );
                return;
            }
            collection.tracks.push(track);
            if self.save() {
                self.online
                    .report(self.text("已收藏到歌单", "Saved to playlist"), false);
            }
        } else {
            self.online.collections = Some(CollectionView::Tracks(index));
            self.online.selected = 0;
        }
    }

    pub(in crate::app) fn choose_online_storage(&mut self, row: usize) {
        self.online.storage_row = Some(row);
        self.online_input(OnlineInput::StorageField(row));
    }

    pub(in crate::app) fn edit_online_storage(&mut self, row: usize, value: String) {
        let options = &mut self.config.online_storage;
        match row {
            0 => options.download_path = value,
            _ => {
                options.filename = if value.is_empty() {
                    storage::Storage::default().filename
                } else {
                    value
                }
            }
        }
        self.save();
    }

    pub(in crate::app) fn download_online_track(&mut self) {
        if self.online.download.is_some() {
            return;
        }
        let Some(track) = self
            .online
            .queue
            .as_ref()
            .and_then(|queue| queue.tracks.get(queue.index))
            .cloned()
        else {
            return;
        };
        let source = self.online.playing_source.clone();
        let cloud = self.online.playing_cloud.clone();
        if source.is_none() && cloud.is_none() {
            return;
        }
        let options = self.config.online_storage.clone();
        let proxy = self.config.active_online_proxy();
        let progress =
            std::sync::Arc::new(std::sync::Mutex::new(storage::DownloadProgress::default()));
        self.online.download_progress = Some(progress.clone());
        self.online.download = job(move || {
            let update = |update| {
                *progress.lock().unwrap_or_else(|error| error.into_inner()) = update;
            };
            if let Some(cloud) = cloud {
                storage::download_stream(&track, &options, update, || cloud.audio(track.clone()))
            } else {
                let source = source.ok_or("音源未启用")?;
                storage::download(&source, &track, &options, proxy.as_deref(), update)
            }
        });
        self.online
            .report(self.text("正在下载…", "Downloading…"), false);
    }

    pub(in crate::app) fn online_download_reply(&mut self) {
        if let Some(reply) = poll(&mut self.online.download) {
            self.online.download_progress = None;
            match reply {
                Ok(path) => self.online.report(
                    format!("{} · {}", self.text("已下载", "Downloaded"), path.display()),
                    false,
                ),
                Err(error) => self.online.report(error, true),
            }
        }
    }
}
