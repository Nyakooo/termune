pub(crate) mod history;
mod online;
use crate::config::Config;
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
pub(crate) use online::soda;
pub use online::{CollectionView, Online, OnlineInput};
use ratatui::{Terminal, backend::CrosstermBackend, layout::Rect, widgets::TableState};
use serde_json::Value;
use std::{
    io::{self, IsTerminal},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use termune::{
    Result, Session,
    connection::{AccessChallenge, Connection, ConnectionAttempt, Target, check_initialization},
    credentials::{KeyringStore, SavedSession, TokenStore},
    library::Page,
};

pub const KINDS: [&str; 6] = ["album", "artist", "genre", "track", "favorite", "playlist"];
pub const TRACKS: usize = 3;
pub const FAVORITES: usize = 4;
pub const PLAYLISTS: usize = 5;
pub const LAN_HTTP_SETTING: usize = 5;
pub const DISCONNECT_SETTING: usize = LAN_HTTP_SETTING + 1;

mod input;
pub use input::{Caret, InputField};

mod location;
pub use location::BrowseLocation;
use location::BrowseSelection;

mod playlists;
use playlists::Playlist;
pub use playlists::PlaylistDialog;

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;

#[derive(Default)]
pub struct View {
    pub items: Vec<Value>,
    pub total: u64,
    pub page: u64,
    pub loaded: bool,
    pub table: TableState,
}
impl View {
    fn set_page(&mut self, number: u64, page: Page) {
        self.table = TableState::default().with_selected((!page.items.is_empty()).then_some(0));
        self.items = page.items;
        self.total = page.total;
        self.page = number;
        self.loaded = true;
    }
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct Detail {
    pub kind: String,
    pub guid: String,
    pub name: String,
}
#[derive(Clone)]
struct Load {
    id: u64,
    section: usize,
    page: u64,
    query: Option<String>,
    detail: Option<Detail>,
    selection: Option<BrowseSelection>,
}
enum Command {
    Login {
        id: u64,
        target: String,
        username: String,
        password: String,
        allow_http: bool,
        remember: bool,
    },
    Restore {
        id: u64,
        target: String,
        username: String,
        allow_http: bool,
    },
    AccessCode {
        id: u64,
        code: String,
        destination: AccessDestination,
    },
    Forget {
        target: String,
        username: String,
    },
    Media {
        epoch: u64,
        key: String,
        track_guid: Option<String>,
    },
    Load(Load),
    Play {
        id: u64,
        guid: String,
        title: String,
    },
    Advance {
        id: u64,
        context: PlaybackContext,
    },
    Favorite {
        guid: String,
        enabled: bool,
        epoch: u64,
    },
    Logout,
}
enum Reply {
    Progress(u64, &'static str),
    Connected(u64, Result<Connected>),
    AccessCode {
        id: u64,
        error: Option<String>,
        origin_root_available: bool,
        lan_address: Option<String>,
    },
    Forgotten(Result<()>),
    Media(u64, String, crate::media::Download),
    Page(Load, Result<Page>),
    Audio(u64, String, Result<termune::stream::AudioSource>),
    Advance(u64, PlaybackContext, Result<Page>),
    Favorite(u64, String, bool, Result<()>),
    Fatal(String),
}
struct Connected {
    server: String,
    username: String,
    route: termune::Candidate,
    remembered: bool,
    warning: Option<String>,
}

enum Authentication {
    Password(String, bool),
    Restore(SavedSession),
}

struct LoginRequest {
    target: String,
    username: String,
    method: Authentication,
    allow_http: bool,
}

enum LoginOutcome {
    Connected(Session, Connected),
    AccessCode(LoginRequest, AccessChallenge),
}

#[derive(Default)]
pub struct AccessPrompt {
    pub input: String,
    pub caret: Caret,
    pub origin_root_available: bool,
    pub lan_address: Option<String>,
}

#[derive(Clone, Copy)]
enum AccessDestination {
    Preferred,
    OriginRoot,
    Relay,
}
#[derive(Clone)]
struct PlaybackContext {
    section: usize,
    query: Option<String>,
    detail: Option<Detail>,
    index: u64,
    total: u64,
    playlist: Option<Arc<[Value]>>,
}
#[derive(Clone, Copy)]
pub enum Action {
    Field(usize),
    InputCaret(InputField, usize),
    Connect,
    ToggleRemember,
    SubmitAccessCode,
    SubmitRootAccessCode,
    SubmitRelayAccessCode,
    SwitchAddress,
    Section(usize),
    Back,
    Row(usize),
    Previous,
    Next,
    Select,
    Settings,
    LanHttpSettings,
    Help,
    ScrollHelp(i16),
    Setting(usize),
    ChangeSetting(usize, i8),
    CloseModal,
    Pause,
    Stop,
    PreviousTrack,
    NextTrack,
    Disconnect,
    LyricsScroll(isize),
    LyricLine(usize),
    Seek(f64),
    CycleMode,
    CycleModeBack,
    CycleEffect,
    CycleEffectBack,
    TogglePlaybackMenu(PlaybackMenu),
    PlaybackMenuSurface,
    SelectPlaybackOption(usize),
    Volume(i16),
    VolumeAt(Rect, u16),
    Favorite,
    PlaylistNew,
    PlaylistRename,
    PlaylistDelete,
    PlaylistAdd,
    PlaylistPick(usize),
    PlaylistConfirm,
    ToggleMode,
    FollowLyrics,
    Search,
    Refresh,
    ShowOnline(bool),
    History,
    OnlineSearch,
    OnlineDiscovery,
    Soda,
    SodaBack,
    SodaCategory(usize),
    SodaRow(usize),
    OnlineDiscoveryBack,
    OnlineFeed(usize),
    OnlineMoreRecommendations,
    OnlineArtist(usize),
    OnlineImport,
    OnlineSources,
    OnlinePlatform,
    OnlineTrack(usize),
    OnlineSource(usize),
    OnlineEnable,
    OnlineProbe,
    OnlineQuality,
    OnlineBackup,
    OnlineDisable,
    OnlineEdit,
    OnlineRename,
    OnlineDelete,
    OnlineCollections,
    OnlineCreateCollection,
    OnlineDeleteCollectionEntry,
    OnlineFavorite,
    OnlineCollection(usize),
    OnlineDownload,
    OnlineStorage,
    OnlineProxy,
    OnlineCloud,
    OnlineStorageRow(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlaybackMenu {
    Mode,
    Effect,
}

impl PlaybackMenu {
    pub fn option_count(self) -> usize {
        match self {
            Self::Mode => crate::queue::Mode::ALL.len(),
            Self::Effect => crate::effects::Effect::COUNT,
        }
    }

    pub fn selected(self, config: &Config) -> usize {
        match self {
            Self::Mode => crate::queue::Mode::ALL
                .iter()
                .position(|&mode| mode == config.playback_mode)
                .unwrap_or_default(),
            Self::Effect => config.audio_effect,
        }
    }

    pub fn label(self, index: usize, english: bool) -> &'static str {
        match self {
            Self::Mode => crate::queue::Mode::ALL[index].label(english),
            Self::Effect => crate::effects::Effect::from_index(index).label(english),
        }
    }
}

struct VolumeDrag {
    bar: Rect,
    preview: u16,
}

struct TimedMessage {
    text: String,
    until: Instant,
}

impl TimedMessage {
    fn new(text: String, seconds: u64) -> Self {
        Self {
            text,
            until: Instant::now() + Duration::from_secs(seconds),
        }
    }

    fn active(&self, now: Instant) -> Option<&str> {
        (now < self.until).then_some(self.text.as_str())
    }
}

pub struct App {
    pub online: Online,
    pub(crate) history: history::History,
    history_generation: Option<u64>,
    pub config: Config,
    pub fields: [String; 3],
    pub login_carets: [Caret; 3],
    pub focus: usize,
    pub remember: bool,
    notice: Option<TimedMessage>,
    pub connected: bool,
    pub restoring: bool,
    auto_restore_pending: bool,
    pub access_prompt: Option<AccessPrompt>,
    pub server: String,
    pub username: String,
    pub route: Option<termune::Candidate>,
    pub section: usize,
    pub category_order: [usize; KINDS.len()],
    pub views: [View; KINDS.len()],
    pub playlists: Vec<Playlist>,
    pub playlist_dialog: Option<PlaylistDialog>,
    pub search_view: View,
    pub detail_view: View,
    pub query: Option<String>,
    pub detail: Option<Detail>,
    pub editing: bool,
    pub settings: Option<usize>,
    pub help: bool,
    pub help_scroll: u16,
    pub playback_menu: Option<(PlaybackMenu, usize)>,
    pub search_input: String,
    pub search_caret: Caret,
    pub busy: bool,
    pub stage: &'static str,
    status: Option<TimedMessage>,
    status_hidden_online: bool,
    pub error: bool,
    seek_error: Option<TimedMessage>,
    pub hits: Vec<(Rect, Action)>,
    pub(crate) track_list_rows: usize,
    last_click: Option<(u16, u16, Instant)>,
    pub tick: usize,
    allow_http_flag: bool,
    pub player: Option<crate::player::Player>,
    pub audio_loading: Option<String>,
    pub media: crate::media::Media,
    pub lyric_scroll: usize,
    pub lyrics_follow: bool,
    lyrics_resume_at: Option<Instant>,
    pub seek_drag: Option<f64>,
    pub seek_rect: Option<Rect>,
    volume_drag: Option<VolumeDrag>,
    playing_context: Option<PlaybackContext>,
    shuffle_history: Vec<PlaybackContext>,
    favorite_busy: bool,
    media_epoch: u64,
    media_busy: bool,
    media_due: Instant,
    media_cache: std::collections::VecDeque<crate::media::Media>,
    playing_item: Option<Value>,
    audio_generation: u64,
    generation: u64,
    latest: Arc<AtomicU64>,
    tx: mpsc::Sender<Command>,
    rx: mpsc::Receiver<Reply>,
    quit: bool,
}

fn worker(rx: mpsc::Receiver<Command>, tx: mpsc::Sender<Reply>, latest: Arc<AtomicU64>) {
    let client = match termune::client(15) {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(Reply::Fatal(e));
            return;
        }
    };
    let mut session: Option<Session> = None;
    let mut pending_access: Option<(u64, LoginRequest, AccessChallenge)> = None;
    for command in rx {
        match command {
            command @ (Command::Login { id, .. }
            | Command::Restore { id, .. }
            | Command::AccessCode { id, .. }) => {
                if latest.load(Ordering::Relaxed) != id {
                    continue;
                }
                session = None;
                let attempt = (&*latest, id);
                let progress = |stage| {
                    let _ = tx.send(Reply::Progress(id, stage));
                };
                let result = match command {
                    Command::Login {
                        target,
                        username,
                        password,
                        allow_http,
                        remember,
                        ..
                    } => {
                        pending_access = None;
                        begin_login(
                            &client,
                            LoginRequest {
                                target,
                                username,
                                method: Authentication::Password(password, remember),
                                allow_http,
                            },
                            attempt,
                            progress,
                        )
                    }
                    Command::Restore {
                        target,
                        username,
                        allow_http,
                        ..
                    } => {
                        pending_access = None;
                        progress("restore");
                        Target::parse(&target)
                            .and_then(|parsed| KeyringStore::new(parsed.as_str(), &username))
                            .and_then(|store| store.load())
                            .and_then(|saved| {
                                saved.ok_or("没有已保存的登录状态，请输入密码登录".into())
                            })
                            .and_then(|saved| {
                                begin_login(
                                    &client,
                                    LoginRequest {
                                        target,
                                        username,
                                        method: Authentication::Restore(saved),
                                        allow_http,
                                    },
                                    attempt,
                                    progress,
                                )
                            })
                    }
                    Command::AccessCode {
                        code, destination, ..
                    } => {
                        let Some((challenge_id, request, challenge)) = pending_access.take() else {
                            continue;
                        };
                        if challenge_id != id {
                            continue;
                        }
                        let candidate = match destination {
                            AccessDestination::Preferred => {
                                challenge.lan_challenge().unwrap_or(&challenge.candidate)
                            }
                            AccessDestination::OriginRoot | AccessDestination::Relay => {
                                &challenge.candidate
                            }
                        };
                        let origin_root = matches!(destination, AccessDestination::OriginRoot);
                        progress("access_code");
                        let verified = candidate.verify_access_code_at(
                            &client,
                            &code,
                            request.allow_http,
                            origin_root,
                        );
                        drop(code);
                        if latest.load(Ordering::Relaxed) != id {
                            continue;
                        }
                        let verified = match verified {
                            Ok(candidate) => candidate,
                            Err(error) => {
                                let origin_root_available = origin_root
                                    || (candidate.label == termune::connection::MANUAL_ROUTE
                                        && error == termune::ACCESS_CODE_PATH_NOT_FOUND);
                                let lan_address = challenge
                                    .lan_challenge()
                                    .map(|route| route.base.to_string());
                                pending_access = Some((id, request, challenge));
                                let _ = tx.send(Reply::AccessCode {
                                    id,
                                    error: Some(error),
                                    origin_root_available,
                                    lan_address,
                                });
                                continue;
                            }
                        };
                        challenge
                            .resume(
                                &client,
                                &verified,
                                !matches!(destination, AccessDestination::Relay),
                                progress,
                            )
                            .and_then(|connection| {
                                check_initialization(&client, &connection.candidate, progress)?;
                                finish_login(&client, request, connection, attempt, progress).map(
                                    |(session, connected)| {
                                        LoginOutcome::Connected(session, connected)
                                    },
                                )
                            })
                    }
                    _ => unreachable!(),
                };
                match result {
                    Ok(LoginOutcome::Connected(authenticated, connected)) => {
                        session = Some(authenticated);
                        let _ = tx.send(Reply::Connected(id, Ok(connected)));
                    }
                    Ok(LoginOutcome::AccessCode(request, candidate)) => {
                        let lan_address = candidate
                            .lan_challenge()
                            .map(|route| route.base.to_string());
                        pending_access = Some((id, request, candidate));
                        let _ = tx.send(Reply::AccessCode {
                            id,
                            error: None,
                            origin_root_available: false,
                            lan_address,
                        });
                    }
                    Err(error) => {
                        let _ = tx.send(Reply::Connected(id, Err(error)));
                    }
                }
            }
            Command::Forget { target, username } => {
                let result = termune::credentials::KeyringStore::new(&target, &username)
                    .and_then(|store| store.clear());
                let _ = tx.send(Reply::Forgotten(result));
            }
            Command::Load(load) => {
                if latest.load(Ordering::Relaxed) != load.id {
                    continue;
                }
                let result = match &session {
                    Some(s) => {
                        if let Some(detail) = &load.detail {
                            s.detail_page(&client, &detail.kind, &detail.guid, load.page)
                        } else {
                            s.page(
                                &client,
                                KINDS[load.section],
                                load.page,
                                load.query.as_deref(),
                            )
                        }
                    }
                    None => Err("会话不可用，请重新连接".into()),
                };
                let _ = tx.send(Reply::Page(load, result));
            }
            Command::Play { id, guid, title } => {
                let session = session.clone();
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let result = session
                        .ok_or_else(|| "会话不可用，请重新连接".to_owned())
                        .map(|session| termune::stream::AudioSource { session, guid });
                    let _ = tx.send(Reply::Audio(id, title, result));
                });
            }
            Command::Media {
                epoch,
                key,
                track_guid,
                ..
            } => {
                let session = session.clone();
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let lyrics = (|| {
                        let Some(guid) = track_guid else {
                            return Ok(crate::media::LyricData::default());
                        };
                        let session = session.ok_or("未连接")?;
                        Ok(session
                            .lyric_text(&termune::client(8)?, &guid)?
                            .map(|text| crate::media::parse_lyrics(&text))
                            .unwrap_or_default())
                    })();
                    let _ = tx.send(Reply::Media(epoch, key, crate::media::Download { lyrics }));
                });
            }
            Command::Advance { id, context } => {
                let session = session.clone();
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let result = (|| {
                        let session = session.ok_or("未连接")?;
                        let client = termune::client(15)?;
                        let page = context.index / 50 + 1;
                        let data = if let Some(detail) = &context.detail {
                            session.detail_page(&client, &detail.kind, &detail.guid, page)?
                        } else {
                            session.page(
                                &client,
                                KINDS[context.section],
                                page,
                                context.query.as_deref(),
                            )?
                        };
                        if data.total != context.total {
                            return Err("播放队列已变化，请重新选择歌曲".into());
                        }
                        Ok(data)
                    })();
                    let _ = tx.send(Reply::Advance(id, context, result));
                });
            }
            Command::Favorite {
                guid,
                enabled,
                epoch,
            } => {
                let result = session
                    .as_ref()
                    .ok_or_else(|| "未连接".to_owned())
                    .and_then(|s| s.set_favorite(&client, &guid, enabled));
                let _ = tx.send(Reply::Favorite(epoch, guid, enabled, result));
            }
            Command::Logout => {
                session = None;
                pending_access = None;
            }
        }
    }
}

