use super::{App, Job, Online, OnlineQueue, QUALITIES, Source, Track, job, online, poll, storage};
use std::time::Instant;

pub(super) struct Probe {
    index: usize,
    session: online::Session,
    result: Job<String>,
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.session.reset();
    }
}

impl Online {
    pub fn playing_source_name(&self) -> Option<&str> {
        self.playing_source.as_ref().map(|s| s.name.as_str())
    }
}

impl App {
    pub(in crate::app) fn cycle_online_quality(&mut self) {
        let next = self
            .config
            .quality_index()
            .checked_sub(1)
            .unwrap_or(QUALITIES.len() - 1);
        let previous = std::mem::replace(&mut self.config.online_quality, QUALITIES[next].into());
        if self.save() {
            self.online.report(
                format!(
                    "{} {}",
                    self.text("播放音质上限", "Playback quality limit"),
                    QUALITIES[next]
                ),
                false,
            );
        } else {
            self.config.online_quality = previous;
        }
    }

    pub(in crate::app) fn toggle_backup_source(&mut self) {
        let Some(source) = self.config.online_sources.get(self.online.source_selected) else {
            return;
        };
        let enable = self.config.online_backup.as_deref() != Some(source.origin.as_str());
        if enable && self.config.online_source == Some(self.online.source_selected) {
            self.online.report(
                self.text(
                    "请选择其他音源作为备用",
                    "Choose a different source as backup",
                ),
                true,
            );
            return;
        }
        let name = source.name.clone();
        let previous = std::mem::replace(
            &mut self.config.online_backup,
            enable.then(|| source.origin.clone()),
        );
        if self.save() {
            self.online.backup_session.reset();
            let message = if enable {
                format!("{} {name}", self.text("已设为备用", "Backup set to"))
            } else {
                self.text("已停用备用音源", "Backup disabled").to_owned()
            };
            self.online.report(message, false);
        } else {
            self.config.online_backup = previous;
        }
    }

    pub(in crate::app) fn probe_source(&mut self) {
        let index = self.online.source_selected;
        let Some(source) = self.config.online_sources.get(index).cloned() else {
            return;
        };
        let track = self
            .online
            .queue
            .as_ref()
            .and_then(OnlineQueue::current_track)
            .filter(|track| !track.platform.is_empty())
            .or_else(|| self.online_result_tracks().get(self.online.selected))
            .filter(|track| !track.platform.is_empty())
            .cloned();
        let proxy = self.config.active_online_proxy();
        let quality = self.config.quality_index();
        let session = online::Session::default();
        let worker = session.clone();
        let linked = self.text("播放链接可用", "Stream available");
        let init = self.text(
            "仅初始化成功，未测试播放",
            "Initialized only, playback untested",
        );
        let result = job(move || {
            let start = Instant::now();
            let status = if let Some(track) = track {
                worker
                    .resolve(&source, &track, quality, proxy.as_deref())
                    .map(|(_, actual)| format!("{linked} {actual}"))
            } else {
                worker
                    .capabilities(&source, proxy.as_deref())
                    .map(|_| init.to_owned())
            };
            let label = format!("{} ms · {}", start.elapsed().as_millis(), source.name);
            status
                .map(|s| format!("{label} · {s}"))
                .map_err(|e| format!("{label} · {e}"))
        });
        self.online.probe = Some(Probe {
            index,
            session,
            result,
        });
        self.online
            .report(self.text("正在检测音源…", "Testing source…"), false);
    }

    pub(super) fn probe_reply(&mut self) {
        let Some(probe) = self.online.probe.as_mut() else {
            return;
        };
        if !self.online.visible
            || !self.online.sources_open
            || probe.index != self.online.source_selected
        {
            self.online.probe = None;
            if self.online.message == self.text("正在检测音源…", "Testing source…") {
                self.online.report("", false);
            }
            return;
        }
        if let Some(reply) = poll(&mut probe.result) {
            self.online.probe = None;
            match reply {
                Ok(message) => self.online.report(message, false),
                Err(error) => self.online.report(error, true),
            }
        }
    }