fn begin_login(
    client: &reqwest::blocking::Client,
    request: LoginRequest,
    attempt: (&AtomicU64, u64),
    mut progress: impl FnMut(&'static str),
) -> Result<LoginOutcome> {
    let target = Target::parse(&request.target)?;
    match target.connect_with_challenge(client, request.allow_http, &mut progress)? {
        ConnectionAttempt::Ready(connection) => {
            finish_login(client, request, connection, attempt, progress)
                .map(|(session, connected)| LoginOutcome::Connected(session, connected))
        }
        ConnectionAttempt::AccessCode(candidate) => {
            Ok(LoginOutcome::AccessCode(request, candidate))
        }
    }
}

fn finish_login(
    client: &reqwest::blocking::Client,
    request: LoginRequest,
    connection: Connection,
    attempt: (&AtomicU64, u64),
    mut progress: impl FnMut(&'static str),
) -> Result<(Session, Connected)> {
    let LoginRequest {
        target: identity,
        username,
        method,
        ..
    } = request;
    let (latest, id) = attempt;
    let target = Target::parse(&identity)?;
    let manual = matches!(target, Target::Manual { .. });
    let identity = target.as_str();
    if latest.load(Ordering::Relaxed) != id {
        return Err("连接已取消".into());
    }
    let server_guid = connection.config["serverGUID"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let (authenticated, remembered, warning) = match method {
        Authentication::Password(password, remember) => {
            progress("login");
            let authenticated =
                connection
                    .candidate
                    .login(client, &username, &password, &crate::device_id()?)?;
            if latest.load(Ordering::Relaxed) != id {
                return Err("连接已取消".into());
            }
            let warning = if remember && manual && server_guid.is_none() {
                Some("NAS 未提供设备身份，本次仍可使用，无法保存自动登录".into())
            } else if remember {
                KeyringStore::new(identity, &username)
                    .and_then(|store| {
                        termune::credentials::persist(
                            &store,
                            &authenticated,
                            server_guid.clone(),
                            true,
                        )
                    })
                    .err()
            } else {
                None
            };
            let remembered = remember && warning.is_none();
            (authenticated, remembered, warning)
        }
        Authentication::Restore(saved) => {
            progress("restore");
            if manual && saved.server_guid.is_none() {
                return Err("保存的登录状态缺少 NAS 身份，请重新输入密码".into());
            }
            let store = KeyringStore::new(identity, &username)?;
            let authenticated = termune::credentials::restore_saved(
                &store,
                &connection.candidate,
                client,
                saved,
                server_guid.as_deref(),
            )?;
            (authenticated, true, None)
        }
    };
    let user = authenticated
        .user
        .get("user")
        .unwrap_or(&authenticated.user);
    let connected = Connected {
        server: clean(
            connection.config["serverName"]
                .as_str()
                .unwrap_or("Feiniu NAS"),
        ),
        username: clean(user["name"].as_str().unwrap_or("Music user")),
        route: connection.candidate,
        remembered,
        warning,
    };
    Ok((authenticated, connected))
}

pub fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(160)
        .collect()
}
pub fn name(value: &Value, key: &str) -> String {
    value[key]
        .as_str()
        .map(clean)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "—".into())
}
pub fn artists(item: &Value) -> String {
    item["artists"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|a| name(a, "name"))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "—".into())
}

impl App {
    fn restore(&mut self) {
        let id = self.next_id();
        self.busy = true;
        self.stage = "restore";
        self.restoring = true;
        self.clear_status();
        if self
            .tx
            .send(Command::Restore {
                id,
                target: self.config.connection_target().to_owned(),
                username: self.config.username.clone(),
                allow_http: self.allow_lan_http(),
            })
            .is_err()
        {
            self.fail_fn_login("后台任务已停止".into());
        }
    }

    fn toggle_remember(&mut self) {
        self.remember = !self.remember;
        if !self.remember {
            if self.busy {
                self.cancel();
                let _ = self.tx.send(Command::Logout);
            }
            self.config.auto_login = false;
            self.save();
            if !self.config.connection_target().is_empty() && !self.config.username.is_empty() {
                let _ = self.tx.send(Command::Forget {
                    target: self.config.connection_target().to_owned(),
                    username: self.config.username.clone(),
                });
            }
        }
    }
    fn new(allow_http: bool, local: Option<std::path::PathBuf>) -> Result<Self> {
        let (config, status) = match Config::load() {
            Ok(c) => (c, String::new()),
            Err(e) => (Config::default(), e),
        };
        let online = match local {
            Some(directory) => Online::local(directory)?,
            None => Online::new(&config),
        };
        let mut app = Self::with_online(config, status, allow_http, online);
        app.restore_on_fn_entry();
        Ok(app)
    }
    fn restore_on_fn_entry(&mut self) {
        if !self.online.visible && self.auto_restore_pending {
            self.auto_restore_pending = false;
            self.restore();
        }
    }
    #[cfg(test)]
    fn with_config(config: Config, status: String, allow_http: bool) -> Self {
        let online = Online::new(&config);
        Self::with_online(config, status, allow_http, online)
    }
    fn with_online(config: Config, status: String, allow_http: bool, online: Online) -> Self {
        let (tx, commands) = mpsc::channel();
        let (replies, rx) = mpsc::channel();
        let latest = Arc::new(AtomicU64::new(0));
        let worker_latest = latest.clone();
        std::thread::spawn(move || worker(commands, replies, worker_latest));
        let section = if config.remember_location {
            KINDS
                .iter()
                .position(|kind| *kind == config.last_category)
                .unwrap_or(0)
        } else {
            0
        };
        let mut category_order = std::array::from_fn(|i| i);
        for kind in config.category_order.iter().rev() {
            if let Some(position) = category_order.iter().position(|&id| KINDS[id] == kind) {
                category_order[..=position].rotate_right(1);
            }
        }
        Self {
            online,
            history: history::History::load(&config),
            history_generation: None,
            fields: [
                config.connection_target().to_owned(),
                config.username.clone(),
                String::new(),
            ],
            login_carets: [Caret::default(); 3],
            remember: config.auto_login,
            access_prompt: None,
            focus: if !config.connection_target().is_empty() && !config.username.is_empty() {
                2
            } else {
                0
            },
            notice: None,
            auto_restore_pending: config.auto_login
                && !config.connection_target().is_empty()
                && !config.username.is_empty(),
            config,
            connected: false,
            restoring: false,
            server: String::new(),
            username: String::new(),
            route: None,
            section,
            category_order,
            views: std::array::from_fn(|_| View::default()),
            playlists: Vec::new(),
            playlist_dialog: None,
            search_view: View::default(),
            detail_view: View::default(),
            query: None,
            detail: None,
            editing: false,
            settings: None,
            help: false,
            help_scroll: 0,
            playback_menu: None,
            search_input: String::new(),
            search_caret: Caret::default(),
            busy: false,
            stage: "",
            error: !status.is_empty(),
            status: (!status.is_empty()).then(|| TimedMessage::new(status, 8)),
            status_hidden_online: false,
            seek_error: None,
            hits: Vec::new(),
            track_list_rows: 0,
            last_click: None,
            tick: 0,
            allow_http_flag: allow_http,
            player: None,
            audio_loading: None,
            media: crate::media::Media::default(),
            lyric_scroll: 0,
            lyrics_follow: true,
            lyrics_resume_at: None,
            seek_drag: None,
            seek_rect: None,
            volume_drag: None,
            playing_context: None,
            shuffle_history: Vec::new(),
            favorite_busy: false,
            media_epoch: 0,
            media_busy: false,
            media_due: Instant::now(),
            media_cache: std::collections::VecDeque::new(),
            playing_item: None,
            audio_generation: 0,
            generation: 0,
            latest,
            tx,
            rx,
            quit: false,
        }
    }
    pub fn text<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        self.config.text(zh, en)
    }
    pub fn allow_lan_http(&self) -> bool {
        self.allow_http_flag || self.config.allow_lan_http
    }
    pub fn view(&self) -> &View {
        if self.detail.is_some() {
            &self.detail_view
        } else if self.query.is_some() {
            &self.search_view
        } else {
            &self.views[self.section]
        }
    }
    pub fn view_mut(&mut self) -> &mut View {
        if self.detail.is_some() {
            &mut self.detail_view
        } else if self.query.is_some() {
            &mut self.search_view
        } else {
            &mut self.views[self.section]
        }
    }
    fn next_id(&mut self) -> u64 {
        self.generation += 1;
        self.latest.store(self.generation, Ordering::Relaxed);
        self.generation
    }
    fn fail(&mut self, error: String) {
        self.restoring = false;
        self.show_status(error, true);
        self.busy = false;
    }
    fn show_status(&mut self, message: String, error: bool) {
        self.status = Some(TimedMessage::new(message, if error { 8 } else { 3 }));
        self.error = error;
        self.status_hidden_online = false;
    }
    fn fail_fn_login(&mut self, error: String) {
        self.fail(error);
        self.status_hidden_online = true;
    }
    pub fn online_footer_error(&self) -> Option<&str> {
        let (status, _, seek_error) = self.footer_messages();
        seek_error.or_else(|| status.filter(|_| self.error && !self.status_hidden_online))
    }
    fn clear_status(&mut self) {
        self.status = None;
        self.error = false;
    }
    fn show_notice(&mut self, warning: String) {
        self.notice = Some(TimedMessage::new(warning, 8));
    }
    fn show_seek_error(&mut self, error: String) {
        self.seek_error = Some(TimedMessage::new(error, 3));
    }
    pub fn footer_messages(&self) -> (Option<&str>, Option<&str>, Option<&str>) {
        let now = Instant::now();
        (
            self.status.as_ref().and_then(|message| message.active(now)),
            self.notice.as_ref().and_then(|message| message.active(now)),
            self.seek_error
                .as_ref()
                .and_then(|message| message.active(now)),
        )
    }
    fn save(&mut self) -> bool {
        match self.config.save() {
            Ok(()) => true,
            Err(error) => {
                if self.online.visible {
                    self.online.report(error.clone(), true);
                }
                self.show_status(error, true);
                false
            }
        }
    }
    fn load(&mut self, page: u64) {
        self.load_with_selection(page, None);
    }
    fn load_with_selection(&mut self, page: u64, selection: Option<BrowseSelection>) {
        if self.section == PLAYLISTS {
            self.cancel();
            self.load_playlist_page(page, 0);
            if let Some(selection) = selection {
                selection.apply(self.view_mut());
            }
            return;
        }
        let id = self.next_id();
        self.busy = true;
        self.clear_status();
        self.stage = "loading";
        let load = Load {
            id,
            section: self.section,
            page,
            query: self.query.clone(),
            detail: self.detail.clone(),
            selection,
        };
        if self.tx.send(Command::Load(load)).is_err() {
            self.fail("后台任务已停止".into());
        }
    }
    fn connect(&mut self) {
        if self.busy {
            return;
        }
        let target = match Target::parse(&self.fields[0]) {
            Ok(target) => target,
            Err(e) => {
                self.fail_fn_login(e);
                return;
            }
        };
        if let Err(error) = target.manual_candidate(self.allow_lan_http()) {
            self.fail_fn_login(error);
            return;
        }
        let username = self.fields[1].trim().to_owned();
        if username.is_empty() || self.fields[2].is_empty() {
            self.fail_fn_login(
                self.text("请输入用户名和密码", "Enter username and password")
                    .into(),
            );
            return;
        }
        let id = self.next_id();
        self.busy = true;
        self.clear_status();
        self.stage = if matches!(target, Target::Manual { .. }) {
            "manual_probe"
        } else {
            "discovery"
        };
        let target = target.input_address().to_owned();
        self.fields[0] = target.clone();
        self.login_carets[0] = Caret::default();
        let password = std::mem::take(&mut self.fields[2]);
        self.login_carets[2] = Caret::default();
        if self
            .tx
            .send(Command::Login {
                id,
                target,
                username,
                password,
                allow_http: self.allow_lan_http(),
                remember: self.remember,
            })
            .is_err()
        {
            self.fail_fn_login("后台任务已停止".into());
        }
    }
    fn submit_access_code(&mut self, destination: AccessDestination) {
        let Some(prompt) = self.access_prompt.as_mut().filter(|_| !self.busy) else {
            return;
        };
        let available = match destination {
            AccessDestination::Preferred => true,
            AccessDestination::OriginRoot => prompt.origin_root_available,
            AccessDestination::Relay => prompt.lan_address.is_some(),
        };
        if prompt.input.trim().is_empty() || !available {
            return;
        }
        let code = std::mem::take(&mut prompt.input);
        prompt.caret = Caret::default();
        self.busy = true;
        self.stage = "access_code";
        self.clear_status();
        if self
            .tx
            .send(Command::AccessCode {
                id: self.generation,
                code,
                destination,
            })
            .is_err()
        {
            self.access_prompt = None;
            self.fail_fn_login("后台任务已停止".into());
        }
    }

    fn cancel(&mut self) {
        self.access_prompt = None;
        self.restoring = false;
        self.next_id();
        self.busy = false;
    }

    fn switch_address(&mut self) {
        self.cancel();
        self.clear_status();
        self.focus = 0;
        self.login_carets[0] = Caret::default();
        let _ = self.tx.send(Command::Logout);
    }

    fn logout(&mut self) {
        self.checkpoint_location();
        self.settings = None;
        self.help = false;
        self.media_epoch = self.media_epoch.wrapping_add(1);
        self.media_busy = false;
        self.favorite_busy = false;
        self.shuffle_history.clear();
        if self.online.queue.is_none() {
            self.media = crate::media::Media::default();
            self.follow_lyrics();
            self.stop_audio();
        }
        self.media_cache.clear();
        self.volume_drag = None;
        self.cancel();
        let _ = self.tx.send(Command::Logout);
        self.connected = false;
        self.route = None;
        self.views = std::array::from_fn(|_| View::default());
        self.playlists.clear();
        self.playlist_dialog = None;
        self.query = None;
        self.detail = None;
        self.close_search();
        self.search_view = View::default();
        self.detail_view = View::default();
        self.notice = None;
        self.show_status(
            self.text("已断开，请重新连接", "Disconnected. Connect again.")
                .into(),
            false,
        );
        self.fields[2].clear();
        self.login_carets[2] = Caret::default();
        self.focus = 2;
    }
    fn replies(&mut self) {
        self.online_replies();
        if self
            .lyrics_resume_at
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.follow_lyrics();
        }
        let player_result = self.player.as_mut().and_then(|player| player.poll());
        if self
            .player
            .as_ref()
            .is_some_and(|player| player.timeline.position > 0.0)
            || matches!(player_result, Some(Ok(())))
        {
            self.online.soda.playback_alternatives.clear();
        }
        if (matches!(player_result, Some(Ok(())))
            || self
                .player
                .as_ref()
                .is_some_and(|player| player.timeline.position > 0.0))
            && self.history_generation != Some(self.audio_generation)
        {
            self.history_generation = Some(self.audio_generation);
            self.record_playback();
        }
        if let Some(result) = player_result {
            self.player = None;
            self.seek_error = None;
            match result {
                Ok(()) => {
                    self.show_status(self.text("播放结束", "Playback finished").into(), false);
                    self.advance(true, true);
                }
                Err(error) => {
                    if self.online.queue.is_some() {
                        if !self.retry_soda_playback() {
                            self.online_playback_error(error);
                        }
                    } else {
                        if termune::is_auth_error(&error) {
                            let _ = self.tx.send(Command::Forget {
                                target: self.config.connection_target().to_owned(),
                                username: self.config.username.clone(),
                            });
                            self.logout();
                        }
                        self.fail(error);
                    }
                }
            }
        }
        while let Ok(reply) = self.rx.try_recv() {
            match reply {
                Reply::Progress(id, stage) if id == self.generation => self.stage = stage,
                Reply::AccessCode {
                    id,
                    error,
                    origin_root_available,
                    lan_address,
                } if id == self.generation => {
                    self.busy = false;
                    self.access_prompt = Some(AccessPrompt {
                        origin_root_available,
                        lan_address,
                        ..AccessPrompt::default()
                    });
                    if let Some(error) = error {
                        self.show_status(error, true);
                        self.status_hidden_online = true;
                    }
                }
                Reply::Connected(id, result) if id == self.generation => {
                    self.access_prompt = None;
                    match result {
                        Ok(connected) => {
                            self.connected = true;
                            self.restoring = false;
                            self.server = connected.server;
                            self.username = connected.username;
                            self.route = Some(connected.route);
                            self.remember = connected.remembered;
                            self.config.auto_login = connected.remembered;
                            self.notice = connected
                                .warning
                                .map(|warning| TimedMessage::new(warning, 8));
                            self.busy = false;
                            if self.route.as_ref().is_some_and(|route| {
                                route.label == termune::connection::MANUAL_ROUTE
                            }) {
                                self.config.fn_id.clear();
                                self.config.nas_address = self.fields[0].clone();
                            } else {
                                self.config.fn_id = self.fields[0].trim().to_ascii_lowercase();
                                self.config.nas_address.clear();
                            }
                            self.config.username = self.fields[1].trim().to_owned();
                            if let Err(error) = self.config.save() {
                                self.show_notice(error);
                            }
                            if let Err(error) = self.read_playlists() {
                                self.show_notice(error);
                            }
                            self.restore_location();
                        }
                        Err(e) => self.fail_fn_login(e),
                    }
                }
                Reply::Page(load, result) if load.id == self.generation => {
                    self.busy = false;
                    match result {
                        Ok(page) => {
                            let max_page = page.total.div_ceil(50).max(1);
                            if load.page > max_page {
                                self.load_with_selection(max_page, load.selection);
                                continue;
                            }
                            let loaded = page.items.len();
                            let view = self.view_mut();
                            view.set_page(load.page, page);
                            if let Some(selection) = load.selection {
                                selection.apply(view);
                            }
                            let message = if self.config.english {
                                format!("Loaded {loaded} items")
                            } else {
                                format!("已加载 {loaded} 条")
                            };
                            self.show_status(message, false);
                        }
                        Err(e) => {
                            if termune::is_auth_error(&e) {
                                let _ = self.tx.send(Command::Forget {
                                    target: self.config.connection_target().to_owned(),
                                    username: self.config.username.clone(),
                                });
                                self.logout();
                            }
                            self.fail(e);
                        }
                    }
                }
                Reply::Media(epoch, key, download) if epoch == self.media_epoch => {
                    self.media_busy = false;
                    let mut media = if self.media.key == key {
                        self.media.clone()
                    } else {
                        crate::media::Media {
                            key: key.clone(),
                            ..Default::default()
                        }
                    };
                    media.loading = false;
                    media.lyric_error = download.lyrics.is_err();
                    let lyrics = download.lyrics.unwrap_or_default();
                    media.lyrics = lyrics.lines;
                    media.times = lyrics.times;
                    if self.media.key == key {
                        self.media = media.clone();
                    }
                    if self.media_cache.len() >= 16 {
                        self.media_cache.pop_front();
                    }
                    self.media_cache.push_back(media);
                }
                Reply::Advance(id, context, result) if id == self.audio_generation => {
                    match result {
                        Ok(page) => {
                            if let Some(item) = page.items.get((context.index % 50) as usize) {
                                self.start_queued_item(item.clone(), context, Some(page));
                            } else {
                                self.audio_loading = None;
                                self.fail("播放队列已变化，请重新选择歌曲".into());
                            }
                        }
                        Err(e) => {
                            self.audio_loading = None;
                            self.fail(e);
                        }
                    }
                }
                Reply::Favorite(epoch, guid, enabled, result) if epoch == self.media_epoch => {
                    self.favorite_busy = false;
                    match result {
                        Ok(()) => {
                            for view in self
                                .views
                                .iter_mut()
                                .chain([&mut self.search_view, &mut self.detail_view])
                            {
                                for item in &mut view.items {
                                    if item["guid"].as_str() == Some(guid.as_str()) {
                                        item["isFavorite"] = Value::Bool(enabled);
                                    }
                                }
                            }
                            if let Some(item) = &mut self.playing_item
                                && item["guid"].as_str() == Some(guid.as_str())
                            {
                                item["isFavorite"] = Value::Bool(enabled);
                            }
                            self.views[FAVORITES].loaded = false;
                            if self.section == FAVORITES
                                && self.detail.is_none()
                                && self.query.is_none()
                            {
                                self.load(self.view().page.max(1));
                            } else {
                                let message = self.text(
                                    if enabled {
                                        "已收藏"
                                    } else {
                                        "已取消收藏"
                                    },
                                    if enabled {
                                        "Added to favorites"
                                    } else {
                                        "Removed from favorites"
                                    },
                                );
                                self.show_status(message.into(), false);
                            }
                        }
                        Err(e) => self.fail(e),
                    }
                }
                Reply::Forgotten(Err(error)) => self.show_notice(error),
                Reply::Audio(id, title, result) if id == self.audio_generation => {
                    self.audio_loading = None;
                    match result.and_then(|response| {
                        crate::player::Player::start(
                            response,
                            title,
                            self.config.audio_effect,
                            self.volume(),
                        )
                    }) {
                        Ok(player) => {
                            self.player = Some(player);
                            self.clear_status();
                        }
                        Err(error) => self.fail(error),
                    }
                }
                Reply::Forgotten(Ok(())) => {}
                Reply::Fatal(e) => self.fail(e),
                _ => {}
            }
        }
    }
    fn record_playback(&mut self) {
        use history::Origin;

        if let Some(track) = self
            .online
            .queue
            .as_ref()
            .and_then(online::OnlineQueue::current_track)
        {
            let origin = if self.online.local.is_some() {
                Origin::Local
            } else {
                Origin::Online
            };
            self.history.record(
                clean(&track.title),
                clean(&track.artist),
                clean(&track.album),
                origin,
            );
        } else if let Some(item) = &self.playing_item {
            self.history.record(
                name(item, "title"),
                artists(item),
                name(&item["album"], "name"),
                Origin::Nas,
            );
        }
    }

    fn track_half_page(&self, key: KeyEvent) -> Option<isize> {
        if key.modifiers != KeyModifiers::CONTROL {
            return None;
        }
        let step = (self.track_list_rows / 2).max(1) as isize;
        match key.code {
            KeyCode::Char('u') => Some(-step),
            KeyCode::Char('d') => Some(step),
            _ => None,
        }
    }
    fn move_selection(&mut self, delta: isize) {
        let view = self.view_mut();
        if view.items.is_empty() {
            return;
        }
        let selected = view
            .table
            .selected()
            .unwrap_or(0)
            .saturating_add_signed(delta)
            .min(view.items.len() - 1);
        view.table.select(Some(selected));
    }
    fn stop_audio(&mut self) {
        self.audio_generation = self.audio_generation.wrapping_add(1);
        self.audio_loading = None;
        self.player = None;
        self.seek_error = None;
        self.playing_item = None;
        self.playing_context = None;
        if self.online.queue.is_some() {
            self.media = crate::media::Media::default();
            self.lyric_scroll = 0;
            self.follow_lyrics();
        }
        self.cancel_online_audio();
        self.seek_drag = None;
    }
    pub fn track_view(&self) -> bool {
        matches!(self.section, TRACKS | FAVORITES) || self.query.is_some() || self.detail.is_some()
    }
    fn play_selected(&mut self) {
        if !self.track_view() {
            return;
        }
        let item = self
            .view()
            .table
            .selected()
            .and_then(|i| self.view().items.get(i))
            .cloned();
        let Some(item) = item else {
            return;
        };
        let view = self.view();
        let context = PlaybackContext {
            section: self.section,
            query: self.query.clone(),
            detail: self.detail.clone(),
            index: (view.page.max(1) - 1) * 50 + view.table.selected().unwrap_or(0) as u64,
            total: view.total.max(view.items.len() as u64),
            playlist: self
                .open_playlist()
                .map(|playlist| playlist.tracks.clone().into()),
        };
        self.shuffle_history.clear();
        self.start_item(item, context);
    }
    fn start_item(&mut self, item: Value, context: PlaybackContext) {
        let Some(guid) = item["guid"].as_str().map(str::to_owned) else {
            return;
        };
        let title = name(&item, "title");
        self.stop_audio();
        self.playing_context = Some(context);
        self.playing_item = Some(item);
        self.audio_loading = Some(title.clone());
        self.follow_lyrics();
        self.seek_drag = None;
        self.clear_status();
        if self
            .tx
            .send(Command::Play {
                id: self.audio_generation,
                guid,
                title,
            })
            .is_err()
        {
            self.audio_loading = None;
            self.fail("后台任务已停止".into());
        }
    }
    fn start_queued_item(&mut self, item: Value, context: PlaybackContext, page: Option<Page>) {
        if !self.online.visible
            && self.section == context.section
            && self.query == context.query
            && self.detail.as_ref().map(|d| (&d.kind, &d.guid))
                == context.detail.as_ref().map(|d| (&d.kind, &d.guid))
            && let Some(guid) = item["guid"].as_str()
        {
            self.focus_queued_track(&context, guid, page);
        }
        self.start_item(item, context);
    }
    fn focus_queued_track(&mut self, context: &PlaybackContext, guid: &str, page: Option<Page>) {
        let index = if context.playlist.is_some() {
            let Some(index) = self.open_playlist().and_then(|playlist| {
                playlist
                    .tracks
                    .iter()
                    .position(|item| item["guid"].as_str() == Some(guid))
            }) else {
                return;
            };
            index as u64
        } else {
            context.index
        };
        let number = index / 50 + 1;
        let row = (index % 50) as usize;
        if self.busy {
            self.cancel();
        }
        if self.view().page == number
            && let Some(row) = self
                .view()
                .items
                .iter()
                .position(|item| item["guid"].as_str() == Some(guid))
        {
            self.view_mut().table.select(Some(row));
        } else if let Some(page) = page {
            let view = self.view_mut();
            view.set_page(number, page);
            view.table.select(Some(row));
        } else if context.playlist.is_some() {
            self.load_playlist_page(number, row);
        } else {
            self.load_with_selection(number, Some(BrowseSelection::track(row, guid)));
        }
    }
    fn advance(&mut self, forward: bool, automatic: bool) {
        let playing = self.player.is_some() || self.audio_loading.is_some();
        if (self.online.queue.is_some() && (self.online.visible || playing))
            || (self.online.visible && self.playing_context.is_none())
        {
            self.advance_online(forward, automatic);
            return;
        }
        let Some(mut context) = self.playing_context.clone() else {
            if !automatic {
                self.move_selection(if forward { 1 } else { -1 });
                self.play_selected();
            }
            return;
        };
        if automatic
            && self.config.playback_mode == crate::queue::Mode::RepeatOne
            && let Some(item) = self.playing_item.clone()
        {
            self.start_queued_item(item, context, None);
            return;
        }
        if self.config.playback_mode == crate::queue::Mode::Shuffle
            && !forward
            && let Some(previous) = self.shuffle_history.pop()
        {
            self.advance_to(previous, false);
            return;
        }
        let random = termune::random_id()
            .ok()
            .and_then(|s| u64::from_str_radix(&s[..16], 16).ok())
            .unwrap_or(0);
        let Some(index) = self.config.playback_mode.target(
            context.index,
            context.total,
            forward,
            automatic,
            random,
        ) else {
            return;
        };
        if self.config.playback_mode == crate::queue::Mode::Shuffle && forward {
            if self.shuffle_history.len() >= 100 {
                self.shuffle_history.remove(0);
            }
            self.shuffle_history.push(context.clone());
        }
        context.index = index;
        self.advance_to(context, forward);
    }
    fn advance_to(&mut self, context: PlaybackContext, forward: bool) {
        if let Some(tracks) = &context.playlist {
            if let Some(item) = tracks.get(context.index as usize) {
                self.start_queued_item(item.clone(), context, None);
            }
            return;
        }
        self.stop_audio();
        self.playing_context = Some(context.clone());
        self.audio_loading = Some(
            if forward {
                self.text("准备下一首…", "Loading next track…")
            } else {
                self.text("准备上一首…", "Loading previous track…")
            }
            .into(),
        );
        if self
            .tx
            .send(Command::Advance {
                id: self.audio_generation,
                context,
            })
            .is_err()
        {
            self.audio_loading = None;
            self.fail("后台任务已停止".into());
        }
    }
    fn favorite(&mut self) {
        if self.favorite_busy || !self.track_view() || self.section == PLAYLISTS {
            return;
        }
        let Some(item) = self
            .view()
            .table
            .selected()
            .and_then(|i| self.view().items.get(i))
        else {
            return;
        };
        let Some(guid) = item["guid"].as_str() else {
            return;
        };
        let enabled = !item["isFavorite"]
            .as_bool()
            .unwrap_or(self.section == FAVORITES);
        let guid = guid.to_owned();
        self.favorite_busy = true;
        let _ = self.tx.send(Command::Favorite {
            guid,
            enabled,
            epoch: self.media_epoch,
        });
    }
    fn toggle_audio(&mut self) {
        if let Some(player) = &mut self.player {
            if let Err(error) = player.toggle() {
                self.fail(error);
            }
        } else if self.audio_loading.is_none() {
            if self.online.visible {
                if self.online.showing_soda() {
                    self.open_soda_selection();
                } else if !self.online.sources_open && !self.online.local_selection_is_folder() {
                    self.select_online_track(self.online.selected);
                }
            } else {
                self.play_selected();
            }
        }
    }
    pub fn category_position(&self) -> usize {
        self.category_order
            .iter()
            .position(|&id| id == self.section)
            .expect("all library categories are in the tab order")
    }
    fn reorder_category(&mut self, delta: isize) {
        let position = self.category_position();
        let Some(target) = position
            .checked_add_signed(delta)
            .filter(|&i| i < KINDS.len())
        else {
            return;
        };
        let mut order = self.category_order;
        order.swap(position, target);
        let previous = std::mem::replace(
            &mut self.config.category_order,
            order.iter().map(|&id| KINDS[id].to_owned()).collect(),
        );
        if let Err(error) = self.config.save() {
            self.config.category_order = previous;
            self.show_status(error, true);
            return;
        }
        self.category_order = order;
        self.show_status(
            self.text("已保存类目顺序", "Category order saved").into(),
            false,
        );
    }
    fn switch(&mut self, section: usize) {
        if section >= KINDS.len() {
            return;
        }
        self.cancel();
        self.section = section;
        if self.config.remember_location {
            self.config.last_category = KINDS[section].into();
            self.save();
        }
        self.query = None;
        self.detail = None;
        self.close_search();
        if !self.view().loaded {
            self.load(1);
        } else {
            self.clear_status();
        }
    }
    fn select(&mut self) {
        if self.busy {
            return;
        }
        if self.track_view() {
            self.play_selected();
            return;
        }
        let Some(item) = self
            .view()
            .table
            .selected()
            .and_then(|i| self.view().items.get(i))
            .cloned()
        else {
            return;
        };
        let Some(guid) = item["guid"].as_str() else {
            return;
        };
        self.detail = Some(Detail {
            kind: KINDS[self.section].into(),
            guid: guid.into(),
            name: name(&item, "name"),
        });
        self.detail_view = View::default();
        self.load(1);
    }
    fn page(&mut self, next: bool) {
        if self.busy {
            return;
        }
        let view = self.view();
        let page = view.page.max(1);
        if next {
            if page.saturating_mul(50) < view.total {
                self.load(page + 1);
            }
        } else if page > 1 {
            self.load(page - 1);
        }
    }
    fn media_matches_playback(&self) -> bool {
        self.online.queue.is_some()
            || self
                .playing_item
                .as_ref()
                .and_then(|item| item["guid"].as_str())
                .is_some_and(|guid| self.media.key == format!("track:{guid}"))
    }

    pub fn active_lyric(&self) -> Option<usize> {
        let player = self.player.as_ref()?;
        if !self.media_matches_playback()
            || (self.online.queue.is_none() && player.timeline.duration <= 0.0)
        {
            return None;
        }
        crate::media::active_line(&self.media.times, player.timeline.position)
    }
    fn follow_lyrics(&mut self) {
        self.lyrics_follow = true;
        self.lyrics_resume_at = None;
    }
    fn refresh_media(&mut self) {
        let playing = self.player.is_some() || self.audio_loading.is_some();
        if self.online.queue.is_some() && (self.online.visible || playing) {
            return;
        }
        if !self.connected || !self.config.professional {
            return;
        }
        if self.online.visible && !playing {
            self.media = crate::media::Media::default();
            return;
        }
        let item = if playing {
            self.playing_item.clone()
        } else {
            self.view()
                .table
                .selected()
                .and_then(|i| self.view().items.get(i))
                .cloned()
        };
        let Some(item) = item else {
            self.media = crate::media::Media::default();
            return;
        };
        let Some(guid) = item["guid"].as_str() else {
            return;
        };
        let track = playing || self.track_view();
        if self.section == PLAYLISTS && !track {
            self.media = crate::media::Media::default();
            return;
        }
        let key = format!(
            "{}:{guid}",
            if track { "track" } else { KINDS[self.section] }
        );
        if self.media.key != key {
            self.lyric_scroll = 0;
            self.follow_lyrics();
            self.media_due = Instant::now();
            let title = name(&item, if track { "title" } else { "name" });
            let artist = artists(&item);
            let album = name(&item["album"], "name");
            self.media = self
                .media_cache
                .iter()
                .find(|m| m.key == key)
                .cloned()
                .unwrap_or_else(|| crate::media::Media {
                    key: key.clone(),
                    loading: true,
                    ..Default::default()
                });
            self.media.title = title;
            self.media.artist = artist;
            self.media.album = album;
        }
        if self.media_busy
            || !self.media.loading
            || self.media_due.elapsed() < Duration::from_millis(250)
        {
            return;
        }
        self.media_busy = true;
        if self
            .tx
            .send(Command::Media {
                epoch: self.media_epoch,
                key,
                track_guid: if track { Some(guid.to_owned()) } else { None },
            })
            .is_err()
        {
            self.media_busy = false;
            self.media.loading = false;
        }
    }
    fn seek_relative(&mut self, seconds: f64) {
        self.seek_drag = None;
        if let Some(player) = self.player.as_mut() {
            let duration = player.timeline.duration;
            if let Err(error) = player.seek((player.timeline.position + seconds) / duration) {
                self.show_seek_error(error);
            }
        }
    }
    fn adjacent_track(&mut self, delta: isize) {
        self.advance(delta > 0, false);
    }
    fn adjust_setting(&mut self, delta: i8) {
        let Some(row) = self.settings else {
            return;
        };
        match row {
            0 => self.config.theme = (self.config.theme as i8 + delta).rem_euclid(5) as usize,
            1 => {
                self.config.layout = (self.config.layout as i8 + delta).rem_euclid(4) as usize;
                self.config.professional = true;
            }
            2 => self.config.professional = !self.config.professional,
            3 => self.config.english = !self.config.english,
            4 => self.config.remember_location = !self.config.remember_location,
            LAN_HTTP_SETTING if self.online.visible => {
                let enabled = self.config.active_online_proxy().is_none();
                let previous = self.config.online_proxy_enabled.replace(enabled);
                if !self.save() {
                    self.config.online_proxy_enabled = previous;
                }
                return;
            }
            LAN_HTTP_SETTING => self.config.allow_lan_http = !self.config.allow_lan_http,
            _ => return,
        }
        self.save();
    }
    pub fn volume(&self) -> u16 {
        self.volume_drag
            .as_ref()
            .map(|drag| drag.preview)
            .unwrap_or(self.config.volume.min(100))
    }
    fn apply_volume(&mut self, volume: u16) {
        if let Some(player) = self.player.as_mut() {
            player.set_volume(volume);
        }
    }
    fn cancel_volume_drag(&mut self) -> bool {
        if self.volume_drag.take().is_some() {
            self.apply_volume(self.config.volume.min(100));
            true
        } else {
            false
        }
    }
    fn set_volume(&mut self, volume: u16) {
        self.apply_volume(volume);
        self.config.volume = volume;
        self.show_status(format!("音量 / Volume: {volume}%"), false);
        self.save();
    }
    fn cycle_effect(&mut self, direction: isize) {
        let count = crate::effects::Effect::COUNT as isize;
        let effect = (self.config.audio_effect as isize + count + direction) % count;
        self.set_effect(effect as usize);
    }
    fn set_effect(&mut self, effect: usize) {
        if let Some(player) = self.player.as_mut() {
            player.set_effect(effect);
        }
        self.config.audio_effect = effect;
        self.save();
    }
    fn action(&mut self, action: Action) {
        match action {
            Action::ShowOnline(visible) => self.show_online(visible),
            Action::History => {
                if self.history.offset.is_some() {
                    self.history.offset = None;
                } else if self.can_open_history() {
                    self.history.offset = Some(0);
                }
            }
            Action::OnlineCloud => self.online_input(OnlineInput::Cloud),
            Action::OnlineSearch => self.online_input(OnlineInput::Search),
            Action::OnlineDiscovery => {
                let from_soda = std::mem::take(&mut self.online.soda.visible);
                if !from_soda || self.online.discovery.is_none() {
                    self.toggle_discovery();
                }
            }
            Action::Soda => self.toggle_soda(),
            Action::SodaBack => {
                self.soda_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            }
            Action::SodaCategory(index) => self.soda_category(index),
            Action::SodaRow(index) => self.soda_row(index, false),
            Action::OnlineDiscoveryBack => self.discovery_back(),
            Action::OnlineFeed(index) => self.switch_discovery_feed(index),
            Action::OnlineImport => self.online_input(OnlineInput::Import),
            Action::OnlineSources => self.toggle_online_sources(),
            Action::OnlinePlatform => self.cycle_online_platform(),
            Action::OnlineMoreRecommendations => self.more_recommendations(),
            Action::OnlineArtist(index) => {
                self.online.selected = index;
                if let Some(d) = &mut self.online.discovery {
                    d.choosing = false;
                    d.cursor = d.feed.unwrap_or_default();
                }
            }
            Action::OnlineTrack(index) => {
                if let Some(d) = &mut self.online.discovery {
                    d.choosing = false;
                    d.cursor = d.feed.unwrap_or_default();
                }
                self.online.selected = index;
            }
            Action::OnlineSource(index) => self.online.source_selected = index,
            Action::OnlineProbe => self.probe_source(),
            Action::OnlineQuality => self.cycle_online_quality(),
            Action::OnlineBackup => self.toggle_backup_source(),
            Action::OnlineEnable => self.enable_online_source(self.online.source_selected),
            Action::OnlineDisable => {
                self.disable_online_source();
                self.save();
            }
            Action::OnlineEdit => self.online_input(OnlineInput::Edit(self.online.source_selected)),
            Action::OnlineRename => {
                self.online_input(OnlineInput::Rename(self.online.source_selected))
            }
            Action::OnlineDelete => {
                self.online_input(OnlineInput::Delete(self.online.source_selected))
            }
            Action::OnlineCollections => self.show_online_collections(),
            Action::OnlineCreateCollection => self.online_input(OnlineInput::CollectionName),
            Action::OnlineDeleteCollectionEntry => match self.online.collections {
                Some(CollectionView::List) => self.online_input(OnlineInput::DeleteCollection(
                    self.online.collection_selected,
                )),
                Some(CollectionView::Tracks(index)) => self.online_input(
                    OnlineInput::RemoveCollectionTrack(index, self.online.selected),
                ),
                _ => {}
            },
            Action::OnlineFavorite => self.pick_online_collection(),
            Action::OnlineCollection(index) => self.choose_online_collection(index),
            Action::OnlineDownload => self.download_online_track(),
            Action::OnlineProxy if self.online.visible => {
                self.settings = None;
                self.online_input(OnlineInput::Proxy);
            }
            Action::OnlineProxy => {}
            Action::OnlineStorage => {
                self.settings = None;
                self.online.storage_row = Some(0);
            }
            Action::OnlineStorageRow(row) => self.choose_online_storage(row),
            Action::Seek(fraction) => {
                self.cancel_volume_drag();
                self.seek_drag = Some(fraction.clamp(0.0, 1.0));
            }
            Action::Volume(delta) => {
                let volume = (self.config.volume.min(100) as i16 + delta).clamp(0, 100) as u16;
                self.volume_drag = None;
                self.set_volume(volume);
            }
            Action::VolumeAt(bar, column) => {
                self.seek_drag = None;
                let preview = volume_at(bar, column);
                self.volume_drag = Some(VolumeDrag { bar, preview });
                self.apply_volume(preview);
            }
            Action::CycleEffect => self.cycle_effect(1),
            Action::CycleEffectBack => self.cycle_effect(-1),
            Action::CycleMode => {
                self.config.playback_mode = self.config.playback_mode.next();
                self.save();
            }
            Action::CycleModeBack => {
                self.config.playback_mode = self.config.playback_mode.previous();
                self.save();
            }
            Action::TogglePlaybackMenu(menu) => {
                self.playback_menu = match self.playback_menu {
                    Some((open, _)) if open == menu => None,
                    _ => Some((menu, menu.selected(&self.config))),
                };
            }
            Action::PlaybackMenuSurface => {}
            Action::SelectPlaybackOption(index) => {
                if let Some((menu, _)) = self.playback_menu.take() {
                    match menu {
                        PlaybackMenu::Mode => {
                            self.config.playback_mode = crate::queue::Mode::ALL[index];
                            self.save();
                        }
                        PlaybackMenu::Effect => self.set_effect(index),
                    }
                }
            }
            Action::Favorite => self.favorite(),
            Action::PlaylistNew => self.new_playlist(None),
            Action::PlaylistRename => self.rename_playlist(),
            Action::PlaylistDelete => self.delete_playlist_entry(),
            Action::PlaylistAdd => self.add_to_playlist(),
            Action::PlaylistPick(index) => self.pick_playlist(index),
            Action::PlaylistConfirm => self.confirm_playlist(),
            Action::ToggleMode => {
                self.seek_drag = None;
                self.config.professional = !self.config.professional;
                self.save();
            }
            Action::FollowLyrics => self.follow_lyrics(),
            Action::Field(i) => self.focus = i,
            Action::InputCaret(field, offset) => match field {
                InputField::Login(i) => {
                    self.focus = i;
                    self.login_carets[i].place(&self.fields[i], offset);
                }
                InputField::AccessCode => {
                    if let Some(prompt) = &mut self.access_prompt {
                        prompt.caret.place(&prompt.input, offset);
                    }
                }
                InputField::Search => self.search_caret.place(&self.search_input, offset),
                InputField::PlaylistName => {
                    if let Some(PlaylistDialog::Name { input, caret, .. }) =
                        &mut self.playlist_dialog
                    {
                        caret.place(input, offset);
                    }
                }
            },
            Action::Connect => self.connect(),
            Action::ToggleRemember => self.toggle_remember(),
            Action::SubmitAccessCode => self.submit_access_code(AccessDestination::Preferred),
            Action::SubmitRootAccessCode => self.submit_access_code(AccessDestination::OriginRoot),
            Action::SubmitRelayAccessCode => self.submit_access_code(AccessDestination::Relay),
            Action::SwitchAddress => self.switch_address(),
            Action::Section(i) => self.switch(i),
            Action::Back => self.back(),
            Action::Row(i) => {
                if i < self.view().items.len() {
                    self.view_mut().table.select(Some(i));
                }
            }
            Action::Previous => self.page(false),
            Action::Next => self.page(true),
            Action::Select => self.select(),
            Action::LyricLine(index) => {
                if self.media_matches_playback()
                    && let Some(seconds) = self.media.times.get(index).copied().flatten()
                    && let Some(player) = self.player.as_mut()
                {
                    let duration = player.timeline.duration;
                    if let Err(error) = player.seek(seconds / duration) {
                        self.show_seek_error(error);
                    } else {
                        self.follow_lyrics();
                        self.seek_drag = None;
                    }
                }
            }
            Action::LyricsScroll(delta) => {
                if delta != 0 {
                    self.lyrics_follow = false;
                    self.lyrics_resume_at = Some(Instant::now() + Duration::from_secs(10));
                }
                self.lyric_scroll = self
                    .lyric_scroll
                    .saturating_add_signed(delta)
                    .min(self.media.lyrics.len().saturating_mul(8))
            }
            Action::Settings | Action::LanHttpSettings => {
                self.seek_drag = None;
                self.settings = Some(if matches!(action, Action::LanHttpSettings) {
                    LAN_HTTP_SETTING
                } else {
                    0
                });
                self.help = false;
                self.close_search();
            }
            Action::Help => {
                self.seek_drag = None;
                self.help = true;
                self.help_scroll = 0;
                self.settings = None;
                self.close_search();
            }
            Action::ScrollHelp(delta) => {
                self.help_scroll = self.help_scroll.saturating_add_signed(delta);
            }
            Action::Setting(row) => self.settings = Some(row),
            Action::ChangeSetting(row, delta) => {
                self.settings = Some(row);
                self.adjust_setting(delta);
            }
            Action::CloseModal => {
                self.playlist_dialog = None;
                self.settings = None;
                self.help = false;
                self.close_search();
            }
            Action::Pause => self.toggle_audio(),
            Action::Stop => {
                self.stop_audio();
                self.show_status(self.text("播放已停止", "Playback stopped").into(), false);
            }
            Action::PreviousTrack => self.adjacent_track(-1),
            Action::NextTrack => self.adjacent_track(1),
            Action::Disconnect => {
                self.settings = None;
                self.help = false;
                self.logout();
            }
            Action::Search => {
                self.editing = true;
                self.search_input.clear();
                self.search_caret = Caret::default();
            }
            Action::Refresh => {
                if self.section == PLAYLISTS
                    && let Err(error) = self.read_playlists()
                {
                    self.fail(error);
                    return;
                }
                self.media_cache.clear();
                self.media.key.clear();
                self.load(self.view().page.max(1));
            }
        }
    }
    fn close_search(&mut self) {
        self.editing = false;
        self.search_input.clear();
        self.search_caret = Caret::default();
    }
    fn back(&mut self) {
        if self.seek_drag.take().is_some() || self.cancel_volume_drag() {
            return;
        }

        if self.editing {
            self.close_search();
            return;
        }
        if self.detail.take().is_some() || self.query.take().is_some() {
            self.cancel();
            self.clear_status();
            if !self.view().loaded {
                self.load(1);
            }
        }
    }
    fn can_open_history(&self) -> bool {
        !self.editing
            && self.settings.is_none()
            && !self.help
            && self.access_prompt.is_none()
            && self.playlist_dialog.is_none()
            && self.online.input.is_none()
            && self.online.storage_row.is_none()
            && !self.online.local_search.active
    }

    fn key(&mut self, key: KeyEvent) {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return;
        }
        if self.playback_menu.take().is_some() && key.code == KeyCode::Esc {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            if self.online.visible && self.online.input == Some(OnlineInput::Proxy) {
                self.copy_online_proxy();
            } else {
                self.quit = true;
            }
            return;
        }
        let history_shortcut = key.kind == KeyEventKind::Press
            && key.code == KeyCode::F(6)
            && key.modifiers == KeyModifiers::NONE;
        if self.history.offset.is_some() {
            if history_shortcut || (key.code == KeyCode::Esc && key.kind == KeyEventKind::Press) {
                self.history.offset = None;
                return;
            }
            let page = (self.history.visible_rows / 2).max(1) as isize;
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => self.history.scroll(-1),
                KeyCode::Down | KeyCode::Char('j') => self.history.scroll(1),
                KeyCode::PageUp => self.history.scroll(-page),
                KeyCode::PageDown => self.history.scroll(page),
                KeyCode::Home => self.history.scroll(isize::MIN),
                KeyCode::End => self.history.scroll(isize::MAX),
                _ => {}
            }
            return;
        }
        if history_shortcut && self.can_open_history() {
            self.action(Action::History);
            return;
        }
        if key.code == KeyCode::F(2)
            && key.kind == KeyEventKind::Press
            && self.online.local.is_none()
        {
            self.show_online(!self.online.visible);
            return;
        }
        if self.online.visible && self.settings.is_none() && !self.help {
            self.online_key(key);
            return;
        }
        if self.online.visible
            && self.settings.is_some()
            && matches!(key.code, KeyCode::Char('p' | 'P'))
        {
            self.settings = None;
            return;
        }
        if !self.online.visible
            && let Some(prompt) = &mut self.access_prompt
        {
            match key.code {
                KeyCode::Esc => self.switch_address(),
                KeyCode::Enter if key.kind == KeyEventKind::Press => {
                    self.submit_access_code(AccessDestination::Preferred)
                }
                KeyCode::F(3) if key.kind == KeyEventKind::Press => {
                    self.submit_access_code(AccessDestination::OriginRoot)
                }
                KeyCode::F(4) if key.kind == KeyEventKind::Press => {
                    self.submit_access_code(AccessDestination::Relay)
                }
                _ if !self.busy => prompt.caret.key(&mut prompt.input, key),
                _ => {}
            }
            return;
        }
        if !self.online.visible && self.playlist_dialog.is_some() {
            self.playlist_key(key);
            return;
        }
        if !self.online.visible
            && self.connected
            && !self.editing
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && matches!(key.code, KeyCode::Char('m' | 'M'))
        {
            self.action(Action::ToggleMode);
            return;
        }
        if !self.online.visible
            && self.connected
            && !self.editing
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && matches!(key.code, KeyCode::Char('+' | '=' | '-'))
        {
            self.action(Action::Volume(if key.code == KeyCode::Char('-') {
                -5
            } else {
                5
            }));
            return;
        }
        if (key.code == KeyCode::Char('?') && (self.connected || self.help)
            || key.code == KeyCode::F(1)
                && !self.connected
                && !self.busy
                && self.settings.is_none())
            && !self.editing
        {
            if self.help {
                self.help = false;
            } else {
                self.action(Action::Help);
            }
            return;
        }
        if matches!(key.code, KeyCode::Char('p' | 'P'))
            && !self.editing
            && self.connected
            && !self.online.visible
        {
            if self.settings.is_some() {
                self.settings = None;
            } else {
                self.action(Action::Settings);
            }
            return;
        }
        if self.help {
            match key.code {
                KeyCode::Esc => self.help = false,
                KeyCode::Up | KeyCode::Char('k') => self.action(Action::ScrollHelp(-1)),
                KeyCode::Down | KeyCode::Char('j') => self.action(Action::ScrollHelp(1)),
                KeyCode::PageUp => self.action(Action::ScrollHelp(-8)),
                KeyCode::PageDown => self.action(Action::ScrollHelp(8)),
                KeyCode::Home => self.help_scroll = 0,
                KeyCode::End => self.help_scroll = u16::MAX,
                _ => {}
            }
            return;
        }
        if let Some(row) = self.settings {
            let storage_row = DISCONNECT_SETTING + usize::from(self.connected);
            let count = storage_row + usize::from(self.online.visible);
            match key.code {
                KeyCode::Esc | KeyCode::Char('q' | 'Q') if key.kind == KeyEventKind::Press => {
                    self.settings = None
                }
                KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                    self.settings = Some((row + count - 1) % count)
                }
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                    self.settings = Some((row + 1) % count)
                }
                KeyCode::Left | KeyCode::Char('h') if row < DISCONNECT_SETTING => {
                    self.adjust_setting(-1)
                }
                KeyCode::Right | KeyCode::Char('l') if row < DISCONNECT_SETTING => {
                    self.adjust_setting(1)
                }
                KeyCode::Enter if row == LAN_HTTP_SETTING && self.online.visible => {
                    if key.kind == KeyEventKind::Press {
                        self.action(Action::OnlineProxy);
                    }
                }
                KeyCode::Enter if row == storage_row && self.online.visible => {
                    self.action(Action::OnlineStorage)
                }
                KeyCode::Enter if row == DISCONNECT_SETTING && self.connected => {
                    self.action(Action::Disconnect)
                }
                KeyCode::Enter => self.adjust_setting(1),
                _ => {}
            }
            return;
        }
        if self.connected
            && self.config.professional
            && !self.editing
            && key.modifiers.contains(KeyModifiers::ALT)
        {
            if key.code == KeyCode::Up {
                self.action(Action::LyricsScroll(-1));
                return;
            }
            if key.code == KeyCode::Down {
                self.action(Action::LyricsScroll(1));
                return;
            }
        }
        if self.connected && !self.editing && key.modifiers.contains(KeyModifiers::ALT) {
            if let KeyCode::Char(c @ '1'..='6') = key.code {
                self.switch(c as usize - '1' as usize);
                return;
            }
            if key.code == KeyCode::Home {
                self.action(Action::FollowLyrics);
                return;
            }
            if !key.modifiers.contains(KeyModifiers::CONTROL) {
                let delta = match key.code {
                    KeyCode::Left | KeyCode::Char('h' | 'H') => -1,
                    KeyCode::Right | KeyCode::Char('l' | 'L') => 1,
                    _ => 0,
                };
                if delta != 0 {
                    self.reorder_category(delta);
                    return;
                }
            }
        }

        if !self.connected {
            if key.code == KeyCode::Esc {
                if self.restoring {
                    self.switch_address();
                } else if self.busy {
                    self.cancel();
                    let _ = self.tx.send(Command::Logout);
                } else {
                    self.quit = true;
                }
                return;
            }
            if self.busy {
                return;
            }
            match key.code {
                KeyCode::F(5)
                    if !self.allow_lan_http()
                        && Target::parse(&self.fields[0])
                            .is_ok_and(|target| target.requires_lan_http()) =>
                {
                    self.action(Action::LanHttpSettings);
                }
                KeyCode::Tab => self.focus = (self.focus + 1) % 5,
                KeyCode::BackTab => self.focus = (self.focus + 4) % 5,
                KeyCode::Enter => {
                    if self.focus < 2 {
                        self.focus += 1;
                    } else if self.focus == 3 {
                        self.toggle_remember();
                    } else {
                        self.connect();
                    }
                }
                KeyCode::Char(' ') if self.focus == 3 => self.toggle_remember(),
                _ if self.focus < 3 => {
                    self.login_carets[self.focus].key(&mut self.fields[self.focus], key)
                }
                _ => {}
            }
            return;
        }
        if self.editing {
            match key.code {
                KeyCode::Esc => self.close_search(),
                KeyCode::Enter => {
                    let query = self.search_input.trim().to_owned();
                    self.close_search();
                    if query.is_empty() {
                        return;
                    }
                    self.cancel();
                    self.section = TRACKS;
                    self.detail = None;
                    self.query = Some(query);
                    self.search_view = View::default();
                    self.load(1);
                }
                _ => self.search_caret.key(&mut self.search_input, key),
            }
            return;
        }
        if self.track_view()
            && let Some(delta) = self.track_half_page(key)
        {
            self.move_selection(delta);
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT)
            && matches!(
                key.code,
                KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l')
            )
        {
            self.seek_relative(if matches!(key.code, KeyCode::Right | KeyCode::Char('l')) {
                5.0
            } else {
                -5.0
            });
            return;
        }
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        match key.code {
            KeyCode::Char('q' | 'Q') if key.kind == KeyEventKind::Press => self.quit = true,
            KeyCode::Esc => self.back(),
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::Home => {
                if !self.view().items.is_empty() {
                    self.view_mut().table.select(Some(0));
                }
            }
            KeyCode::End => {
                let len = self.view().items.len();
                if len > 0 {
                    self.view_mut().table.select(Some(len - 1));
                }
            }
            KeyCode::Left | KeyCode::Char('h') | KeyCode::PageUp => self.page(false),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::PageDown => self.page(true),
            KeyCode::Tab => {
                self.switch(self.category_order[(self.category_position() + 1) % KINDS.len()])
            }
            KeyCode::BackTab => self.switch(
                self.category_order[(self.category_position() + KINDS.len() - 1) % KINDS.len()],
            ),
            KeyCode::Char(c @ '1'..='6') => self.switch(c as usize - '1' as usize),
            KeyCode::Char('r' | 'R') => self.action(Action::Refresh),
            KeyCode::Char('/') => self.action(Action::Search),
            KeyCode::Char('e' | 'E') if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.action(Action::CycleEffectBack);
            }
            KeyCode::Char('e' | 'E') => self.action(Action::CycleEffect),
            KeyCode::Char('o' | 'O') if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.action(Action::CycleModeBack);
            }
            KeyCode::Char('o' | 'O') => self.action(Action::CycleMode),
            KeyCode::Char('f' | 'F') => self.action(Action::Favorite),
            KeyCode::Char('a' | 'A') => self.action(Action::PlaylistAdd),
            KeyCode::Char('n' | 'N') if self.section == PLAYLISTS && self.detail.is_none() => {
                self.action(Action::PlaylistNew);
            }
            KeyCode::Char('c' | 'C') => self.action(Action::PlaylistRename),
            KeyCode::Delete | KeyCode::Char('d' | 'D') if key.kind == KeyEventKind::Press => {
                self.action(Action::PlaylistDelete);
            }
            KeyCode::Char(' ') => self.toggle_audio(),
            KeyCode::Char('s' | 'S') => self.action(Action::Stop),
            KeyCode::Char('[') => self.adjacent_track(-1),
            KeyCode::Char(']') => self.adjacent_track(1),
            KeyCode::Enter => self.action(Action::Select),
            _ => {}
        }
    }
    fn event(&mut self, event: Event) {
        match event {
            Event::Key(key) => self.key(key),
            Event::Mouse(mouse) if self.history.offset.is_some() => match mouse.kind {
                MouseEventKind::ScrollDown => self.history.scroll(1),
                MouseEventKind::ScrollUp => self.history.scroll(-1),
                MouseEventKind::Down(MouseButton::Left)
                    if self.hits.iter().any(|(rect, action)| {
                        matches!(action, Action::History)
                            && rect.contains((mouse.column, mouse.row).into())
                    }) =>
                {
                    self.action(Action::History);
                }
                _ => {}
            },
            Event::Mouse(mouse)
                if self.help
                    && matches!(
                        mouse.kind,
                        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                    ) =>
            {
                self.action(Action::ScrollHelp(
                    if mouse.kind == MouseEventKind::ScrollUp {
                        -3
                    } else {
                        3
                    },
                ))
            }
            Event::Paste(text)
                if self.history.offset.is_none() && self.settings.is_none() && !self.help =>
            {
                let value: String = text
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(4096)
                    .collect();
                if self.online.visible {
                    if self.online.local.is_some() && self.online.local_search.active {
                        self.online
                            .local_search
                            .caret
                            .insert(&mut self.online.local_search.query, &value);
                        self.update_local_search();
                    } else {
                        match self.online.input {
                            Some(OnlineInput::Proxy | OnlineInput::Cloud)
                                if !value.trim().is_empty() =>
                            {
                                self.online.text = value;
                                self.online.caret = Caret::default();
                                self.online.proxy_error = None;
                            }
                            Some(
                                OnlineInput::Proxy
                                | OnlineInput::Cloud
                                | OnlineInput::Delete(_)
                                | OnlineInput::DeleteCollection(_)
                                | OnlineInput::RemoveCollectionTrack(_, _),
                            )
                            | None => {}
                            Some(_) => self.online.caret.insert(&mut self.online.text, &value),
                        }
                    }
                } else if let Some(prompt) = &mut self.access_prompt {
                    if !self.busy {
                        prompt.caret.insert(&mut prompt.input, &value);
                    }
                } else if !self.connected && !self.busy && self.focus < 3 {
                    self.login_carets[self.focus].insert(&mut self.fields[self.focus], &value);
                } else if let Some(PlaylistDialog::Name { input, caret, .. }) =
                    &mut self.playlist_dialog
                {
                    caret.insert(input, &value);
                } else if self.editing {
                    self.search_caret.insert(&mut self.search_input, &value);
                }
            }
            Event::Mouse(mouse)
                if (self.seek_drag.is_some() || self.volume_drag.is_some())
                    && matches!(
                        mouse.kind,
                        MouseEventKind::Drag(MouseButton::Left)
                            | MouseEventKind::Up(MouseButton::Left)
                    ) =>
            {
                let released = mouse.kind == MouseEventKind::Up(MouseButton::Left);
                if let Some(drag) = self.volume_drag.as_mut() {
                    let volume = volume_at(drag.bar, mouse.column);
                    if released {
                        self.volume_drag = None;
                        self.set_volume(volume);
                    } else {
                        drag.preview = volume;
                        self.apply_volume(volume);
                    }
                } else if let Some(rect) = self.seek_rect {
                    let fraction = bar_fraction(rect, mouse.column);
                    self.seek_drag = Some(fraction);
                    if released {
                        self.seek_drag = None;
                        if let Some(player) = &mut self.player
                            && let Err(e) = player.seek(fraction)
                        {
                            self.show_seek_error(e);
                        }
                    }
                }
            }
            Event::Mouse(mouse)
                if !self.editing || mouse.kind == MouseEventKind::Down(MouseButton::Left) =>
            {
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        let action = self
                            .hits
                            .iter()
                            .rev()
                            .find(|(r, _)| r.contains((mouse.column, mouse.row).into()))
                            .map(|(_, a)| *a);
                        if self.editing
                            && !matches!(action, Some(Action::InputCaret(InputField::Search, _)))
                        {
                            return;
                        }
                        if self.playback_menu.is_some()
                            || matches!(action, Some(Action::TogglePlaybackMenu(_)))
                        {
                            self.last_click = None;
                            match action {
                                Some(
                                    action @ (Action::TogglePlaybackMenu(_)
                                    | Action::PlaybackMenuSurface
                                    | Action::SelectPlaybackOption(_)),
                                ) => {
                                    self.action(action);
                                }
                                _ => self.playback_menu = None,
                            }
                            return;
                        }
                        let now = Instant::now();
                        let double = self.last_click.take().is_some_and(|(x, y, time)| {
                            x == mouse.column
                                && y == mouse.row
                                && now.duration_since(time) <= Duration::from_millis(400)
                        });
                        if !double {
                            self.last_click = Some((mouse.column, mouse.row, now));
                        }
                        if let Some(action) = action {
                            if !matches!(action, Action::LyricLine(_)) || double {
                                self.action(action);
                            }
                            if double {
                                match action {
                                    Action::Row(_) => self.action(Action::Select),
                                    Action::OnlineTrack(index) => self.select_online_track(index),
                                    Action::SodaRow(index) => self.soda_row(index, true),
                                    Action::OnlineArtist(index) => self.open_ranked_artist(index),
                                    Action::OnlineSource(index) => self.enable_online_source(index),
                                    _ => {}
                                }
                            }
                        }
                    }
                    MouseEventKind::ScrollDown | MouseEventKind::ScrollUp
                        if self.playback_menu.is_some() =>
                    {
                        if let Some((menu, offset)) = &mut self.playback_menu {
                            let delta = if mouse.kind == MouseEventKind::ScrollDown {
                                1
                            } else {
                                -1
                            };
                            *offset = offset
                                .saturating_add_signed(delta)
                                .min(menu.option_count() - 1);
                        }
                    }
                    MouseEventKind::ScrollDown | MouseEventKind::ScrollUp
                        if self.online.visible
                            && self.settings.is_none()
                            && !self.help
                            && self.online.input.is_none()
                            && self.online.storage_row.is_none()
                            && !self.online.local_search.active =>
                    {
                        let down = mouse.kind == MouseEventKind::ScrollDown;
                        if self.hits.iter().any(|(rect, action)| {
                            matches!(action, Action::LyricsScroll(_) | Action::LyricLine(_))
                                && rect.contains((mouse.column, mouse.row).into())
                        }) {
                            self.action(Action::LyricsScroll(if down { 3 } else { -3 }));
                        } else if self.online.soda.visible
                            && !self.online.sources_open
                            && self.online.collections.is_none()
                        {
                            self.move_soda_selection(if down { 1 } else { -1 });
                        } else {
                            self.move_online_selection(if down { 1 } else { -1 });
                        }
                    }
                    MouseEventKind::ScrollDown | MouseEventKind::ScrollUp
                        if self.playlist_dialog.is_some() =>
                    {
                        self.move_playlist_picker(if mouse.kind == MouseEventKind::ScrollDown {
                            1
                        } else {
                            -1
                        });
                    }
                    MouseEventKind::ScrollDown
                        if self.connected && self.settings.is_none() && !self.help =>
                    {
                        if self.hits.iter().any(|(r, a)| {
                            matches!(a, Action::LyricsScroll(_) | Action::LyricLine(_))
                                && r.contains((mouse.column, mouse.row).into())
                        }) {
                            self.action(Action::LyricsScroll(3));
                        } else {
                            self.move_selection(3);
                        }
                    }
                    MouseEventKind::ScrollUp
                        if self.connected && self.settings.is_none() && !self.help =>
                    {
                        if self.hits.iter().any(|(r, a)| {
                            matches!(a, Action::LyricsScroll(_) | Action::LyricLine(_))
                                && r.contains((mouse.column, mouse.row).into())
                        }) {
                            self.action(Action::LyricsScroll(-3));
                        } else {
                            self.move_selection(-3);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

pub fn bar_fraction(rect: Rect, column: u16) -> f64 {
    let span = rect.width.saturating_sub(1).max(1);
    f64::from(column.saturating_sub(rect.x).min(span)) / f64::from(span)
}

fn volume_at(bar: Rect, column: u16) -> u16 {
    (bar_fraction(bar, column) * 100.0).round() as u16
}

struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen,
            crossterm::cursor::Show
        );
    }
}

pub fn run(allow_http: bool, local: Option<std::path::PathBuf>) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("TUI 需要交互终端；命令行诊断请使用 --diagnose".into());
    }
    #[cfg(target_os = "linux")]
    let _alsa_log = crate::audio::AlsaLogGuard::for_terminal();
    let mut app = App::new(allow_http, local)?;
    enable_raw_mode().map_err(|_| "无法启用终端原始模式")?;
    let _guard = TerminalGuard;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )
    .map_err(|_| "无法初始化终端")?;
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            LeaveAlternateScreen,
            DisableMouseCapture,
            DisableBracketedPaste,
            crossterm::cursor::Show
        );
        previous(info);
    }));
    let mut terminal =
        Terminal::new(CrosstermBackend::new(io::stdout())).map_err(|_| "终端初始化失败")?;
    let mut last_tick = Instant::now();
    while !app.quit {
        app.replies();
        app.checkpoint_location();
        app.refresh_media();
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .map_err(|_| "终端绘制失败")?;
        if event::poll(Duration::from_millis(80)).map_err(|_| "终端事件读取失败")? {
            app.event(event::read().map_err(|_| "终端事件读取失败")?);
        }
        if last_tick.elapsed() >= Duration::from_millis(120) {
            app.tick = app.tick.wrapping_add(1);
            last_tick = Instant::now();
        }
    }
    Ok(())
}