    pub(super) fn resolve_local_track(&mut self, source: Source, track: Track) {
        let quality = self.config.quality_index();
        let backup = self.config.backup_source().cloned();
        let session = self.online.session.clone();
        let backup_session = self.online.backup_session.clone();
        let proxy = self.config.active_online_proxy();
        let id = self.audio_generation;
        let backup_label = self.text("备用", "Backup");
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.online.stream_stop = Some(stop.clone());
        self.online.playing_source = Some(source.clone());
        self.online.playback = job(move || {
            let primary = session.resolve(&source, &track, quality, proxy.as_deref());
            let (mut stream, actual) = match (primary, backup) {
                (Ok((stream, _)), _) => (stream, source),
                (Err(error), None) => return Err(error),
                (Err(error), Some(other)) => {
                    let (stream, _) = backup_session
                        .resolve(&other, &track, quality, proxy.as_deref())
                        .map_err(|e| format!("{error} · {backup_label} {} · {e}", other.name))?;
                    (stream, other)
                }
            };
            stream.cancel_on_stop(stop);
            Ok((id, storage::Input::new(stream), Some(actual)))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Action;
    use crate::config::Config;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use serde_json::json;
    use std::io::Write;
    use std::time::Duration;

    fn source(name: &str, response: &str) -> Source {
        let code = format!(
            r#"
lx.on('request', async ({{info}}) => {{ {response} }});
lx.send('inited', {{sources:{{kw:{{actions:['musicUrl'],qualitys:['128k','320k','flac']}}}}}});
"#
        );
        serde_json::from_value(
            json!({"name":name,"author":"","origin":name,"version":"","code":code}),
        )
        .unwrap()
    }

    #[test]
    fn local_preferences_survive_restart_but_deleted_backups_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let config = Config {
            path_override: Some(path.clone()),
            online_sources: vec![source("A", ""), source("B", "")],
            ..Default::default()
        };
        let mut app = App::with_config(config, String::new(), false);
        assert_eq!(app.config.quality_index(), QUALITIES.len() - 1);
        assert!(app.config.online_backup.is_none());
        app.online.source_selected = 1;
        app.online.sources_open = true;
        app.online_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        app.online_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        let saved: Config = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(saved.online_backup.as_deref(), Some("B"));
        assert_eq!(saved.online_quality, "flac");
        app.online.source_selected = 0;
        for remaining in [1, 0] {
            app.online_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
            assert!(app.online.input.is_some());
            app.online_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            assert_eq!(app.config.online_sources.len(), remaining);
            assert_eq!(
                app.config.online_backup.as_deref(),
                (remaining == 1).then_some("B")
            );
        }
    }

    #[test]
    fn source_probe_reports_init_only_and_discards_stale_results() {
        let mut app = App::with_config(Config::default(), String::new(), false);
        app.config.online_sources = vec![source("A", ""), source("B", "")];
        app.online.visible = true;
        app.online.sources_open = true;
        app.action(Action::OnlineProbe);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.online.probe.is_some() {
            app.probe_reply();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.online.message.contains("ms · A"));
        assert!(app.online.message.contains("未测试播放"));
        assert_eq!(app.config.online_source, None);

        app.action(Action::OnlineProbe);
        app.online.source_selected = 1;
        app.probe_reply();
        assert!(app.online.probe.is_none());
        assert!(app.online.message.is_empty());
    }

    #[test]
    fn fallback_respects_quality_ceiling_and_keeps_primary_selected() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut app = App::with_config(Config::default(), String::new(), false);
        app.config.online_sources = vec![
            source("A", "throw Error('no song');"),
            source(
                "B",
                &format!(
                    "if(info.type !== '320k') throw Error('wrong quality'); return 'http://{addr}/song';"
                ),
            ),
        ];
        app.config.online_source = Some(0);
        app.config.online_backup = Some("B".into());
        app.config.online_quality = "320k".into();
        let mut track = Track::local("Fixture".into());
        track.platform = "kw".into();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            use std::io::{BufRead, BufReader};
            for line in BufReader::new(&socket).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n1"
            )
            .unwrap();
        });
        let primary = app.config.online_sources[0].clone();
        app.resolve_local_track(primary, track);
        let (_, _, source) = app
            .online
            .playback
            .take()
            .unwrap()
            // Allow both 15-second source budgets plus client setup and scheduling.
            .recv_timeout(Duration::from_secs(35))
            .expect("timed out waiting for primary and backup sources")
            .unwrap();
        assert_eq!(source.unwrap().name, "B");
        assert_eq!(app.config.online_source, Some(0));
        server.join().unwrap();
    }
}
